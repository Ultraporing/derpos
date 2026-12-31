//! The `ptrace` system call: the tracer's side, for 64 and 32 bit tracers.

use super::regs::{self, Set};
use super::*;
use crate::task::Control;
use alloc::vec::Vec;

const TRACEME: u64 = 0;
const PEEKTEXT: u64 = 1;
const PEEKDATA: u64 = 2;
const PEEKUSER: u64 = 3;
const POKETEXT: u64 = 4;
const POKEDATA: u64 = 5;
const POKEUSER: u64 = 6;
const CONT: u64 = 7;
const KILL: u64 = 8;
const SINGLESTEP: u64 = 9;
const GETREGS: u64 = 12;
const SETREGS: u64 = 13;
const GETFPREGS: u64 = 14;
const SETFPREGS: u64 = 15;
const ATTACH: u64 = 16;
const DETACH: u64 = 17;
const GETFPXREGS: u64 = 18;
const SETFPXREGS: u64 = 19;
const SYSCALL: u64 = 24;
const ARCH_PRCTL: u64 = 30;
const SYSEMU: u64 = 31;
const SYSEMU_SINGLESTEP: u64 = 32;
const SETOPTIONS: u64 = 0x4200;
const GETEVENTMSG: u64 = 0x4201;
const GETSIGINFO: u64 = 0x4202;
const SETSIGINFO: u64 = 0x4203;
const GETREGSET: u64 = 0x4204;
const SETREGSET: u64 = 0x4205;
const SEIZE: u64 = 0x4206;
const INTERRUPT: u64 = 0x4207;
const LISTEN: u64 = 0x4208;
const GETSIGMASK: u64 = 0x420A;
const SETSIGMASK: u64 = 0x420B;
const GET_SYSCALL_INFO: u64 = 0x420E;

const EPERM: i64 = -1;
const EIO: i64 = -5;
/// Debug registers in `struct user`.
const DEBUGREG: u64 = 848;
const DEBUGREG32: u64 = 252;

fn regset(note: u64) -> Option<Set> {
    match note {
        1 => Some(Set::General),
        2 => Some(Set::Float),
        0x202 => Some(Set::Xsave),
        0x46E6_2B7F => Some(Set::Extended),
        _ => None,
    }
}

impl Process {
    /// The process and thread that `pid` names, among those of this run.
    fn trace_target(&self, pid: i64) -> Option<(u32, u32, Arc<Own>)> {
        let table = self.shared.table.lock();
        let leader = table.iter().find(|(id, _)| *id as i64 == pid);
        if let Some((id, own)) = leader {
            return Some((own.first.load(Ordering::Acquire), *id, own.clone()));
        }
        let tid = u32::try_from(pid).ok()?;
        table.iter().find(|(_, own)| own.targets.send(tid, 0)).map(|(id, own)| (tid, *id, own.clone()))
    }

    /// Is `pid` a child, grandchild... of this process?
    fn has_descendant(&self, pid: u32) -> bool {
        let table = self.shared.table.lock();
        let parent_of = |id: u32| table.iter().find(|p| p.0 == id).map(|p| p.1.about.lock().parent_id());
        let mut at = pid;
        for _ in 0..table.len() {
            match parent_of(at) {
                Some(parent) if parent == self.id => return true,
                Some(parent) => at = parent,
                None => break,
            }
        }
        false
    }

    /// May this process start to trace the process `pid` (`own`)? Linux with Yama's `ptrace_scope` 1.
    pub(in crate::process) fn may_trace(&self, pid: u32, own: &Own) -> bool {
        let allowed = own.ptracer.load(Ordering::Acquire);
        pid != self.id
            && !own.windows.load(Ordering::Acquire)
            && !own.undumpable.load(Ordering::Acquire)
            && (self.has_descendant(pid) || allowed == self.id || allowed == ANY_TRACER)
    }

