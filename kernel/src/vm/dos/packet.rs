//! The packet driver of `dos -n` (FTP Software's PC/TCP Packet Driver Specification 1.09), which DOS programs with
//! a TCP/IP stack of their own (mTCP, WATTCP and the like) use for the network. It is found as on a PC: the handler
//! of INT 60h has "PKT DRVR" at its fourth byte. Received frames come as the interrupt of a network card would
//! (IRQ 3): a small real mode handler in the BIOS segment asks the host for a frame and calls the program's receiver
//! twice (AX=0 for a buffer, AX=1 once the frame is in it).
//!
//! What the program sends and gets is the host's business (`Host::net_send`, `Host::net_receive`): it sits on a
//! network of its own. The program is hostile: every pointer is checked against its RAM, frames, handles and the
//! queue are bounded, and the handler's code lies in the program's own memory, so all it can spoil is itself.

use super::{BIOS, Dos, Host};
use crate::vm::Reg;
use alloc::collections::VecDeque;
use alloc::vec::Vec;

/// The software interrupt of the driver.
const VECTOR: usize = 0x60;
/// The interrupt line of the card.
pub(super) const IRQ: u8 = 3;
/// Offsets in the BIOS segment: the driver's handler, the card's interrupt handler, its variables and its stack.
pub(super) const ENTRY: u16 = 0x0C00;
const CALL: u16 = ENTRY + 12;
const ISR: u16 = 0x0C20;
const RECEIVER: u16 = 0x0C80;
const SAVED_SP: u16 = 0x0C84;
const SAVED_SS: u16 = 0x0C86;
const NAME: u16 = 0x0C90;
const STATISTICS: u16 = 0x0CA0;
const STACK_TOP: u16 = 0xF000;

/// The receive mode of a card nobody has set.
const MODE: u16 = 3;
const FRAME_MIN: usize = 14;
const FRAME_MAX: usize = 1514;
const HANDLES: usize = 8;
/// Frames that wait for the program; more are dropped, as by a full card.
const WAITING: usize = 32;
/// Frames one interrupt hands over.
const PER_INTERRUPT: u8 = 16;

const BAD_HANDLE: u8 = 1;
const NO_CLASS: u8 = 2;
const NO_NUMBER: u8 = 4;
const BAD_TYPE: u8 = 5;
const NO_MULTICAST: u8 = 6;
const CANT_TERMINATE: u8 = 7;
const BAD_MODE: u8 = 8;
const NO_SPACE: u8 = 9;
const TYPE_IN_USE: u8 = 10;
const BAD_COMMAND: u8 = 11;
const CANT_SEND: u8 = 12;
const CANT_SET: u8 = 13;

/// A packet type a program asked for.
struct Handle {
    /// The first bytes of the type field it wants; none for all frames.
    kind: Vec<u8>,
    /// Its receiver: offset and segment.
    receiver: (u16, u16),
    /// How many programs had started this one (EXEC) when it asked: its handles end with it.
    owner: usize,
}

impl Handle {
    fn wants(&self, frame: &[u8]) -> bool {
        frame.get(12..12 + self.kind.len()) == Some(&self.kind[..])
    }
}

#[derive(Default)]
pub struct Packet {
    present: bool,
    handles: [Option<Handle>; HANDLES],
    /// 1: nothing is received; any other mode receives (the network holds nothing of others).
    mode: u16,
    queue: VecDeque<Vec<u8>>,
    /// The frame between the two calls of the receiver, with its handle.
    current: Option<(u16, Vec<u8>)>,
    /// Where the card's handler calls the host: for the next frame, with the buffer for it, and when it is done.
    calls: (u16, u16, u16),
    /// The card's handler runs: no second interrupt until it has left its stack, whatever the program tells the
    /// interrupt controller.
    running: bool,
    /// Frames the running interrupt may still hand over.
    budget: u8,
    pub in_service: bool,
    /// The host waits for the guest to take interrupts again.
    window: bool,
    /// Packets in and out, bytes in and out, errors in and out, lost.
    statistics: [u32; 7],
}

impl Packet {
    fn listening(&self) -> bool {
        self.mode != 1 && self.handles.iter().any(Option::is_some)
    }

    /// Without a handle the card is as it started.
    fn reset_unused(&mut self) {
        if self.handles.iter().all(Option::is_none) {
            self.mode = MODE;
        }
    }

    fn count(&mut self, which: usize, by: usize) {
        self.statistics[which] = self.statistics[which].wrapping_add(by as u32);
    }
}

