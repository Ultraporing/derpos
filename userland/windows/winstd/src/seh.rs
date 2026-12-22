//! `hello-winstd seh`: structured exception handling with the x64 unwind tables: the stack walk functions, a frame
//! handler with a filter (`__try`/`__except`), a termination handler (`__finally`), continuing after a filter and a
//! language handler that unwinds itself (the way C++ exceptions do). The output is the same on Windows and DerpOS.

use std::ffi::c_void;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};

/// A CONTEXT of x86-64: 0x4D0 bytes, 16 aligned. The registers are at their offsets, as 64 bit words.
#[repr(C, align(16))]
#[derive(Clone)]
pub(crate) struct Context(pub(crate) [u64; 0x4D0 / 8]);

const RSP: usize = 0x98 / 8;
const RIP: usize = 0xF8 / 8;

#[repr(C)]
pub(crate) struct Record {
    pub(crate) code: u32,
    flags: u32,
    nested: *mut Record,
    address: *mut c_void,
    count: u32,
    pub(crate) information: [usize; 15],
}

#[repr(C)]
pub(crate) struct Pointers {
    pub(crate) record: *mut Record,
    pub(crate) context: *mut Context,
}

#[repr(C)]
struct Dispatcher {
    control_pc: u64,
    image_base: u64,
    function: *const [u32; 3],
    frame: u64,
    target_ip: u64,
    context: *mut Context,
    handler: usize,
    handler_data: *const u32,
    history: *mut c_void,
    scope: u32,
    fill: u32,
}

#[link(name = "kernel32")]
unsafe extern "system" {
    fn RtlCaptureContext(context: *mut Context);
    fn RtlLookupFunctionEntry(pc: u64, base: *mut u64, history: *mut c_void) -> *const [u32; 3];
    #[allow(clippy::too_many_arguments)]
    fn RtlVirtualUnwind(
        kind: u32,
        base: u64,
        pc: u64,
        function: *const [u32; 3],
        context: *mut Context,
        data: *mut *mut c_void,
        frame: *mut u64,
        pointers: *mut c_void,
    ) -> *mut c_void;
    fn RtlUnwindEx(
        frame: u64,
        target: u64,
        record: *mut Record,
        value: usize,
        context: *mut Context,
        history: *mut c_void,
    );
    fn RaiseException(code: u32, flags: u32, count: u32, arguments: *const usize);
    fn GetModuleHandleW(name: *const u16) -> u64;
}

// what the filter, the termination handler and the language handler saw
pub(crate) static MODE: AtomicU32 = AtomicU32::new(0);
pub(crate) static CODE: AtomicU32 = AtomicU32::new(0);
pub(crate) static COUNT: AtomicU32 = AtomicU32::new(0);
pub(crate) static PARAMETERS: [AtomicU64; 2] = [AtomicU64::new(0), AtomicU64::new(0)];
static FINALLY: AtomicU32 = AtomicU32::new(0);
pub(crate) static LOG: AtomicU64 = AtomicU64::new(0);
/// The address of the record and the rip of the context, as the last filter saw them.
pub(crate) static WHERE: [AtomicU64; 2] = [AtomicU64::new(0), AtomicU64::new(0)];
static LANDED: AtomicU64 = AtomicU64::new(0);
#[unsafe(no_mangle)]
static mut SEH_RBX: u64 = 0;
#[unsafe(no_mangle)]
static mut SEH_R12: u64 = 0;
#[unsafe(no_mangle)]
static mut SEH_R13: u64 = 0;

/// The filter of `seh_try`: notes the exception and answers as `MODE` says (1 handle it, 0 search on, -1 continue).
extern "system" fn seh_filter(pointers: *const Pointers, _frame: u64) -> i32 {
    let record = unsafe { &*(*pointers).record };
    CODE.store(record.code, Ordering::SeqCst);
    WHERE[0].store(record.address as u64, Ordering::SeqCst);
    WHERE[1].store(unsafe { (*(*pointers).context).0[RIP] }, Ordering::SeqCst);
    COUNT.store(record.count, Ordering::SeqCst);
    PARAMETERS[0].store(record.information[0] as u64, Ordering::SeqCst);
    PARAMETERS[1].store(record.information[1] as u64, Ordering::SeqCst);
    match MODE.load(Ordering::SeqCst) {
        0 => 1,
        2 if record.code != 0xE000_0031 => 1, // goes on after that one only
        _ => -1,
    }
}

/// The termination handler of `seh_finally`.
extern "system" fn seh_finally_handler(abnormal: u8, _frame: u64) {
    FINALLY.store(1 + abnormal as u32, Ordering::SeqCst);
}

