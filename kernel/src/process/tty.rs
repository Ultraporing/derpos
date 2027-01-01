//! The terminal of a program: the line discipline between the keys and its standard input, Ctrl+C,
//! and the terminal settings a program can change (termios on Linux, SetConsoleMode on Windows).
//!
//! Cooked mode (the default): the kernel edits the line, echoes it and hands it over at Enter.
//! Raw mode (ICANON off): every key is handed over at once as the bytes a terminal sends.

use super::*;
use crate::input::{Target, encode};

/// The `c_lflag` bits of Linux that are looked at.
pub(super) const ISIG: u32 = 1;
pub(super) const ICANON: u32 = 2;
pub(super) const ECHO: u32 = 8;
const MODES: u32 = ISIG | ICANON | ECHO;

const TCGETS: u64 = 0x5401;
const TCSETS: u64 = 0x5402;
const TCSETSF: u64 = 0x5404;
const FIONREAD: u64 = 0x541B;
const TIOCGWINSZ: u64 = 0x5413;
const TERMIOS: usize = 36;
const VMIN: usize = 6 + 17; // c_cc starts after four words and c_line
const INPUT_LIMIT: usize = 1 << 16;
const LINE_LIMIT: usize = 4096;
const SIGINT_BIT: u64 = 1 << 1;

/// A termios an ordinary terminal has: ICRNL, OPOST and ONLCR, 8 bits, canonical mode with echo and signals.
const DEFAULT_TERMIOS: [u8; TERMIOS] = {
    let mut t = [0u8; TERMIOS];
    t[1] = 0x05; // c_iflag 0x500: ICRNL, IXON
    t[4] = 0x05; // c_oflag: OPOST, ONLCR
    t[8] = 0xBF; // c_cflag: CS8, CREAD, HUPCL, B38400
    t[12] = 0x3B; // c_lflag 0x8A3B: ISIG, ICANON, ECHO, ECHOE, ECHOK, ECHOCTL, ECHOKE, IEXTEN
    t[13] = 0x8A;
    // c_cc: VINTR, VQUIT, VERASE, VKILL, VEOF, VTIME, VMIN
    let cc = [3, 28, 127, 21, 4, 0, 1];
    let mut i = 0;
    while i < cc.len() {
        t[17 + i] = cc[i];
        i += 1;
    }
    t
};

/// Programs that read the keys of a target, so that Ctrl+C there can interrupt them.
static FOREGROUND: Lock<Vec<(Target, u8, Arc<Shared>)>> = Lock::new(Vec::new());

/// Does a program read the keys of `target` now (for `tty`)?
pub fn has_foreground(target: Target) -> bool {
    FOREGROUND.lock().iter().any(|(t, _, _)| *t == target)
}

pub(super) fn set_foreground(target: Target, terminal: u8, shared: &Arc<Shared>) {
    FOREGROUND.lock().push((target, terminal, shared.clone()));
}

pub(super) fn clear_foreground(shared: &Arc<Shared>) {
    FOREGROUND.lock().retain(|(_, _, s)| !Arc::ptr_eq(s, shared));
}

/// Which program reads the keys of `target` now: a number that differs from one program to the next.
pub fn foreground(target: Target) -> Option<usize> {
    FOREGROUND.lock().iter().rev().find(|(t, _, _)| *t == target).map(|(_, _, s)| Arc::as_ptr(s) as usize)
}

/// Ctrl+C for the program that reads the keys of `target`: every process of it gets SIGINT. A program
/// that handles it runs its handler; without one it ends with status 130. False if there is no such
/// program or it has turned the signal keys off (then it reads the 0x03 itself).
pub fn interrupt(target: Target) -> bool {
    let found = FOREGROUND.lock().iter().find(|(t, _, _)| *t == target).map(|(_, terminal, s)| (*terminal, s.clone()));
    let Some((terminal, shared)) = found else { return false };
    if shared.tty_off.load(Ordering::Acquire) & ISIG != 0 {
        return false;
    }
    shared.input.lock().clear(); // what was typed ahead is thrown away, as a terminal does
    crate::input::drop_typed(target);
    for (_, own) in shared.table.lock().iter() {
        own.pending.fetch_or(SIGINT_BIT, Ordering::AcqRel);
    }
    console::print_to(target.console_number(), terminal, "^C\n");
    task::wake(key(&shared.input));
    true
}

