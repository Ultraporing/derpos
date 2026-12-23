//! Test program for DerpOS user mode. It uses the Linux x86-64 system call ABI;
//! CI also runs the same binary on Linux.

#![no_std]
#![no_main]

use core::arch::{asm, global_asm};

mod hostile;

const READ: u64 = 0;
const WRITE: u64 = 1;
const OPEN: u64 = 2;
const CLOSE: u64 = 3;
const LSEEK: u64 = 8;
const MMAP: u64 = 9;
const FSTAT: u64 = 5;
const POLL: u64 = 7;
const MPROTECT: u64 = 10;
const BRK: u64 = 12;
const IOCTL: u64 = 16;
const WRITEV: u64 = 20;
const UNAME: u64 = 63;
const CLOCK_GETTIME: u64 = 228;
const GETRANDOM: u64 = 318;
const NANOSLEEP: u64 = 35;
const GETPID: u64 = 39;
const EXIT_GROUP: u64 = 231;

fn syscall(number: u64, a: u64, b: u64, c: u64, d: u64, e: u64, f: u64) -> i64 {
    let result;
    unsafe {
        asm!("syscall", inlateout("rax") number => result, in("rdi") a, in("rsi") b, in("rdx") c,
             in("r10") d, in("r8") e, in("r9") f, out("rcx") _, out("r11") _, options(nostack));
    }
    result
}

/// `path` must end with a NUL byte.
fn open(path: *const u8, flags: u64) -> i64 {
    syscall(OPEN, path as u64, flags, 0o644, 0, 0, 0)
}

/// Copies `from` to descriptor `to`; false on a read or write error.
fn copy(from: i64, to: i64) -> bool {
    let mut buffer = [0u8; 4096];
    loop {
        let n = syscall(READ, from as u64, buffer.as_mut_ptr() as u64, buffer.len() as u64, 0, 0, 0);
        if n <= 0 {
            return n == 0;
        }
        if syscall(WRITE, to as u64, buffer.as_ptr() as u64, n as u64, 0, 0, 0) != n {
            return false;
        }
    }
}

fn close(descriptor: i64) -> i64 {
    syscall(CLOSE, descriptor as u64, 0, 0, 0, 0, 0)
}

fn write(data: &[u8]) -> i64 {
    syscall(WRITE, 1, data.as_ptr() as u64, data.len() as u64, 0, 0, 0)
}

fn print(text: &str) {
    write(text.as_bytes());
}

fn number(mut n: u64) {
    let mut digits = [0u8; 20];
    let mut at = digits.len();
    loop {
        at -= 1;
        digits[at] = b'0' + (n % 10) as u8;
        n /= 10;
        if n == 0 {
            break;
        }
    }
    write(&digits[at..]);
}

fn exit(code: u64) -> ! {
    loop {
        syscall(EXIT_GROUP, code, 0, 0, 0, 0, 0);
    }
}

fn sleep_ms(ms: u64) {
    let time = [ms / 1000, ms % 1000 * 1_000_000];
    syscall(NANOSLEEP, time.as_ptr() as u64, 0, 0, 0, 0, 0);
}

// The kernel starts a program with argc, argv.. on the stack, as Linux does.
global_asm!(
    ".global _start",
    "_start:",
    "mov rdi, rsp",
    "lea rsi, [rip + __ehdr_start]", // where the image was loaded
    "lea rdx, [rip + _DYNAMIC]",
    "and rsp, -16",
    "call start",
);

/// A static PIE has to relocate itself: Linux does not do it. Must run before
/// anything that uses a stored address.
unsafe fn relocate(base: u64, mut dynamic: *const [u64; 2]) {
    unsafe {
        let (mut table, mut size) = (0, 0);
        while (*dynamic)[0] != 0 {
            match (*dynamic)[0] {
                7 => table = (*dynamic)[1], // DT_RELA
                8 => size = (*dynamic)[1],  // DT_RELASZ
                _ => {}
            }
            dynamic = dynamic.add(1);
        }
        let mut entry = (base + table) as *const [u64; 3];
        for _ in 0..size / 24 {
            let [offset, kind, addend] = *entry;
            if kind & 0xFFFF_FFFF == 8 {
                *((base + offset) as *mut u64) = base + addend; // R_X86_64_RELATIVE
            }
            entry = entry.add(1);
        }
    }
}

