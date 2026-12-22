//! KERNEL: what a compiler's start-up code calls (`InitTask`, `WaitEvent`), strings and the program's own data.

use super::api::{Call, Far, Function, function};
use alloc::format;

pub(super) const DOS3CALL: u16 = 102;

pub(super) const API: &[Function] = &[
    function("KERNEL", 1, "FATALEXIT", 2, fatal_exit),
    function("KERNEL", 3, "GETVERSION", 0, get_version),
    function("KERNEL", 29, "YIELD", 0, one),
    function("KERNEL", 30, "WAITEVENT", 2, zero),
    function("KERNEL", 36, "GETCURRENTTASK", 0, instance),
    function("KERNEL", 37, "GETCURRENTPDB", 0, current_pdb),
    function("KERNEL", 49, "GETMODULEFILENAME", 8, module_file_name),
    function("KERNEL", 51, "MAKEPROCINSTANCE", 6, make_proc_instance),
    function("KERNEL", 52, "FREEPROCINSTANCE", 4, zero),
    function("KERNEL", 88, "LSTRCPY", 8, string_copy),
    function("KERNEL", 89, "LSTRCAT", 8, string_append),
    function("KERNEL", 90, "LSTRLEN", 4, string_length),
    function("KERNEL", 91, "INITTASK", 0, init_task),
    function("KERNEL", DOS3CALL, "DOS3CALL", 0, zero),
    function("KERNEL", 115, "OUTPUTDEBUGSTRING", 4, debug_string),
    function("KERNEL", 131, "GETDOSENVIRONMENT", 0, environment),
    function("KERNEL", 132, "GETWINFLAGS", 0, windows_flags),
    function("KERNEL", 137, "FATALAPPEXIT", 6, fatal_app_exit),
];

/// The instance handle of the one instance there is.
pub(super) const INSTANCE: u16 = 1;

fn zero(_: &mut Call) -> Option<u32> {
    Some(0)
}

fn one(_: &mut Call) -> Option<u32> {
    Some(1)
}

fn instance(_: &mut Call) -> Option<u32> {
    Some(INSTANCE as u32)
}

fn fatal_exit(call: &mut Call) -> Option<u32> {
    let code = call.word(0)?;
    call.print(format!("FatalExit({code})\n").as_bytes());
    None
}

fn fatal_app_exit(call: &mut Call) -> Option<u32> {
    let text = call.far(0)?;
    let text = call.string(text)?;
    call.print(&text);
    None
}

fn get_version(_: &mut Call) -> Option<u32> {
    Some(0x0500_0A03) // Windows 3.10 on DOS 5.0
}

/// Standard mode on a 486 with a coprocessor.
fn windows_flags(_: &mut Call) -> Option<u32> {
    Some(0x0415)
}

fn current_pdb(call: &mut Call) -> Option<u32> {
    Some(call.process.win16.as_ref()?.psp as u32)
}

fn environment(call: &mut Call) -> Option<u32> {
    Some((call.process.win16.as_ref()?.environment as u32) << 16)
}

/// The registers Windows starts a task with: ES:BX the command line, CX the lowest stack address, DX how to show the
/// window, DI the instance. The bytes at DS:000A, 000C and 000E are the stack's top, lowest and bottom address.
fn init_task(call: &mut Call) -> Option<u32> {
    let win16 = call.process.win16.as_ref()?;
    let (psp, data, stack_size, top) = (win16.psp, win16.data, win16.stack_size, win16.stack_top);
    let bottom = (top as u16).wrapping_sub(stack_size).wrapping_add(150);
    if data == call.ss {
        for (at, value) in [(0x0A, bottom), (0x0C, call.sp as u16), (0x0E, top as u16)] {
            call.write(Far { segment: data, offset: at }, &value.to_le_bytes())?;
        }
    }
    call.registers.es = psp;
    call.registers.bx = 0x81;
    call.registers.cx = bottom;
    call.registers.si = 0;
    call.registers.di = INSTANCE;
    Some(1 << 16 | psp as u32) // DX: SW_SHOWNORMAL; AX: not zero
}

fn make_proc_instance(call: &mut Call) -> Option<u32> {
    // the one instance's data segment is DS already: the function itself will do
    call.long(2)
}

fn module_file_name(call: &mut Call) -> Option<u32> {
    let (size, buffer) = (call.word(0)? as usize, call.far(2)?);
    let path = call.process.win16.as_ref()?.path.clone();
    if size == 0 {
        return Some(0);
    }
    let length = path.len().min(size - 1);
    let mut text = path.as_bytes()[..length].to_vec();
    text.push(0);
    call.write(buffer, &text)?;
    Some(length as u32)
}

fn copy_to(call: &mut Call, to: Far, mut text: alloc::vec::Vec<u8>) -> Option<u32> {
    text.push(0);
    call.write(to, &text)?;
    Some((to.segment as u32) << 16 | to.offset as u32)
}

fn string_copy(call: &mut Call) -> Option<u32> {
    let (from, to) = (call.far(0)?, call.far(4)?);
    let text = call.string(from)?;
    copy_to(call, to, text)
}

fn string_append(call: &mut Call) -> Option<u32> {
    let (from, to) = (call.far(0)?, call.far(4)?);
    let mut text = call.string(to)?;
    text.extend_from_slice(&call.string(from)?);
    copy_to(call, to, text)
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
