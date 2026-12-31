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
| BMI1, BMI2, ADX, POPCNT, LZCNT, MOVBE, CMPXCHG16B, RDRAND, RDSEED, CLFLUSH(OPT), CLWB, CLZERO, CLDEMOTE, PREFETCHW, MOVDIRI, MOVDIR64B, SERIALIZE, MONITORX, MWAITX | nothing needed | none | CPUID |

Kernel safety: the kernel never relies on the program's GS base (only `syscall` entry and the way back to a 32 bit
program use GS, between two `swapgs`, where the kernel's own value counts). Protection keys also restrict the kernel's
accesses to a program's pages, so `usercopy` sets PKRU to 0 while it copies: unlike Linux, a system call does not fail
with `EFAULT` because the program denied itself a key.

AMX works as on Linux and Windows: a program asks first (without that the first tile instruction is `SIGILL` or
`STATUS_ILLEGAL_INSTRUCTION`), the thread gets its large area at the first use, a signal frame grows only while tiles
are in use (the frame records its size as Linux does), a new thread and a forked child start without tile data, and
`execve` takes the permission back. The kernel's own vector code leaves tiles and PKRU alone.

## Not switched on

| Feature | Why |
| --- | --- |
| RDPMC | performance counters are not offered; faults, as on Linux without a perf event |
| SGX (ENCLU), Key Locker (AESKLE), ENQCMD, user interrupts (SENDUIPI), PTWRITE | need a kernel driver or keys and tables that the system loads; none exists |
| CET shadow stacks, LAM | opt-in features of the system; not implemented |
| MPX, LWP | withdrawn by the vendors |

## Differences from Linux and Windows

- Windows exception handlers get x87 and SSE state in the CONTEXT, not the upper vector registers or tiles
  (no `CONTEXT_XSTATE`, `InitializeContext`, `SetXStateFeaturesMask`).
- The `fpstate` of a 32 bit Linux program's signal frame is the XSAVE image without the old FSAVE header in front.
- `ARCH_REQ_XCOMP_GUEST_PERM` and shadow stack calls of `arch_prctl` are not there.

## Guests

Virtual machines see an allow list ([guest.md](guest.md)): x87 to AVX2 and the instructions without state of their
own. AVX-512, AMX, protection keys and WAITPKG are not offered to guests yet. DOS programs are told of FPU, TSC, CX8,
CMOV and MMX.

## Tests

`derptool regress --only cpu-isa` runs `hello-std isa` and `hello-winstd isa`: each instruction that CPUID names in a
child of its own, then the state tests, on QEMU `max` (two processors) and `core2duo`, and on Bochs' Sapphire Rapids
when `BOCHS_DIR` is set. QEMU's software emulation has no AVX-512, WAITPKG, APX or AMX. Bochs 3.1 reports neither
AMX nor protection keys and refuses the tile bits in XCR0, so **none of the AMX code (XFD, `#NM`, permission, large
areas, signal frames with tiles) has ever run**: it waits for a real Intel processor (hardware test list).
