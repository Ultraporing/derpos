//! A hardware task switch, which VT-x leaves to the host (AMD-V carries it out itself): the Intel SDM volume 3, "Task
//! Management", step by step. The descriptors, the TSSes and the page tables are the guest's and hostile: every access
//! goes through `Space`, which checks it, and whatever is wrong with them is a fault in the guest.

use super::{Control, Registers, TaskSource, TaskSwitch};
use crate::vm::guest::space::{Paging, Space};
use core::arch::x86_64::__cpuid;

const NT: u64 = 1 << 14;
const RF: u64 = 1 << 16;
const VM: u64 = 1 << 17;

const LDTR: usize = 7;
const GDTR: usize = 6;
const TR: usize = 9;
const CS: usize = 1;
const SS: usize = 2;

const DB: u8 = 1;
const DF: u8 = 8;
const TS: u8 = 10;
const NP: u8 = 11;
const STACK: u8 = 12;
const GP: u8 = 13;
const PF: u8 = 14;

/// Why a switch cannot be carried out to the end.
enum Fault {
    /// An exception of the guest; before the new task is loaded it is the old one's, after that the new one's.
    Exception { vector: u8, error: u32, address: Option<u64> },
    /// The TSS or a table lies where the guest has no memory.
    Lost,
}

fn fault(vector: u8, selector: u16) -> Fault {
    Fault::Exception { vector, error: u32::from(selector & !3), address: None }
}

/// Linear memory of the guest under its present paging.
struct Linear<'a, 'm> {
    space: &'a Space<'m>,
    paging: Paging,
}

impl Linear<'_, '_> {
    /// Where the bytes at `at` up to the end of their page lie. `mark`: they are accessed, which the page tables note.
    fn page(&self, at: u64, length: usize, write: bool, user: bool, mark: bool) -> Result<(u64, usize), Fault> {
        let at = at & 0xFFFF_FFFF;
        let physical = if mark {
            self.paging.access(self.space, at, write, user)
        } else {
            self.paging.translate(self.space, at, write, user)
        };
        let physical = physical.map_err(|error| Fault::Exception { vector: PF, error, address: Some(at) })?;
        Ok((physical, length.min(0x1000 - (at & 0xFFF) as usize)))
    }

    fn probe(&self, at: u64, length: usize, write: bool) -> Result<(), Fault> {
        let mut done = 0;
        while done < length {
            done += self.page(at + done as u64, length - done, write, false, false)?.1;
        }
        Ok(())
    }

    fn read(&self, at: u64, out: &mut [u8]) -> Result<(), Fault> {
        let mut done = 0;
        while done < out.len() {
            let (physical, n) = self.page(at + done as u64, out.len() - done, false, false, true)?;
            if !self.space.read(physical, &mut out[done..done + n]) {
                return Err(Fault::Lost);
            }
            done += n;
        }
        Ok(())
    }

    fn write_as(&self, at: u64, bytes: &[u8], user: bool) -> Result<(), Fault> {
        let mut done = 0;
        while done < bytes.len() {
            let (physical, n) = self.page(at + done as u64, bytes.len() - done, true, user, true)?;
            if !self.space.write(physical, &bytes[done..done + n]) {
                return Err(Fault::Lost);
            }
            done += n;
        }
        Ok(())
    }

    fn write(&self, at: u64, bytes: &[u8]) -> Result<(), Fault> {
        self.write_as(at, bytes, false)
    }
}

/// A segment descriptor and where it lies.
#[derive(Clone, Copy)]
struct Descriptor {
    at: u64,
    value: u64,
}

impl Descriptor {
    fn access(self) -> u8 {
        (self.value >> 40) as u8
    }

    fn code_or_data(self) -> bool {
        self.access() & 0x10 != 0
    }

    fn kind(self) -> u8 {
        self.access() & 0xF
    }

    fn dpl(self) -> u8 {
        self.access() >> 5 & 3
    }

    fn present(self) -> bool {
        self.access() & 0x80 != 0
    }

    fn attributes(self) -> u16 {
        u16::from(self.access()) | ((self.value >> 52 & 0xF) as u16) << 8
    }

    fn limit(self) -> u32 {
        let raw = (self.value & 0xFFFF) as u32 | ((self.value >> 48 & 0xF) as u32) << 16;
        if self.value >> 55 & 1 != 0 { raw << 12 | 0xFFF } else { raw }
    }

    fn base(self) -> u64 {
        self.value >> 16 & 0xFF_FFFF | (self.value >> 56) << 24
    }
}

