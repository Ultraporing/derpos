//! `isa`: other threads' registers. A thread that spins with marked registers is suspended, read with every part of
//! its CONTEXT, changed and resumed; a thread in a wait, one that never ran, and the calling one as well. What a
//! program may not have does not get through.

use std::arch::asm;
use std::arch::x86_64::__cpuid;
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};

#[link(name = "kernel32")]
unsafe extern "system" {
    fn CreateThread(a: *const u8, stack: usize, start: Start, p: usize, flags: u32, id: *mut u32) -> u64;
    fn GetCurrentThread() -> u64;
    fn SuspendThread(thread: u64) -> u32;
    fn ResumeThread(thread: u64) -> u32;
    fn WaitForSingleObject(handle: u64, milliseconds: u32) -> u32;
    fn Sleep(milliseconds: u32);
    fn GetThreadContext(thread: u64, context: *mut u8) -> i32;
    fn SetThreadContext(thread: u64, context: *const u8) -> i32;
    fn InitializeContext(buffer: *mut u8, flags: u32, context: *mut *mut u8, length: *mut u32) -> i32;
    fn CopyContext(to: *mut u8, flags: u32, from: *const u8) -> i32;
    fn GetXStateFeaturesMask(context: *const u8, mask: *mut u64) -> i32;
    fn SetXStateFeaturesMask(context: *mut u8, mask: u64) -> i32;
    fn LocateXStateFeature(context: *mut u8, feature: u32, length: *mut u32) -> *mut u8;
}

type Start = extern "system" fn(usize) -> u32;

/// CONTEXT_AMD64 with control, integer, segments, floating point and debug registers; CONTEXT_XSTATE.
const ALL: u32 = 0x10_001F;
const XSTATE: u32 = 0x10_0040;
const FLAGS: usize = 0x30;
const MXCSR: usize = 0x34;
const EFLAGS: usize = 0x44;
const RAX: usize = 0x78;
const RCX: usize = 0x80;
const RDX: usize = 0x88;
const RSP: usize = 0x98;
const R12: usize = 0xD8;
const R13: usize = 0xE0;
const R14: usize = 0xE8;
const RIP: usize = 0xF8;
const XMM6: usize = 0x1A0 + 6 * 16;

static COUNT: AtomicU64 = AtomicU64::new(0);
static SAW: [AtomicU64; 3] = [const { AtomicU64::new(0) }; 3];
static RAN: AtomicU32 = AtomicU32::new(0);

/// Spins with marked registers until r14 is not 0, which only `SetThreadContext` can do.
extern "system" fn spinner(avx: usize) -> u32 {
    let pattern: [u64; 4] = [0xAAAA, 0xBBBB, 0xCCCC, 0xDDDD];
    let mut out = [0u64; 4];
    let marked: u64;
    // SAFETY: AVX is used only where CPUID names it (`avx`)
    unsafe {
        if avx != 0 {
            asm!("vmovdqu ymm6, [{p}]", p = in(reg) &pattern, out("xmm6") _);
        } else {
            asm!("movdqu xmm6, [{p}]", p = in(reg) &pattern, out("xmm6") _);
        }
        asm!("2:", "lock inc qword ptr [r13]", "pause", "test r14, r14", "jz 2b",
            inout("r12") 0x1111u64 => marked, in("r13") COUNT.as_ptr(), inout("r14") 0u64 => _);
        if avx != 0 {
            asm!("vmovdqu [{o}], ymm6", "vzeroupper", o = in(reg) &mut out);
        } else {
            asm!("movdqu [{o}], xmm6", o = in(reg) &mut out);
        }
    }
    for (to, value) in SAW.iter().zip([marked, out[0], out[2]]) {
        to.store(value, Ordering::SeqCst);
    }
    0
}

extern "system" fn sleeper(_: usize) -> u32 {
    COUNT.store(1, Ordering::SeqCst);
    // SAFETY: no pointers
    unsafe { Sleep(100) };
    RAN.store(1, Ordering::SeqCst);
    0
}

extern "system" fn first(_: usize) -> u32 {
    RAN.store(2, Ordering::SeqCst);
    0
}

extern "system" fn second(value: usize) -> u32 {
    RAN.store(value as u32, Ordering::SeqCst);
    // returns through the address the thread was to return to
    0
}

/// A CONTEXT made by InitializeContext in its own buffer.
struct Context {
    _buffer: Vec<u8>,
    at: *mut u8,
}

impl Context {
    fn new(flags: u32) -> Option<Context> {
        let (mut at, mut length) = (null_mut(), 0u32);
        // SAFETY: asks for the length
        let refused = unsafe { InitializeContext(null_mut(), flags, &mut at, &mut length) } == 0;
        let mut buffer = vec![0u8; length as usize];
        // SAFETY: a buffer of that length
        let made = unsafe { InitializeContext(buffer.as_mut_ptr(), flags, &mut at, &mut length) } != 0;
        (refused && made && at as usize % 16 == 0).then_some(Context { _buffer: buffer, at })
    }