/// The card's interrupt handler: saves the registers, takes a stack of its own, hands over the frames and ends the
/// interrupt. Answers with the places of its three calls of the host.
fn handler(call: [u8; 3]) -> (Vec<u8>, (u16, u16, u16)) {
    let word = |v: u16| v.to_le_bytes();
    let host = |code: &mut Vec<u8>| {
        code.extend_from_slice(&call);
        code.push(0x90);
    };
    let receiver = |code: &mut Vec<u8>| {
        code.extend_from_slice(&[0x2E, 0xFF, 0x1E]); // call far cs:[RECEIVER]
        code.extend_from_slice(&word(RECEIVER));
    };
    let mut code = alloc::vec![0x60, 0x1E, 0x06, 0xFC]; // pusha; push ds; push es; cld
    code.extend_from_slice(&[0x2E, 0x8C, 0x16]); // mov cs:[SAVED_SS], ss
    code.extend_from_slice(&word(SAVED_SS));
    code.extend_from_slice(&[0x2E, 0x89, 0x26]); // mov cs:[SAVED_SP], sp
    code.extend_from_slice(&word(SAVED_SP));
    code.extend_from_slice(&[0x8C, 0xC8, 0x8E, 0xD0, 0xBC]); // mov ax, cs; mov ss, ax; mov sp, STACK_TOP
    code.extend_from_slice(&word(STACK_TOP));
    let next = code.len();
    host(&mut code);
    code.extend_from_slice(&[0x72, 0]); // jc done
    let done_from = code.len();
    receiver(&mut code);
    let buffer = code.len();
    host(&mut code);
    code.extend_from_slice(&[0x72, 0]); // jc next
    let again_from = code.len();
    receiver(&mut code);
    code.extend_from_slice(&[0xEB, 0]); // jmp next
    let end_from = code.len();
    // short jumps: the distance from the instruction behind them
    let jump = |from: usize, to: usize| (to as isize - from as isize) as u8;
    code[done_from - 1] = jump(done_from, end_from);
    code[again_from - 1] = jump(again_from, next);
    code[end_from - 1] = jump(end_from, next);
    code.push(0xFA); // cli: the receiver may have left interrupts on
    let done = code.len();
    host(&mut code);
    code.extend_from_slice(&[0x2E, 0x8E, 0x16]); // mov ss, cs:[SAVED_SS]
    code.extend_from_slice(&word(SAVED_SS));
    code.extend_from_slice(&[0x2E, 0x8B, 0x26]); // mov sp, cs:[SAVED_SP]
    code.extend_from_slice(&word(SAVED_SP));
    // pop es; pop ds; popa; push ax; mov al, 60h + IRQ; out 20h, al; pop ax; iret
    code.extend_from_slice(&[0x07, 0x1F, 0x61, 0x50, 0xB0, 0x60 + IRQ, 0xE6, 0x20, 0x58, 0xCF]);
    (code, (ISR + next as u16, ISR + buffer as u16, ISR + done as u16))
}

impl<H: Host> Dos<H> {
    /// Puts the driver into the guest, if the host has a network for it.
    pub(super) fn install_packet(&mut self) {
        if !self.host.network() {
            return;
        }
        self.packet.present = true;
        self.packet.mode = MODE;
        let stub = self.machine.call_stub(0xCF);
        let (code, calls) = handler([stub[0], stub[1], stub[2]]);
        self.packet.calls = calls;
        let ram = self.machine.memory.ram();
        let base = (BIOS as usize) << 4;
        let mut put = |at: u16, bytes: &[u8]| {
            ram[base + usize::from(at)..base + usize::from(at) + bytes.len()].copy_from_slice(bytes);
        };
        // a short jump over the signature, then the call and an IRET
        put(ENTRY, &[0xEB, 0x0A, 0x90]);
        put(ENTRY + 3, b"PKT DRVR\0");
        put(CALL, &stub);
        put(ISR, &code);
        put(NAME, b"DerpOS\0");
        for (vector, offset) in [(VECTOR, ENTRY), (usize::from(8 + IRQ), ISR)] {
            let [a, b] = offset.to_le_bytes();
            let [c, d] = BIOS.to_le_bytes();
            ram[vector * 4..vector * 4 + 4].copy_from_slice(&[a, b, c, d]);
        }
    }

    /// A call of the host from the code of the driver (its handler of INT 60h or of the card's interrupt)?
    pub(super) fn packet_call(&mut self, ip: u16) -> bool {
        if !self.packet.present {
            return false;
        }
        match ip {
            CALL => self.packet_service(),
            ip if ip == self.packet.calls.0 => self.packet_next(),
            ip if ip == self.packet.calls.1 => self.packet_buffer(),
            ip if ip == self.packet.calls.2 => self.packet_done(),
            _ => return false,
        }
        true
    }

