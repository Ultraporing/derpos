//! The functions of KERNEL and USER a 16 bit program can import, by ordinal. Each has a thunk in a code segment of
//! its own: `mov eax, index; int 0x80; retf <argument bytes>` (Pascal convention: the callee removes the
//! arguments). `int 0x80` reaches `call`, which reads the arguments at SS:SP through the program's descriptors.

use super::*;
use alloc::format;

struct Function {
    module: &'static [u8],
    ordinal: u16,
    arguments: u16,
    run: fn(&mut Call) -> Option<u32>,
}

const fn function(module: &'static [u8], ordinal: u16, arguments: u16, run: fn(&mut Call) -> Option<u32>) -> Function {
    Function { module, ordinal, arguments, run }
}

const API: &[Function] = &[
    function(b"KERNEL", 1, 2, fatal_exit),
    function(b"KERNEL", 3, 0, get_version),
    function(b"KERNEL", 88, 8, string_copy),
    function(b"KERNEL", 90, 4, string_length),
    function(b"KERNEL", 115, 4, debug_string),
    function(b"USER", 1, 12, message_box),
];

pub const THUNK_BYTES: usize = 16;
/// The longest string a function reads.
const TEXT_LIMIT: usize = 1024;

/// The offset in the thunk segment of an imported function.
pub fn find(module: &[u8], ordinal: u16) -> Option<u16> {
    let index = API.iter().position(|f| f.module == module && f.ordinal == ordinal)?;
    Some((index * THUNK_BYTES) as u16)
}

pub fn missing(module: &[u8], ordinal: u16) -> &'static str {
    // the name is the file's: nothing in it may reach the terminal as a control sequence
    let name: alloc::string::String = module.iter().filter(|b| matches!(b, b' '..=b'~')).map(|&b| b as char).collect();
    println!("win16: {name}.{ordinal} is imported but not provided");
    "the program imports a function DerpOS does not provide"
}

/// The code of the thunk segment.
pub fn thunks() -> Vec<u8> {
    let mut code = alloc::vec![0xCCu8; API.len() * THUNK_BYTES];
    for (i, f) in API.iter().enumerate() {
        let index = (i as u32).to_le_bytes();
        let arguments = f.arguments.to_le_bytes();
        #[rustfmt::skip]
        let thunk = [
            0x66, 0xB8, index[0], index[1], index[2], index[3], // mov eax, index
            0xCD, 0x80,                                         // int 0x80
            0xCA, arguments[0], arguments[1],                   // retf n
        ];
        code[i * THUNK_BYTES..i * THUNK_BYTES + thunk.len()].copy_from_slice(&thunk);
    }
    code
}

/// A call that is being served: the program and its stack.
struct Call<'a> {
    process: &'a mut Process,
    ss: u16,
    sp: u32,
}

/// A far pointer of the program.
#[derive(Clone, Copy)]
struct Far {
    segment: u16,
    offset: u16,
}

impl Call<'_> {
    /// The word `at` bytes above the return address: the last argument is at 0.
    fn word(&mut self, at: u32) -> Option<u16> {
        // above the thunk's far return address
        let offset = self.sp.checked_add(4 + at)?;
        let address = self.process.segment_address(self.ss, offset, 2, false)?;
        // SAFETY: two bytes of the program's readable memory, checked
        Some(unsafe { (address as *const u16).read_unaligned() })
    }

    fn far(&mut self, at: u32) -> Option<Far> {
        Some(Far { offset: self.word(at)?, segment: self.word(at + 2)? })
    }

    /// The bytes of a string up to its NUL, which has to be inside the segment.
    fn string(&mut self, at: Far) -> Option<Vec<u8>> {
        let mut text = Vec::new();
        for i in 0..TEXT_LIMIT as u32 {
            let address = self.process.segment_address(at.segment, at.offset as u32 + i, 1, false)?;
            // SAFETY: a byte of the program's readable memory, checked
            match unsafe { *(address as *const u8) } {
                0 => return Some(text),
                b => text.push(b),
            }
        }
        None
    }

    fn print(&mut self, line: &[u8]) {
        let line: Vec<u8> = line.iter().copied().filter(|&b| b >= 32 || b == b'\n' || b == b'\t').collect();
        let console = self.process.stdio[1].is_none();
        self.process.write_data(1, line, console);
    }
}

fn fatal_exit(call: &mut Call) -> Option<u32> {
    let code = call.word(0)?;
    call.print(format!("FatalExit({code})\n").as_bytes());
    None
}

fn get_version(_: &mut Call) -> Option<u32> {
    Some(0x0500_0A03) // Windows 3.10 on DOS 5.0
}

fn string_copy(call: &mut Call) -> Option<u32> {
    let (from, to) = (call.far(0)?, call.far(4)?);
    let mut text = call.string(from)?;
    text.push(0);
    let address = call.process.segment_address(to.segment, to.offset as u32, text.len(), true)?;
    // SAFETY: the range is the program's writable memory (checked), `text` is the kernel's own
    unsafe { core::ptr::copy_nonoverlapping(text.as_ptr(), address as *mut u8, text.len()) };
    Some((to.segment as u32) << 16 | to.offset as u32)
}

fn string_length(call: &mut Call) -> Option<u32> {
    let text = call.far(0)?;
    Some(call.string(text)?.len() as u32)
}

fn debug_string(call: &mut Call) -> Option<u32> {
    let text = call.far(0)?;
    let text = call.string(text)?;
    call.print(&text);
    Some(0)
}

/// MessageBox(window, text, caption, type): there are no 16 bit windows yet, the text goes to the output.
fn message_box(call: &mut Call) -> Option<u32> {
    let (caption, text) = (call.far(2)?, call.far(6)?);
    let (caption, text) = (call.string(caption)?, call.string(text)?);
    let mut line = b"MessageBox [".to_vec();
    line.extend_from_slice(&caption);
    line.extend_from_slice(b"]: ");
    line.extend_from_slice(&text);
    line.push(b'\n');
    call.print(&line);
    Some(1) // IDOK
}

/// Runs function `index`; returns DX:AX, or None if the program has to end (bad call or bad argument).
pub(super) fn call(process: &mut Process, index: u32, ss: u16, sp: u32) -> Option<u32> {
    let function = API.get(index as usize)?;
    (function.run)(&mut Call { process, ss, sp })
}
