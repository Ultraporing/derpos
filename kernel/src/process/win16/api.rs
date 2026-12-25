//! The functions of KERNEL, USER and GDI a 16 bit program can import, by ordinal or name. Each has a thunk in a code
//! segment of its own: `mov eax, index; int 0x80; retf <argument bytes>` (Pascal convention: the callee removes the
//! arguments). `int 0x80` reaches `call`, which reads the arguments at SS:SP through the program's descriptors.
//!
//! A function that runs a window procedure does not call it from the kernel: it pushes the arguments and a return
//! address into the thunk on the program's stack and goes on at the procedure (`Call::enter`), which returns to the
//! thunk's `retf`. So messages nest only as deep as the program's stack.

use super::*;
use alloc::format;
use alloc::string::String;

pub(super) type Run = fn(&mut Call) -> Option<u32>;

pub(super) struct Function {
    module: &'static str,
    ordinal: u16,
    name: &'static str,
    arguments: u16,
    run: Run,
}

pub(super) const fn function(
    module: &'static str,
    ordinal: u16,
    name: &'static str,
    arguments: u16,
    run: Run,
) -> Function {
    Function { module, ordinal, name, arguments, run }
}

fn functions() -> impl Iterator<Item = &'static Function> {
    [kernel::API, memory::API, user::API, messages::API, gdi::API, format::API, resources::API, menus::API]
        .into_iter()
        .chain([controls::API, dialog::API])
        .flatten()
}

/// Imports that are numbers, not functions.
const CONSTANTS: &[(u16, &str, u16)] = &[(113, "__AHSHIFT", 3), (114, "__AHINCR", 8), (178, "__WINFLAGS", 0x0413)];

/// The thunk segment: every thunk, and the calls `DOS3Call` makes with its `int 21h`.
pub const THUNK_BYTES: usize = 16;
/// The longest string a function reads.
const TEXT_LIMIT: usize = 1024;

#[derive(Clone, Copy)]
pub(super) enum Name<'a> {
    Ordinal(u16),
    Text(&'a [u8]),
}

/// The selector and offset an import of `module` stands for.
pub(super) fn import(module: &[u8], name: Name, thunks: u16) -> Result<(u16, u16), &'static str> {
    let is = |text: &str| match name {
        Name::Text(n) => n.eq_ignore_ascii_case(text.as_bytes()),
        Name::Ordinal(_) => false,
    };
    if module == b"KERNEL"
        && let Some(c) = CONSTANTS.iter().find(|c| is(c.1) || matches!(name, Name::Ordinal(n) if n == c.0))
    {
        return Ok((0, c.2));
    }
    let found = functions().position(|f| {
        f.module.as_bytes() == module
            && match name {
                Name::Ordinal(n) => f.ordinal == n,
                Name::Text(_) => is(f.name),
            }
    });
    match found {
        Some(index) => Ok((thunks, (index * THUNK_BYTES) as u16)),
        None => Err(missing(module, name)),
    }
}

fn missing(module: &[u8], name: Name) -> &'static str {
    // the names are the file's: nothing in them may reach the terminal as a control sequence
    let clean = |text: &[u8]| -> String {
        text.iter().filter(|b| matches!(b, b' '..=b'~')).take(64).map(|&b| b as char).collect()
    };
    let which = match name {
        Name::Ordinal(n) => format!("{n}"),
        Name::Text(t) => clean(t),
    };
    println!("win16: {}.{which} is imported but not provided", clean(module));
    "the program imports a function DerpOS does not provide"
}

/// The code of the thunk segment. A thunk is 16 bytes: the call, its `retf`, and where a window procedure run by the
/// function returns to (`Call::enter`): `pop ax; xor dx, dx; jmp` to the `retf` for a value of the function's own, or
/// `mov bx, ax; jmp` to the start for a function that is called again.
pub fn thunks() -> Vec<u8> {
    let count = functions().count();
    let mut code = alloc::vec![0xCCu8; count * THUNK_BYTES];
    for (i, f) in functions().enumerate() {
        let index = (i as u32).to_le_bytes();
        let arguments = f.arguments.to_le_bytes();
        #[rustfmt::skip]
        let mut thunk = [
            0x66, 0xB8, index[0], index[1], index[2], index[3], // mov eax, index
            0xCD, 0x80,                                         // int 0x80
            0xCA, arguments[0], arguments[1],                   // retf n
            0x58,                                               // pop ax
            0x31, 0xD2,                                         // xor dx, dx
            0xEB, 0xF8,                                         // jmp to the retf
        ];
        if f.module == "USER" && dialog::loops(f.ordinal) {
            thunk[11..].copy_from_slice(&[0x89, 0xC3, 0xEB, 0xF1, 0xCC]); // mov bx, ax; jmp to the mov eax
        }
        // DOS3Call: the DOS call itself, then the plain return
        if f.module == "KERNEL" && f.ordinal == kernel::DOS3CALL {
            thunk[..11].copy_from_slice(&[0xCD, 0x21, 0xCB, 0x90, 0x90, 0x90, 0x90, 0x90, 0x90, 0x90, 0x90]);
        }
        code[i * THUNK_BYTES..(i + 1) * THUNK_BYTES].copy_from_slice(&thunk);
    }
    code
}