    /// The registers of the first call of a receiver for the next frame somebody wants, or carry.
    fn packet_next(&mut self) {
        self.packet.current = None;
        self.packet.running = true;
        while self.packet.budget > 0 {
            let Some(frame) = self.packet.queue.pop_front() else { break };
            let found = self.packet.handles.iter().enumerate().find_map(|(i, h)| {
                let h = h.as_ref()?;
                h.wants(&frame).then_some((i as u16 + 1, h.receiver))
            });
            let Some((handle, (offset, segment))) = found else { continue };
            self.packet.budget -= 1;
            let Some(cell) = self.guest(BIOS, RECEIVER, 4) else { break };
            cell[..2].copy_from_slice(&offset.to_le_bytes());
            cell[2..].copy_from_slice(&segment.to_le_bytes());
            self.put(Reg::Ax, 0);
            self.put(Reg::Bx, handle);
            self.put(Reg::Cx, frame.len() as u16);
            self.put(Reg::Di, 0);
            self.packet.current = Some((handle, frame));
            return self.direct_carry(false);
        }
        self.direct_carry(true);
    }

    /// The receiver gave a buffer at ES:DI (0:0: it does not want the frame): the frame goes there, and the
    /// registers of the second call are set.
    fn packet_buffer(&mut self) {
        let Some((handle, frame)) = self.packet.current.take() else { return self.direct_carry(true) };
        let (es, di) = (self.reg(Reg::Es), self.reg(Reg::Di));
        let room = if (es, di) == (0, 0) { None } else { self.guest(es, di, frame.len()) };
        let Some(room) = room else {
            self.packet.count(6, 1);
            return self.direct_carry(true);
        };
        room.copy_from_slice(&frame);
        self.packet.count(0, 1);
        self.packet.count(2, frame.len());
        self.put(Reg::Ds, es);
        self.put(Reg::Si, di);
        self.put(Reg::Ax, 1);
        self.put(Reg::Bx, handle);
        self.put(Reg::Cx, frame.len() as u16);
        self.direct_carry(false);
    }

    /// The handler is about to give its stack back, with interrupts off until its IRET.
    fn packet_done(&mut self) {
        self.packet.running = false;
    }

    /// The carry flag of the handler itself, which has no IRET frame of the call.
    fn direct_carry(&mut self, on: bool) {
        let flags = self.machine.eflags();
        self.machine.set_eflags(if on { flags | 1 } else { flags & !1 });
    }

    /// INT 60h: the functions of the specification. Errors come back as carry and a code in DH.
    fn packet_service(&mut self) {
        match self.packet_function() {
            Ok(()) => self.carry(false),
            Err(code) => {
                let dx = self.reg(Reg::Dx);
                self.put(Reg::Dx, (u16::from(code) << 8) | dx & 0xFF);
                self.carry(true);
            }
        }
    }

    fn packet_function(&mut self) -> Result<(), u8> {
        match self.ah() {
            // driver_info: version 11, class Ethernet, basic and extended functions
            1 => {
                self.put(Reg::Bx, 11);
                self.put(Reg::Cx, 1 << 8);
                self.put(Reg::Dx, 1);
                self.put(Reg::Ds, BIOS);
                self.put(Reg::Si, NAME);
                self.set_al(2);
            }
            2 => return self.access_type(),
            3 => {
                let at = self.packet_handle()?;
                self.packet.handles[at] = None;
                self.packet.reset_unused();
            }
            4 => return self.send_packet(),
            5 => return Err(CANT_TERMINATE),
            6 => {
                self.packet_handle()?;
                let (es, di, length) = (self.reg(Reg::Es), self.reg(Reg::Di), self.reg(Reg::Cx));
                let address = crate::vm::guest::GUEST_MAC;
                if usize::from(length) < address.len() {
                    return Err(NO_SPACE);
                }
                self.guest(es, di, address.len()).ok_or(NO_SPACE)?.copy_from_slice(&address);
                self.put(Reg::Cx, address.len() as u16);
            }
            7 => {
                self.packet_handle()?;
                self.packet.queue.clear();
                self.packet.mode = MODE;
            }
            20 => {
                self.packet_handle()?;
                let mode = self.reg(Reg::Cx);
                if !(1..=6).contains(&mode) {
                    return Err(BAD_MODE);
                }
                self.packet.mode = mode;
            }
            21 => {
                self.packet_handle()?;
                self.put(Reg::Ax, self.packet.mode);
            }
            22 | 23 => return Err(NO_MULTICAST),
            24 => {
                self.packet_handle()?;
                let mut bytes = [0u8; 28];
                for (part, value) in bytes.chunks_exact_mut(4).zip(self.packet.statistics) {
                    part.copy_from_slice(&value.to_le_bytes());
                }
                self.guest(BIOS, STATISTICS, bytes.len()).ok_or(BAD_COMMAND)?.copy_from_slice(&bytes);
                self.put(Reg::Ds, BIOS);
                self.put(Reg::Si, STATISTICS);
            }
            25 => return Err(CANT_SET),
            _ => return Err(BAD_COMMAND),
        }
        Ok(())
    }