/// A language handler that unwinds to the landing label of its function (data after the handler address).
extern "system" fn seh_language(
    record: *mut Record,
    frame: u64,
    _context: *mut Context,
    dispatch: *mut Dispatcher,
) -> i32 {
    let (record_ref, dispatch_ref) = unsafe { (&*record, &*dispatch) };
    if record_ref.flags & 6 != 0 {
        LOG.fetch_add(100, Ordering::SeqCst); // the unwinding pass reaches the handler of the target frame too
        return 1;
    }
    LOG.fetch_add(1, Ordering::SeqCst);
    let landing = dispatch_ref.image_base + u64::from(unsafe { *dispatch_ref.handler_data });
    let mut scratch = Context([0; 0x4D0 / 8]);
    unsafe { RtlUnwindEx(frame, landing, record, 0x55, &mut scratch, dispatch_ref.history) };
    unreachable!()
}

core::arch::global_asm!(
    ".text",
    // seh_try(f): __try { f() } __except(seh_filter) { return code }; the registers of the function are known
    ".globl seh_try",
    ".seh_proc seh_try",
    "seh_try:",
    "push rbx",
    ".seh_pushreg rbx",
    "push r12",
    ".seh_pushreg r12",
    "push r13",
    ".seh_pushreg r13",
    "sub rsp, 32",
    ".seh_stackalloc 32",
    ".seh_handler __C_specific_handler, @except",
    ".seh_endprologue",
    "mov rbx, 0x1111",
    "mov r12, 0x2222",
    "mov r13, 0x3333",
    ".Lseh_try_begin:",
    "call rcx",
    "nop", // the scope must not end at the return address
    ".Lseh_try_end:",
    "xor eax, eax",
    "jmp .Lseh_try_out",
    ".Lseh_try_except:",
    "mov [rip + {rbx}], rbx",
    "mov [rip + {r12}], r12",
    "mov [rip + {r13}], r13",
    "mov eax, 1",
    ".Lseh_try_out:",
    "add rsp, 32",
    "pop r13",
    "pop r12",
    "pop rbx",
    "ret",
    ".seh_handlerdata",
    ".long 1",
    ".long .Lseh_try_begin@IMGREL, .Lseh_try_end@IMGREL, {filter}@IMGREL, .Lseh_try_except@IMGREL",
    ".text",
    ".seh_endproc",
    // seh_finally(f): __try { f() } __finally { seh_finally_handler }
    ".globl seh_finally",
    ".seh_proc seh_finally",
    "seh_finally:",
    "sub rsp, 40",
    ".seh_stackalloc 40",
    ".seh_handler __C_specific_handler, @except, @unwind",
    ".seh_endprologue",
    ".Lseh_fin_begin:",
    "call rcx",
    "nop",
    ".Lseh_fin_end:",
    "mov ecx, 0",
    "call {finally}",
    "add rsp, 40",
    "ret",
    ".seh_handlerdata",
    ".long 1",
    ".long .Lseh_fin_begin@IMGREL, .Lseh_fin_end@IMGREL, {finally}@IMGREL, 0",
    ".text",
    ".seh_endproc",
    // seh_language(f): the language handler seh_language unwinds to .Lseh_lang_land with the value 0x55 in rax
    ".globl seh_catch",
    ".seh_proc seh_catch",
    "seh_catch:",
    "push rsi",
    ".seh_pushreg rsi",
    "push r14",
    ".seh_pushreg r14",
    "sub rsp, 40",
    ".seh_stackalloc 40",
    ".seh_handler {language}, @except, @unwind",
    ".seh_endprologue",
    "mov rsi, 0x4444",
    "mov r14, 0x5555",
    "call rcx",
    "xor eax, eax",
    "jmp .Lseh_lang_out",
    ".Lseh_lang_land:",
    "cmp rsi, 0x4444",
    "jne 5f",
    "cmp r14, 0x5555",
    "jne 5f",
    "jmp .Lseh_lang_out",
    "5:",
    "mov eax, 0xBAD",
    ".Lseh_lang_out:",
    "add rsp, 40",
    "pop r14",
    "pop rsi",
    "ret",
    ".seh_handlerdata",
    ".long .Lseh_lang_land@IMGREL",
    ".text",
    ".seh_endproc",
    filter = sym seh_filter,
    finally = sym seh_finally_handler,
    language = sym seh_language,
    rbx = sym SEH_RBX,
    r12 = sym SEH_R12,
    r13 = sym SEH_R13,
);

