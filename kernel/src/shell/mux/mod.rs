//! `mux`: a terminal multiplexer like tmux on the text consoles (issue #55, docs/mux.md). A console's mux has
//! windows; a window is split into panes, each a screen of its own with its own shell. Ctrl+B and a key split, move
//! the focus, close, zoom, open and change windows, or detach: the console then shows its own shell again while the
//! panes keep running, until `mux attach`. The shell that ran `mux` waits while the mux is attached and does what
//! the keys after Ctrl+B ask (they come from an input hook, `keys`).

mod draw;
mod keys;
mod layout;
mod panes;

pub use keys::{hook, target_of};
pub(super) use panes::{claim as claim_slot, close as close_slot, release as release_slot, shell_ended, shell_runs};
pub use panes::{closing, in_pane};

use crate::console::{self, CONSOLES};
use crate::input::{self, Target};
use crate::sync::Lock;
use crate::{println, process, script, task, text};
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use keys::Cmd;
use layout::{Node, Rect};

struct Window {
    root: Node,
    focus: u8,
    zoom: bool,
}

struct Session {
    windows: Vec<Window>,
    current: usize,
    /// A short message for the status line (until the next key).
    note: Option<&'static str>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Outcome {
    Go,
    Detach,
    Ended,
}

static SESSIONS: Lock<[Option<Session>; CONSOLES]> = Lock::new([const { None }; CONSOLES]);

const HELP: &str = "% | split  \" - split  arrows,o focus  x close  z zoom  c new  n p 0-9 window  d detach";

/// Ends the mux of the caller's console (on logout): the shell of every pane ends and lets its volume go. The slots
/// come free when the next mux of this console takes their end messages.
pub fn end_mine() {
    let host = task::console();
    if host as usize >= CONSOLES {
        return;
    }
    let ids = all_panes(host);
    SESSIONS.lock()[host as usize] = None;
    ids.iter().for_each(|&id| panes::close(id));
}

pub fn selftest() -> bool {
    layout::selftest()
}

/// `mux`, `mux attach`, `mux ls`.
pub fn command(args: &str) {
    let host = task::console();
    if console::in_terminal() {
        println!("mux: not in a desktop terminal window (open another terminal window instead)");
        return script::fail();
    }
    if host as usize >= CONSOLES {
        println!("mux: this is a pane of a mux already (Ctrl+B d detaches it)");
        return script::fail();
    }
    match args.trim() {
        "" | "new" => {
            if !SESSIONS.lock()[host as usize].is_some() && !create(host) {
                println!("mux: no free pane ({} at most, on all consoles)", console::PANES);
                return script::fail();
            }
            attach(host);
        }
        "attach" | "a" => {
            if SESSIONS.lock()[host as usize].is_none() {
                println!("mux: no mux on this console (mux starts one)");
                return script::fail();
            }
            attach(host);
        }
        "ls" | "list" => list(),
        _ => {
            println!("usage: mux [attach | ls]   then Ctrl+B and: {HELP}");
            script::fail();
        }
    }
}

/// The text area for the panes: the screen of console `host` without the status line.
fn area() -> (Rect, usize) {
    let (cols, rows) = (console::cols(), console::rows());
    ((0, 0, cols, rows.saturating_sub(1).max(1)), rows.saturating_sub(1))
}

fn create(host: u8) -> bool {
    let ((_, _, cols, rows), _) = area();
    let Some(id) = panes::spawn(host, cols, rows) else { return false };
    let window = Window { root: Node::Pane(id), focus: id, zoom: false };
    SESSIONS.lock()[host as usize] = Some(Session { windows: alloc::vec![window], current: 0, note: None });
    true
}

/// Shows the mux and does what its keys ask until it is detached or its last pane has ended.
fn attach(host: u8) {
    keys::set_attached(host, true);
    console::attach(host, true);
    let mut seen = (console::screen_generation(), area().0, String::new());
    relayout(host);
    let outcome = loop {
        let mut outcome = Outcome::Go;
        while outcome == Outcome::Go
            && let Some(cmd) = keys::take(host)
        {
            outcome = handle(host, cmd);
        }
        if outcome != Outcome::Go {
            break outcome;
        }
        // keys that reached the console itself (the focus came back to it from the desktop) go to the pane
        while let Some(c) = input::next_char(input::console_target()) {
            input::send_char(keys::target_of(host), c);
        }
        let now = (console::screen_generation(), area().0, draw::clock());
        if now.0 != seen.0 || now.1 != seen.1 {
            relayout(host);
        } else if now.2 != seen.2 {
            status(host);
        }
        refocus(host);
        seen = now;
        crate::irq::sleep_unless(keys::wake_key(), crate::cpu::TIMER_HZ / 2, || keys::pending(host));
    };
    detach(host, outcome);
}

