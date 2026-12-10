//! The shells of the desktop's terminal windows (issue #24, docs/terminals.md). Every terminal window gets a slot
//! of the panes' range (`console::open_terminal`) and a shell thread there, like a mux pane: its own keys, `Files`,
//! variables, `$?`, history, script and Ctrl+C state and mount claims. So built-in commands of several terminal
//! windows run side by side, and a volume mounted read-write in one terminal is refused read-write in the others
//! (`files/claims.rs`). Closing the window ends its programs, writes back and lets go of its volumes, and ends
//! the thread; the slot is free again when the desktop has seen that (`release`).

use super::{execute, line, mux};
use crate::console::{self, PANES};
use crate::files::Files;
use crate::input::{self, Target};
use crate::sync::Lock;
use crate::{autostart, efi, println, process, script, session, task, vars};
use alloc::string::String;
use core::sync::atomic::{AtomicPtr, Ordering};

/// The firmware's runtime services, set when the shell starts (before `boot.ds`, which may start the desktop).
static RUNTIME: AtomicPtr<efi::RuntimeServices> = AtomicPtr::new(core::ptr::null_mut());
/// `reboot`, `shutdown` or `poweroff-acpi` typed in a terminal: the desktop does it, on the boot CPU, after every
/// terminal has written back its volumes.
static POWER: Lock<Option<&'static str>> = Lock::new(None);

/// Most terminal windows at the same time; they share the slots with the mux panes.
pub const MAX_TERMINALS: usize = 6;
const _: () = assert!(MAX_TERMINALS <= PANES);

pub(super) fn set_runtime(runtime: &'static efi::RuntimeServices) {
    RUNTIME.store(runtime as *const _ as *mut _, Ordering::Release);
}

fn runtime() -> Option<&'static efi::RuntimeServices> {
    // SAFETY: set only from a `&'static` in `set_runtime`
    unsafe { RUNTIME.load(Ordering::Acquire).as_ref() }
}

/// What a terminal starts with: the volume the desktop has mounted now (it is mounted read-only in the terminal,
/// if no one holds it read-write).
pub struct Start {
    pub home: u8,
    pub cols: usize,
    pub rows: usize,
    pub volume: Option<String>,
}

/// Opens the screen of a terminal window and starts its shell. Err: why not (no free slot).
pub fn open(start: Start) -> Result<u8, &'static str> {
    runtime().ok_or("the shell has not started yet")?;
    let id = mux::claim_slot().ok_or("every screen is in use by terminal windows and mux panes")?;
    console::open_terminal(id, start.home, start.cols, start.rows);
    let volume = start.volume;
    task::spawn(move || {
        let Some(runtime) = runtime() else { return };
        task::set_console(id);
        session::duress::adopt();
        // the slot may have been used before: nothing of that shell is kept
        vars::forget_mine();
        line::forget_mine();
        script::set_status(0);
        script::clear_interrupt();
        while input::next_char(Target::console(id)).is_some() {}
        let mut files = Files::new();
        if let Some(name) = volume {
            inherit(&mut files, &name);
        }
        autostart_terminal(runtime, &mut files);
        while !mux::closing() {
            line::prompt();
            let typed = line::read_line(&mut files);
            if mux::closing() || typed.trim() == "exit" {
                break;
            }
            if let Some(command) = power_command(typed.trim()) {
                // written back here, the other terminals and the desktop do the same before it happens
                if let Err(e) = files.unmount() {
                    println!("{command}: could not write back the volume: {e}");
                    script::fail();
                    continue;
                }
                *POWER.lock() = Some(command);
                continue;
            }
            execute(&typed, runtime, &mut files);
        }
        process::end_screen_jobs();
        let _ = files.unmount();
        input::close(Target::console(id));
        console::close_pane(id);
        mux::shell_ended(id);
    });
    Ok(id)
}

/// Mounts the desktop's volume read-only, as the terminal's current volume.
fn inherit(files: &mut Files, name: &str) {
    if let Err(e) = files.mount_volume(name, false) {
        println!("{name} is not mounted here: {} (mount it in this terminal when it is free)", e.message());
    }
}

/// `terminal.ds` runs in every terminal that opens, after `gui.ds` of the desktop has finished.
fn autostart_terminal(runtime: &efi::RuntimeServices, files: &mut Files) {
    while autostart::busy() && !mux::closing() {
        task::sleep(1);
    }
    if !mux::closing() && autostart::wanted(autostart::Which::Terminal) {
        autostart::run(autostart::Which::Terminal, runtime, files);
    }
}

fn power_command(line: &str) -> Option<&'static str> {
    ["reboot", "shutdown", "poweroff-acpi"].into_iter().find(|c| *c == line)
}

/// A power command a terminal asked for, once.
pub fn take_power() -> Option<&'static str> {
    POWER.lock().take()
}

/// Asks the shell of terminal `id` to end: its programs are stopped, a script or `sleep` stops at its next step,
/// the line editor gives up.
pub fn close(id: u8) {
    script::request_interrupt_on(id);
    mux::close_slot(id);
}

/// Does the shell of terminal `id` still run?
pub fn runs(id: u8) -> bool {
    mux::shell_runs(id)
}

/// The desktop has seen that the shell of terminal `id` ended: the slot can be given out again.
pub fn release(id: u8) {
    mux::release_slot(id);
}