    fn trace_attach(&mut self, pid: i64, seize: bool, options: u64) -> i64 {
        let Some((tid, group, own)) = self.trace_target(pid) else { return ESRCH };
        // a thread that has ended (a zombie) is refused like one the caller may not trace
        if !self.may_trace(group, &own) || !own.targets.send(tid, 0) {
            return EPERM;
        }
        if seize && options & !u64::from(OPTIONS) != 0 {
            return EIO;
        }
        let mut state = State::new(self.id, if seize { options as u32 } else { 0 }, seize);
        state.attaching = !seize;
        let compat = own.compat.load(Ordering::Acquire);
        if !enter(&self.shared, Tracee { tid, pid: group, own: own.clone(), compat, state: Lock::new(state) }) {
            return EPERM;
        }
        if !seize {
            own.targets.send(tid, SIGSTOP);
        }
        0
    }

    /// PTRACE_TRACEME: the parent traces this thread from now on.
    fn trace_me(&mut self) -> i64 {
        let parent = self.parent_id();
        let there = self.shared.table.lock().iter().any(|(id, _)| *id == parent);
        if !there || mine(self).is_some() {
            return EPERM;
        }
        let state = State::new(parent, 0, false);
        let (own, compat) = (self.own.clone(), self.compat_root != 0);
        let tid = task::current_tid();
        if enter(&self.shared, Tracee { tid, pid: self.id, own, compat, state: Lock::new(state) }) { 0 } else { EPERM }
    }

    /// `ptrace(request, pid, addr, data)`; `narrow` is a 32 bit tracer, whose pointers are already translated.
    pub(in crate::process) fn ptrace(&mut self, request: u64, pid: i64, addr: u64, data: u64, narrow: bool) -> i64 {
        match request {
            TRACEME => return self.trace_me(),
            ATTACH => return self.trace_attach(pid, false, 0),
            SEIZE if addr != 0 => return EIO,
            SEIZE => return self.trace_attach(pid, true, data),
            _ => {}
        }
        let list = self.shared.trace.lock().clone();
        let found = list.into_iter().find(|t| t.is(pid) && t.state.lock().tracer == self.id);
        let Some(record) = found else { return ESRCH };
        if request == KILL {
            record.own.targets.send(record.tid, SIGKILL);
            return 0;
        }
        if request == INTERRUPT {
            let mut state = record.state.lock();
            if !state.seized || state.exited.is_some() {
                return EIO;
            }
            if state.listening {
                state.interrupt = true;
            } else if state.stop.is_none() || state.resume.is_some() {
                state.interrupt = true;
                drop(state);
                record.own.targets.send(record.tid, SIGSTOP);
            }
            return 0;
        }
        let stopped = {
            let state = record.state.lock();
            state.stop.filter(|_| state.resume.is_none() && state.exited.is_none())
        };
        let Some(stop) = stopped else { return ESRCH };
        let resume = match request {
            CONT => Some(Mode::Run),
            SYSCALL => Some(Mode::Syscall),
            SINGLESTEP => Some(Mode::Step),
            SYSEMU => Some(Mode::Emulate),
            SYSEMU_SINGLESTEP => Some(Mode::EmulateStep),
            _ => None,
        };
        if let Some(mode) = resume {
            if data > 64 {
                return EIO;
            }
            let mut state = record.state.lock();
            (state.mode, state.resume) = (mode, Some(data));
            drop(state);
            task::wake(key(&*record));
            return 0;
        }
        match request {
            DETACH if data > 64 => EIO,
            DETACH => {
                release(&self.shared, &record, data);
                0
            }
            LISTEN if record.state.lock().seized => {
                record.state.lock().listening = true;
                0
            }
            SETOPTIONS if data & !u64::from(OPTIONS) != 0 => EINVAL,
            SETOPTIONS => {
                record.state.lock().options = data as u32;
                0
            }
            GETEVENTMSG => {
                let message = record.state.lock().message;
                self.put_word(data, message, narrow)
            }
            // none in the stop of a program that a signal stopped, for one attached the old way
            GETSIGINFO if stop.info[..4] == [0; 4] => EINVAL,
            GETSIGINFO => {
                let bytes = match narrow {
                    false => stop.info,
                    true => narrow_info(&stop.info),
                };
                self.put(data, &bytes)
            }
            SETSIGINFO => {
                let Some(bytes) = self.take::<128>(data) else { return EFAULT };
                let mut state = record.state.lock();
                if let Some(stop) = &mut state.stop {
                    stop.info = if narrow { wide_info(&bytes) } else { bytes };
                    state.new_info = true;
                }
                0
            }
            GETSIGMASK if addr != 8 => EINVAL,
            GETSIGMASK => self.put(data, &stop.blocked.to_le_bytes()),
            SETSIGMASK if addr != 8 => EINVAL,
            SETSIGMASK => {
                let Some(mask) = self.take::<8>(data) else { return EFAULT };
                if let Some(stop) = &mut record.state.lock().stop {
                    stop.blocked = u64::from_le_bytes(mask) & !UNCATCHABLE;
                }
                0
            }
            GET_SYSCALL_INFO => self.syscall_info(&record, &stop, addr, data),
            PEEKTEXT | PEEKDATA => self.trace_peek(&record, addr, data, narrow),
            POKETEXT | POKEDATA => {
                let width = if narrow { 4 } else { 8 };
                let mut word = data.to_le_bytes();
                self.with_tracee(&record, |tracee| Self::trace_copy(tracee, addr, &mut word[..width], true, true))
                    .map_or_else(|e| e, |done| if done { 0 } else { EIO })
            }
            _ => self.trace_registers(&record, stop, request, addr, data, narrow),
        }
    }

