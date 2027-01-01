//! The clipboard functions of user32 on the clipboard of DerpOS (`crate::clipboard`): text, as `CF_UNICODETEXT` or
//! `CF_TEXT` (UTF-8, which is the code page). Lines end with CRLF in Windows programs and with LF elsewhere.

use super::*;
use crate::clipboard;

const CF_TEXT: u64 = 1;
const CF_OEMTEXT: u64 = 7;
const CF_UNICODETEXT: u64 = 13;
const ERROR_INVALID_PARAMETER: u32 = 87;
const ERROR_CLIPBOARD_NOT_OPEN: u32 = 1418;

fn is_text(format: u64) -> bool {
    matches!(format as u32 as u64, CF_TEXT | CF_OEMTEXT | CF_UNICODETEXT)
}

impl Process {
    /// The text the program's memory holds at `address`, up to its NUL.
    fn clipboard_text(&mut self, format: u64, address: u64) -> Option<String> {
        if format == CF_UNICODETEXT {
            return self.wide_cut(address, clipboard::MOST as u64);
        }
        let mut bytes = Vec::new();
        while bytes.len() < clipboard::MOST {
            let at = self.translate(address.checked_add(bytes.len() as u64)?, false)?;
            // SAFETY: a mapped byte of the program, seen through the physical map
            match unsafe { (at as *const u8).read() } {
                0 => break,
                byte => bytes.push(byte),
            }
        }
        Some(String::from_utf8_lossy(&bytes).into_owned())
    }

    /// Memory of the program that holds the clipboard's text in `format`. One block for each encoding, used again
    /// while the text fits and doubled when not: however often a program asks, it costs no more.
    fn clipboard_data(&mut self, format: u64) -> u64 {
        let Some(text) = clipboard::get() else { return 0 };
        let text = text.replace("\r\n", "\n").replace('\n', "\r\n");
        let wide = format == CF_UNICODETEXT;
        let bytes: Vec<u8> = if wide {
            text.encode_utf16().chain([0]).flat_map(u16::to_le_bytes).collect()
        } else {
            text.bytes().chain([0]).collect()
        };
        let (mut address, mut room) = self.winx.clipboard_copies[usize::from(wide)];
        if address == 0 || room < bytes.len() as u64 {
            room = (bytes.len() as u64).next_power_of_two();
            address = self.heap_alloc(room);
            if address == 0 {
                return 0;
            }
            self.winx.clipboard_copies[usize::from(wide)] = (address, room);
        }
        self.store_qword(address - 16, bytes.len() as u64); // GlobalSize
        if self.copy_out(address, &bytes).is_err() {
            return 0;
        }
        address
    }

    fn clipboard_open(&mut self) -> bool {
        let open = self.winx.clipboard_open;
        if !open {
            self.set_error(ERROR_CLIPBOARD_NOT_OPEN);
        }
        open
    }
}

pub(super) fn call(p: &mut Process, _rsp: u64, name: &str, a: [u64; 4]) -> Done {
    let answer = match name {
        "OpenClipboard" => {
            p.winx.clipboard_open = true;
            1
        }
        "CloseClipboard" => u64::from(core::mem::take(&mut p.winx.clipboard_open)),
        "EmptyClipboard" => {
            if !p.clipboard_open() {
                return Done::Return(0);
            }
            clipboard::set(String::new());
            1
        }
        "SetClipboardData" => {
            let (format, address) = (a[0] as u32 as u64, a[1]);
            if !p.clipboard_open() {
                return Done::Return(0);
            }
            // other formats are the program's own: taken, and seen by nobody else
            if !is_text(format) {
                return Done::Return(address);
            }
            match (address != 0).then(|| p.clipboard_text(format, address)).flatten() {
                Some(text) => {
                    clipboard::set(text.replace("\r\n", "\n"));
                    address
                }
                None => {
                    p.set_error(ERROR_INVALID_PARAMETER);
                    0
                }
            }
        }
        "GetClipboardData" => {
            let format = a[0] as u32 as u64;
            if !p.clipboard_open() || !is_text(format) {
                return Done::Return(0);
            }
            p.clipboard_data(format)
        }
        "IsClipboardFormatAvailable" => u64::from(is_text(a[0]) && clipboard::get().is_some()),
        "CountClipboardFormats" => {
            if clipboard::get().is_some() {
                3
            } else {
                0
            }
        }
        "EnumClipboardFormats" => match (clipboard::get(), a[0] as u32 as u64) {
            (Some(_), 0) => CF_UNICODETEXT,
            (Some(_), CF_UNICODETEXT) => CF_TEXT,
            (Some(_), CF_TEXT) => CF_OEMTEXT,
            _ => 0,
        },
        "GetClipboardSequenceNumber" => clipboard::generation() & 0xFFFF_FFFF,
        _ => return Done::Next,
    };
    Done::Return(answer)
}
