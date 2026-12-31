//! The state behind the instructions: each thread's segment bases, protection key rights and tiles survive task
//! switches, signals and fork, and the kernel works whatever the program's protection keys forbid.

use super::{SIGILL, SIGSEGV, fork, in_child, leaf, syscall, waitpid};
use std::arch::asm;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;

const SIGUSR1: i32 = 10;
const ARCH_GET_GS: u64 = 0x1004;
const ARCH_GET_XCOMP_SUPP: u64 = 0x1021;
const ARCH_GET_XCOMP_PERM: u64 = 0x1022;
const ARCH_REQ_XCOMP_PERM: u64 = 0x1023;
const TILE_DATA: u64 = 18;

unsafe extern "C" {
    fn signal(number: i32, handler: extern "C" fn(i32)) -> usize;
    fn raise(number: i32) -> i32;
}

pub fn report(name: &str, ok: bool) -> u32 {
    println!("isa: {name} {ok}");
    u32::from(!ok)
}

/// Runs `act` in four threads that switch against each other; true if all of them say so.
fn threads(act: fn(u64) -> bool) -> bool {
    let workers: Vec<_> = (1..=4).map(|n| std::thread::spawn(move || act(n))).collect();
    workers.into_iter().all(|w| w.join().unwrap_or(false))
}

fn pause() {
    std::thread::sleep(Duration::from_millis(2));
}

fn gs_base() -> u64 {
    let value: u64;
    // SAFETY: only called with FSGSBASE
    unsafe { asm!("rdgsbase {}", out(reg) value) }
    value
}

fn set_gs_base(value: u64) {
    // SAFETY: only called with FSGSBASE; the program does not use GS
    unsafe { asm!("wrgsbase {}", in(reg) value) }
}

fn keeps_gs(thread: u64) -> bool {
    let mine = 0x1234_0000_0000 + thread * 0x1000;
    set_gs_base(mine);
    (0..50).all(|_| {
        pause();
        let mut asked = 0u64;
        let done = syscall(158, [ARCH_GET_GS, &raw mut asked as u64, 0, 0]);
        gs_base() == mine && done == 0 && asked == mine
    })
}

fn segment_bases() -> u32 {
    set_gs_base(0x5555_0000);
    let child = in_child(|| {
        if gs_base() != 0x5555_0000 {
            // SAFETY: the child ends here
            unsafe { super::_exit(1) }
        }
    });
    let kept = threads(keeps_gs) && gs_base() == 0x5555_0000;
    set_gs_base(0);
    report("gs base per thread", kept) + report("gs base after fork", child == 0)
}

fn rdpkru() -> u32 {
    let value: u32;
    // SAFETY: only called with OSPKE
    unsafe { asm!("rdpkru", in("ecx") 0, out("eax") value, out("edx") _) }
    value
}

fn wrpkru(value: u32) {
    // SAFETY: only called with OSPKE; the caller does not touch denied memory
    unsafe { asm!("wrpkru", in("eax") value, in("ecx") 0, in("edx") 0) }
}

fn keeps_pkru(thread: u64) -> bool {
    let mine = (thread as u32) << 8;
    wrpkru(mine);
    (0..50).all(|_| {
        pause();
        rdpkru() == mine
    })
}

/// A system call that has the kernel write memory while every key is denied: it must work and not stop the kernel.
fn kernel_ignores_keys() -> bool {
    let mut time = [0u64; 2];
    let result: i64;
    // SAFETY: no access to memory of the program between the two WRPKRU; the kernel writes the two words
    unsafe {
        asm!("mov eax, 0xFFFFFFFF", "xor ecx, ecx", "xor edx, edx", "wrpkru", "mov eax, 228", "mov edi, 1",
            "syscall", "mov r8, rax", "xor eax, eax", "xor ecx, ecx", "xor edx, edx", "wrpkru",
            in("rsi") time.as_mut_ptr(), out("r8") result, out("rax") _, out("rcx") _, out("rdx") _, out("rdi") _,
            out("r11") _)
    }
    result == 0 && time != [0, 0]
}

fn protection_keys() -> u32 {
    let key = syscall(330, [0, 0, 0, 0]);
    // mmap, anonymous and private
    let page = syscall(9, [0, 4096, 3, 0x22]);
    if key <= 0 || page <= 0 {
        return report("pkey_alloc", false);
    }
    let tagged = syscall(329, [page as u64, 4096, 3, key as u64]);
    let word = page as *mut u32;
    // SAFETY: a page of our own
    unsafe { word.write_volatile(7) };
    let deny = |bits: u32| wrpkru(rdpkru() & !(3 << (key * 2)) | bits << (key * 2));
    deny(2);
    // SAFETY: the write is expected to fault in the child; reading stays allowed
    let write = in_child(|| unsafe { word.write_volatile(8) });
    let readable = unsafe { word.read_volatile() } == 7;
    deny(1);
    // SAFETY: the read is expected to fault in the child
    let read = in_child(|| unsafe {
        word.read_volatile();
    });
    deny(0);
    let failed = report("pkey_mprotect", tagged == 0 && readable && write == SIGSEGV && read == SIGSEGV);
    let failed = failed + report("kernel copies with keys denied", kernel_ignores_keys());
    let failed = failed + report("pkru per thread", threads(keeps_pkru));
    wrpkru(0);
    failed + report("pkey_free", syscall(331, [key as u64, 0, 0, 0]) == 0)
}

