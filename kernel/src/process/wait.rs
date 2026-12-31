//! wait4 and waitid for the children made by fork.

use super::*;

const WNOHANG: u64 = 1;
const WSTOPPED: u64 = 2;
const WEXITED: u64 = 4;
const WCONTINUED: u64 = 8;
const WNOWAIT: u64 = 0x0100_0000;
/// Those above and __WNOTHREAD, __WALL, __WCLONE.
const WAITID_OPTIONS: u64 = WNOHANG | WSTOPPED | WEXITED | WCONTINUED | WNOWAIT | 0xE000_0000;
const SIGCHLD: u32 = 17;
const CLD_EXITED: u32 = 1;
const CLD_KILLED: u32 = 2;
const CLD_TRAPPED: u32 = 4;

/// What `wait4` collects: a child that ended (its exit code), or what a tracee has to tell (the status word).
enum Found {
    Ended(i32),
    Traced(u32),
}

impl Found {
    fn status(&self) -> u32 {
        match *self {
            Found::Ended(code) => ended_by(code).unwrap_or((code as u32 & 0xFF) << 8),
            Found::Traced(status) => status,
        }
    }
}

/// The signal that ended a program with this exit code, if one did.
pub(super) fn ended_by(code: i32) -> Option<u32> {
    (129..=192).contains(&code).then(|| code as u32 - 128)
}

impl Process {
    /// Waits for a child that has ended or a tracee with news (`pid` <= 0: any) and returns its id and what it has.
    /// `None`: none has ended and WNOHANG says not to wait. Unless `keep`, it is collected.
    fn ended_child(&mut self, pid: i64, options: u64, keep: bool) -> Result<Option<(u32, Found)>, i64> {
        loop {
            if let Some((id, status)) = self.traced_report(pid, keep) {
                return Ok(Some((id, Found::Traced(status))));
            }
            let (found, any) = {
                let mut family = self.shared.family.lock();
                let mut any = false;
                let mut found = None;
                for c in
                    family.iter_mut().filter(|c| !c.reaped && c.parent == self.id && (pid <= 0 || c.id as i64 == pid))
                {
                    any = true;
                    // not `live`: it is 0 before the last thread closed the files and put the exit code in place
                    if c.own.ended.load(Ordering::Acquire) {
                        c.reaped = !keep;
                        found = Some((c.id, Found::Ended(c.own.exit_code.load(Ordering::Acquire))));
                        break;
                    }
                }
                (found, any)
            };
            if found.is_some() {
                // a collected child is gone for /proc and kill too, also after the sweep has forgotten it
                if let Some(&(id, _)) = found.as_ref().filter(|_| !keep) {
                    self.shared.table.lock().retain(|p| p.0 != id);
                }
                self.sweep();
                return Ok(found);
            }
            if !any && !self.traces(pid) {
                return Err(ECHILD);
            }
            if options & WNOHANG != 0 {
                return Ok(None);
            }
            if self.interrupted() {
                return Err(EINTR);
            }
            self.sleep_unlocked(key(&self.shared.family));
        }
    }

    /// wait4.
    pub(super) fn wait(&mut self, pid: u64, status: u64, options: u64) -> i64 {
        match self.ended_child(pid as i64 as i32 as i64, options, false) {
            Ok(Some((id, found))) => {
                if status != 0 && self.accessible(status, 4, true) {
                    // SAFETY: checked above
                    usercopy::write(status, found.status());
                }
                id as i64
            }
            Ok(None) => 0,
            Err(e) => e,
        }
    }

    /// waitid: `info` gets a `siginfo_t` (zeros if no child has ended yet), `usage` zeros; `narrow` picks the layout
    /// of a 32 bit program. Stopped and continued children do not exist.
    pub(super) fn waitid(&mut self, kind: i64, id: i64, info: u64, options: u64, usage: u64, narrow: bool) -> i64 {
        let options = options & 0xFFFF_FFFF;
        if options & !WAITID_OPTIONS != 0 || options & (WSTOPPED | WEXITED | WCONTINUED) == 0 {
            return EINVAL;
        }
        // P_ALL, P_PID, P_PGID (there is one group)
        let pid = match kind {
            0 | 2 => -1,
            1 if id > 0 => id,
            _ => return EINVAL,
        };
        let usage_size = if narrow { 72 } else { 144 };
        if info != 0 && !self.accessible(info, 128, true) || usage != 0 && !self.accessible(usage, usage_size, true) {
            return EFAULT;
        }
        // a tracee's stops are reported for WSTOPPED too
        let found = if options & WEXITED != 0 || self.traces(pid) {
            match self.ended_child(pid, options, options & WNOWAIT != 0) {
                Ok(found) => found,
                Err(e) => return e,
            }
        } else if options & WNOHANG != 0 {
            None
        } else {
            return EINVAL; // it would wait for what never happens
        };
        let mut bytes = [0u8; 128];
        if let Some((child, found)) = found {
            let raw = found.status();
            let (why, status) = match (raw & 0x7F, raw & 0xFF) {
                (_, 0x7F) => (CLD_TRAPPED, raw >> 8),
                (0, _) => (CLD_EXITED, raw >> 8),
                (signal, _) => (CLD_KILLED, signal),
            };
            // si_signo, si_code; then si_pid, si_uid (0) and si_status, which a 64 bit program has 4 bytes later
            let first = if narrow { 12 } else { 16 };
            for (at, value) in [(0, SIGCHLD), (8, why), (first, child), (first + 8, status)] {
                bytes[at..at + 4].copy_from_slice(&value.to_le_bytes());
            }
            if usage != 0 {
                let _ = self.put(usage, &[0; 144][..usage_size as usize]);
            }
        }
        if info != 0 { self.put(info, &bytes) } else { 0 }
    }
}