/// The entry `selector` names in the GDT or LDT; else the exception `vector`.
fn descriptor(control: &Control, memory: &Linear, selector: u16, vector: u8) -> Result<Descriptor, Fault> {
    let local = selector & 4 != 0;
    let (_, attributes, limit, base) = control.descriptor(if local { LDTR } else { GDTR });
    let offset = u32::from(selector & !7);
    if local && attributes & 0x80 == 0 || offset + 7 > limit || !local && offset == 0 {
        return Err(fault(vector, selector));
    }
    let at = base.wrapping_add(offset.into()) & 0xFFFF_FFFF;
    let mut bytes = [0; 8];
    memory.read(at, &mut bytes)?;
    Ok(Descriptor { at, value: u64::from_le_bytes(bytes) })
}

/// What a TSS holds, of either size.
struct Task {
    eip: u32,
    flags: u32,
    /// EAX ECX EDX EBX ESP EBP ESI EDI.
    general: [u32; 8],
    /// ES CS SS DS FS GS.
    selectors: [u16; 6],
    ldt: u16,
    cr3: u32,
    trap: bool,
}

const LENGTH_32: usize = 0x68;
const LENGTH_16: usize = 0x2C;

fn word(bytes: &[u8], at: usize) -> u16 {
    u16::from_le_bytes([bytes[at], bytes[at + 1]])
}

fn long(bytes: &[u8], at: usize) -> u32 {
    u32::from(word(bytes, at)) | u32::from(word(bytes, at + 2)) << 16
}

impl Task {
    fn read(memory: &Linear, base: u64, wide: bool) -> Result<Task, Fault> {
        let mut b = [0; LENGTH_32];
        memory.read(base, &mut b[..if wide { LENGTH_32 } else { LENGTH_16 }])?;
        Ok(if wide {
            Task {
                cr3: long(&b, 0x1C),
                eip: long(&b, 0x20),
                flags: long(&b, 0x24),
                general: core::array::from_fn(|i| long(&b, 0x28 + i * 4)),
                selectors: core::array::from_fn(|i| word(&b, 0x48 + i * 4)),
                ldt: word(&b, 0x60),
                trap: b[0x64] & 1 != 0,
            }
        } else {
            Task {
                cr3: 0,
                eip: word(&b, 0x0E).into(),
                flags: word(&b, 0x10).into(),
                general: core::array::from_fn(|i| word(&b, 0x12 + i * 2).into()),
                selectors: core::array::from_fn(|i| if i < 4 { word(&b, 0x22 + i * 2) } else { 0 }),
                ldt: word(&b, 0x2A),
                trap: false,
            }
        })
    }

    /// Writes the dynamic part: EIP, EFLAGS, the general and segment registers.
    fn save(&self, memory: &Linear, base: u64, wide: bool) -> Result<(), Fault> {
        let mut values = [0; 10];
        values[0] = self.eip;
        values[1] = self.flags;
        values[2..].copy_from_slice(&self.general);
        let (start, size) = if wide { (0x20, 4) } else { (0x0E, 2) };
        for (i, value) in values.iter().enumerate() {
            memory.write(base + start + (i * size) as u64, &value.to_le_bytes()[..size])?;
        }
        let (start, count) = if wide { (0x48, 6) } else { (0x22, 4) };
        for (i, selector) in self.selectors.iter().take(count).enumerate() {
            memory.write(base + start + (i * size) as u64, &selector.to_le_bytes())?;
        }
        Ok(())
    }
}

/// Carries the switch out. An `Err` ends the guest: a triple fault, or a TSS where it has no memory.
pub fn switch(
    control: &mut Control,
    registers: &mut Registers,
    space: &Space,
    switch: &TaskSwitch,
) -> Result<(), &'static str> {
    let Err(failed) = carry_out(control, registers, space, switch) else { return Ok(()) };
    let Fault::Exception { mut vector, mut error, address } = failed else {
        return Err("the guest's task state segment lies outside its memory");
    };
    // the event that came through the task gate
    let (kind, first) = switch.event.map_or((None, 0), |(info, _)| (Some(info >> 8 & 7), info as u8));
    if vector != PF && vector != DB && matches!(kind, Some(0 | 2 | 3 | 5)) {
        error |= 1; // EXT
    }
    if kind == Some(3) {
        let contributory = |v: u8| matches!(v, 0 | 10..=13);
        if first == DF {
            return Err("the guest reset the processor");
        }
        if contributory(first) && contributory(vector) || first == PF && (contributory(vector) || vector == PF) {
            (vector, error) = (DF, 0);
        }
    }
    if let (PF, Some(at)) = (vector, address) {
        control.set_cr2(at);
    }
    control.inject_exception(vector, Some(error));
    Ok(())
}

