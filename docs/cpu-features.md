# Processor features in programs

A program on DerpOS may execute what it could execute when writing machine code for the processor directly: every
ring 3 instruction that CPUID names. Privileged instructions stay with the kernel. CPUID itself is not filtered for
programs (they see the processor's own answer).

## What the system switches on

| Feature | Switched on by | State per thread | Told to programs |
| --- | --- | --- | --- |
| x87, MMX, 3DNow!, SSE to SSE4.2, SSE4a, AES, PCLMULQDQ, SHA | CR0, CR4.OSFXSR, OSXMMEXCPT | XSAVE (FXSAVE on old processors), signal frames | CPUID, `AT_HWCAP`, `/proc/cpuinfo`, `IsProcessorFeaturePresent` |
| AVX, AVX2, FMA, F16C, VAES, VPCLMULQDQ, GFNI, AVX-512 | XCR0 bits 2, 5 to 7 | as above | also `GetEnabledXStateFeatures` |
| AMX (tiles) | XCR0 bits 17 and 18, XFD | area sized from CPUID; tile data only after the first use | `arch_prctl(ARCH_REQ_XCOMP_PERM)`, `EnableProcessOptionalXStateFeatures` |
| APX | XCR0 bit 19 | XSAVE | CPUID |
| FSGSBASE | CR4.FSGSBASE | FS and GS base (kept across switches and fork), data selectors | `AT_HWCAP2`, `PF_RDWRFSGSBASE_AVAILABLE`, `arch_prctl(ARCH_GET_FS/GS, SET_FS/GS)` |
| Protection keys (RDPKRU, WRPKRU) | CR4.PKE, XCR0 bit 9 | PKRU (starts as on Linux, `0x55555554`) | `pkey_alloc`, `pkey_free`, `pkey_mprotect`, `SEGV_PKUERR`, `ospke` |
| RDTSC, RDTSCP, RDPID, RDPRU | CR4.TSD off, TSC_AUX = processor number | none | CPUID |
| UMONITOR, UMWAIT, TPAUSE | IA32_UMWAIT_CONTROL = 100000 (as Linux) | none | CPUID |
| MCOMMIT | EFER.MCOMMIT | none | CPUID |
| Alignment check (EFLAGS.AC) | CR0.AM | flags | `SIGBUS`, `STATUS_DATATYPE_MISALIGNMENT` |
| Hardware breakpoints | Windows: `SetThreadContext`; Linux: `perf_event_open` | DR0 to DR3, DR6, DR7 | `EXCEPTION_SINGLE_STEP`; counts, `SIGTRAP` |
| Performance counters (RDPMC) | CR4.PCE while the thread has a mapped event | the general counters, saved per thread | the event's mapped page |
| BMI1, BMI2, ADX, POPCNT, LZCNT, MOVBE, CMPXCHG16B, RDRAND, RDSEED, CLFLUSH(OPT), CLWB, CLZERO, CLDEMOTE, PREFETCHW, MOVDIRI, MOVDIR64B, SERIALIZE, MONITORX, MWAITX | nothing needed | none | CPUID |

Kernel safety: the kernel never relies on the program's GS base (only `syscall` entry and the way back to a 32 bit
program use GS, between two `swapgs`, where the kernel's own value counts). Protection keys also restrict the kernel's
accesses to a program's pages, so `usercopy` sets PKRU to 0 while it copies: unlike Linux, a system call does not fail
with `EFAULT` because the program denied itself a key.

AMX works as on Linux and Windows: a program asks first (without that the first tile instruction is `SIGILL` or
`STATUS_ILLEGAL_INSTRUCTION`), the thread gets its large area at the first use, a signal frame grows only while tiles
are permitted (the frame records size and features as Linux does), a new thread and a forked child start without tiles
(data and configuration), and
`execve` takes the permission back. The kernel's own vector code leaves tiles and PKRU alone.

## Not switched on

| Feature | Why |
| --- | --- |
| SGX (ENCLU), Key Locker (AESKLE), ENQCMD, user interrupts (SENDUIPI), PTWRITE | need a kernel driver or keys and tables that the system loads; none exists |
| CET shadow stacks, LAM | opt-in features of the system; not implemented |
| MPX, LWP | withdrawn by the vendors |

## Signals, exceptions and debug registers

- A Linux signal handler starts with initial x87, vector, tile and protection key registers; its frame holds the
  interrupted state for all components the process may use. A 32 bit frame has the FSAVE header in front of the
  image, and what a handler changes there counts.
- A Windows exception's CONTEXT has a CONTEXT_EX with the extended state (`GetXStateFeaturesMask`,
  `SetXStateFeaturesMask`, `LocateXStateFeature`); continuing loads it. New 64 bit threads have DS and ES `0x2B`.