/// The emergency stop (Ctrl+Alt+Del): ends the program that reads the keys of `target` with exit code 130, even
/// if it handles, blocks or ignores SIGINT or has turned the signal keys off. False if there is none.
pub fn kill(target: Target) -> bool {
    let found = FOREGROUND.lock().iter().find(|(t, _, _)| *t == target).map(|(_, _, s)| s.clone());
    let Some(shared) = found else { return false };
    crate::input::drop_typed(target);
    shared.kill.store(true, Ordering::Release);
    task::wake(key(&shared.input));
    true
}

/// Backspace on the line: the columns to erase on the screen.
fn erase(line: &mut String) -> usize {
    if line.ends_with(char::is_control) {
        line.pop(); // an Esc that was typed in cooked mode has no column
        0
    } else {
        text::erase_char(line)
    }
}

/// One key from the keyboard, for the program that reads `shared`'s input.
pub(super) fn feed(shared: &Shared, terminal: u8, line: &mut String, c: char) {
    let off = shared.tty_off.load(Ordering::Acquire);
    let echo = |text: &str| {
        if off & ECHO == 0 {
            console::print_for(terminal, text);
        }
    };
    if off & ICANON != 0 {
        let bytes = encode::bytes(c);
        let mut input = shared.input.lock();
        if input.len() + bytes.len() <= INPUT_LIMIT {
            input.extend_from_slice(&bytes);
        }
        drop(input);
        match c {
            '\r' | '\n' => echo("\n"),
            c if !c.is_control() && !('\u{E000}'..='\u{F8FF}').contains(&c) => echo(c.encode_utf8(&mut [0; 4])),
            _ => {}
        }
        return;
    }
    match c {
        '\x04' => {
            shared.input.lock().extend_from_slice(line.as_bytes());
            line.clear();
            shared.input_end.store(true, Ordering::Release);
        }
        '\r' | '\n' => {
            echo("\n");
            line.push('\n');
            let mut input = shared.input.lock();
            if input.len() + line.len() <= INPUT_LIMIT {
                input.extend_from_slice(line.as_bytes());
            }
            line.clear();
        }
        '\x08' | '\x7F' => {
            let cells = erase(line);
            echo(&"\x08".repeat(cells));
        }
        // Esc is an ordinary byte of the line
        '\x1b' if line.len() < LINE_LIMIT => line.push('\x1b'),
        c => {
            if line.len() < LINE_LIMIT && text::type_char(line, c) {
                echo(c.encode_utf8(&mut [0; 4]));
            }
        }
    }
}

/// The flags a program turned off, from a Linux `c_lflag`.
fn off_from_lflag(lflag: u32) -> u32 {
    !lflag & MODES
}

