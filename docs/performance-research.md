# Performance research: fastest known implementations

Written 2026-12-07 from a literature search (papers, library design docs, public benchmark projects). It is a reading list
and a ranking, not a verified benchmark: **[V]** = seen in a search result or page, **[A]** = the authors' or project's own
measurement, **[U]** = unverified (background knowledge, check before deciding). We do not copy code: techniques are studied
and written again, and the license of every source is noted where known (licenses marked [U] must be looked up first).

Baseline of the kernel today (`bench algos`, AMD EPYC 9V74 / Zen 4 under KVM on a GitHub runner, 2026-12-07): CRC32C
2.0 GB/s, SHA-256 245 MB/s, SHA-512 386 MB/s, ChaCha20-Poly1305 210 MB/s, X25519 10.9k ops/s, LZ4 decompress 228 MB/s,
LZ4 compress 379 MB/s. All portable Rust, no SIMD, no hardware instructions.

## Common constraint: SIMD in the kernel

Interrupt handlers do not save XMM/YMM/ZMM. SIMD code needs a guard `with_simd(|| ...)` (interrupts off, or one XSAVE/XRSTOR
per call) and runtime CPUID dispatch; hardware paths need `unsafe`/`core::arch` in a small separate module outside `crypto/`
(which is `forbid(unsafe_code)`). Linux numbers (Sapphire Rapids, [LKML](https://lkml.iu.edu/hypermail/linux/kernel/2404.0/07095.html)) [V]:
syscall 70 ns without FPU, 160 ns with xmm, 340 ns with ymm, 360 ns with zmm. So SIMD pays off from a few hundred bytes on;
below that the code stays scalar (also for small file system blocks). Several primitives in one call share one guard.
Instructions that use only general registers (`crc32`, `mulx`, `adx`, `bmi2`) need no guard.

**Done: the guard** (`hw/simd.rs`: `with_simd`, `available()`). The kernel target is `-mmx,-sse,+soft-float`: compiled kernel code never uses
XMM/YMM, `task::switch` saves vector state only for user threads, interrupt stubs save none. So the registers hold the state of the
user thread on that CPU; a region must not be preempted and must give the state back. `with_simd` runs with interrupts off, saves the
full XSAVE area (FXSAVE without XSAVE) in a buffer on the caller's stack (per call: SMP safe, nothing shared) and restores it; callers
process at most 4 KiB per region. Rust rejects `#[target_feature(enable = "sse...")]` on this target (lint `x86_softfloat_sse`; with the
lint allowed LLVM fails to legalize vectors), so the vector code is assembly text in `#[unsafe(naked)]` functions. Cost: `bench algos
simd` (QEMU TCG about 320 ns per guard; on real CPUs expect roughly 100-200 cycles for xsave plus xrstor).

## (a) Inflate

- **libdeflate** (E. Biggers, MIT [U]): bigger bit buffer refilled less often, fewer branches, multi-level direct decode tables
  (literal/length about 11 bits, offset about 8, precode about 7), runtime BMI2 variant [V]
  ([source](https://sources.debian.org/src/libdeflate/1.23-2/lib/decompress_template.h)). Whole-buffer decoding is easy to bounds-check and small tables keep the
  per-block setup cheap (matters for 4-128 KiB blocks). Work: medium, stays in safe Rust.
- **zlib-rs** (Trifecta Tech, 2025, zlib license [U]): Rust inflate with encapsulated unsafe chunk copies and CPUID-selected SIMD;
  [A] over 10 % faster than zlib-ng at 1 KB chunks, over 6 % at 65 KB ([blog](https://trifectatech.org/blog/zlib-rs-is-faster-than-c/)) [V]. Work: medium.
- **Intel ISA-L igzip** (BSD-3 [U]): multi-bit Huffman, assembler, AVX-512; no solid single-core number found. A yardstick only.
- **F. Giesen, "Reading bits in far too many ways"** (2018) [V]: bit-reader refill strategies, the base of every fast
  inflate/Huffman/FSE decoder. Work: small.

A 64-bit bit buffer, branch-free refill and small tables should give about 2-3x over a scalar baseline [U].

## (b) zstd, FSE/Huffman, LZ4, LZO

- **zstd** (Meta, BSD-3/GPL-2.0 [U]): v1.5.1 rewrote the x86-64 Huffman decoder in assembler (BMI2, 4 streams interleaved,
  5 symbols per stream and iteration); about 40 % faster Huffman, 5-15 % overall [A] ([release](https://github.com/facebook/zstd/releases/tag/v1.5.1)); Phoronix measured 23-49 % [V];
  v1.5.4 added another 20 % without assembler [A]. The technique (4 independent streams, `bzhi`/`shrx`) works portably. Work: medium.
- **lz4_flex** (Rust, MIT [U]): README [A]: safe build 4540 MiB/s, unsafe 5973 MiB/s, C LZ4 1.9.3 5313 MiB/s (66 KB JSON, Ryzen 7 5900HX) [V].
  Our decoder runs at 228 MB/s: **probably the biggest single lever (factor 5-20)**. Method: copies in 8/16-byte chunks, overlapping
  match copy as a special case (offset >= 8 copies words), a safe tail when fewer than 16-32 bytes of room are left. Work: small.
- FSE interleaving of two states and LZO: no source read [U]; LZO takes the same word-copy technique as LZ4.

## (c) SHA-256 / SHA-512

- **Intel SHA extensions** ([white paper](https://www.intel.com/content/dam/develop/external/us/en/documents/intel-sha-extensions-white-paper-402097.pdf)) [V]:
  `sha256rnds2` etc.; AMD since Zen 1 [U]. Linux test log: about 1 cycle/byte (SHA-NI) vs about 4 (AVX2) at 8 KiB [V, rounded]. Ours is about 12
  cycles/byte, so a factor 6-12 is plausible. Constant time, needs the SIMD guard. Work: small to medium.
- **Multi-buffer AVX2/AVX-512** (Intel multi-buffer crypto; MinIO sha256-simd [A]: about 3498 MB/s per core with AVX-512 on a Xeon 8124M, about
  7.8x over AVX2 [V]); Linux 2025 patch: 8-way AVX2 multi-buffer on par with SHA-NI [V]. Only for many independent blocks. Work: large, later.
- **SHA-512**: SHA-NI does not cover it; Intel's new SHA-512 instructions exist on newer cores only [V]; for Zen 4 scalar with better
  scheduling or AVX2 (Cryptogams style). No numbers found [U].
- Scalar tricks (unrolled rounds, `rorx` from BMI2, schedule unrolling) [U] 20-40 %. Work: small.

## (d) CRC32 / CRC32C

- **Gopal et al., Intel 2009, PCLMULQDQ folding** ([paper](https://kib.kiev.ua/x86docs/Intel/WhitePapers/323102-XXX.pdf)) [V]: 128/512-bit folds plus Barrett reduction, the base of nearly all fast CRCs.
- **Linux (E. Biggers, 2024/25, GPL-2.0)** ([patch](https://patchew.org/linux/20250719224938.126512-3-ebiggers@kernel.org/mbox)) [V]: CRC32C uses VPCLMULQDQ from 512 bytes on (Zen 4+, Sapphire
  Rapids+) instead of the 3-way `crc32` path; `crc32_le` 21 -> 83 GB/s at 16 KiB [V, author, other hardware]; interleaving `crc32q` with VPCLMULQDQ would be optimal on Zen 3-5 [V].
- **3-way `crc32` instruction (SSE4.2)**: three independent streams hide the 3-cycle latency, recombined by constant multiplication;
  Zen 4: 8 bytes per cycle [U], so roughly 15-25 GB/s vs our 2 GB/s. No vector register, **no guard**. Best gain per effort for CRC32C. Work: small.
- **Chorba** (S. Russell, [arXiv 2412.16398](https://arxiv.org/abs/2412.16398), 2024): table-free CRC32 without carry-less multiplication, claims up to +100 % over the state of the art [A, not peer
  reviewed]; hardware paths still win by 5-20 % in some cases. Good portable fallback. Work: medium.
- CRC32 (gzip/zstd) has no instruction: needs PCLMULQDQ (the `crc-fast` crate follows the Intel paper [V]). Work: medium, with guard.

## (e) ChaCha20 / Poly1305 / AES-GCM

- **Goll & Gueron, "Vectorization of ChaCha Stream Cipher"** ([ePrint 2013/759](https://eprint.iacr.org/2013/759)) [V]: AVX2 1.43 cycles/byte on Haswell at 4 KB [A]: 8 blocks in parallel,
  row rotation with `vpshufb`. Ours (ChaCha+Poly) is about 14 cycles/byte [U]. Constant time (ARX). Needs the guard. Work: medium.
- **Linux 7.5 ChaCha AVX-512** ([Phoronix](https://phoronix.com/news/ChaCha-AVX-512-Linux-7.5)): "up to 99 % on Zen 5" [V, author, not Zen 4]; the Rust `chacha20` crate has an `avx512` backend [V].
- **Poly1305**: Cryptogams-based x86-64 code in Linux, AVX-512 path disabled on Skylake because of clock throttling [V]; Botan's AVX-512 IFMA version with 8 blocks per
  iteration, BSD-2 [V]; IFMA is not on Zen 4 [U]. Portable way: scalar with 64-bit limbs and `mulx` (about 1.5-2x [U]). Work: small to medium.
- **AES-GCM**: Drucker/Gueron/Krasnov, "Making AES great again" ([ePrint 2018/392](https://eprint.iacr.org/2018/392)) [V]: 0.64 cycles/byte with VAES/VPCLMULQDQ [A]; Linux AES-GCM with VAES+AVX512 (Biggers 2024, GPL-2.0) [V];
  technique: AES-NI/VAES for CTR plus GHASH with aggregated reduction. Constant time with AES-NI/PCLMUL; **never offer a table-based AES without the hardware** (not constant time).
  Needed if a server insists on `TLS_AES_128_GCM_SHA256`. Work: medium to large.

## (f) X25519 / Ed25519 / P-256 / P-384 / RSA

- **Oliveira et al., "How to (Pre-)Compute a Ladder"** ([ePrint 2017/264](https://eprint.iacr.org/2017/264)) [V]: about 1.20x (Haswell), 1.25x (Skylake) [A]; library `rfc7748_precomputed`
  with MULX/ADCX/ADOX. Only helps with the fixed base point (key generation). Work: medium.
- **Fiat Cryptography** (Erbsen et al., IEEE S&P 2019, [paper](https://www.wireguard.com/papers/erbsen-philipoom-gross-sloan-chlipala-fiat-2019.pdf)) [V]: generated, proven field code (used in BoringSSL for P-256); the BoringSSL numbers before/after are
  practically equal (9040 vs 9175 ops/s) [V]: gain is correctness, not speed. A reference for our 5x51 structure. Work: small.
- **s2n-bignum** (AWS, Apache-2.0/ISC/MIT-0 [U], [GitHub](https://github.com/jargh/s2n-bignum)) [V]: hand-written constant-time assembler verified in HOL Light; the fast curve routines need BMI+ADX;
  AWS-LC slide [A]: Curve25519 +153 % on average on Graviton 2 [V]; Bernstein-Yang `divstep` for inversion [V]. No x86/ADX numbers found.
- **Gueron & Krasnov, "Fast prime field elliptic-curve cryptography with 256-bit primes"** ([ePrint 2013/816](https://eprint.iacr.org/2013/816)) [V]: constant-time P-256 with Montgomery-friendly prime. Work: medium.
- **Koc, Acar, Kaliski, "Analyzing and Comparing Montgomery Multiplication Algorithms"** (IEEE Micro 1996) [V]: CIOS is the most efficient. Moving our generic 32-bit-limb bignum
  (ECDSA, RSA) to 64-bit limbs with `u128` products halves the limbs and quarters the partial products: probably the biggest lever for ECDSA/RSA (factor 2-4 [U]). Work: medium, safe Rust.
- Sliding-window modexp: RSA verify with e = 65537 is dominated by the set-up (R^2, n0'), not the power [U]. NIST special reductions vs Montgomery: Montgomery-friendly primes are faster per Gueron/Krasnov [V].

## (g) memcpy / memset / memcmp and other kernel pieces

- **glibc `memmove-vec-unaligned-erms`** ([source](https://sources.debian.org/src/glibc/2.41-9/sysdeps/x86_64/multiarch/memmove-vec-unaligned-erms.S)) [V]: `rep movsb` only above a threshold (2112 bytes on FSRM Ice Lake), non-temporal stores
  from about L3/2; with few competing threads `rep movsb` is about twice as fast up to the size of L3 [V]. **`rep movsb` was slow on Zen 3** (Launchpad bug 2030515) [V]: measure on Zen 4 itself.
  Overlapping unaligned 16/32-byte loads avoid loop remainders. Work: small.
- **Substring search/memchr**: Mula, SIMD-friendly substring searching (0x80.pl, BSD-2) [V]; the C++ original reads past the end of the haystack, which `sliceslice` treats as a memory-safety issue [V]. Low priority. Work: small to medium.
- **Static B-trees / S+ trees** (S. Slotin, Algorithmica, [page](https://en.algorithmica.org/hpc/data-structures/s-tree/); [arXiv 1907.01631](https://arxiv.org/pdf/1907.01631)) [V]: up to 8x (S) / 15x (S+) faster than `lower_bound`, integer keys only [A]; fits extent tables and block indexes. Work: medium.
- Hash maps for directory caches, radix sort, page cache: no source checked (SwissTable/Robin Hood are [U]).

## Top 10 by gain per effort

1. **LZ4 decode with word/16-byte copies and a safe tail** (b): lz4_flex reaches 4.5-6 GiB/s [A] vs our 228 MB/s. Small, no SIMD, no hardware. **Done** (also LZO, same technique): `crypto/output.rs` keeps zero slack after the output so literals and matches are copied in 16/8-byte words without a room check per copy, short periods in 16-byte pieces; on the host (same code, release, overflow checks on) 2.2x for LZ4 and 3.4x for LZO, in QEMU/TCG 1.2x and 2.6x (TCG charges per instruction, so copy-bound code gains less there). The byte-wise decoders stay as `lz4::reference` and `lzo::reference`; self test and `bench algos decode` compare both.
2. **CRC32C with the 3-way `crc32` instruction** (d): small, no guard, factor 5-10 plausible [U].
3. **SHA-256 with SHA-NI** (c): about 1 cycle/byte [V]; factor 6-12. Small to medium; guard, so a minimum size. **Done**: `hw/sha256.rs`, used by `Sha256::update` from 8 blocks on (TLS, `sha256` command, hashing); `bench algos sha256`. QEMU TCG with `-cpu max` has the SHA extensions but emulates them (1.4x there; not the real factor).
4. **Bignum from 32-bit to 64-bit limbs with CIOS** (f): ECDSA and RSA together, factor 2-4 [U]. Medium, safe Rust.
5. **Inflate after the libdeflate pattern** (a): 64-bit bit buffer, two-level small tables, few branches. Medium; no hardware. **Done**: 64-bit buffer refilled by one 8-byte load, combined literal/length and distance tables (10 and 8 bits, longer codes bit by bit), two literals per refill, word copies; 2.9x on the host, 2.3x in QEMU (`bench algos decode`). The old decoder stays as `inflate::reference`; `inflate::encode` (a small deflate encoder with stored, fixed and dynamic blocks) feeds the comparison and the benchmark. Still missing from the libdeflate pattern: the second table level for long codes, BMI2 `bzhi`/`shrx` (needs the hardware path), multi-literal entries.
6. **zstd Huffman decoder with 4 interleaved streams** (b): 20-40 % [A]. Medium, portable.
7. **ChaCha20 with AVX2 (8 blocks)** (e) plus Poly1305 on 64-bit limbs. Medium, guard.
8. **CRC32 (gzip) by PCLMULQDQ folding** (d), then VPCLMULQDQ for CRC32C from 512 bytes on. Medium. **Done for CRC32 (IEEE)**: `hw/crc32.rs` (fold by 4, by 1, Barrett) from 512 bytes on, `crypto::crc32::crc32_update` dispatches (gzip, `crc32` command); TCG 1.65x on 4 KiB chunks. VPCLMULQDQ for CRC32C is still open.
9. **memcpy/memset: overlapping copies plus a `rep movsb` threshold, measured on Zen 4** (g). Small.
10. **AES-GCM with AES-NI and PCLMULQDQ** (e): TLS compatibility more than speed. Medium to large.

Noted for later: Chorba as table-free CRC fallback, multi-buffer SHA, static B-trees for extent lookups, X25519 precomputation for key generation.

## Gaps

Not found or not readable: Intel "Fast SHA-256 implementations", the Intel manual section on `rep movsb`, the CRC32C number table of the Biggers patch, concrete ADX cycle counts for s2n-bignum. Not researched:
radix sort, hash maps, page cache, Duda's ANS/FSE paper, LZO sources.

## Disk baseline (`bench disk d0 16`, QEMU TCG on Windows, 2026-12-07)

Relative values only; real hardware differs. Raw reads in MB/s (random: IOPS).

| Controller | seq 4 KiB | seq 64 KiB | seq 1 MiB | random 4 KiB |
|---|---|---|---|---|
| AHCI | 45 | 1139 | 1132 | 13456 IOPS |
| NVMe | 3 | 871 | 876 | 1091 IOPS |
| USB (xHCI) | 141 | 1357 | 1334 | 33648 IOPS |

Small NVMe reads stood out (about 1 ms each): the wake-up of the completion interrupt was lost when it came before the
thread slept. Fixed the same day (`irq::wait_for`):

| Controller | seq 4 KiB | random 4 KiB |
|---|---|---|
| AHCI | 105 | 25006 IOPS |
| NVMe | 92 | 21670 IOPS |

With 50 us of looking before the sleep and xHCI interrupts (4 KiB sequential MB/s, random IOPS): AHCI 146 / 36833,
NVMe 129 / 29034, USB 116 / 27821 (USB polled was 141 / 33648, but kept a CPU busy while it waited).

### NVMe throughput (2026-12-10, regress group `bench-controllers`: `bench disk d0 16`, one boot per controller)

The 1 ms per command of the baseline is gone since `irq::wait_for` (above). Counters in the completion wait, taken
before the change: a 4 KiB read waited about 32 us for its completion (found while looking; the sleep was rarely
reached), a 64 KiB read 54 us plus about 16 us for the copy out of the bounce buffer. The remaining distance to AHCI
at 4 KiB is QEMU's NVMe model (doorbell, a bottom half for the submission queue, the block request, a bottom half for
the completion queue), not the driver's wait.

What changed (`kernel/src/nvme/`): the device reads and writes the caller's buffer itself when it is heap memory
(physically contiguous and in every address space, `mem::is_heap`) and dword aligned, so the bounce copy is gone; one command
moves up to MDTS (QEMU: 512 KiB; at most 1 MiB) instead of 64 KiB; the commands of one request (up to 8) go out behind
one doorbell and their completions are collected with one head doorbell. Completions are checked (command id and
submission queue head inside the queue, the id of a command that is out); a timeout or a wrong completion turns the
controller off (CC.EN = 0, so no DMA lands in a buffer that was given back) with a message. Other buffers still go
through the bounce buffer, one command at a time.

Raw reads in MB/s (random: IOPS), range over 2-3 runs; AHCI and USB unchanged, for comparison:

| Controller | seq 4 KiB | seq 64 KiB | seq 1 MiB | random 4 KiB | cached random 4 KiB |
|---|---|---|---|---|---|
| NVMe before | 115-121 | 937-958 | 948-959 | 29380-29946 | 17561-17673 |
| NVMe after | 121-122 | 1141-1192 | 2082-2147 | 27639-28867 | 20397-21396 |
| AHCI | 156-159 | 1427-1475 | 1388-1472 | 36453-37468 | 24720-24897 |
| USB (xHCI) | 117-118 | 1176-1185 | 1162-1211 | 27449-28429 | 20452-20535 |

Single 4 KiB requests cannot gain from queueing (the block interface waits for every request). Raw random 4 KiB was
2-6 % lower in these runs, but sequential 4 KiB takes the same path per command and rose, so the drop points to host
and QEMU variance rather than the driver. More needs read-ahead or an asynchronous interface in the block layer and
the cache. With commands capped at 4 KiB (a test build, so that every request becomes many commands in batches of 8)
the data checks of `fs-nvme` pass and 64 KiB / 1 MiB reads reach 458 / 453 MB/s, half of the old single 64 KiB command:
queueing helps, but fewer and larger commands help more.

### Read-ahead, batched requests, AHCI queueing (2026-12-10, #67, `bench-controllers`, QEMU TCG on Windows)

What changed: the block cache follows one sequential stream per disk and reads the lines after a sequential miss in
the same request (window 64 KiB, doubling up to 1 MiB, back to one line on a random miss, dropped on a medium change);
`BlockDevice::read_many` takes several reads at once (NVMe: the commands of all requests behind one doorbell, 8 at a
time; AHCI: up to 8 command slots, reads as READ FPDMA QUEUED when CAP.SNCQ and IDENTIFY word 76 say so (QEMU: yes,
8 slots, seen in a boot log); USB and the
rest: one after the other); FAT32 `read_file` and `read_at` send all runs of a file as one batch, and follow the
cluster chain with the FAT sector kept (it was read again for every cluster) and from the last position of a
read in pieces (it walked from the first cluster every time). AHCI now moves data straight to and from heap buffers
(one PRDT entry, commands up to 1 MiB) instead of through a 64 KiB bounce buffer.

`bench disk d0 32` (twice the cache, so every pass misses) and `bench disk read big.bin` (a contiguous 32 MiB file on
the FAT32 test disk, 512-byte clusters), MB/s (random: IOPS). "Before" is the old block layer and drivers with the
walk fix already in; one run each, so a few percent are noise:

| | NVMe before | NVMe after | AHCI before | AHCI after | USB before | USB after |
|---|---|---|---|---|---|---|
| raw seq 64 KiB | 1070 | 1077 | 1387 | 1985 | 1098 | 1148 |
| raw seq 1 MiB | 2078 | 2033 | 1381 | 9027 | 1116 | 1117 |
| raw random 4 KiB | 27590 | 26370-26688 | 34838 | 33178-35368 | 26588 | 26589-26605 |
| raw random 4 KiB, 16 per batch | - | 80801-85092 | - | 102301-103156 | - | 26157-26274 |
| cached seq 4 KiB | 446 | 663 | 514 | 857 | 433 | 473 |
| cached random 4 KiB | 20250 | 16657-19902 | 23573 | 22928-27146 | 19224 | 16804-18797 |
| file read whole | 139 | 906 | 148 | 2295 | 140 | 767 |
| file read in 4 KiB pieces | 97 | 111 | 103 | 106 | 97 | 109 |
| file read in 64 KiB pieces | 235 | 624 | 254 | 796 | 238 | 645 |
| file read in 1 MiB pieces | 313 | 1356 | 294 | 2932 | 278 | 927 |

Cache lines in the `bench disk` run: 5540 misses before, 2572 misses plus 3053 lines read ahead after. Random 4 KiB
reads with 16 in flight reach 3x the single ones on NVMe and AHCI; USB has no queue (one command at a time) and stays
where it was. The first "after" run lost 10-20 % on cached random 4 KiB: every single line was copied once more out
of the read buffer; now a single line keeps the buffer it was read into and the second run is back at the old figures
(the remaining spread is the same as between earlier runs). The big gains of the file reads come mostly from
FAT32 itself (with 512-byte clusters the chain was the cost, not the disk) and from the batch going to the driver as
a few large commands; reads in 4 KiB pieces are bound by the work per call (path lookup, chain step), not by the
disk. QEMU's AHCI likely turns one 1 MiB command into one host read, which would explain the 9 GB/s (TCG memory,
not a disk speed). Not measured: real hardware, fragmented files (the test file is contiguous), ext4 and DerpFS (they
still read block by block through the cache; read-ahead applies to them, batches not).

### Desktop frames: firmware framebuffer and virtio-gpu (2026-12-10, `display` after the same desktop steps)

The render thread times each frame that changed something (comparing and copying the changed spans, rep movsd) and,
with virtio-gpu, the device's work for the rectangle around them (`TRANSFER_TO_HOST_2D` and `RESOURCE_FLUSH` sent
together, waited for). Same steps each run (desktop start, four pointer moves, `ls`, `help`), 31 frames, about 34000
changed pixels a frame on average, 1280x800:

| Screen | QEMU TCG: write | TCG: device | WHPX: write | WHPX: device |
|---|---|---|---|---|
| firmware framebuffer (standard VGA) | 1829 us | - | 174 us | - |
| virtio-gpu (`virtio-vga`) | 1768 us | 140 us | 183 us | 66 us |

In QEMU the firmware's framebuffer is itself RAM of the emulator, so writing into the virtio-gpu's RAM picture costs
the same; the device adds its copy into the host's surface. What virtio-gpu brings is the mode change at run time and
a screen when the firmware has no framebuffer (`virtio-gpu-pci`), not speed. On a real PC the firmware framebuffer is
video memory behind PCIe, so writing only the changed spans (step 1 of #37) is what counts there.

### Device interrupts instead of the tick (2026-12-10, #9, QEMU TCG on Windows, 4 CPUs)

xHCI, HDA, virtio-net and virtio-gpu now raise MSI/MSI-X messages (`irq` shows each source by name), the input thread and the
idle shell sleep until an interrupt or a console key wakes them, and the network waits sleep until a frame arrives.
Same machine and idle steps before and after (virtio-net, `usb-kbd` and `usb-mouse` on a `qemu-xhci`, shell idle at
the prompt, two `cpus` about 6 s apart; the "before" boot also had an HDA card, which is idle there):

| | context switches in the idle interval (all CPUs) | per second | `ping 10.0.2.2` (QEMU's user network) |
|---|---|---|---|
| before | 1796 | about 300 | "0 ms" (tick resolution: below 10 ms) |
| after | 103 | about 17 | 0.05 to 0.27 ms (now measured with the TSC) |

Before, the input thread and the shell each woke at every tick (100 Hz), on two CPUs; now the idle CPUs stay halted
(`cpus`: CPU 2 and 3 at 0 switches) and what is left is the shell's 250 ms fallback, CPU 0's timer and `cpus` itself.
`top -n 1` shows about 3 % on CPU 0 in both cases: that is `top` itself. A ping now waits for the receive interrupt
instead of the next tick; with the old one-tick sleep a reply that came just after a look waited up to 10 ms.

xHCI interrupt moderation (IMOD): 40 us on the transfer ring (like Linux), 1 ms on the ring for key and pointer
reports. `bench disk d0 16` on a USB stick, raw MB/s (random: IOPS):

| IMOD on ring 0 | seq 4 KiB | seq 64 KiB | seq 1 MiB | random 4 KiB |
|---|---|---|---|---|
| 0 (two runs) | 103-104 | 1123-1155 | 1152-1207 | 24526-26318 |
| 40 us | 108 | 1114 | 1129 | 26494 |

No difference beyond QEMU's spread: a single outstanding transfer gets its message at once (moderation only spaces
messages that follow each other closely), and `irq::wait_for` looks for 50 us before it sleeps.

The HDA ring buffer now has 16 entries of 4 KiB (21 ms each) instead of 4 of 16 KiB, each with an interrupt on
completion: the writer (`streamtone`, `stream_drain`) sleeps until the next one instead of a fixed 10-20 ms.

Not measured: USB key-to-screen latency (no tool for it yet). By construction it was up to two ticks (the input
thread's look, then the shell's) and is now the interrupt path plus at most the 1 ms moderation of the report ring.
### Read-ahead for large sequential reads (2026-12-16, #67, `bench disk`, QEMU with WHPX, AHCI)

A read of 64 KiB or more went straight to the disk, one command each. One that starts where the last large read ended
(up to 512 KiB) now comes from the cache lines, fetched 128 KiB to 1 MiB at a time.

| | before | after |
|---|---|---|
| FAT32 file read in 64 KiB pieces | 268 MB/s | 1801 MB/s |
| `cached seq 64 KiB` | 274 MB/s | 2162 MB/s |

The raw, 4 KiB, 1 MiB and random rows did not change.

### Small reads on NTFS, exFAT and FAT32 (2026-12-16, #67, `bench disk read`, QEMU with WHPX, AHCI)

A 32 MiB file read in 4 KiB pieces. Two causes: the cache followed one sequential place only, so every table a file
system read between two pieces ended the read-ahead (NTFS, exFAT: one disk command per 32 KiB line); and every piece
looked the path up again, listing each folder on the way to follow symbolic links (all file systems without links).

| | before | 8 places in the cache | and no listing, NTFS keeps the file |
|---|---|---|---|
| FAT32 | 679 MB/s | 608 MB/s | 826 MB/s |
| NTFS | 101 MB/s | 276 MB/s | 1771 MB/s |
| exFAT | 126 MB/s | 704 MB/s | 1043 MB/s |

Since 0.20 ext4, XFS and btrfs remember the file read last, and every driver with symbolic links follows them only after a failed
read. ext4, file five folders deep (QEMU/WHPX): 4 KiB reads 11 -> 1220 MB/s. exFAT, file in 8192 extents: 44 -> about 1000 MB/s.