fn detach(host: u8, outcome: Outcome) {
    keys::set_attached(host, false);
    keys::set_focused(host, None);
    let ids = all_panes(host);
    ids.iter().for_each(|&id| console::place(id, None));
    console::attach(host, false);
    if host == 0 {
        console::mirror(None);
        input::route_serial(Target::CONSOLE);
    }
    if input::focus().console_number().is_some_and(|n| console::home(n) == host) {
        input::set_focus(Target::console(host));
    }
    if outcome == Outcome::Ended {
        SESSIONS.lock()[host as usize] = None;
        println!("[mux ended]");
    } else {
        println!("[mux detached: {} pane(s) keep running, mux attach shows them again]", ids.len());
    }
}

fn all_panes(host: u8) -> Vec<u8> {
    let mut ids = Vec::new();
    if let Some(s) = &SESSIONS.lock()[host as usize] {
        s.windows.iter().for_each(|w| w.root.panes(&mut ids));
    }
    ids
}

/// The panes of the current window with their places (only the focused one when zoomed) and the focused pane.
fn current(s: &Session, area: Rect) -> (Vec<(u8, Rect)>, u8) {
    let w = &s.windows[s.current];
    let mut rects = Vec::new();
    if w.zoom {
        rects.push((w.focus, area));
    } else {
        w.root.rects(area, &mut rects);
    }
    (rects, w.focus)
}

/// Places every pane (those of other windows off the screen) and draws the mux screen again.
fn relayout(host: u8) {
    let (area, _) = area();
    let all = all_panes(host);
    let (shown, focus) = match &SESSIONS.lock()[host as usize] {
        Some(s) => current(s, area),
        None => return,
    };
    for id in all {
        console::place(id, shown.iter().find(|(p, _)| *p == id).map(|r| r.1));
    }
    let ids: Vec<u8> = shown.iter().map(|p| p.0).collect();
    console::compose(host, &ids);
    draw::borders(host, &shown, area, focus);
    keys::set_focused(host, Some(focus));
    status(host);
    refocus(host);
}

/// The keys of the console (and of the serial port for console 1) go to the focused pane.
fn refocus(host: u8) {
    let pane = keys::target_of(host);
    if host == 0 {
        input::route_serial(pane);
        console::mirror(pane.console_number());
    }
    let focus = input::focus().console_number();
    if console::shown() == host && focus.is_some_and(|n| console::home(n) == host) && Some(pane) != Some(input::focus())
    {
        input::set_focus(pane);
    }
}

fn status(host: u8) {
    let (_, row) = area();
    let cols = console::cols();
    let mut left = format!("[tty{}] ", host + 1);
    let mut right = String::new();
    if let Some(s) = &SESSIONS.lock()[host as usize] {
        for (i, w) in s.windows.iter().enumerate() {
            let mark = if i == s.current { "*" } else { " " };
            left.push_str(&format!("{i}:shell{mark}{} ", if w.zoom { "Z" } else { "" }));
        }
        let mut ids = Vec::new();
        let w = &s.windows[s.current];
        w.root.panes(&mut ids);
        let at = ids.iter().position(|&id| id == w.focus).unwrap_or(0);
        if let Some(note) = s.note {
            right.push_str(note);
            right.push_str("  ");
        }
        right.push_str(&format!("pane {}/{}  {} ", at + 1, ids.len(), draw::clock()));
    }
    draw::status(host, row, cols, &left, &right);
}

/// Does what a key after Ctrl+B asks, or takes an ended pane out.
fn handle(host: u8, cmd: Cmd) -> Outcome {
    let (area, _) = area();
    let mut sessions = SESSIONS.lock();
    let Some(s) = sessions[host as usize].as_mut() else {
        if let Cmd::Exited(id) = cmd {
            panes::release(id);
        }
        return Outcome::Go;
    };
    s.note = None;
    let outcome = match cmd {
        Cmd::Exited(id) => {
            panes::release(id); // only now: a closed pane's number stays taken until its shell has ended
            remove(s, id)
        }
        Cmd::Key(key) => command_key(s, host, key, area),
    };
    drop(sessions);
    if outcome == Outcome::Go {
        relayout(host);
    }
    outcome
}