- Debug registers: up to four breakpoints or watchpoints in the program's own addresses (no I/O breakpoints, no
  general detect). Another thread gets them from its next task switch on, a suspended one before it starts. The kernel
  ignores hits of its own accesses. `#DB` has a stack of its own, so a breakpoint held back by `mov ss` cannot run the
  kernel on the program's stack.

## Other threads' registers (Windows programs)

`SuspendThread` returns when the thread runs no instruction of its own any more: the scheduler parks it instead of
letting it return to user mode (a system call of it goes on until then). `GetThreadContext` and `SetThreadContext`
handle control, integer, segment, x87 and XMM, debug and extended (XSTATE) registers of 64 and 32 bit threads,
suspended or not (a running one is stopped for the call), the calling thread and the first thread of a child.
`InitializeContext(2)` and `CopyContext` are there. What a program hands in is filtered: only the user's flags count,
segment registers stay, MXCSR loses reserved bits, debug addresses of the kernel switch their slot off, and an
instruction pointer that is no address faults in the program. A context set on a thread inside a system call goes into
its registers when the call is over, over the call's result. As on Windows a new thread starts in a stub
(RtlUserThreadStart) with its function in RCX and the parameter in RDX (32 bit: EAX and EBX), the first thread of a
child started suspended with its entry point and the process block. The CONTEXT of an exception holds the x87 and XMM
registers, which derpbase's dispatcher stores there. A suspended thread does not outlive its program.

## Debugging and tracing (Linux programs)

`ptrace` as gdb and strace use it on 64 and 32 bit programs: `TRACEME`, `ATTACH`, `SEIZE`, `INTERRUPT`, `LISTEN`,
`DETACH`, `KILL`, continuing with or without a signal, single steps, system call stops (`SYSCALL`, `SYSEMU`,
`GET_SYSCALL_INFO`), memory (`PEEK`/`POKE`, also into read-only code), general, x87/SSE and XSAVE registers, the debug
registers through `struct user`, signal information and mask, and the events of fork, vfork, clone, exec and exit.
Who may be traced follows Linux with Yama's `ptrace_scope` 1: a descendant, a program that asked for it (`TRACEME`,
`PR_SET_PTRACER`), and only within the programs of one `run`. Never a Windows program, one that is not dumpable, or
kernel memory and addresses; registers a tracer sets are filtered like those of a signal frame.

`execve` goes from 64 to 32 bit and back, traced or not: the exec stop and `PTRACE_GET_SYSCALL_INFO` show the new
program's registers and architecture, and `orig_rax` its number of `execve`. A thread that is not the first one goes on
under the process id, and `PTRACE_GETEVENTMSG` tells its old one. x32 programs are not run (`ENOEXEC`, as on a Linux
built without x32).

Without `ptrace` requests: `/proc/<pid>/mem` and `process_vm_readv`/`writev` with the permission of attaching (or as
the tracer; `process_vm_*` keep to the rights of
the pages, `mem` and `ptrace` do not), `/proc/<pid>/maps`, `auxv`, `status` (with `TracerPid`), `task/<tid>/` and `exe`. Job control: the stop
signals stop a program until `SIGCONT`, `wait4`/`waitid` tell of both (`WUNTRACED`, `WCONTINUED`), tracees have group
stops and `PTRACE_LISTEN`. A call that a stop or a tracer interrupted goes on where no handler ran.