    /// Runs `act` on the memory of a stopped tracee: its process lock is held, so that nothing changes its map.
    fn with_tracee<R>(&mut self, record: &Tracee, act: impl FnOnce(&mut Process) -> R) -> Result<R, i64> {
        self.own.unlock();
        record.own.lock();
        let address = record.own.address.load(Ordering::Acquire);
        let stopped = record.state.lock().stop.is_some();
        // SAFETY: a thread of the process lies in a stop, which it leaves only under this lock: the process is there
        // and its map holds still. It is another one than `self` (nobody traces itself).
        let result = (stopped && address != 0).then(|| act(unsafe { &mut *(address as *mut Process) }));
        record.own.unlock();
        self.own.lock();
        result.ok_or(ESRCH)
    }

    fn put_word(&mut self, address: u64, value: u64, narrow: bool) -> i64 {
        self.put(address, &value.to_le_bytes()[..if narrow { 4 } else { 8 }])
    }

    fn trace_peek(&mut self, record: &Tracee, addr: u64, data: u64, narrow: bool) -> i64 {
        let width = if narrow { 4 } else { 8 };
        let mut word = [0u8; 8];
        match self.with_tracee(record, |tracee| Self::trace_copy(tracee, addr, &mut word[..width], false, true)) {
            Ok(true) => self.put(data, &word[..width]),
            Ok(false) => EIO,
            Err(error) => error,
        }
    }

    fn syscall_info(&mut self, record: &Tracee, stop: &Stop, size: u64, data: u64) -> i64 {
        let mut out = [0u8; 80];
        out[0] = stop.call;
        let arch: u32 = if record.compat { 0x4000_0003 } else { 0xC000_003E };
        out[4..8].copy_from_slice(&arch.to_le_bytes());
        out[8..16].copy_from_slice(&stop.ip.to_le_bytes());
        out[16..24].copy_from_slice(&stop.sp.to_le_bytes());
        let length = match stop.call {
            1 => {
                out[24..32].copy_from_slice(&stop.number.to_le_bytes());
                for (i, value) in stop.args.iter().enumerate() {
                    out[32 + 8 * i..40 + 8 * i].copy_from_slice(&value.to_le_bytes());
                }
                80
            }
            2 => {
                let value = if record.compat { stop.result as i32 as i64 as u64 } else { stop.result };
                out[24..32].copy_from_slice(&value.to_le_bytes());
                out[32] = u8::from((-4095..0).contains(&(value as i64)));
                33
            }
            _ => 24,
        };
        let copied = (size.min(length as u64)) as usize;
        if self.put(data, &out[..copied]) != 0 { EFAULT } else { length as i64 }
    }

