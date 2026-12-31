//! `isa`: the parts of a CONTEXT a program uses for its registers: the upper halves of YMM survive an exception whose
//! handler clears them and are what the handler writes into the CONTEXT, and debug registers stop the program.

use std::arch::asm;
use std::arch::x86_64::__cpuid;
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};

#[link(name = "kernel32")]
unsafe extern "system" {
    fn AddVectoredExceptionHandler(first: u32, handler: Handler) -> usize;
    fn RemoveVectoredExceptionHandler(handle: usize) -> u32;
    fn GetCurrentThread() -> u64;
    fn GetCurrentThreadId() -> u32;
    fn GetThreadContext(thread: u64, context: *mut Context) -> i32;
    fn SetThreadContext(thread: u64, context: *const Context) -> i32;
    fn CreateThread(a: *const u8, stack: usize, start: Start, p: *const u8, flags: u32, id: *mut u32) -> u64;
    fn ResumeThread(thread: u64) -> u32;
    fn WaitForSingleObject(handle: u64, milliseconds: u32) -> u32;
    fn QueryPerformanceCounter(count: *mut u64) -> i32;
    fn GetXStateFeaturesMask(context: *const Context, mask: *mut u64) -> i32;
    fn LocateXStateFeature(context: *mut Context, feature: u32, length: *mut u32) -> *mut u8;
}

type Handler = extern "system" fn(*const Pointers) -> i32;
type Start = extern "system" fn(*const u8) -> u32;

#[repr(C)]
struct Pointers {
    record: *const u32,
    context: *mut Context,
}

#[repr(C, align(16))]
struct Context([u64; 154]);

const DEBUG_REGISTERS: u64 = 0x10_0010;
const ACCESS_VIOLATION: u32 = 0xC000_0005;
const SINGLE_STEP: u32 = 0x8000_0004;
const BREAKPOINT: u32 = 0x8000_0003;
/// Words of a CONTEXT.
const FLAGS: usize = 6;
const DR0: usize = 9;
const DR1: usize = 10;
const DR6: usize = 13;
const DR7: usize = 14;
const EFLAGS: usize = 8;
const RIP: usize = 31;
/// DR7: slot 0 watches writes of 4 bytes, slot 1 the execution of an instruction.
const WATCH_WRITE: u64 = 1 | 0b1101 << 16;
const WATCH_EXECUTE: u64 = 1 << 2;

static WRITE_INTO_CONTEXT: AtomicU32 = AtomicU32::new(0);
static FEATURES: AtomicU64 = AtomicU64::new(0);
static HITS: AtomicU32 = AtomicU32::new(0);
static WATCHED: AtomicU32 = AtomicU32::new(0);
static CALLS: AtomicU32 = AtomicU32::new(0);

extern "system" fn handler(pointers: *const Pointers) -> i32 {
    // SAFETY: the pointers of an exception
    let (code, context) = unsafe { (*(*pointers).record, &mut *(*pointers).context) };
    match code {
        ACCESS_VIOLATION => {
            let mut mask = 0;
            // SAFETY: the CONTEXT of this exception
            unsafe { GetXStateFeaturesMask(context, &mut mask) };
            FEATURES.store(mask, Ordering::SeqCst);
            // SAFETY: AVX is there; the handler's own registers
            unsafe { asm!("vzeroupper", "pcmpeqd xmm6, xmm6", out("xmm6") _) };
            if WRITE_INTO_CONTEXT.load(Ordering::SeqCst) != 0 {
                let mut length = 0;
                // SAFETY: as above
                let upper = unsafe { LocateXStateFeature(context, 2, &mut length) };
                if !upper.is_null() && length == 256 {
                    // SAFETY: 16 registers of 16 bytes; YMM6
                    unsafe { upper.add(6 * 16).cast::<[u64; 2]>().write([0x5555, 0x6666]) };
                }
            }
            context.0[RIP] += 3; // the length of `mov rax, [rcx]`
        }
        SINGLE_STEP => {
            HITS.fetch_add(1, Ordering::SeqCst);
            // RF: go on with the instruction of an execution breakpoint
            context.0[EFLAGS] |= 0x1_0000 << 32;
        }
        BREAKPOINT => context.0[RIP] += 1,
        _ => return 0,
    }
    -1 // EXCEPTION_CONTINUE_EXECUTION
}

fn fault_with_ymm(write: bool) -> [u64; 4] {
    WRITE_INTO_CONTEXT.store(u32::from(write), Ordering::SeqCst);
    let input: [u64; 4] = [0x1111, 0x2222, 0x3333, 0x4444];
    let mut output = [0u64; 4];
    // SAFETY: the read of address 0 is skipped by the handler; AVX is there
    unsafe {
        asm!("vmovdqu ymm6, [{input}]", "mov rax, [rcx]", "vmovdqu [{output}], ymm6", "vzeroupper",
            input = in(reg) &input, output = in(reg) &mut output, in("rcx") 0u64, out("rax") _, out("xmm6") _)
    }
    output
}

fn extended() -> bool {
    let leaf = __cpuid(1);
    if leaf.ecx >> 28 & 1 == 0 || leaf.ecx >> 27 & 1 == 0 {
        return true;
    }
    let kept = fault_with_ymm(false) == [0x1111, 0x2222, 0x3333, 0x4444] && FEATURES.load(Ordering::SeqCst) & 4 != 0;
    kept && fault_with_ymm(true) == [0x1111, 0x2222, 0x5555, 0x6666]
}

fn watch(thread: u64, dr0: u64, dr1: u64, dr7: u64) -> bool {
    let mut context = Context([0; 154]);
    context.0[FLAGS] = DEBUG_REGISTERS;
    (context.0[DR0], context.0[DR1], context.0[DR7]) = (dr0, dr1, dr7);
    // SAFETY: a whole CONTEXT
    unsafe { SetThreadContext(thread, &context) != 0 }
}

