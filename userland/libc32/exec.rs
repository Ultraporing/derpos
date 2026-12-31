//! The 32 bit side of `hello-std exec` (`musl.elf` in the same folder): what `execve` keeps, the change to 64 bit
//! and back, and a 32 bit tracer of a child that becomes a 64 bit program.

use super::*;

unsafe extern "C" {
    fn getenv(name: *const c_char) -> *const c_char;
    fn atoi(text: *const c_char) -> c_int;
    fn snprintf(out: *mut u8, size: usize, format: *const c_char, ...) -> c_int;
    fn sigprocmask(how: c_int, new: *const events::Signals, old: *mut events::Signals) -> c_int;
    fn setenv(name: *const c_char, value: *const c_char, overwrite: c_int) -> c_int;
    fn fflush(stream: *mut u8) -> c_int;
}

const PTRACE: c_int = 26;

unsafe fn say(name: &core::ffi::CStr, good: bool) {
    let word = if good { c"true" } else { c"false" };
    unsafe { printf(c"exec: %s %s\n".as_ptr(), name.as_ptr(), word.as_ptr()) };
}

/// Becomes `program`; returns only if that failed.
unsafe fn become_program(program: &core::ffi::CStr, args: &[*const c_char]) -> c_int {
    let mut argv = [core::ptr::null::<c_char>(); 8];
    argv[0] = program.as_ptr();
    argv[1] = c"exec".as_ptr();
    argv[2..2 + args.len()].copy_from_slice(args);
    // what `printf` still holds would be gone with the program
    unsafe { fflush(core::ptr::null_mut()) };
    unsafe { execv(program.as_ptr(), argv.as_ptr()) };
    111
}

extern "C" fn thread_id(out: *mut u8) -> *mut u8 {
    unsafe { *out.cast::<c_int>() = getpid() };
    out
}

/// What the 64 bit program left: `args` are the kept descriptor, the closed one and the process id.
unsafe fn report(args: [*const c_char; 3]) -> c_int {
    unsafe {
        let [kept, closed, pid] = args.map(|a| atoi(a));
        let mut magic = [0u8; 4];
        let tid = syscall(224);
        say(c"64 to 32: same process", getpid() == pid && tid == pid);
        say(c"64 to 32: descriptors", read(kept, magic.as_mut_ptr(), 4) == 4 && magic == *b"\x7fELF");
        say(c"64 to 32: close on exec", read(closed, magic.as_mut_ptr(), 4) == -1);
        let mut old = [[0usize; 35]; 2];
        let mut blocked = events::Signals([0; 32]);
        sigaction(10, core::ptr::null(), old[0].as_mut_ptr().cast());
        sigaction(12, core::ptr::null(), old[1].as_mut_ptr().cast());
        sigprocmask(0, core::ptr::null(), &mut blocked);
        say(c"64 to 32: signals", old[0][0] == 0 && old[1][0] == 1 && blocked.0[0] & 1 != 0);
        let sent = getenv(c"SENT".as_ptr());
        say(c"64 to 32: environment", !sent.is_null() && strcmp(sent, c"64".as_ptr()) == 0);
        let (mut thread, mut seen) = (0usize, 0i32);
        let started = pthread_create(&mut thread, core::ptr::null(), thread_id, (&raw mut seen).cast()) == 0;
        say(
            c"64 to 32: threads and storage",
            started && pthread_join(thread, core::ptr::null_mut()) == 0 && seen == pid,
        );
        let mut line = [0u8; 64];
        let cmdline = open(c"/proc/self/cmdline".as_ptr(), 0);
        let length = read(cmdline, line.as_mut_ptr(), line.len());
        close(cmdline);
        let expected = c"xlibc.elf".as_ptr();
        // the first two arguments, each with its NUL
        say(
            c"64 to 32: cmdline",
            length > 15
                && strcmp(line.as_ptr().cast(), expected) == 0
                && strcmp(line.as_ptr().add(10).cast(), c"exec".as_ptr()) == 0,
        );
        // `execve` (11) with arrays that cannot be read
        let program = c"./musl.elf".as_ptr();
        let good = [program, core::ptr::null()];
        say(c"32 bit: an unreadable argument array is refused", refused(syscall(11, program, 8usize, 0usize), 14));
        say(
            c"32 bit: an unreadable environment array is refused",
            refused(syscall(11, program, good.as_ptr(), 8usize), 14),
        );
        setenv(c"MARK".as_ptr(), c"32".as_ptr(), 1);
        become_program(c"./musl.elf", &[c"back".as_ptr(), args[0], args[1], args[2]])
    }
}