    /// The register requests.
    fn trace_registers(
        &mut self,
        record: &Arc<Tracee>,
        mut stop: Stop,
        request: u64,
        addr: u64,
        data: u64,
        narrow: bool,
    ) -> i64 {
        let Some(control) = task::control_of_tid(record.tid) else { return ESRCH };
        // the tracee holds still; reading it waits for it to be off its CPU, which may need this process
        self.own.unlock();
        let done = self.register_request(&control, record, &mut stop, [request, addr, data], narrow);
        self.own.lock();
        let (out, at) = match done {
            Ok(Some(out)) => out,
            Ok(None) => {
                if let Some(now) = &mut record.state.lock().stop {
                    (now.orig_rax, now.fs, now.gs) = (stop.orig_rax, stop.fs, stop.gs);
                }
                return 0;
            }
            Err(error) => return error,
        };
        if request == GETREGSET {
            // the iovec is told how much there is
            let width = if narrow { 4 } else { 8 };
            let length = (out.len() as u64).to_le_bytes();
            if self.put(data + width as u64, &length[..width]) != 0 {
                return EFAULT;
            }
        }
        self.put(at, &out)
    }

    /// Reads the program's iovec at `data` (16 bytes, or 8 for a 32 bit tracer).
    fn trace_iovec(&mut self, data: u64, narrow: bool) -> Result<(u64, u64), i64> {
        self.own.lock();
        let found = if narrow {
            self.take::<8>(data).map(|v| {
                let word = |i: usize| u64::from(u32::from_le_bytes(v[i..i + 4].try_into().unwrap()));
                (BASE + word(0), word(4))
            })
        } else {
            self.take::<16>(data).map(|v| {
                let word = |i: usize| u64::from_le_bytes(v[i..i + 8].try_into().unwrap());
                (word(0), word(8))
            })
        };
        self.own.unlock();
        found.ok_or(EFAULT)
    }

    fn trace_bytes(&mut self, address: u64, length: usize) -> Result<Vec<u8>, i64> {
        self.own.lock();
        let there = self.accessible(address, length as u64, false);
        let mut bytes = Vec::new();
        if there && bytes.try_reserve_exact(length).is_ok() {
            bytes.resize(length, 0);
            usercopy::read_slice(address, &mut bytes);
        }
        self.own.unlock();
        if there && bytes.len() == length { Ok(bytes) } else { Err(EFAULT) }
    }

