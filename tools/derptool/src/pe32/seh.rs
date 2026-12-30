//! A test program for structured exception handling of 32 bit programs without a compiler: handlers registered at
//! `fs:[0]`, a raised exception and a CPU fault that they let go on, `RtlUnwind`, and at last an exception that no
//! handler takes. What Microsoft's compiler builds of `__try` and C++ is `userland/windows/c32/c32eh.cpp`.

use super::{BASE, Program, TEXT};

const RAISED: u32 = 0xE000_0001;
const UNWOUND: u32 = 0xE000_0002;
/// The one nobody takes: the program ends with it as its code.
const UNHANDLED: u32 = 0xE000_0009;

impl Program {
    fn raise(&mut self, code: u32) {
        for argument in [0, 0, 0, code] {
            self.push(argument);
        }
        self.call("RaiseException");
    }

    /// Ends the program unless the number at `at` is `value`.
    fn expect_byte(&mut self, at: u32, value: u8) {
        self.address(&[0x83, 0x3D], at);
        self.put(&[value]);
        self.expect_equal();
    }

    /// Registers the handler at `handler`: two words on the stack.
    fn register(&mut self, handler: u32) {
        self.address(&[0x68], BASE + handler);
        self.put(&[0x64, 0xFF, 0x35, 0, 0, 0, 0]); // push dword fs:[0]
        self.put(&[0x64, 0x89, 0x25, 0, 0, 0, 0]); // mov fs:[0], esp
    }
}

/// `Z32SEH.EXE`
pub fn exceptions() -> Vec<u8> {
    let mut p = Program::new(&[("KERNEL32.dll", "RaiseException"), ("KERNEL32.dll", "RtlUnwind")]);
    let (handled, unwound) = (p.space(4), p.space(4));
    let over = p.forward(&[0xE9]);

    // the outer handler: lets the raised exception and the fault go on, unwinds to itself for the third
    let outer = p.function();
    p.put(&[0x8B, 0x44, 0x24, 0x04]); // mov eax, [esp+4] (record)
    p.put(&[0xF7, 0x40, 0x04, 2, 0, 0, 0]); // test dword [eax+4], EXCEPTION_UNWINDING
    let unwinding = p.forward(&[0x0F, 0x85]);
    p.put(&[0x8B, 0x08]); // mov ecx, [eax] (code)
    p.number(&[0x81, 0xF9], RAISED);
    let not_raised = p.forward(&[0x0F, 0x85]);
    p.address(&[0xFF, 0x05], handled);
    p.put(&[0x31, 0xC0, 0xC3]); // continue execution
    p.land(not_raised);
    p.number(&[0x81, 0xF9], 0xC000_0005);
    let not_fault = p.forward(&[0x0F, 0x85]);
    p.put(&[0x83, 0x78, 0x18, 0x10]); // cmp dword [eax+18h], the address written to
    let elsewhere = p.forward(&[0x0F, 0x85]);
    p.put(&[0x8B, 0x54, 0x24, 0x0C]); // mov edx, [esp+12] (context)
    p.put(&[0x83, 0x82, 0xB8, 0, 0, 0, 6]); // add dword [edx+B8h], 6: behind the instruction
    p.address(&[0xFF, 0x05], handled);
    p.put(&[0x31, 0xC0, 0xC3]);
    p.land(not_fault);
    p.number(&[0x81, 0xF9], UNWOUND);
    let other = p.forward(&[0x0F, 0x85]);
    p.put(&[0x6A, 0x00, 0x50, 0x6A, 0x00]); // push 0; push record; push 0
    p.put(&[0xFF, 0x74, 0x24, 0x14]); // push the frame
    p.call("RtlUnwind");
    p.address(&[0xFF, 0x05], handled);
    p.put(&[0x31, 0xC0, 0xC3]);
    for jump in [unwinding, elsewhere, other] {
        p.land(jump);
    }
    p.number(&[0xB8], 1); // continue search
    p.put(&[0xC3]);

    // the inner handler only counts that it was unwound
    let inner = p.function();
    p.put(&[0x8B, 0x44, 0x24, 0x04, 0xF7, 0x40, 0x04, 2, 0, 0, 0]);
    let searching = p.forward(&[0x0F, 0x84]);
    p.address(&[0xFF, 0x05], unwound);
    p.land(searching);
    p.number(&[0xB8], 1);
    p.put(&[0xC3]);

    p.land(over);
    p.push(-11i32 as u32);
    p.call("GetStdHandle");
    p.put(&[0x89, 0xC3]); // mov ebx, eax
    p.register(outer);
    p.raise(RAISED);
    p.expect_byte(handled, 1);
    p.print("raised exception handled\r\n");
    p.number(&[0xB8], 0x10);
    p.put(&[0xC7, 0x00, 1, 0, 0, 0]); // mov dword [eax], 1
    p.expect_byte(handled, 2);
    p.print("fault handled\r\n");
    p.register(inner);
    p.raise(UNWOUND);
    p.expect_byte(handled, 3);
    p.expect_byte(unwound, 1);
    // only the outer registration is left, 8 bytes above the inner one
    p.put(&[0x64, 0xA1, 0, 0, 0, 0]); // mov eax, fs:[0]
    p.put(&[0x8D, 0x4C, 0x24, 0x08, 0x39, 0xC8]); // lea ecx, [esp+8]; cmp eax, ecx
    p.expect_equal();
    p.put(&[0x83, 0xC4, 0x08]); // add esp, 8
    p.print("unwound\r\n");
    p.put(&[0x64, 0x8F, 0x05, 0, 0, 0, 0, 0x83, 0xC4, 0x04]); // pop dword fs:[0]; add esp, 4
    p.raise(UNHANDLED);
    p.print("NOT STOPPED\r\n");
    p.put(&[0xC3]);
    p.file(false)
}