#[inline(never)]
extern "C" fn counted() {
    CALLS.fetch_add(1, Ordering::SeqCst);
}

fn touch() {
    WATCHED.store(std::hint::black_box(1), Ordering::SeqCst);
}

extern "system" fn watched_thread(_: *const u8) -> u32 {
    touch();
    0
}

/// `mov ss` holds a data breakpoint back until the next instruction is done: after `int3` or `syscall` that is in the
/// kernel, which has to survive it.
fn after_mov_ss() -> bool {
    static SELECTOR: AtomicU32 = AtomicU32::new(0);
    let own = GetCurrentThreadId as *const u8;
    // SAFETY: the stub of an imported function, which is the kernel's: `mov r10, rcx; mov eax, number; syscall`
    let code = unsafe { std::slice::from_raw_parts(own, 16) };
    let number = code.windows(8).position(|w| w[0] == 0xB8 && w[5] == 0x0F && w[6] == 0x05);
    let Some(at) = number else { return false };
    let number = u32::from_le_bytes([code[at + 1], code[at + 2], code[at + 3], code[at + 4]]);
    let selector = SELECTOR.as_ptr();
    // SAFETY: the current SS
    unsafe { asm!("mov word ptr [{}], ss", in(reg) selector) }
    // read and write, 2 bytes
    if !watch(unsafe { GetCurrentThread() }, selector as u64, 0, 1 | 0b0111 << 16) {
        return false;
    }
    let answer: u32;
    // SAFETY: SS keeps its value; the system call only asks for the thread id
    unsafe {
        asm!("mov ss, word ptr [{}]", "int3", in(reg) selector);
        asm!("mov ss, word ptr [{}]", "syscall", in(reg) selector, inlateout("eax") number => answer,
            out("rcx") _, out("r11") _, out("r10") _, out("rdx") _, out("r8") _, out("r9") _)
    }
    let off = watch(unsafe { GetCurrentThread() }, 0, 0, 0);
    off && answer == unsafe { GetCurrentThreadId() }
}

fn debug_registers() -> bool {
    // SAFETY: a pseudo handle
    let me = unsafe { GetCurrentThread() };
    let word = WATCHED.as_ptr() as u64;
    HITS.store(0, Ordering::SeqCst);
    let mut ok = watch(me, word, counted as *const () as u64, WATCH_WRITE | WATCH_EXECUTE);
    touch();
    ok &= HITS.load(Ordering::SeqCst) == 1;
    counted();
    ok &= HITS.load(Ordering::SeqCst) == 2 && CALLS.load(Ordering::SeqCst) == 1;
    // the kernel writes there too: no harm, no exception
    let mut count = 0u64;
    ok &= watch(me, &raw const count as u64, 0, WATCH_WRITE) && unsafe { QueryPerformanceCounter(&mut count) } != 0;
    let mut context = Context([0; 154]);
    context.0[FLAGS] = DEBUG_REGISTERS;
    // SAFETY: a whole CONTEXT
    ok &= unsafe { GetThreadContext(me, &mut context) } != 0;
    ok &= context.0[DR0] == &raw const count as u64 && context.0[DR7] & 0xFF == 1;
    // addresses of the kernel do not get in
    ok &= watch(me, 0xFFFF_8000_0000_0000, 0, WATCH_WRITE);
    // SAFETY: as above
    ok &= unsafe { GetThreadContext(me, &mut context) } != 0 && context.0[DR0] == 0 && context.0[DR7] == 0;
    let _ = (context.0[DR1], context.0[DR6]);
    ok &= watch(me, 0, 0, 0);
    touch();
    ok &= HITS.load(Ordering::SeqCst) == 2;
    // another thread, set up before it runs
    // SAFETY: a thread of this program that only writes a word
    unsafe {
        let thread = CreateThread(null(), 0, watched_thread, null(), 4, null_mut());
        ok &= thread != 0 && watch(thread, word, 0, WATCH_WRITE);
        ok &= ResumeThread(thread) == 1 && WaitForSingleObject(thread, 10_000) == 0;
    }
    ok && HITS.load(Ordering::SeqCst) == 3
}

pub fn run() {
    // SAFETY: a handler for this program's exceptions
    let added = unsafe { AddVectoredExceptionHandler(1, handler) };
    println!("isa: extended state in exceptions {}", extended());
    println!("isa: debug registers {}", debug_registers());
    println!("isa: breakpoint behind mov ss {}", after_mov_ss());
    // SAFETY: the handle from above
    unsafe { RemoveVectoredExceptionHandler(added) };
    let (selectors, flags): (u64, u64);
    // SAFETY: reads segment registers, and sets and clears AC
    unsafe {
        asm!("mov {0:e}, ds", "shl {0}, 32", "mov {1:e}, es", "or {0}, {1}", out(reg) selectors, out(reg) _);
        asm!("pushfq", "or qword ptr [rsp], 0x40000", "popfq", "pushfq", "pop {0}",
            "pushfq", "and qword ptr [rsp], -262145", "popfq", out(reg) flags);
    }
    let thread = std::thread::spawn(|| {
        let (ds, es): (u32, u32);
        // SAFETY: as above
        unsafe { asm!("mov {0:e}, ds", "mov {1:e}, es", out(reg) ds, out(reg) es) }
        ds == 0x2B && es == 0x2B
    });
    let new = thread.join().unwrap_or(false);
    println!("isa: segments and alignment flag {}", selectors == 0x2B_0000_002B && new && flags >> 18 & 1 == 1);
}
