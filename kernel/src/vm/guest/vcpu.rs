//! One processor of the guest: its control block, registers and local APIC, and the loop that runs it on a thread of
//! its own. What it shares with the others is in `Machine`; messages between them wait in `lapics`, and whoever sends
//! one wakes the thread or interrupts the host core of the receiver (`kick`).

use super::apic::Apic;
use super::lapics::{Events, NOWHERE};
use super::mtrr::Mtrr;
use super::{Machine, Outside, apic};
use crate::vm::hv::{self, Control, Reason, Registers};
use crate::{cpu, task};
use alloc::format;
use alloc::string::String;
use alloc::sync::Arc;
use core::sync::atomic::Ordering::SeqCst;

/// The longest sleep of the boot processor, which also looks for keys, and of the others (microseconds).
const BOOT_NAP: u64 = 10_000;
const NAP: u64 = 100_000;

#[derive(Clone, Copy, PartialEq, Eq)]
enum State {
    Running,
    /// After HLT.
    Halted,
    /// After INIT (and every processor but the first at the start).
    WaitsForStartUp,
}

pub struct Vcpu {
    pub(super) index: usize,
    pub(super) control: Control,
    pub(super) registers: Registers,
    pub(super) apic: Apic,
    pub(super) mtrr: Mtrr,
    pub(super) shared: Arc<Machine>,
    state: State,
    nmi: bool,
    /// An NMI is being handled: the next one waits for IRET.
    nmi_blocked: bool,
    /// Where the IRET stands that was let run: once the guest is elsewhere it has completed.
    iret: Option<u64>,
    /// The last entry was put off for a device request; never twice in a row, so that others cannot keep it out.
    put_off: bool,
}

impl Vcpu {
    pub(super) fn new(index: usize, control: Control, registers: Registers, shared: Arc<Machine>) -> Vcpu {
        let state = if index == 0 { State::Running } else { State::WaitsForStartUp };
        let apic = Apic::new(index as u8);
        shared.bus.publish(index, &apic);
        Vcpu {
            index,
            control,
            registers,
            apic,
            mtrr: Mtrr::default(),
            shared,
            state,
            nmi: false,
            nmi_blocked: false,
            iret: None,
            put_off: false,
        }
    }

    /// Runs the processor until the machine stops; the boot processor has the `outside` and serves the devices.
    pub(super) fn run(&mut self, mut outside: Option<&mut Outside>) {
        let mut interrupted = false;
        while !self.shared.stopped() {
            if let Some(outside) = outside.as_deref_mut() {
                if outside.console.stop() {
                    self.shared.stop("stopped by the user".into());
                    break;
                }
                // what waits for the screen goes there after a host interrupt and before a sleep
                self.shared.serve(outside, interrupted || self.state != State::Running);
            }
            interrupted = false;
            self.kick();
            if let Err(reason) = self.receive() {
                self.shared.stop(reason);
                break;
            }
            if !self.awake() {
                self.sleep();
                continue;
            }
            self.interrupt();
            let Some(reason) = self.enter() else { continue };
            self.control.redeliver();
            if self.iret.is_some_and(|at| at != self.control.rip_full()) {
                (self.iret, self.nmi_blocked) = (None, false);
            }
            // CR8 writes of the guest change the task priority without an exit
            let class = self.control.task_class();
            if class != self.apic.tpr >> 4 {
                self.apic.tpr = class << 4;
            }
            interrupted = matches!(reason, Reason::HostInterrupt);
            if let Err(reason) = self.exit(reason) {
                self.shared.stop(reason);
            }
        }
        self.kick();
    }

    /// Takes the messages that wait and lets the timer run.
    fn receive(&mut self) -> Result<(), String> {
        let shared = &self.shared;
        if shared.bus.pending(self.index) {
            // before the message is gone, so that nobody takes the machine for halted meanwhile
            shared.quiet.fetch_and(!(1 << self.index), SeqCst);
        }
        let Events { nmi, init, startup } = shared.bus.take(self.index, &mut self.apic);
        // a processor that waits for its start-up message takes none
        self.nmi |= nmi && self.state != State::WaitsForStartUp;
        if init {
            self.reset()?;
        }
        if let Some(vector) = startup
            && self.state == State::WaitsForStartUp
        {
            self.control.start_up(vector);
            self.registers.rdx = 0x600; // the signature out of reset: family 6
            self.state = State::Running;
        }
        self.apic.tick(self.shared.apic_now());
        Ok(())
    }

    /// INIT: the processor waits for a start-up message again.
    fn reset(&mut self) -> Result<(), String> {
        if self.index == 0 {
            return Err("the guest reset the processor".into());
        }
        // in the same memory: a guest can do this as often as it likes
        self.control.reset();
        self.registers = Registers::default();
        self.apic = Apic::new(self.index as u8);
        self.shared.bus.publish(self.index, &self.apic);
        (self.state, self.nmi, self.nmi_blocked, self.iret) = (State::WaitsForStartUp, false, false, None);
        Ok(())
    }

    /// The vector of the 8259A, if they have one for this processor.
    fn old_controllers(&self) -> bool {
        self.index == 0 && self.apic.external() && self.shared.legacy.lock().irqs.pic.pending()
    }

    fn has_interrupt(&self) -> bool {
        self.apic.pending().is_some() || self.old_controllers()
    }

    /// Is there something for the processor to run? A halted one is let go by an interrupt it takes, or an NMI.
    fn awake(&mut self) -> bool {
        let bit = 1 << self.index;
        match self.state {
            State::Running => {}
            State::Halted => {
                let open = self.control.interrupt_flag();
                let nmi = self.nmi && !self.nmi_blocked && !self.control.in_nmi();
                if !(nmi || open && self.has_interrupt()) {
                    self.note_quiet(!open);
                    return false;
                }
                self.control.advance(1);
                self.state = State::Running;
            }
            State::WaitsForStartUp => {
                self.note_quiet(true);
                return false;
            }
        }
        self.shared.quiet.fetch_and(!bit, SeqCst);
        true
    }