impl Process {
    /// ioctl on the terminal: termios and the number of bytes waiting. Only the standard input of a program
    /// that has not redirected it is a terminal.
    pub(super) fn ioctl(&mut self, descriptor: u64, request: u64, argument: u64) -> i64 {
        if let Some(perf) = self.perf_of(descriptor) {
            return self.perf_ioctl(&perf, request, argument);
        }
        if let Some(file) = self.dri_of(descriptor) {
            return self.dri_ioctl(descriptor, &file, request, argument);
        }
        if let Some((which, _)) = self.device(descriptor) {
            return self.device_ioctl(which, request, argument);
        }
        // FIONBIO: O_NONBLOCK of a pipe or socket (what setblocking of some languages uses)
        if request == 0x5421 && self.file(descriptor).is_some_and(|f| f.pipe.is_some()) {
            let Some(on) = self.take::<4>(argument) else { return EFAULT };
            return self.set_status_flags(descriptor, if on == [0; 4] { 0 } else { 0o4000 });
        }
        // bytes waiting in a pipe
        if request == FIONREAD && self.file(descriptor).is_some_and(|f| f.pipe.is_some()) {
            let waiting = self
                .file(descriptor)
                .and_then(|f| f.pipe.as_ref())
                .map_or(0, |end| if end.write { 0 } else { end.pipe.bytes.lock().len().min(i32::MAX as usize) });
            return self.put(argument, &(waiting as u32).to_le_bytes());
        }
        // the window size and the settings (isatty) are asked on any of the three, the rest only on standard input
        // standard output and error are also not a terminal while the shell collects them (`>`, a pipe)
        let standard = self.stdio.get(descriptor as usize).is_some_and(Option::is_none);
        let copy = self.file(descriptor).is_some_and(|f| super::devfs::is_terminal(&f.path));
        let terminal = (standard || copy) && (descriptor == 0 || crate::console::to_screen());
        if !terminal || (descriptor != 0 && request != TIOCGWINSZ && request != TCGETS) {
            return ENOTTY;
        }
        match request {
            TCGETS if self.accessible(argument, TERMIOS as u64, true) => {
                let termios = (*self.shared.termios.lock()).unwrap_or(DEFAULT_TERMIOS);
                // SAFETY: `accessible` checked that the program's memory at `argument` is mapped and writable
                // for these bytes; the source is a local array.
                usercopy::write_slice(argument, &termios[..TERMIOS]);
                0
            }
            TCSETS..=TCSETSF if self.accessible(argument, TERMIOS as u64, false) => {
                let mut termios = [0u8; TERMIOS];
                // SAFETY: `accessible` checked that the program's memory at `argument` is mapped for these
                // bytes; the destination is a local array.
                usercopy::read_slice(argument, &mut termios[..TERMIOS]);
                let lflag = u32::from_le_bytes([termios[12], termios[13], termios[14], termios[15]]);
                // without ICANON, VMIN 0 means that a read does not wait
                let no_wait = lflag & ICANON == 0 && termios[VMIN] == 0;
                self.shared.tty_off.store(off_from_lflag(lflag), Ordering::Release);
                self.shared.tty_nowait.store(no_wait, Ordering::Release);
                *self.shared.termios.lock() = Some(termios);
                if request == TCSETSF {
                    self.shared.input.lock().clear(); // TCSAFLUSH drops what was typed before
                }
                0
            }
            FIONREAD if self.accessible(argument, 4, true) => {
                let waiting = self.shared.input.lock().len() as u32;
                // SAFETY: `accessible` checked that the 4 bytes at `argument` are mapped and writable; the write
                // is unaligned-safe.
                usercopy::write(argument, waiting);
                0
            }
            TIOCGWINSZ if self.accessible(argument, 8, true) => {
                // the size of the screen the program prints on: its console, or its pane in a mux
                let size = [crate::console::rows() as u16, crate::console::cols() as u16, 0, 0];
                // SAFETY: `accessible` checked that the 8 bytes at `argument` are mapped and writable
                usercopy::write(argument, size);
                0
            }
            TCGETS | TCSETS..=TCSETSF | FIONREAD | TIOCGWINSZ => EFAULT,
            _ => ENOTTY,
        }
    }

    /// SetConsoleMode for the standard input of a Windows program: ENABLE_PROCESSED_INPUT (1) is Ctrl+C
    /// as an interrupt, ENABLE_LINE_INPUT (2) cooked mode, ENABLE_ECHO_INPUT (4) echo, ENABLE_MOUSE_INPUT
    /// (0x10) mouse records besides the key records (ENABLE_WINDOW_INPUT is accepted: the size never changes).
    pub(super) fn set_console_mode(&mut self, mode: u32) {
        self.shared.events.console_mouse(mode & 0x10 != 0);
        let lflag = (mode & 1 != 0) as u32 * ISIG | (mode & 2 != 0) as u32 * ICANON | (mode & 4 != 0) as u32 * ECHO;
        self.shared.tty_off.store(off_from_lflag(lflag), Ordering::Release);
        self.shared.tty_nowait.store(false, Ordering::Release);
    }

    /// SetConsoleCtrlHandler(NULL, TRUE): the program ignores Ctrl+C.
    pub(super) fn ignore_interrupt(&mut self, ignore: bool) {
        self.handlers[2].handler = ignore as u64;
    }
}