/// Argument `n` as bytes.
unsafe fn argument<'a>(stack: *const u64, n: u64) -> &'a [u8] {
    unsafe {
        if n >= *stack {
            return b"";
        }
        let start = *stack.add(1 + n as usize) as *const u8;
        let mut length = 0;
        while *start.add(length) != 0 {
            length += 1;
        }
        core::slice::from_raw_parts(start, length)
    }
}

#[unsafe(no_mangle)]
extern "C" fn start(stack: *const u64, base: u64, dynamic: *const [u64; 2]) -> ! {
    unsafe { relocate(base, dynamic) }
    match unsafe { argument(stack, 1) } {
        b"" => {
            // a static table of pointers: checks that relocations were applied
            static WORDS: [&str; 3] = ["Hello ", "from ", "user mode"];
            WORDS.iter().for_each(|w| print(w));
            print(", pid ");
            number(syscall(GETPID, 0, 0, 0, 0, 0, 0) as u64);
            print(" — äöü €\n");
            exit(0)
        }
        b"fault" => {
            print("reading kernel memory\n");
            unsafe { core::ptr::read_volatile(0x10_0000 as *const u64) };
            print("NOT STOPPED\n");
        }
        b"int80" => {
            print("calling int 80h\n");
            unsafe { asm!("int 0x80", in("eax") 1) };
            print("NOT STOPPED\n");
        }
        b"priv" => {
            print("executing cli\n");
            unsafe { asm!("cli") };
            print("NOT STOPPED\n");
        }
        b"hostile" => {
            hostile::calls();
            exit(0)
        }
        b"badstack" => hostile::bad_stack(),
        b"eatmem" => {
            hostile::memory();
            exit(0)
        }
        b"badptr" => {
            // the kernel must refuse to read its own memory for a program
            let result = syscall(WRITE, 1, 0x10_0000, 16, 0, 0, 0);
            print(if result == -14 { "bad pointer refused\n" } else { "NOT REFUSED\n" });
            let unknown = syscall(9999, 0, 0, 0, 0, 0, 0);
            print(if unknown == -38 { "unknown call refused\n" } else { "NOT REFUSED\n" });
            exit(0)
        }
        b"memory" => {
            let size = 8 << 20;
            let at = syscall(MMAP, 0, size, 3, 0x22, u64::MAX, 0);
            if at > 0 {
                let words = unsafe { core::slice::from_raw_parts_mut(at as *mut u64, size as usize / 8) };
                words.iter_mut().enumerate().for_each(|(i, w)| *w = i as u64);
                let sum: u64 = words.iter().sum();
                let n = words.len() as u64;
                print(if sum == n * (n - 1) / 2 { "memory OK\n" } else { "memory BROKEN\n" });
                exit(0)
            }
            print("mmap failed\n");
        }
        b"count" => {
            for i in 1..=5 {
                number(i);
                print(" ");
                sleep_ms(100);
            }
            print("done\n");
            exit(7)
        }
        b"spin" => {
            print("spinning\n");
            loop {
                core::hint::spin_loop();
            }
        }
        b"keys" => {
            // raw mode: every key arrives at once, 'q' ends the program; "nosig" also turns off the signal keys
            // (Ctrl+C is then read as the byte 3 instead of interrupting the program)
            let mut termios = [0u8; 36];
            syscall(IOCTL, 0, 0x5401, termios.as_mut_ptr() as u64, 0, 0, 0);
            let mut lflag = u32::from_le_bytes([termios[12], termios[13], termios[14], termios[15]]);
            lflag &= !(2 | 8); // ICANON, ECHO
            if unsafe { argument(stack, 2) } == b"nosig" {
                lflag &= !1; // ISIG
            }
            termios[12..16].copy_from_slice(&lflag.to_le_bytes());
            syscall(IOCTL, 0, 0x5402, termios.as_ptr() as u64, 0, 0, 0);
            print("raw mode\n");
            loop {
                let mut byte = [0u8; 1];
                if syscall(READ, 0, byte.as_mut_ptr() as u64, 1, 0, 0, 0) != 1 {
                    print("input ended\n");
                    exit(1)
                }
                print("key ");
                write(&[b"0123456789abcdef"[(byte[0] >> 4) as usize], b"0123456789abcdef"[(byte[0] & 15) as usize]]);
                print("\n");
                if byte[0] == b'q' {
                    print("bye\n");
                    exit(0)
                }
            }
        }
        b"evdev" => {
            // the keyboard's event device: its name, then press and release events until 'q' comes up
            let device = open(b"/dev/input/event0\0".as_ptr(), 0);
            let mut name = [0u8; 64];
            let length = syscall(IOCTL, device as u64, 0x8040_4506, name.as_mut_ptr() as u64, 0, 0, 0); // EVIOCGNAME(64)
            let mut version = 0u32;
            syscall(IOCTL, device as u64, 0x8004_4501, &mut version as *mut u32 as u64, 0, 0, 0); // EVIOCGVERSION
            let mut types = [0u8; 4];
            syscall(IOCTL, device as u64, 0x8004_4520, types.as_mut_ptr() as u64, 0, 0, 0); // EVIOCGBIT(0, 4)
            let grabbed = syscall(IOCTL, device as u64, 0x4004_4590, 1, 0, 0, 0); // EVIOCGRAB: not to the terminal
            if device < 0 || length <= 1 || grabbed != 0 {
                print("evdev failed\n");
                exit(1)
            }
            print("device ");
            write(&name[..length as usize - 1]);
            print(", version ");
            number(version as u64);
            print(", types ");
            number(types[0] as u64);
            let mut poll = [device as u64 | 1 << 32]; // POLLIN
            print(", poll ");
            number(syscall(POLL, poll.as_mut_ptr() as u64, 1, 0, 0, 0, 0) as u64); // nothing waits yet
            print("\nevdev ready\n");
            loop {
                syscall(POLL, poll.as_mut_ptr() as u64, 1, u64::MAX, 0, 0, 0); // waits for an event
                let mut events = [0u8; 24 * 8];
                let n = syscall(READ, device as u64, events.as_mut_ptr() as u64, events.len() as u64, 0, 0, 0);
                if n <= 0 || n % 24 != 0 {
                    print("evdev read failed\n");
                    exit(1)
                }
                for e in events[..n as usize].chunks(24) {
                    let (kind, code) = (u16::from_le_bytes([e[16], e[17]]), u16::from_le_bytes([e[18], e[19]]));
                    let value = i32::from_le_bytes([e[20], e[21], e[22], e[23]]);
                    if kind != 1 {
                        continue; // EV_SYN
                    }
                    print("code ");
                    number(code as u64);
                    print(" value ");
                    number(value as u64);
                    print("\n");
                    if code == 16 && value == 0 {
                        print("bye\n");
                        exit(0)
                    }
                }
            }
        }
        b"cat" => {
            // arguments are NUL terminated in memory, as `open` needs them
            let file = open(unsafe { argument(stack, 2) }.as_ptr(), 0);
            if file >= 0 && copy(file, 1) && close(file) == 0 {
                exit(0)
            }
            print("cat failed\n");
        }
        b"copy" => {
            let from = open(unsafe { argument(stack, 2) }.as_ptr(), 0);
            let to = open(unsafe { argument(stack, 3) }.as_ptr(), 0o1101); // write, create, truncate
            if from >= 0 && to >= 0 && copy(from, to) && close(from) == 0 && close(to) == 0 {
                print("copied\n");
                exit(0)
            }
            print("copy failed\n");
        }
        b"echo" => {
            // repeats input lines until an empty one or the end of the input
            let mut line = [0u8; 256];
            loop {
                let n = syscall(READ, 0, line.as_mut_ptr() as u64, line.len() as u64, 0, 0, 0);
                if n <= 1 {
                    break;
                }
                print("got: ");
                write(&line[..n as usize]);
            }
            print("end of input\n");
            exit(0)
        }
        b"seek" => {
            // writes, patches the middle and reads the result back
            let path = unsafe { argument(stack, 2) }.as_ptr();
            let seek = |file: i64, at: i64, whence: u64| syscall(LSEEK, file as u64, at as u64, whence, 0, 0, 0);
            let file = open(path, 0o1101);
            let put = |data: &[u8]| syscall(WRITE, file as u64, data.as_ptr() as u64, data.len() as u64, 0, 0, 0);
            let written = file >= 0
                && put(b"0123456789") == 10
                && seek(file, 2, 0) == 2
                && put(b"ab") == 2
                && seek(file, 0, 2) == 10
                && put(b"!") == 1
                && close(file) == 0;
            let file = open(path, 0);
            let mut data = [0u8; 32];
            let ok = written
                && file >= 0
                && seek(file, -9, 2) == 2
                && syscall(READ, file as u64, data.as_mut_ptr() as u64, 32, 0, 0, 0) == 9
                && &data[..9] == b"ab456789!";
            print(if ok { "seek OK\n" } else { "seek BROKEN\n" });
            exit(0)
        }
        b"bigseek" => {
            // a file of 3 MiB written in pieces (it outgrows memory buffering), patched far inside, read back
            let path = unsafe { argument(stack, 2) }.as_ptr();
            let seek = |file: i64, at: i64, whence: u64| syscall(LSEEK, file as u64, at as u64, whence, 0, 0, 0);
            let block = [b'x'; 65536];
            let file = open(path, 0o1101);
            let mut ok = file >= 0;
            for _ in 0..48 {
                ok = ok
                    && syscall(WRITE, file as u64, block.as_ptr() as u64, block.len() as u64, 0, 0, 0)
                        == block.len() as i64;
            }
            ok = ok
                && seek(file, 2_000_000, 0) == 2_000_000
                && syscall(WRITE, file as u64, b"PATCH".as_ptr() as u64, 5, 0, 0, 0) == 5
                && seek(file, 0, 2) == 3_145_728
                && syscall(WRITE, file as u64, b"END".as_ptr() as u64, 3, 0, 0, 0) == 3
                && close(file) == 0;
            let file = open(path, 0);
            let mut data = [0u8; 16];
            ok = ok
                && file >= 0
                && seek(file, 0, 2) == 3_145_731
                && seek(file, 1_999_998, 0) == 1_999_998
                && syscall(READ, file as u64, data.as_mut_ptr() as u64, 9, 0, 0, 0) == 9
                && &data[..9] == b"xxPATCHxx"
                && seek(file, -3, 2) == 3_145_728
                && syscall(READ, file as u64, data.as_mut_ptr() as u64, 8, 0, 0, 0) == 3
                && &data[..3] == b"END";
            print(if ok {
                "bigseek OK
"
            } else {
                "bigseek BROKEN
"
            });
            exit(0)
        }
        b"libc" => {
            // what a C library asks for at start-up and in everyday use
            let mut ok = true;
            let mut check = |name: &str, good: bool| {
                if !good {
                    print("libc check failed: ");
                    print(name);
                    print("\n");
                    ok = false;
                }
            };
            let first = syscall(BRK, 0, 0, 0, 0, 0, 0) as u64;
            let grown = syscall(BRK, first + 20000, 0, 0, 0, 0, 0) as u64;
            check("brk", first != 0 && grown == first + 20000);
            if grown == first + 20000 {
                unsafe {
                    *(first as *mut u8) = 7;
                    *((first + 19999) as *mut u8) = 9;
                    check("brk memory", *(first as *const u8) == 7 && *((first + 19999) as *const u8) == 9);
                }
            }
            let parts = [(b"vec".as_ptr() as u64, 3u64), (b"tored\n".as_ptr() as u64, 6)];
            check("writev", syscall(WRITEV, 1, parts.as_ptr() as u64, 2, 0, 0, 0) == 9);
            let mut stat = [0u8; 144];
            check("fstat", syscall(FSTAT, 1, stat.as_mut_ptr() as u64, 0, 0, 0, 0) == 0 && stat[24..28] != [0; 4]);
            let mut name = [0u8; 390];
            check(
                "uname",
                syscall(UNAME, name.as_mut_ptr() as u64, 0, 0, 0, 0, 0) == 0 && name[0] != 0 && name[65 * 4] == b'x',
            );
            let mut time = [0u64; 2];
            check(
                "clock_gettime",
                syscall(CLOCK_GETTIME, 0, time.as_mut_ptr() as u64, 0, 0, 0, 0) == 0 && time[0] > 1_600_000_000,
            );
            let mut random = [0u8; 32];
            check(
                "getrandom",
                syscall(GETRANDOM, random.as_mut_ptr() as u64, 32, 0, 0, 0, 0) == 32 && random != [0; 32],
            );
            let mut termios = [0u8; 64];
            let answer = syscall(IOCTL, 1, 0x5401, termios.as_mut_ptr() as u64, 0, 0, 0);
            check("ioctl on a pipe or terminal", answer == 0 || answer == 0 - 25);
            check("mprotect", syscall(MPROTECT, first, 4096, 3, 0, 0, 0) == 0);
            let mut poll = [1u64 << 32 | 1, 0]; // descriptor 1, POLLOUT is 4: events in the upper half below
            poll[0] = 1 | 4 << 32;
            check("poll", syscall(POLL, poll.as_mut_ptr() as u64, 1, 0, 0, 0, 0) == 1);
            print(if ok { "libc OK\n" } else { "libc BROKEN\n" });
            exit(0)
        }
        _ => print("unknown mode\n"),
    }
    exit(1)
}

#[panic_handler]
fn panic(_: &core::panic::PanicInfo) -> ! {
    exit(101)
}
