//! `dos <program.com|.exe> [arguments]`: runs a DOS program in a real mode guest (docs: vm/dos).

use crate::files::Files;
use crate::vm::dos::{self, Host};
use crate::{console, input, println, script, task};
use alloc::string::String;
use alloc::vec::Vec;

struct Shell<'a> {
    files: &'a mut Files,
    stopped: bool,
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

    fn key(&mut self, wait: bool) -> Option<(u8, u8)> {
        loop {
            let typed = input::script::next().or_else(|| input::next_char(input::Target::CONSOLE));
            match typed {
                Some('\x03') => {
                    self.stopped = true;
                    return None;
                }
                Some(c) => return Some(dos::key_pair(c)),
                None if !wait => return None,
                None => task::wait(crate::process::background_key(), 1),
            }
            if self.stopped {
                return None;
            }
        }
    }

    fn read_file(&mut self, path: &str) -> Option<Vec<u8>> {
        self.files.read(path).ok()
    }

    fn stop(&mut self) -> bool {
        // the keys are read now and then so that Ctrl+C is seen by a program that never asks for one
        if let Some('\x03') = input::next_char(input::Target::CONSOLE) {
            self.stopped = true;
        }
        self.stopped || script::interrupted()
    }
}

pub fn dos(args: &str, files: &mut Files) {
    let words = crate::pipe::words(args);
    let Some(program) = words.first() else {
        println!("usage: dos <program.com|program.exe> [arguments]");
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
    match dos::run(Shell { files, stopped: false }, &data, name, &rest) {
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