/// Takes pane `id` out of the layout; a window without panes goes, a mux without windows ends.
fn remove(s: &mut Session, id: u8) -> Outcome {
    for w in s.windows.iter_mut() {
        let root = core::mem::replace(&mut w.root, Node::Pane(u8::MAX));
        match root.remove(id) {
            Some(rest) => {
                w.root = rest;
                if w.focus == id {
                    let mut ids = Vec::new();
                    w.root.panes(&mut ids);
                    w.focus = ids.first().copied().unwrap_or(u8::MAX);
                    w.zoom = false;
                }
            }
            None => w.focus = u8::MAX, // the window is empty
        }
    }
    s.windows.retain(|w| w.focus != u8::MAX);
    if s.windows.is_empty() {
        return Outcome::Ended;
    }
    s.current = s.current.min(s.windows.len() - 1);
    Outcome::Go
}

fn command_key(s: &mut Session, host: u8, key: char, area: Rect) -> Outcome {
    let count = s.windows.len();
    match key {
        '%' | '|' => split(s, host, true, area),
        '"' | '-' => split(s, host, false, area),
        text::UP | text::DOWN | text::LEFT | text::RIGHT => {
            let w = &mut s.windows[s.current];
            w.zoom = false;
            let mut rects = Vec::new();
            w.root.rects(area, &mut rects);
            if let Some(next) = layout::neighbour(&rects, w.focus, key) {
                w.focus = next;
            }
        }
        'o' => {
            let w = &mut s.windows[s.current];
            let mut ids = Vec::new();
            w.root.panes(&mut ids);
            let at = ids.iter().position(|&id| id == w.focus).unwrap_or(0);
            w.focus = ids[(at + 1) % ids.len()];
        }
        'x' => {
            let id = s.windows[s.current].focus;
            panes::close(id);
            return remove(s, id);
        }
        'z' => {
            let w = &mut s.windows[s.current];
            let mut ids = Vec::new();
            w.root.panes(&mut ids);
            w.zoom = !w.zoom && ids.len() > 1;
        }
        'c' => match panes::spawn(host, area.2, area.3) {
            Some(id) => {
                s.windows.push(Window { root: Node::Pane(id), focus: id, zoom: false });
                s.current = s.windows.len() - 1;
            }
            None => s.note = Some("no free pane"),
        },
        'n' => s.current = (s.current + 1) % count,
        'p' => s.current = (s.current + count - 1) % count,
        '0'..='9' => {
            let at = key as usize - '0' as usize;
            if at < count {
                s.current = at;
            }
        }
        'd' => return Outcome::Detach,
        keys::PREFIX_KEY => input::send_char(Target::console(s.windows[s.current].focus), keys::PREFIX_KEY),
        _ => s.note = Some(HELP),
    }
    Outcome::Go
}

/// Splits the focused pane of the current window; the new pane gets the right or lower half and the focus.
fn split(s: &mut Session, host: u8, side: bool, area: Rect) {
    let w = &mut s.windows[s.current];
    w.zoom = false;
    let mut rects = Vec::new();
    w.root.rects(area, &mut rects);
    let Some(&(_, rect)) = rects.iter().find(|(id, _)| *id == w.focus) else { return };
    if !layout::fits(rect, side) {
        s.note = Some("pane too small to split");
        return;
    }
    let (_, half) = layout::split_rect(rect, side);
    match panes::spawn(host, half.2, half.3) {
        Some(id) => {
            w.root.split(w.focus, id, side);
            w.focus = id;
        }
        None => s.note = Some("no free pane"),
    }
}

/// `mux ls`: the mux of every console, its windows and panes.
fn list() {
    let sessions = SESSIONS.lock();
    let mut any = false;
    for (vt, s) in sessions.iter().enumerate() {
        let Some(s) = s else { continue };
        any = true;
        let state = if keys::attached(vt as u8) { "attached" } else { "detached" };
        println!("tty{}: {} window(s), {state}", vt + 1, s.windows.len());
        for (i, w) in s.windows.iter().enumerate() {
            let mut ids = Vec::new();
            w.root.panes(&mut ids);
            for id in ids {
                let (cols, rows) = console::pane_size(id).unwrap_or_default();
                let busy =
                    if process::has_foreground(Target::console(id)) { "program running" } else { "at the prompt" };
                let focus = if id == w.focus { "*" } else { " " };
                println!("  window {i} pane {}{focus} {cols}x{rows} {busy}", id as usize - CONSOLES + 1);
            }
        }
    }
    if !any {
        println!("no mux runs (mux starts one)");
    }
}