    /// The handle in BX, as an index.
    fn packet_handle(&self) -> Result<usize, u8> {
        let at = usize::from(self.reg(Reg::Bx)).wrapping_sub(1);
        self.packet.handles.get(at).and_then(Option::as_ref).map(|_| at).ok_or(BAD_HANDLE)
    }

    /// AL: interface class, DL: number, DS:SI and CX: the type, ES:DI: the receiver.
    fn access_type(&mut self) -> Result<(), u8> {
        if self.al() != 1 {
            return Err(NO_CLASS);
        }
        if self.reg(Reg::Dx) & 0xFF != 0 {
            return Err(NO_NUMBER);
        }
        let length = usize::from(self.reg(Reg::Cx));
        if length > 8 {
            return Err(BAD_TYPE);
        }
        let (ds, si) = (self.reg(Reg::Ds), self.reg(Reg::Si));
        let kind = match length {
            0 => Vec::new(),
            _ => self.guest(ds, si, length).ok_or(BAD_TYPE)?.to_vec(),
        };
        let overlaps = |h: &Handle| h.kind.iter().zip(&kind).all(|(a, b)| a == b);
        if self.packet.handles.iter().flatten().any(overlaps) {
            return Err(TYPE_IN_USE);
        }
        let at = self.packet.handles.iter().position(Option::is_none).ok_or(NO_SPACE)?;
        let receiver = (self.reg(Reg::Di), self.reg(Reg::Es));
        self.packet.handles[at] = Some(Handle { kind, receiver, owner: self.parents.len() });
        self.put(Reg::Ax, at as u16 + 1);
        Ok(())
    }

    /// DS:SI and CX: a frame to send.
    fn send_packet(&mut self) -> Result<(), u8> {
        let (ds, si, length) = (self.reg(Reg::Ds), self.reg(Reg::Si), usize::from(self.reg(Reg::Cx)));
        if !(FRAME_MIN..=FRAME_MAX).contains(&length) {
            self.packet.count(5, 1);
            return Err(CANT_SEND);
        }
        let frame = self.guest(ds, si, length).ok_or(CANT_SEND)?.to_vec();
        self.host.net_send(&frame);
        self.packet.count(1, 1);
        self.packet.count(3, length);
        Ok(())
    }

    /// Takes what has arrived off the host; without anybody to take it, it is dropped.
    fn packet_poll(&mut self) {
        for _ in 0..WAITING {
            // with a full queue the rest stays where it waits, bounded there
            if self.packet.queue.len() >= WAITING {
                return;
            }
            let Some(frame) = self.host.net_receive() else { return };
            if self.packet.listening() && (FRAME_MIN..=FRAME_MAX).contains(&frame.len()) {
                self.packet.queue.push_back(frame);
            }
        }
    }

    /// Is the card's interrupt due?
    pub(super) fn packet_due(&mut self) -> bool {
        if !self.packet.present {
            return false;
        }
        self.packet_poll();
        !self.packet.in_service
            && !self.packet.running
            && self.timer.mask & (1 << IRQ) == 0
            && !self.packet.queue.is_empty()
    }

    /// Raises the card's interrupt if frames wait and the program can take it.
    pub(super) fn packet_deliver(&mut self) {
        let mut due = self.packet_due();
        if due && self.raise(IRQ) {
            self.packet.in_service = true;
            self.packet.budget = PER_INTERRUPT;
            due = false;
        }
        // programs keep interrupts off around the accesses that leave the guest (reading the timer): the host comes
        // back as soon as the card's interrupt can go in
        let wait = due && !self.machine.ready();
        if wait != self.packet.window {
            if wait {
                self.machine.want_window();
            } else {
                self.machine.close_window();
            }
            self.packet.window = wait;
        }
    }

    /// Will a frame wake a halted program?
    pub(super) fn packet_listening(&self) -> bool {
        self.packet.listening()
    }

    /// A program that another started has ended: its receivers are gone with its memory.
    pub(super) fn packet_program_ended(&mut self) {
        let depth = self.parents.len();
        for slot in &mut self.packet.handles {
            if slot.as_ref().is_some_and(|h| h.owner >= depth) {
                *slot = None;
            }
        }
        self.packet.reset_unused();
        // a program that ended inside its receiver: the handler will not come back
        self.packet.running = false;
        self.packet.in_service = false;
        self.packet.current = None;
    }
}
