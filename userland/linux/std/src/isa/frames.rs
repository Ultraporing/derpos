//! What a signal handler gets and what CR0.AM is for: initial vector registers, a frame whose sizes match the
//! permitted components, and an alignment fault once the program sets AC.

use super::{in_child, leaf, syscall};
use std::arch::asm;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};

const SIGBUS: i32 = 7;
const SIGUSR2: i32 = 12;
const ARCH_GET_XCOMP_PERM: u64 = 0x1022;

unsafe extern "C" {
    fn signal(number: i32, handler: extern "C" fn(i32)) -> usize;
}

static SEEN: AtomicU64 = AtomicU64::new(0);
static FRAME: AtomicU32 = AtomicU32::new(0);
static WANTED: AtomicU64 = AtomicU64::new(0);

/// The components the program may use and the size of their XSAVE area.
fn permitted() -> (u64, u32) {
    let low: u32;
    let high: u32;
    // SAFETY: only called with OSXSAVE
    unsafe { asm!("xgetbv", in("ecx") 0, out("eax") low, out("edx") high) }
    let mut mask = u64::from(high) << 32 | u64::from(low);
    let mut asked = 0u64;
    if syscall(158, [ARCH_GET_XCOMP_PERM, &raw mut asked as u64, 0, 0]) == 0 {
        mask &= asked;
    }
    let size = (2..63).filter(|n| mask >> n & 1 != 0).map(|n| leaf(0xD, n)).map(|r| r.eax + r.ebx).max();
    (mask, size.unwrap_or(0).max(576))
}

/// The kernel passes the context to every handler, also to one that did not ask for it.
extern "C" fn on_signal(_: i32, _: *const u8, context: *const u8) {
    let seen: u64;
    // SAFETY: reads XMM7 before anything else uses it
    unsafe { asm!("movq {}, xmm7", out(reg) seen) }
    SEEN.store(seen, Ordering::SeqCst);
    if leaf(1, 0).ecx >> 27 & 1 == 0 {
        FRAME.store(1, Ordering::SeqCst);
        return;
    }
    let (mask, size) = permitted();
    // SAFETY: `fpstate` of the context, and the image with its trailing magic
    let good = unsafe {
        let state = context.add(40 + 23 * 8).cast::<*const u8>().read();
        let word = |at: usize| state.add(at).cast::<u32>().read_unaligned();
        word(464) == 0x4650_5853
            && word(468) == size + 4
            && state.add(472).cast::<u64>().read_unaligned() == mask
            && word(480) == size
            && word(size as usize) == 0x4650_5845
    };
    FRAME.store(u32::from(good), Ordering::SeqCst);
    WANTED.store(mask, Ordering::SeqCst);
}

fn handler_state() -> (bool, bool) {
    type Full = extern "C" fn(i32, *const u8, *const u8);
    // SAFETY: a handler that takes what the kernel passes
    let handler = unsafe { std::mem::transmute::<Full, extern "C" fn(i32)>(on_signal) };
    // SAFETY: as above
    unsafe { signal(SIGUSR2, handler) };
    let thread = syscall(186, [0; 4]) as u64;
    let kept: u64;
    // SAFETY: tkill of the own thread; XMM7 is the program's and comes back with sigreturn
    unsafe {
        asm!("pcmpeqd xmm7, xmm7", "syscall", "movq {}, xmm7", out(reg) kept, inlateout("rax") 200u64 => _,
            in("rdi") thread, in("rsi") u64::from(SIGUSR2 as u32), out("rcx") _, out("r11") _, out("xmm7") _)
    }
    (SEEN.load(Ordering::SeqCst) == 0 && kept == !0, FRAME.load(Ordering::SeqCst) == 1)
}

/// An unaligned read with AC set: SIGBUS.
fn alignment() -> bool {
    let data = [0u64; 2];
    let ended = in_child(|| {
        // SAFETY: the read stays inside `data`; it is expected to fault, else AC is cleared again
        unsafe {
            asm!("pushfq", "or qword ptr [rsp], 0x40000", "popfq", "mov {value:e}, dword ptr [{data} + 1]",
                "pushfq", "and qword ptr [rsp], -262145", "popfq",
                data = in(reg) data.as_ptr(), value = out(reg) _)
        }
    });
    ended == SIGBUS
}

pub fn run() -> u32 {
    // not counted: emulators without alignment checks say false
    super::state::report("alignment check", alignment());
    let (registers, frame) = handler_state();
    super::state::report("signal handler starts with initial registers", registers)
        + super::state::report("signal frame holds the permitted state", frame)
}
