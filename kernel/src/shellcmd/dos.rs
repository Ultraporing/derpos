//! `dos <program.com|.exe> [arguments]`: runs a DOS program in a real mode guest (docs: vm/dos).

use super::dosgfx::{self, Gfx};
use crate::efi;
use crate::files::Files;
use crate::fs::{FileSystem, Kind};
use crate::input::{KeyEvent, Mods, Source};
use crate::session::{Right, policy};
use crate::vm::dos::{self, GuestKey, Host, fileio::Found};
use crate::{console, input, println, script, task};
use alloc::boxed::Box;
use alloc::collections::VecDeque;
use alloc::string::String;
use alloc::vec::Vec;

struct Shell<'a> {
    files: &'a mut Files,
    /// Drive A: (read only), if the user gave a volume.
    floppy: Option<Box<dyn FileSystem>>,
    raw: Option<crate::part::Volume>,
    /// Drive D: (a CD or its image), read only.
    cd: Option<Box<dyn FileSystem>>,
    stopped: bool,
    /// Offer the DPMI host (`-p`).
    dpmi: bool,
    gfx: Gfx,
    title: String,
    /// The program uses the mouse driver: pointer reports come to the queue of its console.
    pointing: bool,
    /// The mouse of the text console since the last look, and the buttons held.
    mouse: (i32, i32),
    buttons: u8,
    shown: u8,
    tablet: Option<(u16, u16)>,
    /// The machine's channel of the kernel mixer while it makes sound.
    audio: Option<crate::hda::Stream>,
    /// The user allowed the program to record from the microphone (`-m`).
    microphone: bool,
    recorder: Option<crate::hda::Recorder>,
}

impl Shell<'_> {
    fn pointer(&mut self, report: input::MouseEvent) {
        let (mut dx, mut dy) = (report.dx, report.dy);
        if let Some((x, y)) = report.absolute {
            // a tablet: the change of its position, in pixels of a 1280x800 screen
            if let Some((px, py)) = self.tablet.replace((x, y)) {
                dx += (i32::from(x) - i32::from(px)) * 1280 / 0xFFFF;
                dy += (i32::from(y) - i32::from(py)) * 800 / 0xFFFF;
            }
        }
        self.mouse.0 += dx;
        self.mouse.1 += dy;
        self.buttons = report.buttons;
    }
}