/// The registers a function may set besides DX:AX.
#[derive(Clone, Copy, Default)]
pub(super) struct Registers {
    pub bx: u16,
    pub cx: u16,
    pub si: u16,
    pub di: u16,
    pub es: u16,
}

/// A window procedure to run before the call returns.
pub(super) struct Enter {
    pub procedure: Far,
    /// Window, message, wparam and lparam.
    pub message: (u16, u16, u16, u32),
    /// What the call returns afterwards; None: what the procedure returns.
    pub result: Option<u16>,
    /// The function is called again when the procedure has returned, with its result in BX.
    pub again: bool,
}

impl Enter {
    pub fn new(procedure: Far, message: (u16, u16, u16, u32), result: Option<u16>) -> Enter {
        Enter { procedure, message, result, again: false }
    }

    pub fn again(procedure: Far, message: (u16, u16, u16, u32)) -> Enter {
        Enter { procedure, message, result: None, again: true }
    }
}

/// A call that is being served: the program and its stack.
pub(super) struct Call<'a> {
    pub process: &'a mut Process,
    pub ss: u16,
    pub sp: u32,
    pub registers: Registers,
    pub enter: Option<Enter>,
}

/// A far pointer of the program.
#[derive(Clone, Copy, Default, PartialEq)]
pub(super) struct Far {
    pub segment: u16,
    pub offset: u16,
}

impl Far {
    pub fn from(value: u32) -> Far {
        Far { segment: (value >> 16) as u16, offset: value as u16 }
    }
}

impl Call<'_> {
    /// The word `at` bytes above the return address: the last argument is at 0.
    pub fn word(&mut self, at: u32) -> Option<u16> {
        // above the thunk's far return address
        let offset = self.sp.checked_add(4 + at)?;
        let address = self.process.segment_address(self.ss, offset, 2, false)?;
        // SAFETY: two bytes of the program's readable memory, checked
        Some(unsafe { (address as *const u16).read_unaligned() })
    }

    pub fn long(&mut self, at: u32) -> Option<u32> {
        Some(self.word(at)? as u32 | (self.word(at + 2)? as u32) << 16)
    }

    pub fn far(&mut self, at: u32) -> Option<Far> {
        Some(Far::from(self.long(at)?))
    }

    /// The bytes of a string up to its NUL, which has to be inside the segment.
    pub fn string(&mut self, at: Far) -> Option<Vec<u8>> {
        self.process.win16_string(at, TEXT_LIMIT)
    }

    /// The string as text; a null pointer is empty.
    pub fn text(&mut self, at: Far) -> Option<String> {
        if at == Far::default() {
            return Some(String::new());
        }
        Some(self.string(at)?.iter().map(|&b| b as char).filter(|&c| c >= ' ' || c == '\n' || c == '\t').collect())
    }

    pub fn read<const N: usize>(&mut self, at: Far) -> Option<[u8; N]> {
        let address = self.process.segment_address(at.segment, at.offset as u32, N, false)?;
        let mut data = [0u8; N];
        // SAFETY: the program's readable memory (checked), into the kernel's own array
        unsafe { core::ptr::copy_nonoverlapping(address as *const u8, data.as_mut_ptr(), N) };
        Some(data)
    }

    pub fn write(&mut self, at: Far, data: &[u8]) -> Option<()> {
        self.process.win16_write(at, data)
    }

    pub fn print(&mut self, line: &[u8]) {
        let line: Vec<u8> = line.iter().copied().filter(|&b| b >= 32 || b == b'\n' || b == b'\t').collect();
        let console = self.process.stdio[1].is_none();
        self.process.write_data(1, line, console);
    }

    /// Lets the program's procedure handle a message before the call returns.
    pub fn enter(&mut self, enter: Enter) {
        self.enter = Some(enter);
    }
}

/// Runs function `index`; returns DX:AX, or None if the program has to end (bad call or bad argument).
pub(super) fn call(call: &mut Call, index: u32) -> Option<u32> {
    let function = functions().nth(index as usize)?;
    (function.run)(call)
}