Tried with the real tools: gdb 18 (static) runs, breaks, steps, watches and follows threads; strace 7.2 (Alpine) with
`-f` traces 64 bit programs. gdb needs `set startup-with-shell off` where there is no `/bin/sh`
([linux-programs.md](linux-programs.md#binsh)). One difference in favour
of the program: a tracer that ends before its `PTRACE_ATTACH` took effect leaves it running, where Linux leaves it
stopped.

## Performance events (Linux programs)

`perf_event_open` with Linux's `perf_event_paranoid`, the setting `security.perf_event_paranoid` (default 2, readable
in `/proc/sys/kernel`): programs count their own threads and those of one they forked, with `exclude_kernel`. Events of
a whole CPU (pid -1), which show what other programs do, need 0 or less; only the person at the keyboard can lower it
(`settings set`, the Config right). Software events (clocks, context switches, migrations, page faults), up to four
breakpoints or watchpoints, and hardware and raw events where the processor has a performance monitoring unit that
DerpOS knows (Intel's architectural one, AMD's core counters), else `ENOENT`. Groups, `inherit`, `enable_on_exec`,
`sigtrap` (with `remove_on_exec`) and `O_ASYNC` signals work. `mmap` gives the control page (also for RDPMC) and a ring
buffer: clock, page fault and breakpoint events write `PERF_RECORD_SAMPLE` (IP, TID, TIME, ADDR, ID, CPU, PERIOD,
READ, user call chain by frame pointers) and `PERF_RECORD_LOST`, `poll`/`epoll` wake, `SET_OUTPUT` shares a buffer.
Only user mode is sampled: no address of the kernel gets out. Every counter a program could reach that is not its own
is off and zero. No software emulator here has a PMU: **the counter driver and RDPMC have never run** (hardware test
list).

`arch_prctl` answers for CPUID faulting, shadow stacks and the XSAVE permission of guests as Linux does on a processor
without CPUID faulting and CET.

## Differences from Linux and Windows

- `perf_event_open`: no samples of hardware events (`EOPNOTSUPP` with a sample period), no kernel samples or kernel
  call chains, no `mmap`/`comm`/`task` records, user registers or stack dumps.
- `ptrace`: `PEEKSIGINFO` and `GET_THREAD_AREA` are not there.
- Job control: no process groups, sessions or `^Z` from the terminal.
- RDPMC faults in Windows programs, as on Windows.

## Guests

Virtual machines see an allow list ([guest.md](guest.md)): x87 to AVX2, AVX-512, protection keys, AMX (with XFD, where
the host has it), the instructions without state of their own, and WAITPKG under VT-x. Guests have no performance
counters. DOS programs are told of FPU, TSC, CX8, CMOV and MMX.

## Tests

`derptool regress --only cpu-isa` runs `hello-std isa` and `hello-winstd isa`: each instruction that CPUID names in a
child of its own, then the state tests, on QEMU `max` (two processors) and `core2duo`, and on Bochs' Sapphire Rapids
when `BOCHS_DIR` is set. The 32 bit signal frame and CONTEXT are checked by the `stick` group (`XLIBC.ELF`,
`Z32C.EXE`), `ptrace`, sampling and whole CPU events by the `debug` group (`hello-std trace` and `sample`,
`xlibc.elf trace`; their lines are the same on Linux), guest protection keys by `vmtest` (AMD-V). `cpu-isa` also suspends, reads and changes threads
(`hello-winstd isa`) and opens performance events (`hello-std isa`). Guest AVX-512, AMX and WAITPKG have not run (no
emulator here offers them to a guest), and QEMU does not check alignment (Bochs does). QEMU's software emulation has
no AVX-512, WAITPKG, APX or AMX. Bochs 3.1 reports neither
AMX nor protection keys and refuses the tile bits in XCR0, so **none of the AMX code (XFD, `#NM`, permission, large
areas, signal frames with tiles) has ever run**: it waits for a real Intel processor (hardware test list).