fn carry_out(control: &mut Control, registers: &mut Registers, space: &Space, sw: &TaskSwitch) -> Result<(), Fault> {
    let paging = Paging { cr0: control.cr0(), cr3: control.cr3(), cr4: control.cr4(), efer: control.efer() };
    let mut memory = Linear { space, paging };
    let (selector, source) = (sw.selector, sw.source);
    let nesting = matches!(source, TaskSource::Call | TaskSource::Gate);
    let back = source == TaskSource::Iret;

    // the new task: a TSS in the GDT, available, or busy for a return
    let wrong = if back { TS } else { GP };
    if selector & 4 != 0 {
        return Err(fault(wrong, selector));
    }
    let new = descriptor(control, &memory, selector, wrong)?;
    let busy = new.kind() & 2 != 0;
    if new.code_or_data() || !matches!(new.kind(), 1 | 3 | 9 | 11) || busy != back {
        return Err(fault(wrong, selector));
    }
    if !new.present() {
        return Err(fault(NP, selector));
    }
    let wide = new.kind() & 8 != 0;
    if new.limit() < (if wide { LENGTH_32 } else { LENGTH_16 }) as u32 - 1 {
        return Err(fault(TS, selector));
    }

    let (old_selector, old_attributes, old_limit, old_base) = control.descriptor(TR);
    let old_wide = old_attributes & 8 != 0;
    let old_length = if old_wide { 0x60 } else { 0x2A };
    if old_limit < old_length - 1 {
        return Err(fault(TS, old_selector));
    }
    let (first, count) = if old_wide { (0x20, 0x40) } else { (0x0E, 0x1C) };
    memory.probe(old_base + first, count, true)?; // EIP to GS, or IP to DS
    let length = if wide { LENGTH_32 } else { LENGTH_16 };
    memory.probe(new.base(), length, false)?;
    if nesting {
        memory.probe(new.base(), 2, true)?; // the back link
    }
    let task = Task::read(&memory, new.base(), wide)?;

    // the old task goes to its TSS
    let event = sw.event.map(|(info, _)| info >> 8 & 7);
    // behind the instruction that asked for the switch; a fault or an interrupt returns to where it came
    let skipped = if source != TaskSource::Gate || matches!(event, Some(4..=6)) { sw.length } else { 0 };
    let mut flags = control.flags();
    if back {
        flags &= !NT;
    }
    if event == Some(3) && !matches!(sw.event, Some((info, _)) if info as u8 == DB) {
        flags |= RF;
    }
    let r = &*registers;
    let general =
        [control.rax(), r.rcx, r.rdx, r.rbx, control.rsp_full(), r.rbp, r.rsi, r.rdi].map(|value| value as u32);
    let old = Task {
        eip: control.rip_full().wrapping_add(skipped) as u32,
        flags: flags as u32,
        general,
        selectors: core::array::from_fn(|i| control.descriptor(i).0),
        ldt: 0,
        cr3: 0,
        trap: false,
    };
    let old_entry = descriptor(control, &memory, old_selector & !4, TS)?;
    memory.probe(old_entry.at + 5, 1, true)?;
    memory.probe(new.at + 5, 1, true)?;
    if !nesting {
        memory.write(old_entry.at + 5, &[old_entry.access() & !2])?;
    }
    old.save(&memory, old_base, old_wide)?;
    if nesting {
        memory.write(new.base(), &old_selector.to_le_bytes())?;
    }
    if !back {
        memory.write(new.at + 5, &[new.access() | 2])?;
    }

    // from here on the new task is the one that runs
    control.set_descriptor(TR, selector, new.attributes() | 2, new.limit(), new.base());
    let cr0 = control.cr0();
    control.set_cr0(cr0 | 1 << 3); // TS
    let mut pdpte = None;
    let mut bad_pointers = false;
    if wide && memory.paging.cr0 >> 31 != 0 {
        control.set_cr3(task.cr3.into());
        memory.paging.cr3 = task.cr3.into();
        if memory.paging.cr4 >> 5 & 1 != 0 {
            let mut bytes = [0; 32];
            if !space.read(u64::from(task.cr3 & !0x1F), &mut bytes) {
                return Err(Fault::Lost);
            }
            let entries: [u64; 4] =
                core::array::from_fn(|i| u64::from(long(&bytes, i * 8)) | u64::from(long(&bytes, i * 8 + 4)) << 32);
            // bits 1, 2, 5 to 8, and what lies beyond the physical addresses of the processor
            let reserved = 0x1E6 | u64::MAX << (__cpuid(0x8000_0008).eax & 0xFF).min(63);
            bad_pointers = entries.iter().any(|e| e & 1 != 0 && e & reserved != 0);
            pdpte = (!bad_pointers).then_some(entries);
        }
    }
    let mut new_flags = u64::from(task.flags) & 0x3F_7FD5 | 2;
    if !wide {
        new_flags &= 0xFFFF;
    }
    if nesting {
        new_flags |= NT;
    }
    let [eax, ecx, edx, ebx, esp, ebp, esi, edi] = task.general.map(u64::from);
    control.set_rax(eax);
    control.set_rsp_full(esp);
    (registers.rcx, registers.rdx, registers.rbx) = (ecx, edx, ebx);
    (registers.rbp, registers.rsi, registers.rdi) = (ebp, esi, edi);
    control.set_instruction(task.eip.into());
    control.load_task_state(new_flags, pdpte, task.trap);
    let v86 = new_flags & VM != 0;
    enter_segments(control, &task, v86);
    if bad_pointers {
        return Err(Fault::Exception { vector: GP, error: 0, address: None });
    }
    load_segments(control, &memory, &task, v86)?;

    if let Some((info, error)) = sw.event
        && info & 1 << 11 != 0
    {
        push(control, &memory, error, if wide { 4 } else { 2 })?;
    }
    if u64::from(task.eip) > u64::from(control.descriptor(CS).2) {
        return Err(Fault::Exception { vector: GP, error: 0, address: None });
    }
    if task.trap {
        control.inject_exception(DB, None);
    }
    Ok(())
}