unsafe extern "C" {
    pub(crate) fn seh_try(f: extern "system" fn()) -> u32;
    fn seh_finally(f: extern "system" fn());
    fn seh_catch(f: extern "system" fn()) -> usize;
}

extern "system" fn raise_two() {
    let arguments = [11usize, 22];
    // callee-saved registers the compiler has to save and restore: the unwinder must put them back
    unsafe {
        core::arch::asm!("mov r14, 0xdead", "mov r15, 0xbeef", out("r14") _, out("r15") _);
        RaiseException(0xE000_0001, 0, 2, arguments.as_ptr());
    }
}

extern "system" fn raise_continuable() {
    unsafe { RaiseException(0xE000_0002, 0, 0, std::ptr::null()) };
    LOG.store(7, Ordering::SeqCst); // reached because the filter said continue
}

extern "system" fn raise_inside_finally() {
    unsafe { seh_finally(raise_two) };
    LOG.store(99, Ordering::SeqCst); // never: the exception ends in seh_try
}

extern "system" fn nothing() {}

extern "system" fn raise_for_language() {
    unsafe { RaiseException(0xE000_0003, 0, 0, std::ptr::null()) };
}

/// The functions of the stack walk, run on the frames of this program.
fn walk() {
    let base = unsafe { GetModuleHandleW(std::ptr::null()) };
    let mut context = Context([0; 0x4D0 / 8]);
    unsafe { RtlCaptureContext(&mut context) };
    let (mut frames, mut rising, mut inside) = (0, true, true);
    let mut last_sp = 0;
    while frames < 64 {
        let pc = context.0[RIP];
        let mut found = 0u64;
        let entry = unsafe { RtlLookupFunctionEntry(pc, &mut found, std::ptr::null_mut()) };
        if entry.is_null() || found != base {
            break;
        }
        let function = unsafe { *entry };
        let relative = (pc - base) as u32;
        inside &= function[0] <= relative && relative < function[1];
        let (mut data, mut frame) = (std::ptr::null_mut(), 0u64);
        unsafe {
            RtlVirtualUnwind(0, found, pc, entry, &mut context, &mut data, &mut frame, std::ptr::null_mut());
        }
        rising &= context.0[RSP] > last_sp;
        last_sp = context.0[RSP];
        frames += 1;
    }
    println!(
        "walk: {} program frames, entries contain pc {inside}, stack rises {rising}",
        if frames >= 3 { "3 or more" } else { "too few" }
    );
    let mut found = 1u64;
    let entry = unsafe { RtlLookupFunctionEntry(8, &mut found, std::ptr::null_mut()) };
    println!("lookup nowhere: {}", entry.is_null());
}

pub fn run() {
    walk();
    MODE.store(0, Ordering::SeqCst);
    let result = unsafe { seh_try(raise_two) };
    let (rbx, r12, r13) = unsafe { (SEH_RBX, SEH_R12, SEH_R13) };
    println!(
        "except: {result} code {:x} parameters {} {:?} registers {rbx:x} {r12:x} {r13:x}",
        CODE.load(Ordering::SeqCst),
        COUNT.load(Ordering::SeqCst),
        [PARAMETERS[0].load(Ordering::SeqCst), PARAMETERS[1].load(Ordering::SeqCst)]
    );
    println!("no exception: {}", unsafe { seh_try(nothing) });
    MODE.store(1, Ordering::SeqCst);
    let result = unsafe { seh_try(raise_continuable) };
    println!("continue: {result} code {:x} log {}", CODE.load(Ordering::SeqCst), LOG.load(Ordering::SeqCst));
    MODE.store(0, Ordering::SeqCst);
    FINALLY.store(0, Ordering::SeqCst);
    LOG.store(0, Ordering::SeqCst);
    let result = unsafe { seh_try(raise_inside_finally) };
    println!("finally: {result} ran {} log {}", FINALLY.load(Ordering::SeqCst), LOG.load(Ordering::SeqCst));
    FINALLY.store(0, Ordering::SeqCst);
    unsafe { seh_finally(nothing) };
    println!("finally without exception: ran {}", FINALLY.load(Ordering::SeqCst));
    LOG.store(0, Ordering::SeqCst);
    LANDED.store(0, Ordering::SeqCst);
    let value = unsafe { seh_catch(raise_for_language) };
    println!("language handler: value {value:x} log {}", LOG.load(Ordering::SeqCst));
    println!("seh: done");
}

/// `hello-winstd sehbad`: an exception nobody handles ends the program (DerpOS: with the exception code as status).
pub fn unhandled() {
    println!("sehbad: raising");
    unsafe { RaiseException(0xE000_1234, 0, 0, std::ptr::null()) };
    println!("sehbad: still here");
}
