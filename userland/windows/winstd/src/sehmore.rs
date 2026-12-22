//! `hello-winstd sehmore`: the parts of structured exception handling fewer programs meet: the kinds of floating point
//! faults, privileged instructions behind prefixes, faults inside functions of the system's DLLs and exceptions that
//! must not be continued. `sehstack` lets the stack overflow. The output is the same on Windows and DerpOS.

use std::arch::asm;
use std::ffi::c_void;
use std::sync::atomic::{AtomicU32, Ordering};

use crate::seh::{CODE, COUNT, MODE, PARAMETERS, Pointers, seh_try};

#[link(name = "kernel32")]
unsafe extern "system" {
    fn AddVectoredExceptionHandler(first: u32, handler: extern "system" fn(*const Pointers) -> i32) -> *mut c_void;
    fn RemoveVectoredExceptionHandler(handle: *mut c_void) -> u32;
    fn RaiseException(code: u32, flags: u32, count: u32, arguments: *const usize);
    fn InitOnceBeginInitialize(once: *mut usize, flags: u32, pending: *mut i32, context: *mut usize) -> i32;
}

unsafe extern "C" {
    fn _resetstkoflw() -> i32;
}

/// The SSE control word with one kind of exception not masked, and with all masked.
static CONTROL: AtomicU32 = AtomicU32::new(0);
static MASKED: u32 = 0x1F80;

fn caught(name: &str, f: extern "system" fn()) {
    CODE.store(0, Ordering::SeqCst);
    let result = unsafe { seh_try(f) };
    unsafe { asm!("fninit", "ldmxcsr [{}]", in(reg) &MASKED) };
    let parameters = PARAMETERS.iter().take(COUNT.load(Ordering::SeqCst) as usize);
    let parameters: Vec<u64> = parameters.map(|p| p.load(Ordering::SeqCst)).collect();
    println!("{name}: {result} code {:x} parameters {parameters:x?}", CODE.load(Ordering::SeqCst));
}

static OPERANDS: [AtomicU32; 2] = [AtomicU32::new(0), AtomicU32::new(0)];

extern "system" fn sse_divide() {
    unsafe {
        asm!(
            "ldmxcsr [{control}]", "movss xmm0, [{a}]", "divss xmm0, [{b}]",
            control = in(reg) CONTROL.as_ptr(), a = in(reg) OPERANDS[0].as_ptr(), b = in(reg) OPERANDS[1].as_ptr(),
            out("xmm0") _,
        )
    };
}

extern "system" fn x87_divide() {
    let control = (CONTROL.load(Ordering::SeqCst) >> 7 & 0x3F) as u16;
    unsafe {
        asm!(
            "fninit", "fldcw [{control}]", "fld dword ptr [{a}]", "fdiv dword ptr [{b}]", "fstp dword ptr [{out}]",
            "fwait",
            control = in(reg) &control, a = in(reg) OPERANDS[0].as_ptr(), b = in(reg) OPERANDS[1].as_ptr(),
            out = in(reg) &mut 0u32,
        )
    };
}

/// The six exceptions of a unit, one at a time, by a division that causes them.
fn floating_point(unit: &str, divide: extern "system" fn()) {
    let denormal = f32::from_bits(1);
    let kinds: [(&str, u32, f32, f32); 6] = [
        ("invalid", 0, 0.0, 0.0),
        ("denormal", 1, denormal, 1.0),
        ("zero divide", 2, 1.0, 0.0),
        ("overflow", 3, f32::MAX, 0.1),
        ("underflow", 4, f32::MIN_POSITIVE, 1e10),
        ("inexact", 5, 1.0, 3.0),
    ];
    for (name, bit, a, b) in kinds {
        CONTROL.store(MASKED & !(0x80 << bit), Ordering::SeqCst);
        OPERANDS[0].store(a.to_bits(), Ordering::SeqCst);
        OPERANDS[1].store(b.to_bits(), Ordering::SeqCst);
        caught(&format!("{unit} {name}"), divide);
    }
}

macro_rules! instructions {
    ($($name:literal: $($code:literal),+;)*) => {
        [$(($name, {
            extern "system" fn run() {
                unsafe { asm!($($code),+, out("rax") _, out("rcx") _, out("rdx") _) };
            }
            run as extern "system" fn()
        })),*]
    };
}