    fn word(&mut self, offset: usize) -> &mut u64 {
        // SAFETY: the offsets lie in the CONTEXT, which is aligned
        unsafe { &mut *self.at.add(offset).cast::<u64>() }
    }

    fn half(&mut self, offset: usize) -> &mut u32 {
        // SAFETY: as above
        unsafe { &mut *self.at.add(offset).cast::<u32>() }
    }

    fn upper(&mut self) -> Option<*mut u64> {
        let mut length = 0;
        // SAFETY: a CONTEXT of InitializeContext
        let at = unsafe { LocateXStateFeature(self.at, 2, &mut length) };
        // YMM6's upper half
        (!at.is_null() && length == 256).then(|| unsafe { at.add(6 * 16).cast::<u64>() })
    }

    fn get(&mut self, thread: u64, features: u64) -> bool {
        // SAFETY: as above
        unsafe {
            SetXStateFeaturesMask(self.at, features);
            GetThreadContext(thread, self.at) != 0
        }
    }

    fn set(&mut self, thread: u64) -> bool {
        // SAFETY: as above
        unsafe { SetThreadContext(thread, self.at) != 0 }
    }
}

fn start(function: Start, parameter: usize, flags: u32) -> u64 {
    // SAFETY: the thread's function matches its parameter
    unsafe { CreateThread(null(), 0, function, parameter, flags, null_mut()) }
}

fn join(thread: u64) -> bool {
    // SAFETY: a thread handle
    unsafe { WaitForSingleObject(thread, 20_000) == 0 }
}

fn running(avx: bool) -> Option<bool> {
    let flags = ALL | if avx { XSTATE } else { 0 };
    let (mut context, mut copy) = (Context::new(flags)?, Context::new(flags)?);
    COUNT.store(0, Ordering::SeqCst);
    let thread = start(spinner, avx as usize, 0);
    while COUNT.load(Ordering::SeqCst) < 100 {
        std::thread::yield_now();
    }
    // SAFETY: handles of this program
    let mut ok = unsafe { SuspendThread(thread) } == 0;
    let seen = COUNT.load(Ordering::SeqCst);
    unsafe { Sleep(50) };
    ok &= COUNT.load(Ordering::SeqCst) == seen;
    ok &= context.get(thread, 4);
    ok &= *context.word(R12) == 0x1111 && *context.word(R13) == COUNT.as_ptr() as u64 && *context.word(R14) == 0;
    ok &= *context.word(RIP) != 0 && *context.word(RSP) != 0 && *context.half(FLAGS) == flags;
    ok &= *context.word(XMM6) == 0xAAAA && *context.word(XMM6 + 8) == 0xBBBB;
    if avx {
        let mut features = 0;
        // SAFETY: as above
        ok &= unsafe { GetXStateFeaturesMask(context.at, &mut features) } != 0 && features & 4 != 0;
        let upper = context.upper()?;
        // SAFETY: two words of the area
        ok &= unsafe { upper.read() } == 0xCCCC;
    }
    // a copy holds the same, and what is set from it counts
    // SAFETY: two CONTEXTs of InitializeContext
    ok &= unsafe { CopyContext(copy.at, flags, context.at) } != 0;
    ok &= *copy.word(R12) == 0x1111 && *copy.word(XMM6) == 0xAAAA;
    (*copy.word(R12), *copy.word(R14), *copy.word(XMM6)) = (0x2222, 1, 0x5555);
    // interrupts off, the I/O privilege of the kernel and reserved bits of MXCSR: none of it gets in
    *copy.half(EFLAGS) = *copy.half(EFLAGS) & !0x200 | 0x3000;
    *copy.half(MXCSR) = 0xFFFF_1F80;
    if avx {
        // SAFETY: as above
        unsafe { copy.upper()?.write(0x7777) };
    }
    ok &= copy.set(thread) && context.get(thread, 4);
    ok &= *context.word(R12) == 0x2222 && *context.half(EFLAGS) & 0x3200 == 0x200;
    // SAFETY: as above
    ok &= unsafe { SuspendThread(thread) } == 1 && unsafe { ResumeThread(thread) } == 2;
    ok &= unsafe { ResumeThread(thread) } == 1;
    ok &= join(thread);
    let saw: Vec<u64> = SAW.iter().map(|v| v.load(Ordering::SeqCst)).collect();
    ok &= saw[0] == 0x2222 && saw[1] == 0x5555 && (!avx || saw[2] == 0x7777);
    Some(ok)
}