/// `Z32SEHL.EXE`: a list of handlers that names itself as the next one. The walk ends there, and the exception ends
/// the program with its code.
pub fn looping_handlers() -> Vec<u8> {
    let mut p = Program::new(&[("KERNEL32.dll", "RaiseException")]);
    let over = p.forward(&[0xE9]);
    let handler = p.function();
    p.number(&[0xB8], 1); // continue search
    p.put(&[0xC3]);
    p.land(over);
    p.register(handler);
    p.put(&[0x89, 0x24, 0x24]); // mov [esp], esp: the next registration is this one
    p.raise(UNHANDLED);
    p.put(&[0xC3]);
    p.file(false)
}

/// `Z32SEHR.EXE`: a handler that raises again each time it is asked, until the stack is used up.
pub fn raising_handler() -> Vec<u8> {
    let mut p = Program::new(&[("KERNEL32.dll", "RaiseException")]);
    let over = p.forward(&[0xE9]);
    let handler = p.function();
    p.raise(RAISED);
    p.number(&[0xB8], 1);
    p.put(&[0xC3]);
    p.land(over);
    p.register(handler);
    p.raise(RAISED);
    p.put(&[0xC3]);
    p.file(false)
}

/// `Z32RAI.DLL`: its `DllMain` raises an exception when the process attaches.
pub fn raising_library() -> Vec<u8> {
    let mut p = Program::new(&[("KERNEL32.dll", "RaiseException")]);
    p.dll = true;
    p.put(&[0x83, 0x7C, 0x24, 0x08, 0x01]); // cmp dword [esp+8], DLL_PROCESS_ATTACH
    let other = p.forward(&[0x0F, 0x85]);
    p.raise(0xE000_0006);
    p.land(other);
    p.number(&[0xB8], 1);
    p.put(&[0xC2, 0x0C, 0x00]);
    p.export_table(&[("nothing", Ok(TEXT))]);
    p.file(false)
}

/// `Z32RAT.DLL`: a TLS callback raises when the process attaches, before `DllMain`.
pub fn raising_callback_library() -> Vec<u8> {
    let mut p = Program::new(&[("KERNEL32.dll", "RaiseException")]);
    p.dll = true;
    let index = p.space(4);
    p.number(&[0xB8], 1); // DllMain
    p.put(&[0xC2, 0x0C, 0x00]);
    let callback = p.function();
    p.put(&[0x83, 0x7C, 0x24, 0x08, 0x01]); // cmp dword [esp+8], DLL_PROCESS_ATTACH
    let other = p.forward(&[0x0F, 0x85]);
    p.raise(0xE000_0006);
    p.land(other);
    p.put(&[0xC2, 0x0C, 0x00]);
    p.thread_data(callback, index);
    p.export_table(&[("nothing", Ok(TEXT))]);
    p.file(false)
}