    /// Called without the process lock. `Ok(Some(bytes, where))` is to be copied out.
    fn register_request(
        &mut self,
        control: &Control,
        record: &Tracee,
        stop: &mut Stop,
        [request, addr, data]: [u64; 3],
        narrow: bool,
    ) -> Result<Option<(Vec<u8>, u64)>, i64> {
        let compat = record.compat;
        // PTRACE_GETREGS and its kin follow the tracer's size, the register sets the tracee's mode
        let classic = |set: Set| match (set, narrow) {
            (Set::General, false) => Ok((regs::wide(control, stop, compat)?.to_vec(), regs::WIDE)),
            (Set::General, true) => Ok((regs::narrow(control, stop)?.to_vec(), regs::NARROW)),
            (set, _) => regs::read(control, stop, set, narrow).map(|b| {
                let length = b.len();
                (b, length)
            }),
        };
        match request {
            GETREGS => Ok(Some((classic(Set::General)?.0, data))),
            GETFPREGS => Ok(Some((classic(Set::Float)?.0, data))),
            GETFPXREGS if narrow => Ok(Some((classic(Set::Extended)?.0, data))),
            SETREGS if narrow => {
                let bytes = self.trace_bytes(data, regs::NARROW)?;
                regs::set_narrow(control, stop, bytes[..].try_into().map_err(|_| EINVAL)?).map(|()| None)
            }
            SETREGS => {
                let bytes = self.trace_bytes(data, regs::WIDE)?;
                regs::set_wide(control, stop, compat, bytes[..].try_into().map_err(|_| EINVAL)?).map(|()| None)
            }
            SETFPREGS => {
                let bytes = self.trace_bytes(data, if narrow { 108 } else { 512 })?;
                regs::write(control, stop, Set::Float, narrow, &bytes).map(|()| None)
            }
            SETFPXREGS if narrow => {
                let bytes = self.trace_bytes(data, 512)?;
                regs::write(control, stop, Set::Extended, compat, &bytes).map(|()| None)
            }
            GETREGSET => {
                let set = regset(addr).ok_or(EINVAL)?;
                let (at, room) = self.trace_iovec(data, narrow)?;
                let mut bytes = regs::read(control, stop, set, compat)?;
                bytes.truncate(room.min(bytes.len() as u64) as usize);
                Ok(Some((bytes, at)))
            }
            SETREGSET => {
                let set = regset(addr).ok_or(EINVAL)?;
                let (at, length) = self.trace_iovec(data, narrow)?;
                let whole = regs::read(control, stop, set, compat)?.len() as u64;
                let bytes = self.trace_bytes(at, length.min(whole) as usize)?;
                regs::write(control, stop, set, compat, &bytes).map(|()| None)
            }
            PEEKUSER | POKEUSER => {
                let (width, debug) = if narrow { (4, DEBUGREG32) } else { (8, DEBUGREG) };
                if addr % width != 0 || addr >= debug + 8 * width {
                    return Err(EIO);
                }
                let register = addr.checked_sub(debug).map(|at| (at / width) as usize);
                let general = if narrow { regs::NARROW as u64 } else { regs::WIDE as u64 };
                if request == PEEKUSER {
                    let value = match register {
                        Some(number) => regs::debug_register(control, number),
                        None if addr < general => {
                            let all = classic(Set::General)?.0;
                            let mut word = [0u8; 8];
                            word[..width as usize].copy_from_slice(&all[addr as usize..][..width as usize]);
                            u64::from_le_bytes(word)
                        }
                        None => 0,
                    };
                    return Ok(Some((value.to_le_bytes()[..width as usize].to_vec(), data)));
                }
                match register {
                    Some(number) => regs::set_debug_register(control, number, data)?,
                    None if addr < general => {
                        let mut all = classic(Set::General)?.0;
                        all[addr as usize..][..width as usize].copy_from_slice(&data.to_le_bytes()[..width as usize]);
                        match narrow {
                            true => regs::set_narrow(control, stop, all[..].try_into().map_err(|_| EINVAL)?)?,
                            false => regs::set_wide(control, stop, compat, all[..].try_into().map_err(|_| EINVAL)?)?,
                        }
                    }
                    None => return Err(EIO),
                }
                Ok(None)
            }
            // ARCH_GET_FS, GET_GS, SET_FS, SET_GS of the tracee: `addr` is the value or where it goes
            ARCH_PRCTL if !narrow && !compat => match data {
                0x1001 | 0x1002 if addr >= END => Err(EPERM),
                0x1001 => {
                    stop.gs = addr;
                    Ok(None)
                }
                0x1002 => {
                    stop.fs = addr;
                    Ok(None)
                }
                0x1003 => Ok(Some((stop.fs.to_le_bytes().to_vec(), addr))),
                0x1004 => Ok(Some((stop.gs.to_le_bytes().to_vec(), addr))),
                _ => Err(EINVAL),
            },
            _ => Err(EIO),
        }
    }
}

/// The i386 layout of `siginfo_t` has its union 4 bytes earlier, with 4 byte pointers.
fn narrow_info(wide: &[u8; 128]) -> [u8; 128] {
    let mut out = [0u8; 128];
    out[..12].copy_from_slice(&wide[..12]);
    out[12..116].copy_from_slice(&wide[16..120]);
    out
}

fn wide_info(narrow: &[u8; 128]) -> [u8; 128] {
    let mut out = [0u8; 128];
    out[..12].copy_from_slice(&narrow[..12]);
    out[16..120].copy_from_slice(&narrow[12..116]);
    out
}
