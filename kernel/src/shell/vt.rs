//! Virtual consoles on the shell's side (docs/consoles.md): every text console has a shell of its own, started the
//! first time the console is shown, with its own history, variables, files (current folder, mounted volume),
//! foreground program and login. The commands `chvt`, `tty` and `who`.

use super::{execute, line};
use crate::console::{self, CONSOLES};
use crate::files::Files;
use crate::input::{self, Target};
use crate::{efi, println, process, script, session, task};
use core::sync::atomic::{AtomicPtr, AtomicU8, Ordering};

static RUNTIME: AtomicPtr<efi::RuntimeServices> = AtomicPtr::new(core::ptr::null_mut());
/// A bit for every console whose shell runs; console 1's runs from the start.
static STARTED: AtomicU8 = AtomicU8::new(1);

/// The shell of console 1 runs the prompt loop with this: from now on other consoles can start theirs.
pub(super) fn interact(runtime: &'static efi::RuntimeServices, files: &mut Files) -> ! {
    RUNTIME.store(runtime as *const _ as *mut _, Ordering::Release);
    let first = task::console() == 0;
    loop {
        line::prompt();
        let line = line::read_line(files);
        if first {
            crate::testlog::flush(); // a command that hangs is then named in the log
        }
        execute(&line, runtime, files);
        if first {
            crate::testlog::flush();
        }
    }
}

/// The firmware's runtime services, once the shell of console 1 runs (for the shells of mux panes).
pub(super) fn runtime() -> Option<&'static efi::RuntimeServices> {
    // SAFETY: set only from a `&'static` in `interact`
    unsafe { RUNTIME.load(Ordering::Acquire).as_ref() }
}

/// Puts console `vt` (0 is console 1) on the screen and gives it the keys; its shell starts the first time.
/// Nothing happens while a desktop runs: it owns the screen until Ctrl+Alt+Q.
pub fn switch_console(vt: u8) {
    let _ = switch(vt);
}

fn switch(vt: u8) -> Result<(), &'static str> {
    let leaving = vt != console::shown();
    if leaving {
        process::screen_changing();
    }
    let switched = console::switch_to(vt);
    if leaving {
        process::screen_lost();
    }
    switched?;
    input::set_focus(super::mux::target_of(vt)); // the focused pane while a mux is attached there
    start(vt);
    process::wake_background(); // the shell of the console shown now looks at its keys
    Ok(())
}

fn start(vt: u8) {
    let bit = 1u8 << vt;
    if RUNTIME.load(Ordering::Acquire).is_null() || STARTED.fetch_or(bit, Ordering::AcqRel) & bit != 0 {
        return;
    }
    task::spawn(move || {
        // SAFETY: the runtime services table of the firmware lives as long as the system (set from a `&'static`)
        let runtime: &'static efi::RuntimeServices = unsafe { &*RUNTIME.load(Ordering::Acquire) };
        task::set_console(vt);
        session::duress::adopt();
        let mut files = Files::new();
        println!("DerpOS console {} of {CONSOLES} (Alt+F1 to Alt+F{CONSOLES} switch, `tty` tells more)", vt + 1);
        if session::require(session::Right::Files).is_err() {
            println!("login required on this console: login <name>");
        }
        interact(runtime, &mut files)
    });
}

/// May the desktop start from the caller's console? Only from the one on the screen.
pub(super) fn may_start_desktop() -> bool {
    if task::console() == console::shown() {
        return true;
    }
    println!("gui: this console is not on the screen (chvt {} first)", task::console() + 1);
    script::fail();
    false
}

/// `chvt <n>`, `tty`, `who`. False if `command` is none of them.
pub(super) fn command(command: &str, args: &str) -> bool {
    match command {
        "chvt" => chvt(args),
        "tty" => tty(),
        "who" => who(),
        "mux" => super::mux::command(args),
        _ => return false,
    }
    true
}

fn chvt(args: &str) {
    let number = args.trim().parse::<u8>().ok().filter(|n| (1..=CONSOLES as u8).contains(n));
    let Some(number) = number else {
        println!("usage: chvt <1-{CONSOLES}>  (or Alt+F1 to Alt+F{CONSOLES} in text mode)");
        return script::fail();
    };
    if let Err(e) = switch(number - 1) {
        println!("chvt: {e}");
        script::fail();
    }
}

/// One line per started console: shown or not, who is logged in, programs.
fn tty() {
    let (mine, on_screen, back) = (task::console(), console::shown(), console::scrollback_lines());
    if console::is_terminal(mine) {
        println!("a terminal window of the desktop on console {}", console::home(mine) + 1);
    } else if mine as usize >= CONSOLES {
        println!("a mux pane of console {} (mux ls lists them)", console::home(mine) + 1);
    }
    let mine = console::home(mine);
    println!("console {} of {CONSOLES} (/dev/tty{}), console {} is on the screen", mine + 1, mine + 1, on_screen + 1);
    let users = session::users();
    for vt in 0..CONSOLES as u8 {
        if !console::started(vt) && STARTED.load(Ordering::Acquire) & (1 << vt) == 0 {
            continue;
        }
        let user = users[vt as usize].as_deref().unwrap_or("-");
        let busy = if process::has_foreground(Target::console(vt)) { "program running" } else { "at the prompt" };
        let shown = if vt == console::shown() { "on screen" } else { "         " };
        let background = process::job_count(vt);
        println!("  tty{}  {shown}  user {user:<12} {busy}, {background} in the background", vt + 1);
    }
    println!("scrollback of this console: {back} lines (Shift+PgUp, Shift+PgDn)");
}

/// Who is logged in on which console.
fn who() {
    let users = session::users();
    let mut any = false;
    for (vt, user) in users.iter().enumerate() {
        if let Some(user) = user {
            println!("{user:<16} tty{}", vt + 1);
            any = true;
        }
    }
    if !any {
        println!(
            "{}",
            if session::gate() == session::Gate::Open {
                "no login (the system is open)"
            } else {
                "nobody is logged in"
            }
        );
    }
}