unsafe fn ptrace(request: c_int, pid: c_int, address: usize, data: usize) -> c_int {
    unsafe { syscall(PTRACE, request, pid, address, data) }
}

/// A 32 bit tracer whose child becomes a 64 bit program: it sees the low halves and the 64 bit code segment.
unsafe fn trace() -> c_int {
    unsafe {
        let pid = fork();
        if pid == 0 {
            ptrace(0, 0, 0, 0);
            raise(19);
            _exit(become_program(c"./musl.elf", &[c"ids".as_ptr(), c"0".as_ptr()]))
        }
        let mut status = 0;
        waitpid(pid, &mut status, 0);
        ptrace(0x4200, pid, 0, 0x10);
        ptrace(7, pid, 0, 0);
        waitpid(pid, &mut status, 0);
        let mut former = 0u32;
        ptrace(0x4201, pid, 0, (&raw mut former) as usize);
        say(c"32 bit tracer: exec event", status >> 8 == 5 | 4 << 8 && former == pid as u32);
        let mut regs = [0u32; 17];
        let got = ptrace(12, pid, 0, regs.as_mut_ptr() as usize) == 0;
        say(c"32 bit tracer: registers", got && regs[6] == -38i32 as u32 && regs[11] == 59 && regs[13] == 0x33);
        ptrace(7, pid, 0, 0);
        let ended = waitpid(pid, &mut status, 0) == pid && status == 1 << 8;
        say(c"32 bit tracer: end", ended);
        poke();
        0
    }
}

/// `PTRACE_POKEUSER` of `edx` in a 64 bit child: the upper halves of its other registers stay.
unsafe fn poke() {
    unsafe {
        let pid = fork();
        if pid == 0 {
            ptrace(0, 0, 0, 0);
            raise(19);
            _exit(become_program(c"./musl.elf", &[c"held".as_ptr()]))
        }
        let mut status = 0;
        waitpid(pid, &mut status, 0);
        ptrace(7, pid, 0, 0);
        waitpid(pid, &mut status, 0); // the SIGTRAP of its `execve`
        ptrace(7, pid, 0, 0);
        waitpid(pid, &mut status, 0); // its own SIGSTOP
        let stopped = status == 0x137F;
        let poked = ptrace(6, pid, 8, 0x55) == 0;
        ptrace(7, pid, 0, 0);
        let ended = waitpid(pid, &mut status, 0) == pid && status == 0;
        say(c"32 bit tracer: poke of one register", stopped && poked && ended);
    }
}

/// `xlibc.elf exec <what> ...`
pub unsafe fn run(argc: c_int, argv: *const *const c_char) -> c_int {
    unsafe {
        let argument = |i: c_int| if i < argc { *argv.offset(i as isize) } else { c"".as_ptr() };
        let is = |name: &core::ffi::CStr| strcmp(argument(2), name.as_ptr()) == 0;
        if is(c"report") {
            report([argument(3), argument(4), argument(5)])
        } else if is(c"loop") {
            let left = atoi(argument(3));
            if left <= 0 {
                return 9;
            }
            let mut text = [0u8; 16];
            snprintf(text.as_mut_ptr(), text.len(), c"%d".as_ptr(), left - 1);
            become_program(c"./musl.elf", &[c"loop".as_ptr(), text.as_ptr().cast()])
        } else if is(c"ids") {
            let own = getpid();
            if atoi(argument(3)) == own && syscall(224) == own { 44 } else { 1 }
        } else if is(c"through") {
            // under a tracer: one call of this program, then back to 64 bit
            sched_yield();
            become_program(c"./musl.elf", &[c"last".as_ptr()])
        } else if is(c"shell") {
            crate::shell::run()
        } else if is(c"ownsh") {
            crate::shell::own()
        } else if is(c"trace") {
            trace()
        } else {
            2
        }
    }
}
