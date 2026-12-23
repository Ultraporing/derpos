//! The stubs of the imports of a 32 bit program and the call into the 64 bit Windows layer.

use super::table::FUNCTIONS;
use super::*;
use crate::process::winapi;

/// The number of the stub the entry point returns to, and the first one of the functions that are missing.
const RETURN: u32 = u32::MAX;
const MISSING: u32 = 0x1_0000;
/// ERROR_NOT_SUPPORTED
pub(super) const NOT_SUPPORTED: u32 = 50;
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
    let mut args = [0u64; 8];
    for (i, value) in args.iter_mut().take(function.arguments as usize).enumerate() {
        let Some(v) = read32(p, esp + 4 + i as u64 * 4) else {
            println!("win32: the stack of the program is gone");
            return Err(255);
        };
        let pointer = function.pointers >> i & 1 != 0 && v != 0;
        *value = v as u64 + if pointer { BASE } else { 0 };
    }
    if let Some(answer) = local::call(p, function.name, &args) {
        keep_error(p);
        return answer;
    }
    match function.name {
        // the structures of overlapped I/O and of security differ between 32 and 64 bits
        "ReadFile" | "WriteFile" if args[4] != 0 => return Ok(refuse(p, 0)),
        "CreateFileA" | "CreateFileW" => {
            if args[5] as u32 & OVERLAPPED != 0 {
                return Ok(refuse(p, u32::MAX as u64));
            }
            args[3] = 0;
        }
        "CreateDirectoryA" => args[1] = 0,
        // (handle, distance low, distance high, &position, method)
        "SetFilePointerEx" => args = [args[0], args[1] | args[2] << 32, args[3], args[4], 0, 0, 0, 0],
        // the program's own file may be asked for by its base
        "GetModuleFileNameW" if p.win32.as_ref().is_some_and(|w| w.image as u64 == args[0]) => args[0] = 0,
        _ => {}
    }
    // the fifth and later arguments, where `stack_argument` of the 64 bit layer looks for them
    let rsp = BASE + FRAME;
    for (i, value) in args[4..].iter().enumerate() {
        p.store_qword(rsp + 0x28 + i as u64 * 8, *value);
    }
    let result = winapi::call32(p, rsp, function.name, [args[0], args[1], args[2], args[3]]);
    keep_error(p);
    result
}

/// LastErrorValue of the 32 bit block, for programs that read it themselves.
fn keep_error(p: &mut Process) {
    let error = p.peek32(BASE + TEB + 0x68);
    p.store_dword(BASE + TEB + 0x34, error);
}

fn refuse(p: &mut Process, result: u64) -> u64 {
    p.set_error(NOT_SUPPORTED);
    keep_error(p);
    result
}
