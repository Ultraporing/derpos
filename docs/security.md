# Security

DerpOS reads the disks of other operating systems and runs their programs. That makes almost everything it
touches untrusted: a disk image can be crafted, a program can be malicious, a network packet can be forged.
Security is a design goal, not a feature: as little attack surface as possible, and every input is hostile until
checked.

## Threat model

| Input | Who controls it | What the attacker wants |
|---|---|---|
| Disk structures (partition tables, FAT/exFAT/NTFS/ext4/XFS/btrfs/HFS+ metadata) | whoever made the disk or USB stick | crash the kernel, read memory, run code in the kernel |
| Programs (ELF, PE) and their system calls | the program | leave its sandbox, read other processes or the kernel, run code in the kernel |
| Network packets, TLS peers | anyone on the network | crash or take over the network stack, spoof servers |
| USB, PCI and firmware tables (ACPI) | the device | same as disks |
| File names and paths | the disk, the program | escape a folder, collide with special names |

Out of scope for now: physical attacks, side channels between processes on one CPU, a malicious firmware.

## What is in place

- **Programs run in ring 3** with their own page tables; a system call argument that points outside the program's
  window is refused (`accessible`, checked arithmetic on address and length), also across page boundaries.
- **No-execute pages**: every mapping has its own write and execute permission (`map(write, execute)`); data pages are not executable. Whether a program may ask for both at once (`mmap` with RWX) is not restricted yet.
- **Kernel write protect (CR0.WP) and SMEP** are switched on where the CPU has them (`security` shell
  command shows what is active). UMIP stays off: guest programs may read the descriptor tables.
- **Random numbers** come from a ChaCha20 generator seeded by RDSEED/RDRAND; without them TLS refuses to start
  (`rng.rs`). Seeds from timing jitter are flagged as not secure.
- **Secure Boot** is possible with a signed image (`docs/secureboot.md`).
- **Volumes mount read-only** unless `-w` is given; the writers check the file system state before they change it.
- **Parsers return errors**: the file system drivers read fields through checked helpers (`le(...)?`) and refuse
  damaged structures instead of trusting sizes, counts and offsets. Tools: `tools/fuzz.py` damages images at
  random and checks that mounting and walking never panics.
- **TLS**: certificate chains are verified against built-in roots (`tls.rs`, `crypto/`); the crypto code has self
  tests with known vectors (`crypto/selftest.rs`).
- **No third-party code**: the kernel has no external crates, so there is no supply chain below the compiler.

## Known gaps (worked on in this order)

1. **SMAP is not used**: the kernel reads and writes user memory directly in system calls. Needs `stac`/`clac`
   around every user access (or copies through one checked function).
2. **No address space randomization**: programs and the window base are at fixed addresses (a program can still
   be linked as PIE). Stack canaries and a hardened allocator inside the kernel are missing.
3. **Fuzzing is shallow**: random byte damage finds shallow bugs; structure-aware mutation per file system and
   coverage guidance would find more. Network input (IP/TCP/TLS/DNS/DHCP) and PE/ELF loaders are not fuzzed yet.
4. **Limits on work done for untrusted input**: recursion depth, directory sizes and allocation sizes taken from
   disk data need one audit pass (`mem::file_limit()` exists for file reads).
5. **Process isolation inside Windows/Linux layers**: handles, registry, window messages and the `ranged` file
   access added for big files need an audit for confused-deputy cases (a program naming another program's path).
6. **Interrupt handlers and DMA**: devices can write anywhere in memory (no IOMMU use). Needs VT-d/AMD-Vi
   (not usable on the development PC: virtualization is off there) or bounce buffers only.
7. **No code signing of programs, and no privilege levels between programs** (see "Guests keep working": they
   must follow the guest's own permissions, not a DerpOS invention).
8. **The `run` of foreign programs trusts the installed system**: when real Windows or Linux libraries are used,
   they are code from the disk. They run in user mode only, never in the kernel.

## Guests keep working

Protection sits between the guest and the kernel; it must not change what a correctly configured guest system or
program can do. A guest that is configured to write to its disk writes to it (the volume is mounted with `-w`
by whoever configures it); a program that needs to generate code at run time (JIT) can. Restrictions that could
make guest reads or writes fail are therefore opt-in per guest, never a default, and never a silent change: a
warning at `mount -w` (disk not cleanly unmounted) informs, it does not refuse.

A guest program that has write permission on its own system's desktop or folders keeps it: DerpOS adds no
permission layer of its own on top of the guest's. Today it enforces none (a program may touch everything on a
volume that was mounted with `-w`) and its writers keep the guest's permission data (owner, mode, security
descriptor) when they change a file. Gap: honoring the guest's own rules the other way round (a program that had
no right in its system should not gain one here) needs a mapping of the guest's users and groups (uid/gid, SID)
to the program; that is planned, and it must default to what the guest configured.

## Rules for new code

- Every length, count and offset that comes from outside is checked (`checked_add`, `get(..)`) before it is used,
  and allocations from such values have an upper bound.
- No `unwrap` or unchecked indexing on data from disk, network or programs.
- User pointers only through the checked copy functions.
- A new feature is off or read-only until it has a test; a short threat note goes into the commit message.