/// The selectors and the privilege level are the new task's before any descriptor is read, so that a fault on the way
/// leaves a state the processor can be entered with: CS a segment of that level that holds nothing (limit 0), SS and
/// the data segments unusable. A virtual 8086 task has all it needs from the selectors.
fn enter_segments(control: &mut Control, task: &Task, v86: bool) {
    let cpl = if v86 { 3 } else { (task.selectors[CS] & 3) as u8 };
    let level = u16::from(cpl) << 5;
    for (index, &selector) in task.selectors.iter().enumerate() {
        let (attributes, limit, base) = match index {
            _ if v86 => (0xF3, 0xFFFF, u64::from(selector) << 4),
            CS => (0x9B | level, 0, 0),
            SS => (level, 0, 0),
            _ => (0, 0, 0),
        };
        control.set_descriptor(index, selector, attributes, limit, base);
    }
    control.set_cpl(cpl);
    control.set_descriptor(LDTR, task.ldt, 0, 0, 0);
}

/// LDTR, CS, SS and the data segments of the new task, with the checks of each.
fn load_segments(control: &mut Control, memory: &Linear, task: &Task, v86: bool) -> Result<(), Fault> {
    let ldt = task.ldt;
    if ldt & !3 != 0 {
        if ldt & 4 != 0 {
            return Err(fault(TS, ldt));
        }
        let d = descriptor(control, memory, ldt, TS)?;
        if d.code_or_data() || d.kind() != 2 || !d.present() {
            return Err(fault(TS, ldt));
        }
        control.set_descriptor(LDTR, ldt, d.attributes(), d.limit(), d.base());
    }
    if v86 {
        return Ok(());
    }
    let cpl = (task.selectors[CS] & 3) as u8;
    for index in [CS, SS, 3, 0, 4, 5] {
        let selector = task.selectors[index];
        let rpl = (selector & 3) as u8;
        if selector & !3 == 0 {
            if index == CS || index == SS {
                return Err(fault(TS, selector));
            }
            control.set_descriptor(index, selector, 0, 0, 0);
            continue;
        }
        let d = descriptor(control, memory, selector, TS)?;
        let code = d.kind() & 8 != 0;
        let conforming = code && d.kind() & 4 != 0;
        let allowed = d.code_or_data()
            && match index {
                CS => code && if conforming { d.dpl() <= cpl } else { d.dpl() == cpl },
                SS => !code && d.kind() & 2 != 0 && rpl == cpl && d.dpl() == cpl,
                _ => (!code || d.kind() & 2 != 0) && (conforming || d.dpl() >= cpl.max(rpl)),
            };
        if !allowed {
            return Err(fault(TS, selector));
        }
        if !d.present() {
            return Err(fault(if index == SS { STACK } else { NP }, selector));
        }
        memory.write(d.at + 5, &[d.access() | 1])?; // accessed
        control.set_descriptor(index, selector, d.attributes(), d.limit(), d.base());
    }
    control.set_cpl(cpl);
    Ok(())
}

/// The error code of the exception that came through the task gate, on the new task's stack.
fn push(control: &mut Control, memory: &Linear, error: u32, size: u32) -> Result<(), Fault> {
    let (_, attributes, limit, base) = control.descriptor(SS);
    let mask = if attributes & 1 << 10 != 0 { u32::MAX } else { 0xFFFF };
    let esp = control.rsp_full() as u32;
    let top = esp.wrapping_sub(size) & mask;
    let last = top.checked_add(size - 1);
    let down = attributes & 0xC == 4;
    let inside = last.is_some_and(|last| if down { top > limit && last <= mask } else { last <= limit });
    if !inside {
        return Err(Fault::Exception { vector: STACK, error: 0, address: None });
    }
    let at = base.wrapping_add(top.into());
    memory.write_as(at, &error.to_le_bytes()[..size as usize], control.cpl() == 3)?;
    control.set_rsp_full(u64::from(esp & !mask | top));
    Ok(())
}