    /// `quiet`: nothing but another processor can let this one go. If that is true of all, the machine is halted.
    fn note_quiet(&self, quiet: bool) {
        let shared = &self.shared;
        let bit = 1 << self.index;
        if !quiet {
            shared.quiet.fetch_and(!bit, SeqCst);
        } else if shared.quiet.fetch_or(bit, SeqCst) | bit == shared.bus.all()
            && !shared.bus.any_event()
            // one that took its message between the two looks has withdrawn its bit before that
            && shared.quiet.load(SeqCst) == shared.bus.all()
        {
            shared.stop("the guest halted for good".into());
        }
    }

    /// Waits for a message, a key (the boot processor looks now and then) or the timer.
    fn sleep(&mut self) {
        let shared = &self.shared;
        let now = shared.apic_now();
        let local = self.apic.until_next(now).map_or(u64::MAX, |t| t.saturating_mul(1_000_000) / apic::HZ);
        let longest = if self.index == 0 { shared.until_timer().min(BOOT_NAP) } else { NAP };
        let mailbox = shared.bus.mailbox(self.index);
        mailbox.halted.store(true, SeqCst);
        // announced before the last look, so that a message in between wakes the thread
        if task::prepare_wait_us(shared.key(self.index), local.min(longest).max(50)) {
            let attention = self.index == 0 && shared.attention.load(SeqCst);
            if shared.bus.pending(self.index) || attention || shared.stopped() {
                task::cancel_wait();
            } else {
                task::yield_now();
            }
        }
        mailbox.halted.store(false, SeqCst);
    }

    /// Runs the guest until it leaves: why it did, or `None` if a message arrived first.
    fn enter(&mut self) -> Option<Reason> {
        let shared = &self.shared;
        let mailbox = shared.bus.mailbox(self.index);
        // with interrupts off from here on, one sent after the look at the mailbox ends the guest at once
        cpu::cli();
        mailbox.host.store(cpu::apic_id(), SeqCst);
        let attention = self.index == 0 && shared.attention.load(SeqCst);
        self.put_off = attention && !self.put_off;
        let clear = !shared.bus.pending(self.index) && !self.put_off && !shared.stopped();
        let reason = clear.then(|| self.control.run_raw(&mut self.registers));
        mailbox.host.store(NOWHERE, SeqCst);
        cpu::sti();
        reason
    }

    /// Tells the processors that got something.
    pub(super) fn kick(&self) {
        self.shared.kick(self.index);
    }

    /// A device may have work, which the boot processor does.
    pub(super) fn call_boot_processor(&self) {
        if self.index != 0 {
            if !self.shared.attention.swap(true, SeqCst) {
                self.shared.tell(0);
            }
        }
    }

    /// Delivers the next NMI or interrupt, or asks to be told when the guest can take it.
    fn interrupt(&mut self) {
        if self.nmi && !self.nmi_blocked {
            if self.control.takes_nmi() {
                self.nmi = false;
                self.control.inject_nmi();
                // where the processor does not block NMIs until the IRET itself, the IRET is watched
                if !self.control.blocks_nmi() {
                    self.nmi_blocked = true;
                    self.control.watch_iret(true);
                }
            } else {
                self.control.want_nmi_window();
            }
        }
        if !self.has_interrupt() {
            if self.apic.held_class().is_some() {
                self.control.watch_task_priority();
            }
            return;
        }
        if self.control.ready() {
            let vector =
                if self.old_controllers() { self.shared.legacy.lock().irqs.pic.take() } else { self.apic.accept() };
            if let Some(vector) = vector {
                self.control.inject(vector);
            }
        }
        if self.has_interrupt() {
            self.control.want_window();
        }
    }

    fn exit(&mut self, reason: Reason) -> Result<(), String> {
        match reason {
            // a host interrupt; the NMI waits for its turn in `interrupt`; the backend did it all
            Reason::HostInterrupt | Reason::NmiWindow | Reason::Handled => {}
            Reason::Cr8Write => self.task_priority_write()?,
            Reason::Window => self.control.close_window(),
            Reason::Cpuid => self.cpuid(),
            Reason::Iret => {
                // the NMI handler is about to return: this exit comes before the IRET, which now runs
                self.iret = Some(self.control.rip_full());
                self.control.watch_iret(false);
            }
            Reason::Msr { write } => self.msr(write),
            Reason::Halt => self.state = State::Halted,
            // INVD and WBINVD would act on the host's caches
            Reason::CacheDrop | Reason::CacheFlush => self.control.advance(2),
            Reason::Io(io) => self.port(io)?,
            // instructions the guest's processor does not have, and calls of a host it has none to
            Reason::Undefined | Reason::Hypercall => self.control.inject_exception(6, None),
            Reason::Shutdown => return Err("the guest reset the processor".into()),
            Reason::Xsetbv => self.xsetbv(),
            Reason::MemoryFault { address, error, fetch, walk } => self.memory_fault(address, error, fetch || walk)?,
            Reason::TaskSwitch(switch) => {
                let space = self.shared.ram.space();
                hv::task::switch(&mut self.control, &mut self.registers, &space, &switch)?;
            }
            // `run_raw` does not come back from it
            Reason::MachineCheck => {}
            Reason::Other(code) => return Err(format!("unsupported exit {code:#x} at {:#x}", self.control.rip_full())),
        }
        Ok(())
    }
}
