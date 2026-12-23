//! The functions a 32 bit program can import, their stubs and the call into the 64 bit Windows layer.

use super::*;
use crate::process::winapi;

/// A function of KERNEL32: how many 32 bit arguments it takes (it removes them itself) and which of them are
/// addresses (bit n: argument n).
struct Function {
    name: &'static str,
    arguments: u8,
    pointers: u8,
}

const fn f(name: &'static str, arguments: u8, pointers: u8) -> Function {
    Function { name, arguments, pointers }
}

const FUNCTIONS: &[Function] = &[
    f("ExitProcess", 1, 0),
    f("GetStdHandle", 1, 0),
    f("WriteFile", 5, 0b11010),
    f("ReadFile", 5, 0b11010),
    f("WriteConsoleA", 5, 0b01010),
    f("WriteConsoleW", 5, 0b01010),
    f("CreateFileA", 7, 0b0000001),
    f("CreateFileW", 7, 0b0000001),
    f("CloseHandle", 1, 0),
    f("GetFileSize", 2, 0b10),
    f("SetFilePointer", 4, 0b0100),
    f("DeleteFileA", 1, 1),
    f("DeleteFileW", 1, 1),
    f("CreateDirectoryA", 2, 1),
    f("GetCommandLineA", 0, 0),
    f("GetCommandLineW", 0, 0),
    f("GetLastError", 0, 0),
    f("SetLastError", 1, 0),
    f("GetProcessHeap", 0, 0),
    f("HeapAlloc", 3, 0),
    f("HeapFree", 3, 0),
    f("GetTickCount", 0, 0),
    f("QueryPerformanceCounter", 1, 1),
    f("QueryPerformanceFrequency", 1, 1),
    f("GetSystemTimeAsFileTime", 1, 1),
    f("GetCurrentProcessId", 0, 0),
    f("GetCurrentThreadId", 0, 0),
    f("Sleep", 1, 0),
    f("GetModuleHandleA", 1, 1),
];

/// The number of the stub the entry point returns to, and the first one of the functions that are missing.
const RETURN: u32 = u32::MAX;
const MISSING: u32 = 0x1_0000;
/// ERROR_NOT_SUPPORTED
const NOT_SUPPORTED: u32 = 50;
/// FILE_FLAG_OVERLAPPED
const OVERLAPPED: u32 = 0x4000_0000;

/// `mov eax, number; int 0x80; ret n`: the callee removes the arguments (stdcall).
fn code(number: u32, arguments: u8) -> [u8; STUB] {
    let mut code = [0xCC; STUB];
    code[0] = 0xB8;
    code[1..5].copy_from_slice(&number.to_le_bytes());
    code[5..7].copy_from_slice(&[0xCD, 0x80]);
    code[7..10].copy_from_slice(&[0xC2, arguments * 4, 0]);
    code
}

/// What the entry point returns to: `mov ecx, eax` keeps its result for the call.
pub(super) fn exit_stub() -> Vec<u8> {
    let mut stub = alloc::vec![0x89, 0xC1];
    stub.extend_from_slice(&code(RETURN, 0)[..STUB - 2]);
    stub
}

/// The stub of `name` of the DLL `dll`, if it is provided.
pub(super) fn stub(dll: &str, name: &str) -> Option<[u8; STUB]> {
    if !dll.eq_ignore_ascii_case("kernel32.dll") {
        return None;
    }
    let number = FUNCTIONS.iter().position(|f| f.name == name)?;
    Some(code(number as u32, FUNCTIONS[number].arguments))
}

pub(super) fn missing_stub(number: usize) -> [u8; STUB] {
    code(MISSING + number as u32, 0)
}

fn read32(p: &mut Process, address: u64) -> Option<u32> {
    // SAFETY: four readable bytes of the program, checked
    p.accessible(BASE + address, 4, false).then(|| unsafe { ((BASE + address) as *const u32).read_unaligned() })
}

/// Runs the function of stub `number` with the program's stack at `esp`: Ok is its result, Err ends the program.
pub(super) fn call(p: &mut Process, number: u32, esp: u64, returned: u64) -> Result<u64, i32> {
    if number == RETURN {
        return Err(returned as i32);
    }
    let Some(function) = FUNCTIONS.get(number as usize) else {
        let missing = p.win32.as_ref().and_then(|w| w.missing.get(number.wrapping_sub(MISSING) as usize));
        let name = missing.cloned().unwrap_or_default();
        console::print_for(p.output_terminal, &alloc::format!("\nthe Windows function {name} is not implemented\n"));
        return Err(127);
    };
    let mut args = [0u64; 7];
    for (i, value) in args.iter_mut().take(function.arguments as usize).enumerate() {
        let Some(v) = read32(p, esp + 4 + i as u64 * 4) else {
            println!("win32: the stack of the program is gone");
            return Err(255);
        };
        let pointer = function.pointers >> i & 1 != 0 && v != 0;
        *value = v as u64 + if pointer { BASE } else { 0 };
    }
    match function.name {
        "GetModuleHandleA" => {
            let image = p.win32.as_ref().map_or(0, |w| w.image as u64);
            return Ok(if args[0] == 0 { image } else { 0 });
        }
        // the structures of overlapped I/O and of security differ between 32 and 64 bits
        "ReadFile" | "WriteFile" if args[4] != 0 => return Ok(refuse(p, 0)),
        "CreateFileA" | "CreateFileW" => {
            if args[5] as u32 & OVERLAPPED != 0 {
                return Ok(refuse(p, u32::MAX as u64));
            }
            args[3] = 0;
        }
        "CreateDirectoryA" => args[1] = 0,
        _ => {}
    }
    // the fifth and later arguments, where `stack_argument` of the 64 bit layer looks for them
    let rsp = BASE + FRAME;
    for (i, value) in args[4..].iter().enumerate() {
        p.store_qword(rsp + 0x28 + i as u64 * 8, *value);
    }
    let result = winapi::call32(p, rsp, function.name, [args[0], args[1], args[2], args[3]]);
    // LastErrorValue of the 32 bit block, for programs that read it themselves
    let error = p.peek32(BASE + TEB + 0x68);
    p.store_dword(BASE + TEB + 0x34, error);
    result
}

fn refuse(p: &mut Process, result: u64) -> u64 {
    p.set_error(NOT_SUPPORTED);
    result
}
