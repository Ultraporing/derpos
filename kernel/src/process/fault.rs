//! A CPU exception of a user thread: the stack grows, a tracer stops it, the program's handler gets it, or the
//! program ends.

use super::revoke::Resolved;
use super::*;

/// A CPU exception in user mode: a Windows program gets it as a structured exception, a Linux program with a handler
/// as a signal (false: the thread goes on there); else it ends the program, not the system (true: the thread has
/// ended).
pub fn fault(frame: &mut Frame, address: u64) -> bool {
    if let Some(ended) = win16::dos_call(frame) {
        return ended;
    }
    let mut code = 139;
    if let Some(p) = current() {
        if let Some(handled) = perf::fault(p, frame, address) {
            return handled;
        }
        if !p.windows && p.win16.is_none() {
            code = exit_code_of(frame.vector, frame.error);
        }
        cpu::sti();
        p.own.lock();
        // a page fault below the stack of a Linux program is the stack growing; one in a page a driver took back
        // is resolved by the driver
        let faulted = (frame.vector == 14).then(|| p.revocable_fault(address, &mut frame.error)).flatten();
        if faulted == Some(Resolved::Again) {
            // the driver is busy: the instruction faults again; meanwhile the lock is free, signals are delivered and
            // an ending program ends
            p.own.unlock();
            task::yield_now();
            cpu::cli();
            frame.error = 0; // the way back takes this slot for a flag to clear
            return killed(frame);
        }
        if faulted == Some(Resolved::Refused) && !p.windows {
            code = exit_code_of(frame.vector, frame.error); // SIGBUS if the driver had no page
        }
        let grown = faulted == Some(Resolved::There)
            || !p.windows && frame.vector == 14 && frame.error & 1 == 0 && p.grow_stack(address);
        // a traced thread stops first (its maker holds the lock until a new one has its record)
        if !grown && !p.windows && p.own.traced.load(Ordering::Acquire) != 0 {
            p.own.unlock();
            if let Some(ended) = p.trace_fault(frame, address) {
                cpu::cli();
                return ended || killed(frame);
            }
            p.own.lock();
        }
        let delivered = grown
            || if p.win32.is_some() {
                p.deliver_fault32(frame, address)
            } else if p.windows {
                p.deliver_fault(frame, address)
            } else {
                p.fault_signal(frame, address)
            };
        p.own.unlock();
        cpu::cli();
        if grown {
            frame.error = 0; // the way back takes this slot for a flag to clear
        }
        if delivered {
            return false;
        }
        p.trace_exit(frame, code);
    }
    report_stop(frame.vector, frame.error, frame.rip, address);
    end(code);
    true
}

/// What a program that a CPU exception ended says.
pub(super) fn report_stop(vector: u64, error: u64, rip: u64, address: u64) {
    println!("program stopped: CPU exception {vector}, error {error:x}, RIP {rip:x}, address {address:x}");
    if let Some(place) = current().and_then(|p| p.dll_at(rip)) {
        println!("in {place}");
    }
}