impl Host for Shell<'_> {
    fn write(&mut self, bytes: &[u8]) {
        // DOS text: CR LF, backspace and tab act on the console; other control characters and the upper half
        // of the character set are shown as '?'
        let mut text = String::new();
        for &b in bytes {
            match b {
                b'\n' => text.push('\n'),
                b'\t' => text.push_str("    "),
                8 => {
                    console::print_str(&core::mem::take(&mut text));
                    console::erase(1);
                }
                32..=126 => text.push(b as char),
                b'\r' | 7 | 0 => {}
                _ => text.push('?'),
            }
        }
        console::print_str(&text);
    }

    fn poll_key(&mut self) -> Option<GuestKey> {
        if self.gfx.has_window() {
            return self.gfx.poll();
        }
        loop {
            let event = input::script::next()
                .map(|c| input::Event::Key(typed_key(c)))
                .or_else(|| input::next_event(input::console_target()))?;
            let key = match event {
                input::Event::Key(key) => key,
                input::Event::Mouse(report) => {
                    self.pointer(report);
                    continue;
                }
            };
            if key.typed() == Some('\x03') {
                self.stopped = true; // Ctrl+C
                return None;
            }
            if let Some(guest) = guest_key(&key) {
                return Some(guest);
            }
        }
    }

    fn poll_mouse(&mut self) -> Option<(i32, i32, u8)> {
        if self.gfx.has_window() {
            return self.gfx.take_mouse();
        }
        let moved = core::mem::take(&mut self.mouse);
        (moved != (0, 0) || self.buttons != self.shown).then(|| {
            self.shown = self.buttons;
            (moved.0, moved.1, self.buttons)
        })
    }

    fn use_mouse(&mut self) {
        if !core::mem::replace(&mut self.pointing, true) {
            input::want_pointer(input::console_target(), true);
            crate::gui::report("gui: a DOS program reads the mouse"); // tests move it after this line
        }
    }

    fn idle(&mut self) {
        task::wait(crate::process::background_key(), 1);
    }

    fn audio_start(&mut self) -> bool {
        if self.audio.is_none() {
            self.audio = crate::hda::Stream::open(crate::hda::Class::Dos, crate::hda::mixer::RATE).ok();
        }
        self.audio.is_some()
    }

    fn audio_room(&mut self) -> usize {
        self.audio.as_ref().map_or(0, |s| s.room())
    }

    fn audio_push(&mut self, frames: &[i16]) {
        if let Some(s) = &self.audio {
            s.push(frames);
        }
    }

    fn audio_stop(&mut self) {
        if let Some(s) = self.audio.take() {
            s.drain();
        }
    }

    fn record_start(&mut self) -> bool {
        if !self.microphone || self.recorder.is_some() {
            return self.recorder.is_some();
        }
        match crate::hda::Recorder::start() {
            Ok(recorder) => {
                println!("dos: RECORDING from the microphone");
                self.recorder = Some(recorder);
                true
            }
            Err(e) => {
                println!("dos: no recording: {e}");
                false
            }
        }
    }

    fn record_take(&mut self, samples: &mut VecDeque<i16>) {
        let mut stereo = Vec::new();
        if let Some(recorder) = self.recorder.as_mut() {
            recorder.take(&mut stereo, 8192);
        }
        samples.extend(stereo.chunks_exact(2).map(|f| ((f[0] as i32 + f[1] as i32) / 2) as i16));
    }

    fn record_stop(&mut self) {
        if self.recorder.take().is_some() {
            println!("dos: recording stopped");
        }
    }

    fn dpmi(&mut self) -> bool {
        self.dpmi
    }

    fn has_cd(&mut self) -> bool {
        self.cd.is_some()
    }

    fn floppy_sectors(&mut self) -> u64 {
        self.raw.as_ref().map_or(0, |v| v.sectors)
    }

    fn read_floppy(&mut self, lba: u64, out: &mut [u8]) -> bool {
        self.raw.as_ref().is_some_and(|v| v.read(lba, out).is_ok())
    }

    fn read_file(&mut self, path: &str) -> Option<Vec<u8>> {
        if let Some(rest) = path.strip_prefix("D:") {
            return self.cd.as_mut()?.read_file(rest).ok();
        }
        match path.strip_prefix("A:") {
            Some(rest) => self.floppy.as_mut()?.read_file(rest).ok(),
            None => self.files.read(path).ok(),
        }
    }

    fn write_file(&mut self, path: &str, data: &[u8]) -> bool {
        self.files.write(path, data).is_ok()
    }

    fn remove_file(&mut self, path: &str) -> bool {
        self.files.remove_entry(path).is_ok()
    }

    fn make_dir(&mut self, path: &str) -> bool {
        self.files.make_dir(path).is_ok()
    }

    fn rename(&mut self, from: &str, to: &str) -> bool {
        self.files.move_any(from, to).is_ok()
    }

    fn list_dir(&mut self, path: &str) -> Option<Vec<Found>> {
        let entries = if let Some(rest) = path.strip_prefix("D:") {
            self.cd.as_mut()?.list(rest).ok()?
        } else {
            match path.strip_prefix("A:") {
                Some(rest) => self.floppy.as_mut()?.list(rest).ok()?,
                None => self.files.list_dir(path).ok()?,
            }
        };
        Some(
            entries
                .into_iter()
                .filter_map(|e| {
                    let name = e.name.to_ascii_uppercase();
                    let (stem, ext) = name.rsplit_once('.').unwrap_or((&name, ""));
                    // only names that fit 8.3, as DOS programs cannot hold others
                    (stem.len() <= 8 && ext.len() <= 3 && !stem.is_empty() && name.is_ascii()).then_some(Found {
                        name,
                        size: e.size.min(u32::MAX.into()) as u32,
                        directory: matches!(e.kind, Kind::Directory),
                    })
                })
                .collect(),
        )
    }

    fn graphics(&mut self, on: bool, width: usize, height: usize) -> Result<(), &'static str> {
        if on {
            self.gfx.start(&self.title, width, height)
        } else {
            self.gfx.end();
            Ok(())
        }
    }

    fn graphics_limit(&mut self) -> (usize, usize) {
        dosgfx::limit()
    }

    fn show(&mut self, width: usize, height: usize, rgb: &[u32]) {
        self.gfx.show(width, height, rgb);
    }

    fn print(&mut self, text: &str) {
        console::print_str(text);
    }

    fn stop(&mut self) -> bool {
        if self.gfx.stopped {
            return true;
        }
        // Ctrl+C is seen when the keys are read (`poll_key`), which the machine does at every look at the guest
        self.stopped || script::interrupted()
    }
}