fn waiting() -> Option<bool> {
    let mut context = Context::new(ALL)?;
    (RAN.store(0, Ordering::SeqCst), COUNT.store(0, Ordering::SeqCst));
    let thread = start(sleeper, 0, 0);
    while COUNT.load(Ordering::SeqCst) == 0 {
        std::thread::yield_now();
    }
    // SAFETY: handles of this program
    let mut ok = unsafe { SuspendThread(thread) } == 0;
    unsafe { Sleep(200) };
    ok &= RAN.load(Ordering::SeqCst) == 0 && context.get(thread, 0) && *context.word(RIP) != 0;
    ok &= unsafe { ResumeThread(thread) } == 1 && join(thread) && RAN.load(Ordering::SeqCst) == 1;
    // a thread that has ended has no registers
    ok &= !context.get(thread, 0);
    Some(ok)
}

fn not_started() -> Option<bool> {
    let mut context = Context::new(ALL)?;
    RAN.store(0, Ordering::SeqCst);
    let thread = start(first, 41, 4);
    // SAFETY: handles of this program
    unsafe { Sleep(30) };
    let mut ok = RAN.load(Ordering::SeqCst) == 0 && context.get(thread, 0);
    // as on Windows: it starts in a stub (RtlUserThreadStart) with the function in RCX and the parameter in RDX
    let function = first as *const () as u64;
    ok &= *context.word(RIP) != function && *context.word(RCX) == function && *context.word(RDX) == 41;
    *context.word(RCX) = second as *const () as u64;
    ok &= context.set(thread) && unsafe { ResumeThread(thread) } == 1;
    ok &= join(thread) && RAN.load(Ordering::SeqCst) == 41;
    Some(ok)
}

static REDIRECTED: AtomicU32 = AtomicU32::new(0);

extern "system" fn elsewhere(value: usize) -> u32 {
    REDIRECTED.store(value as u32, Ordering::SeqCst);
    // returns to what called the wait the thread was in
    0
}

/// A context set on a thread inside a system call applies fully when the call is over: its result and what `syscall`
/// overwrites do not count over it.
fn redirected_in_wait() -> Option<bool> {
    let mut context = Context::new(ALL)?;
    (RAN.store(0, Ordering::SeqCst), COUNT.store(0, Ordering::SeqCst));
    let thread = start(sleeper, 0, 0);
    while COUNT.load(Ordering::SeqCst) == 0 {
        std::thread::yield_now();
    }
    // SAFETY: handles of this program
    unsafe { Sleep(20) };
    let mut ok = unsafe { SuspendThread(thread) } == 0 && context.get(thread, 0);
    *context.word(RIP) = elsewhere as *const () as u64;
    *context.word(RCX) = 77;
    ok &= context.set(thread) && context.get(thread, 0);
    ok &= *context.word(RIP) == elsewhere as *const () as u64 && *context.word(RCX) == 77;
    ok &= unsafe { ResumeThread(thread) } == 1 && join(thread) && REDIRECTED.load(Ordering::SeqCst) == 77;
    Some(ok)
}

fn own_and_refused() -> Option<bool> {
    let mut context = Context::new(ALL)?;
    // SAFETY: a pseudo handle
    let me = unsafe { GetCurrentThread() };
    let mut ok = context.get(me, 0) && *context.word(RSP) != 0 && *context.word(RAX) <= u64::MAX;
    // no architecture, memory that is none, a CONTEXT without room for what it says it holds
    *context.half(FLAGS) = 0x1F;
    ok &= !context.get(me, 0);
    // SAFETY: the call refuses the address
    ok &= unsafe { GetThreadContext(me, 16 as *mut u8) } == 0;
    let mut plain = vec![0u128; 100];
    // SAFETY: more than a CONTEXT
    unsafe { plain.as_mut_ptr().cast::<u8>().add(FLAGS).cast::<u32>().write(XSTATE) };
    ok &= unsafe { GetThreadContext(me, plain.as_mut_ptr().cast()) } == 0;
    Some(ok)
}

pub fn run() {
    let leaf = __cpuid(1);
    let avx = leaf.ecx >> 28 & 1 != 0 && leaf.ecx >> 27 & 1 != 0;
    println!("isa: suspended thread's registers {}", running(avx) == Some(true));
    println!("isa: suspended in a wait {}", waiting() == Some(true));
    println!("isa: context before the first instruction {}", not_started() == Some(true));
    println!("isa: context set in a wait {}", redirected_in_wait() == Some(true));
    println!("isa: own context and refused ones {}", own_and_refused() == Some(true));
    // one stays suspended: the program ends all the same
    let left = start(spinner, 0, 4);
    println!("isa: left suspended {}", left != 0);
}