fn privileged() {
    let list = instructions! {
        "hlt": "hlt";
        "hlt behind prefixes": ".byte 0x2E, 0x66, 0xF4";
        "wrmsr with rex": ".byte 0x48, 0x0F, 0x30";
        "in with a size prefix": "in ax, dx";
        "rep outsb": "rep outsb";
        "mov from cr0": "mov rax, cr0";
        "lidt": "lidt [rsp]";
        "lgdt with a segment prefix": ".byte 0x64, 0x0F, 0x01, 0x14, 0x24";
        "ltr": "ltr ax";
        "invlpg": "invlpg [rsp]";
        "address that is none": "mov rax, 0x8000000000000000", "mov rax, [rax]";
    };
    for (name, run) in list {
        caught(name, run);
    }
}

unsafe extern "C" {
    fn memcpy(to: *mut u8, from: *const u8, count: usize) -> *mut u8;
    fn strlen(text: *const u8) -> usize;
}

extern "system" fn copy_to_null() {
    let from = [1u8; 64];
    unsafe { memcpy(std::hint::black_box(0x10 as *mut u8), from.as_ptr(), std::hint::black_box(64)) };
}

extern "system" fn length_of_null() {
    std::hint::black_box(unsafe { strlen(std::hint::black_box(0x10 as *const u8)) });
}

extern "system" fn once_at_null() {
    let mut pending = 0;
    unsafe { InitOnceBeginInitialize(0x10 as *mut usize, 0, &mut pending, std::ptr::null_mut()) };
}

const FINAL: u32 = 0xE000_0031;

extern "system" fn raise_final() {
    unsafe { RaiseException(FINAL, 1, 0, std::ptr::null()) };
    println!("a noncontinuable exception went on");
}

static SEEN: AtomicU32 = AtomicU32::new(0);

/// Goes on after the exception of `raise_final`; the others belong to the frame handlers.
extern "system" fn go_on(pointers: *const Pointers) -> i32 {
    SEEN.fetch_add(1, Ordering::SeqCst);
    if unsafe { (*(*pointers).record).code } == FINAL { -1 } else { 0 }
}

/// A frame handler that goes on (`MODE` 2: only after `raise_final`), below one that takes what comes of it.
extern "system" fn frame_goes_on() {
    MODE.store(2, Ordering::SeqCst);
    unsafe { seh_try(raise_final) };
}

pub fn run() {
    MODE.store(0, Ordering::SeqCst);
    floating_point("x87", x87_divide);
    privileged();
    // how far a copy gets is up to the runtime
    for (name, run) in [("copy to null", copy_to_null as extern "system" fn()), ("length of null", length_of_null)] {
        println!("{name}: {} code {:x}", unsafe { seh_try(run) }, CODE.load(Ordering::SeqCst));
    }
    caught("once at null", once_at_null);
    caught("frame handler goes on", frame_goes_on);
    MODE.store(0, Ordering::SeqCst);
    let handle = unsafe { AddVectoredExceptionHandler(1, go_on) };
    caught("vectored handler goes on", raise_final);
    unsafe { RemoveVectoredExceptionHandler(handle) };
    println!("vectored handler saw {}", SEEN.load(Ordering::SeqCst));
    println!("sehmore: done");
}

/// `hello-winstd sehsse`: the SSE unit has a test of its own: QEMU without hardware help never raises its faults.
pub fn sse() {
    MODE.store(0, Ordering::SeqCst);
    floating_point("sse", sse_divide);
    println!("sehsse: done");
}

/// `hello-winstd sehstack`: a stack overflow is an exception the program can handle, again and again.
pub fn stack(overflow: extern "system" fn()) {
    MODE.store(0, Ordering::SeqCst);
    let again = move |place: &str| {
        for round in 1..=3 {
            CODE.store(0, Ordering::SeqCst);
            let result = unsafe { seh_try(overflow) };
            let reset = unsafe { _resetstkoflw() } != 0;
            println!("{place} {round}: {result} code {:x} reset {reset}", CODE.load(Ordering::SeqCst));
        }
    };
    again("overflow");
    std::thread::spawn(move || again("overflow of a thread")).join().unwrap();
    println!("sehstack: done");
}