/// The place of a batch file among the words of `dos`: the first word that is not an option (`-p`, `-m`, `-a x`,
/// `-d x`).
fn batch_at(words: &[String]) -> Option<usize> {
    let mut at = 0;
    while at < words.len() {
        match words[at].as_str() {
            "-p" | "-m" => at += 1,
            "-a" | "-d" => at += 2,
            word => return super::batchrun::is_batch(word).then_some(at),
        }
    }
    None
}

pub fn dos(args: &str, files: &mut Files, runtime: &efi::RuntimeServices) {
    files.for_program(|files| dos_session(args, files, runtime));
}

fn dos_session(args: &str, files: &mut Files, runtime: &efi::RuntimeServices) {
    let mut words = crate::pipe::words(args);
    // a batch file: its programs run one by one with the options given before it
    if let Some(at) = batch_at(&words) {
        let level = super::batchrun::run_batch(&words[at], &words[at + 1..], &words[..at], runtime, files, 0);
        script::set_status(level);
        return;
    }
    // `dos -a <volume> program`: the volume (a floppy image or disk from lsblk) is drive A:, read only
    let mut floppy = None;
    let mut claims = Vec::new(); // of the drives, until the program ends
    let mut raw = None;
    let mut cd = None;
    let mut dpmi = false;
    let mut microphone = false;
    while let Some(option) = words.first().filter(|w| *w == "-p" || *w == "-m") {
        match option.as_str() {
            "-p" => dpmi = true,
            _ => microphone = true,
        }
        words.remove(0);
    }
    if microphone && !policy::refuse_unless(Right::Audio) {
        return;
    }
    // `-d <volume>`: a CD or its image is drive D:
    while words.len() >= 3 && (words[0] == "-a" || words[0] == "-d") {
        match files.open_drive(&words[1]) {
            Ok((fs, claim)) if words[0] == "-a" => {
                claims.push(claim);
                floppy = Some(fs);
                raw = files.volume_named(&words[1]);
            }
            Ok((fs, claim)) => {
                claims.push(claim);
                cd = Some(fs);
            }
            Err(e) => {
                println!("dos: {}: {e}", words[1]);
                script::fail();
                return;
            }
        }
        words.drain(..2);
    }
    let Some(program) = words.first() else {
        println!("usage: dos [-p] [-m] [-a <floppy>] [-d <cd>] <program.com|program.exe|file.bat> [arguments]");
        script::fail();
        return;
    };
    if let Err(e) = crate::vm::available() {
        println!("dos: {e}");
        script::fail();
        return;
    }
    let data = match files.read(program) {
        Ok(data) => data,
        Err(e) => {
            println!("dos: {program}: {e}");
            script::fail();
            return;
        }
    };
    let rest: String = words[1..].join(" ");
    let name = program.rsplit(['/', '\\']).next().unwrap_or(program);
    // the PS/2 mouse reports only while somebody wants it: in the text console that is the program
    let console_mouse = !crate::gui::active();
    if console_mouse {
        crate::gui::mouse::enable();
    }
    let result = dos::run(
        Shell {
            files,
            floppy,
            raw,
            cd,
            stopped: false,
            dpmi,
            gfx: Gfx::default(),
            pointing: false,
            mouse: (0, 0),
            buttons: 0,
            shown: 0,
            tablet: None,
            audio: None,
            microphone,
            recorder: None,
            title: alloc::format!("DOS: {name}"),
        },
        &data,
        name,
        &rest,
    );
    input::want_pointer(input::console_target(), false);
    if console_mouse {
        crate::gui::mouse::disable();
    }
    match result {
        Ok(0) => println!(""),
        Ok(code) => {
            println!("\ndos: exit code {code}");
            script::set_status(code as i32);
        }
        Err(e) => {
            println!("\ndos: {e}");
            script::fail();
        }
    }
}

