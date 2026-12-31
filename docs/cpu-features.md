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

## Performance events (Linux programs)

`perf_event_open` as with `perf_event_paranoid` 2: `exclude_kernel` is required. Software events (clocks, context
switches, migrations, page faults), up to four breakpoints or watchpoints, and hardware and raw events where the
processor has a performance monitoring unit that DerpOS knows (Intel's architectural one, AMD's core counters), else
`ENOENT`. Events belong to a thread of the program or of one it forked, with groups, `inherit` and `enable_on_exec`;
more hardware events than counters take turns at each task switch and timer tick. `sigtrap` needs `remove_on_exec`. `mmap` gives the page for reading with RDPMC.
Every counter a program could reach that is not its own is off and zero. No software emulator here has a PMU: **the
counter driver and RDPMC have never run** (hardware test list).

## Differences from Linux and Windows

- No sampling into a ring buffer (`sample_period` only for breakpoints: `sigtrap` or an `O_ASYNC` signal without
  records), no `ptrace`, no system wide or kernel counting.
- RDPMC faults in Windows programs, as on Windows.
- `ARCH_REQ_XCOMP_GUEST_PERM` and shadow stack calls of `arch_prctl` are not there.

## Guests

Virtual machines see an allow list ([guest.md](guest.md)): x87 to AVX2, AVX-512, protection keys, AMX (with XFD, where
the host has it), the instructions without state of their own, and WAITPKG under VT-x. Guests have no performance
counters. DOS programs are told of FPU, TSC, CX8, CMOV and MMX.

## Tests

`derptool regress --only cpu-isa` runs `hello-std isa` and `hello-winstd isa`: each instruction that CPUID names in a
child of its own, then the state tests, on QEMU `max` (two processors) and `core2duo`, and on Bochs' Sapphire Rapids
when `BOCHS_DIR` is set. The 32 bit signal frame and CONTEXT are checked by the `stick` group (`XLIBC.ELF`,
`Z32C.EXE`), guest protection keys by `vmtest` (AMD-V). `cpu-isa` also suspends, reads and changes threads
(`hello-winstd isa`) and opens performance events (`hello-std isa`). Guest AVX-512, AMX and WAITPKG have not run (no
emulator here offers them to a guest), and QEMU does not check alignment (Bochs does). QEMU's software emulation has
no AVX-512, WAITPKG, APX or AMX. Bochs 3.1 reports neither
AMX nor protection keys and refuses the tile bits in XCR0, so **none of the AMX code (XFD, `#NM`, permission, large
areas, signal frames with tiles) has ever run**: it waits for a real Intel processor (hardware test list).