#[repr(C, align(64))]
struct Tile([u8; 1024]);

/// One tile of 16 rows of 64 bytes.
fn configure() {
    let mut config = [0u8; 64];
    config[0] = 1; // palette
    config[16] = 64; // bytes per row of tmm0
    config[48] = 16; // rows of tmm0
    // SAFETY: the configuration is 64 bytes
    unsafe { asm!("ldtilecfg [{}]", in(reg) config.as_ptr()) }
}

fn configured() -> bool {
    let mut config = [0u8; 64];
    // SAFETY: stores 64 bytes
    unsafe { asm!("sttilecfg [{}]", in(reg) config.as_mut_ptr()) }
    config[0] != 0
}

fn load_tile(seed: u8) {
    let data = Tile(std::array::from_fn(|i| seed.wrapping_add(i as u8)));
    // SAFETY: 16 rows of 64 bytes
    unsafe { asm!("tileloadd tmm0, [{data} + {stride}]", data = in(reg) data.0.as_ptr(), stride = in(reg) 64u64) }
}

fn tile_is(seed: u8) -> bool {
    let mut data = Tile([0; 1024]);
    // SAFETY: as configured, 16 rows of 64 bytes
    unsafe { asm!("tilestored [{data} + {stride}], tmm0", data = in(reg) data.0.as_mut_ptr(), stride = in(reg) 64u64) }
    data.0.iter().enumerate().all(|(i, &b)| b == seed.wrapping_add(i as u8))
}

fn release() {
    // SAFETY: the registers are our own
    unsafe { asm!("tilerelease") }
}

fn keeps_tiles(thread: u64) -> bool {
    let seed = thread as u8 * 40;
    configure();
    load_tile(seed);
    let kept = (0..50).all(|_| {
        pause();
        tile_is(seed)
    });
    release();
    kept
}

static HANDLER: AtomicU32 = AtomicU32::new(0);

/// The handler starts without tiles and may use its own.
extern "C" fn on_signal(_: i32) {
    let fresh = !configured();
    configure();
    load_tile(200);
    pause();
    HANDLER.store(1 + u32::from(fresh && tile_is(200)), Ordering::SeqCst);
}

fn tiles() -> u32 {
    // before the permission the first use is an unknown instruction
    let refused = in_child(|| {
        configure();
        load_tile(1);
    });
    let mut features = [0u64; 2];
    let supported = syscall(158, [ARCH_GET_XCOMP_SUPP, &raw mut features[0] as u64, 0, 0]);
    let asked = syscall(158, [ARCH_REQ_XCOMP_PERM, TILE_DATA, 0, 0]);
    let permitted = syscall(158, [ARCH_GET_XCOMP_PERM, &raw mut features[1] as u64, 0, 0]);
    let granted = supported == 0 && asked == 0 && permitted == 0 && features.iter().all(|f| f >> TILE_DATA & 1 != 0);
    let mut failed = report("amx refused without permission", refused == SIGILL);
    failed += report("amx permission", granted);
    if !granted {
        return failed;
    }
    failed += report("amx tiles per thread", threads(keeps_tiles));
    configure();
    load_tile(3);
    // SAFETY: a handler of the signature signal() takes
    unsafe {
        signal(SIGUSR1, on_signal);
        raise(SIGUSR1);
    }
    let handled = HANDLER.load(Ordering::SeqCst) == 2;
    failed += report("amx in a signal handler", handled && configured() && tile_is(3));
    // fork: the child has the permission and no tile data
    // SAFETY: the child only uses its own registers and leaves
    let child = unsafe { fork() };
    if child == 0 {
        // neither tile data nor a configuration
        if configured() {
            unsafe { super::_exit(1) }
        }
        configure();
        load_tile(9);
        let ok = tile_is(9);
        unsafe { super::_exit(i32::from(!ok)) }
    }
    let mut status = 0;
    unsafe { waitpid(child, &mut status, 0) };
    failed += report("amx after fork", status == 0 && tile_is(3));
    release();
    failed
}

pub fn run() -> u32 {
    let mut failed = 0;
    let extended = leaf(7, 0);
    if extended.ebx & 1 != 0 {
        failed += segment_bases();
    }
    if extended.ecx >> 4 & 1 != 0 {
        failed += protection_keys();
    }
    if extended.edx >> 24 & 1 != 0 {
        failed += tiles();
    }
    failed
}