/// A character from a script as a key press.
fn typed_key(c: char) -> KeyEvent {
    KeyEvent { source: Source::Serial, code: 0, key: c, pressed: true, repeat: false, mods: Mods::NONE }
}

/// The scan code (set 1) and whether it is an 0xE0 key, for the keys that matter to DOS programs.
fn scan_of(key: &KeyEvent) -> Option<(u8, bool)> {
    use crate::text::*;
    let by_char = match key.key {
        UP => Some((0x48, true)),
        DOWN => Some((0x50, true)),
        LEFT => Some((0x4B, true)),
        RIGHT => Some((0x4D, true)),
        HOME => Some((0x47, true)),
        END => Some((0x4F, true)),
        PAGE_UP => Some((0x49, true)),
        PAGE_DOWN => Some((0x51, true)),
        INSERT => Some((0x52, true)),
        DELETE => Some((0x53, true)),
        _ => None,
    };
    if by_char.is_some() {
        return by_char;
    }
    match key.source {
        Source::Ps2 => Some((key.code as u8, key.code > 0xFF)),
        Source::Usb => match key.code {
            0xE0 | 0xE4 => Some((0x1D, key.code == 0xE4)),
            0xE1 => Some((0x2A, false)),
            0xE5 => Some((0x36, false)),
            0xE2 | 0xE6 => Some((0x38, key.code == 0xE6)),
            0x3A..=0x43 => Some((0x3B + (key.code - 0x3A) as u8, false)), // F1 to F10
            0x44 => Some((0x57, false)),
            0x45 => Some((0x58, false)),
            code => crate::keymap::usage_to_scancode(code as u8).map(|s| (s, false)),
        },
        Source::Serial => match key.key {
            c if c.is_ascii() && c != '\0' => Some((scan_for_ascii(c as u8), false)),
            _ => None,
        },
    }
}

pub(super) fn scan_for_ascii(c: u8) -> u8 {
    const ROWS: [(&[u8], u8); 3] = [(b"qwertyuiop", 0x10), (b"asdfghjkl", 0x1E), (b"zxcvbnm", 0x2C)];
    let lower = c.to_ascii_lowercase();
    for (row, first) in ROWS {
        if let Some(at) = row.iter().position(|&k| k == lower) {
            return first + at as u8;
        }
    }
    match c {
        b'1'..=b'9' => 2 + (c - b'1'),
        b'0' => 11,
        b'\r' | b'\n' => 0x1C,
        27 => 1,
        b' ' => 0x39,
        8 => 0x0E,
        b'\t' => 0x0F,
        _ => 0,
    }
}

fn guest_key(key: &KeyEvent) -> Option<GuestKey> {
    let (scan, extended) = scan_of(key)?;
    let ascii = match key.key {
        '\n' => b'\r',
        c if c.is_ascii() && c != '\0' => c as u8,
        _ => 0,
    };
    Some(GuestKey { ascii, scan, extended, pressed: key.pressed })
}
