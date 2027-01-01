# Security

DerpOS reads the disks of other operating systems and runs their programs. That makes almost everything it
touches untrusted: a disk image can be crafted, a program can be malicious, a network packet can be forged.
Security is a design goal, not a feature: as little attack surface as possible, and every input is hostile until
checked.

## No backdoors, no compromise (fixed rule)

DerpOS has no backdoors for anyone: no key escrow, no hidden accounts or master passwords, no weakened cryptography, no
lawful-intercept hooks, no telemetry or phone-home code. Data protection (GDPR and the personal data rights the
project's home country gives its people) is a promise of the project, not a setting. Nothing leaves a machine unless
its user asks for it. Code that breaks this rule is not merged, whoever sends it. (The command `backdoor` is a joke
name for something harmless; see `shellcmd/acronyms.rs`.)

## Threat model

| Input | Who controls it | What the attacker wants |
|---|---|---|
| Disk structures (partition tables, FAT/exFAT/NTFS/ext4/XFS/btrfs/HFS+ metadata) | whoever made the disk or USB stick | crash the kernel, read memory, run code in the kernel |
| Programs (ELF, PE) and their system calls | the program | leave its sandbox, read other processes or the kernel, run code in the kernel |
| Network packets, TLS peers | anyone on the network | crash or take over the network stack, spoof servers |
| USB, PCI and firmware tables (ACPI) | the device | same as disks |
| File names and paths | the disk, the program | escape a folder, collide with special names |

## The main goal: DerpOS must not be an attack vector

DerpOS reads and writes the data of other systems without the login of those systems. That makes DerpOS itself
the weakest door to them: whoever gets a session in DerpOS (at the keyboard, over the network, through a program
it runs, through a USB stick it boots from) would get every file on every mounted disk, and could plant code on
the guest systems. The hardening therefore has two halves:

- **Keep strangers out of DerpOS**: no network service listens by default; nothing runs automatically from a
  foreign disk (no autorun, no execution of programs found on a volume unless the user starts them); Secure
  Boot with a signed image where available; a session in DerpOS is protected by its own login, and mounting a
  foreign volume, mounting it with `-w`, and running programs need that session (the optional login, see below).
- **Respect what the guest protects**: encrypted volumes (BitLocker, LUKS, FileVault) are not bypassed, they are
  opened only with the key from the user; when the guest's own rules are known, a session acts as one guest user
  (uid/gid or SID, mode bits and ACLs) after that user has proven themselves with the guest's own credentials.

Planned order: (1) an optional DerpOS login (off by default so that tests and the first start work; set on the
ESP or with a command), checked before `mount`, `mount -w`, `run` and the desktop; (2) a clear refusal to open
encrypted volumes without a key, then support for unlocking with the key; (3) guest identities (section below).

## Guest identities and rights (requirement)

Every guest system has its own user management and its own rules for what a user may read, write, create, delete
and start. When DerpOS works on a mounted guest system it must act as a real user of that system, log in with
that user's real credentials, and keep to that system's rules for every action: listing, reading, writing,
creating, deleting, renaming, and starting programs.

Acceptance scenario:

- *Setup.* A Windows guest has a user `test`. By the guest's own rules, `test` may read and write only in the
  folders `xy` and `cc` on drive D, and may start only the program `test.exe`.
- *Expected.* After `test` logs in to DerpOS with the correct password, everything inside `D:\xy` and `D:\cc` works
  as it does in Windows (list, read, write, create, delete). Every other path is refused with the answer Windows
  would give ("Access is denied"). `test.exe` starts; any other program is refused, as Windows would refuse it.
- *Counter checks.* A wrong password gives no session and no data. A different user gets that user's rights, not
  those of `test`. The result is the same as a session of `test` in Windows itself, even though DerpOS could
  technically read and write everything on the disk.

Design:

- **Identity store per guest.** Linux: `/etc/passwd`, `/etc/group`, `/etc/shadow` (password hashes: sha512crypt,
  later yescrypt), uid, gid and supplementary groups. Windows: the SAM and SYSTEM registry hives (NT hashes,
  boot key), SIDs and group membership, domain or Microsoft-account users only as far as cached verifiers allow
  (an account that cannot be verified offline gets no guest login; the user can still choose the unverified
  mode below, never silently). macOS later.
- **The gate is DerpOS's own login.** Anyone who can boot a Linux live stick reaches every unencrypted file on a
  disk, so DerpOS does not pretend to be stricter than that. What protects the data is that a session in DerpOS
  needs the DerpOS user's login (and that encrypted volumes need their key). Within that session the user chooses:
  *guest login* (act as one guest user and keep to that guest's rules, where the credentials can be checked
  offline) or *unverified mode* (no guest identity, full access, like today). Fail open is therefore allowed
  when the DerpOS user asks for it; it is never the silent default for programs.
- **Remote guests need nothing from DerpOS.** A guest that runs elsewhere (a server, a machine on the network) is
  reached over its own protocols (SSH, SMB), and its own account service decides what a user may do. DerpOS
  never offers a login service of its own (no SSH server, no remote access: that would be attack surface).
- **Authentication.** The password is checked against the guest's own hash, offline and read-only; the typed
  password and keys are never stored or logged. Without a successful login no foreign volume is opened for
  data (listing the partition table stays possible).
- **Access checks in one place.** Every path operation of the shell, the desktop and every guest program goes
  through one function `access(identity, path, right)` before a driver is called. Linux: owner/group/other
  mode bits, POSIX ACLs, setuid/sticky rules, `noexec`. Windows: the access check of the NT security model on the
  file's security descriptor (owner, DACL with allow and deny entries, inheritance, token groups, privileges
  such as backup). A refusal gives the error the guest system would give (permission denied, access denied).
- **Program start.** The execute right of the file, then the guest's own program rules: on Windows the software
  restriction and AppLocker rules in the registry (path and hash rules: "only `test.exe`"), on Linux the `x` bit
  and mount options. A program started by a session has that session's identity for everything it does.
- **Maintenance mode.** Today's behavior (no identity, everything allowed) stays available as an explicit,
  clearly marked administrator mode that needs the DerpOS login; it is the only way to touch a volume without a
  guest identity, and it is off for programs.
- **Writers keep metadata**: owner, mode, ACL and security descriptor stay as they are when a file is changed
  (new files get the owner and inherited rights of the session user).

Order: Linux guests first (the file system drivers and the hash format are simple, and `ext4` is complete), then
Windows (NT security descriptors from NTFS `$Secure`, SAM and boot key, AppLocker rules), then macOS.

Out of scope for now: physical attacks, side channels between processes on one CPU, a malicious firmware.

## What is in place

- **Programs run in ring 3** with their own page tables; a system call argument that points outside the program's
  window is refused (`accessible`, checked arithmetic on address and length), also across page boundaries.
- **No-execute pages**: every mapping has its own write and execute permission; data pages are not executable. `mprotect` and `VirtualProtect` set exactly the rights asked for (they take rights away too), so a page is writable and executable only if a program asks for both at once (`mmap` with RWX), which is not restricted yet.
- **Released memory** (`munmap`, `mremap`, `VirtualFree`, deleted DIB sections): every CPU drops its translations (shootdown) before a frame is used again. A released or forbidden page stays mapped for supervisor mode only, so a kernel pointer that another thread checked earlier never faults and never reaches freed memory; a late kernel write to a page that became read only is let through (CR0.WP is off until the CPU switches threads).
- **Kernel write protect (CR0.WP), SMEP and SMAP** are switched on where the CPU has them (`security` shell
  command shows what is active). UMIP stays off: guest programs may read the descriptor tables.
- **One program and another** (Linux programs): `ptrace` reaches only the programs of the same `run`, and there
  only a descendant or a program that asked to be traced (Linux's `ptrace_scope` 1), never a Windows program or one
  that is not dumpable; a tracee's memory is reached through its own page tables inside its window, device memory is
  never written, and registers a tracer sets are filtered. `/proc/<pid>/mem` and `process_vm_readv`/`writev` ask for
  the same permission, `maps` for a dumpable program; `fork` keeps a program that is not dumpable so. Events of a whole CPU (`perf_event_open`) need the setting
  `security.perf_event_paranoid` lowered, which takes the Config right. Samples are taken of user mode only.
- **One door to program memory** (`usercopy.rs`): with SMAP the kernel faults on any access to a user page unless
  EFLAGS.AC is set, and only `usercopy` sets it, for one copy or one atomic instruction. Every kernel entry clears it
  (`syscall` by its flag mask, interrupts and exceptions by `clac`), so a program cannot open it. It also refuses
  addresses outside what programs can have. A dereference elsewhere halts the machine; the tests run on a CPU with
  SMAP. The callers still check that the pages are the program's (`accessible`); accesses through the physical memory
  map (`translate`) are by physical address and need no door.
- **Physical memory map**: all RAM and device memory is also mapped from `0xffff800000000000` on, for supervisor mode
  only and without execution. Page tables, device registers, DMA addresses and program frames go through one boundary
  (`phys.rs`).
- **Higher half**: the kernel image runs at `0xffffff0000000000` plus its physical address (relocated at boot,
  `higher.rs`), heap and stacks are in the physical memory map (not executable). The image window has 4 KiB pages
  with each section's rights (code read-only, data not executable, nothing else mapped); the physical map shows the
  same pages writable (not executable).
- **No identity map**: neither the kernel's page tables nor a program's have anything in the lower half except the
  program's own pages, so a null or stray low pointer in the kernel faults instead of reaching memory, and a program's
  tables no longer lead to all of memory there, writable and executable. A second root keeps the identity map (writable
  and executable, supervisor only) for the code that takes physical addresses for pointers: firmware runtime calls
  (reboot, shutdown), Linux driver modules (`task::IdentityMap`, for one thread at a time of its own wish) and the
  start of the other processors. Code running with it is trusted like the kernel; while it runs no program memory is
  mapped there.
- **Random numbers** come from a ChaCha20 generator seeded by RDSEED/RDRAND; without them TLS refuses to start
  (`rng.rs`). Seeds from timing jitter are flagged as not secure.
- **DerpOS login (step 1, first slice)**: optional and off while no account exists, so tests and the first start
  work as before. `user add <name>` (password typed twice, not echoed) creates the first account; from then on,
  also at the next boot, the gate is on. Details:
  - *Store*: `derpos.users` in the root of the boot volume (next to `derpos.conf`): `user=<name>:<rounds>:<salt>:<hash>`
    per line, hashes only. An account is created only if the file could be written and read back identical;
    otherwise `user add` says the boot volume cannot be written and refuses. Changing accounts needs no volume
    mounted by the shell (`umount` first). The file is parsed as hostile input: at most 8 KiB, 16 accounts, strict
    syntax and name charset, round count limited to 10,000 .. 2,000,000, no panics; a file that is there but
    unusable keeps the system locked (nobody can log in; delete the file from another system to recover).
  - *Hash*: PBKDF2-HMAC-SHA256 (`crypto/pbkdf2.rs`, RFC 7914 vectors in the selftest), 16 random salt bytes from
    `rng`, rounds measured once per boot for about 100 ms on this CPU (at least 10,000), stored per account.
    Compared in constant time. Unknown names do the same work as wrong passwords and get the same message.
  - *Passwords* are read without echo into a fixed buffer (`session/secret.rs`, wiped on drop by volatile
    writes: the only `unsafe` of the module), never stored, printed or put in the history.
  - *Backoff*: after a wrong try the next try is refused unchecked for 1, 2, 4 ... up to 30 s (one counter for
    all names; reset by a success or a reboot).
  - *Gate*: `session::policy::allow_line`, called by `shell::execute_expanded` for every command of a line
    (typed, from scripts, from desktop terminals, from `bench`); redirects need file access. It is an allowlist in
    ONE place (`session/policy.rs`): help, lsblk, login/logout/whoami, security, date/tz/locale/kbd/settings
    (read-only forms), cpus, mem, selftest, input, echo/set, sleep, hardware lists, shutdown/reboot work without a
    session; everything else (mount in all forms, mkfs, run, `ds` and `./x.ds`, gui, file commands, network, clock
    and settings changes, `user`, `passwd`) needs one. Pipe filters count as file commands. `logout` unmounts.
  - *Desktop*: `gui` needs a session. If the session ends inside the desktop (`logout` in a terminal window), a
    login screen (`gui/login.rs`) covers it until a login works. Start menu windows, the explorer's mounting and
    `run` in a terminal check the right again. Passwords cannot be typed into a desktop terminal: `user add`,
    `passwd` and `login` there say so (use the text console or the login screen).
  - *Limits, honestly*: it protects against someone at the prompt, not against physical access (a stick that boots
    earlier, or one that comes with its own or no `derpos.users`, deletes the gate; the boot volume is the partition
    the kernel was started from, or the first FAT32 with `/EFI` if the firmware does not say); the gate is DerpOS's own and does not unlock encrypted volumes (they still need their key);
    Secure Boot protects the image, not the account file; background programs and program windows keep running
    after `logout` (known gap); the backoff counter resets at reboot; there is no remote access and none was added.
- **Duress credentials** (issue #44, modelled on GrapheneOS): opt-in, off by default. `duress set` asks for the
  account password, then a duress PIN (4 to 16 digits) and a duress password (at least 4 characters), each twice;
  it refuses if either is the account password or both are the same. `duress off` removes them (account password
  again). `duress` alone says on or off; all three need a session, and nothing before the login shows whether
  duress is set. Details (`session/duress.rs`):
  - *Store*: one line `duress=<rounds>:<salt>:<PIN hash>:<password hash>` in `derpos.users`, PBKDF2-HMAC-SHA256
    with the same round bounds as the accounts, one salt for both so that a check costs one hash; at most one such
    line, and none without an account (`user del` of the last account removes it). `derpos.users` is now changed
    in place (the same clusters overwritten) instead of written anew, so no old copy with hashes is left in free
    clusters; the price is that a power cut during a save (`user`, `passwd`, `duress`) leaves a damaged store,
    which keeps the system locked (fail closed). A save is checked to read back as written before and after.
    `passwd` and `user add` do not refuse a new password that is a duress credential: such a check would let
    anyone with a session test guesses against the duress credentials without the wipe; the real password simply
    wins (that duress credential then no longer works at that account's prompts).
  - *Where it works*: every prompt that checks a credential: `login` at the text console, the desktop's login
    screen, `passwd` (current password), `duress set`/`duress off` (account password) and `unlock` (LUKS or BitLocker
    passphrase). The real credential is always checked first; only if it fails is the duress check made, so the
    real one wins if they were ever equal. Not a verification prompt and therefore not covered: `user add`, and
    `unlock` of a suspended BitLocker volume (its clear key opens it whatever is typed, so nothing is checked).
  - *Timing*: after a failed real check exactly one more hash is done, against the duress hashes if they are set,
    a throw-away hash of the same cost if not. A wrong credential takes the same time, gets the same answer and the
    same backoff whether duress is set or not. During the backoff nothing is checked, duress included. `passwd`
    and `duress` use the login's backoff (before this, `passwd` had none).
  - *The wipe*, without a reboot, reading no input, so Ctrl+C or other keys cannot stop it (keys typed meanwhile
    are thrown away): in memory at once the account hashes and duress hashes are zeroed and dropped, the session
    ends, the backoff and the command history are cleared, all programs are ended; then the mounted volume is
    let go and every unlocked LUKS or BitLocker volume forgotten (its AES key schedules are zeroed when dropped);
    `derpos.users` and `derpos.conf` on the boot volume are overwritten with zeros in place and removed (on the
    DerpFS system volume DSystem, #62, copy-on-write without in-place writes, they are removed with the blocks
    they freed erased, and then all free space of DSystem is overwritten with zeros, #70: older copies of both
    files, and anything else earlier writes left in freed blocks, are gone; a copy on the ESP that DSystem made
    unused is overwritten and removed as well; the console of the wipe lets go of its mounted volumes first, and
    if DSystem is still mounted on another console, that console's shell does the erase once it has let go); the
    settings return to their defaults; the screen is cleared and a running script stops. The desktop ends with all
    its windows. The answer at the prompt is the one for "there is no account" (at `unlock`: "wrong
    passphrase"); the system then looks like one on which no account was ever made (open, like a fresh start).
  - *Never touched*: no disk is written raw or formatted, no volume other than DerpOS's own boot volume is
    written, and there only `derpos.users`, `derpos.conf` and (on DSystem) the free space. User files, foreign volumes and the encrypted
    volumes themselves stay as they are (locked again, they still need their passphrase).
  - *Not reachable by programs*: no system call leads to it; only the kernel's own prompts call the check.
  - *Limits, honestly*: an observer who reads the stick sees a `duress=` line (that duress is set, not the
    credentials). Overwriting is no guarantee on flash media (USB sticks, SSDs): wear levelling writes a block
    to a new place and may keep the old one where no command of the host reaches it, and DerpOS does not send
    TRIM/discard yet (it would only ask the drive to forget, not prove it). On the FAT boot partition of the old
    layout, copies written by DerpOS versions before 0.18 (which wrote `derpos.users` anew each time) or by
    `settings save` before 0.18 (which wrote `derpos.conf` anew; it now writes in place) may remain in free
    clusters: FAT free space is not scrubbed. If the boot volume cannot be written the wipe
    clears the memory only and the accounts are back at the next start. Whoever has an account password can switch
    duress off (`duress off`) or see that it is on (`duress`). The duress credentials are system wide:
    any logged in account can set them. After the wipe the system is open (no account), which gives the same
    access as booting any other system from a stick: unencrypted foreign disks are readable, so data that must
    stay secret belongs on encrypted volumes. Power can still be cut during the wipe; of the files, `derpos.users`
    is wiped first.
- **Secure delete on DerpFS** (#70, [derpfs.md](derpfs.md#secure-delete)): DerpFS is copy-on-write, so a rewritten
  or removed file leaves its old bytes in the blocks it freed. `derpos.users`, `derpos.conf` and the paths of the
  setting `Storage.SecureDelete` (up to 8, files or folders, on every DerpFS volume) are sensitive: they are never
  stored inside tree nodes, and every write or remove of one erases the blocks it freed (old data and old tree
  nodes) with zeros after the commit, flushed before the command returns. `scrub <volume>` erases all free space
  of a DerpFS volume that is not mounted; the duress wipe does it for DSystem. Other files are not erased unless
  scrubbed. The flash limit above applies.
- **Secure Boot** is possible with a signed image (`docs/secureboot.md`).
- **DerpOS's own files are closed to programs**: no program (also no DOS program) can read or change `derpos.users`
  or `derpos.conf`, on any volume.
- **Volumes mount read-only** unless `-w` is given; the writers check the file system state before they change it.
- **Parsers return errors**: the file system drivers read fields through checked helpers (`le(...)?`) and refuse
  damaged structures instead of trusting sizes, counts and offsets. Tools: `derptool fuzz` damages images at
  random and checks that mounting and walking never panics. `tools/fshost` (`derptool regress --only fs-robustness`)
  runs the btrfs, XFS, HFS+ and APFS drivers on the host: fields of their metadata are changed with the checksums
  made right again, known hostile shapes (pointers and chains that lead back) are built, and reading and writing
  must end without panic, hang or huge allocation.
- **TLS**: certificate chains are verified against built-in roots (`tls.rs`, `crypto/`); the crypto code has self
  tests with known vectors (`crypto/selftest.rs`). RSA keys under 2048 or over 8192 bits are refused. A stream that ends
  without `close_notify` is reported as cut off, and a clock set back before the build does not revive certificates that
  had run out by then (SNTP answers from before the build are refused, too). An authority
  restricted to certain names or uses is held to them (name constraints, extended key usage), and a critical extension
  that is not understood refuses the certificate. Revocation and policies are not checked. The handshake messages are
  taken only in the order of RFC 8446, none may cross a key change, and each is limited to 128 KiB.
- **TCP**: a reset ends a connection only when it hits the expected sequence number exactly (RFC 5961); others in the
  window are answered with the expected number. A segment whose acknowledgement does not fit what was sent is dropped
  (RFC 5961).
- **Slow or huge answers**: the TLS handshake, each wait for TLS data and each send have an overall time limit, a
  download below 4 KiB a second is given up, and a web answer that does not fit in memory is an error.
- **No third-party code**: the kernel has no external crates, so there is no supply chain below the compiler.

## Known gaps (worked on in this order)

1. **No address space randomization**: programs and the window base are at fixed addresses (a program can still
   be linked as PIE). Stack canaries and a hardened allocator inside the kernel are missing.
2. **Fuzzing is shallow**: the certificate parser and the decompressors are fuzzed with coverage guidance (`fuzz/`,
   weekly in CI). btrfs, XFS, HFS+ and APFS get structure-aware mutation (`tools/fshost`), the other file systems
   random byte damage (`derptool fuzz`); coverage guidance would find more in all of them. Network input (IP/TCP/TLS/DNS/DHCP) and PE/ELF loaders are not fuzzed yet.
3. **Limits on work done for untrusted input**: recursion depth, directory sizes and allocation sizes taken from
   disk data need one audit pass (`mem::file_limit()` exists for file reads).
4. **Process isolation inside Windows/Linux layers**: handles, registry, window messages and the `ranged` file
   access added for big files need an audit for confused-deputy cases (a program naming another program's path).
5. **Interrupt handlers and DMA**: devices can write anywhere in memory (no IOMMU use). Needs VT-d/AMD-Vi
   (not usable on the development PC: virtualization is off there) or bounce buffers only. The handlers themselves
   (`irq`, #9) use nothing a device wrote except one status register or ring index to decide whether the message
   is theirs; a device that sends messages without cause only costs wake-ups and shows up as "not claimed" in `irq`.
   Storm protection (`kernel/src/irq/storm.rs`): when at most 100 of a vector's last 100,000 interrupts were
   claimed, the vector is switched off for good (its handler is no longer called, the source is masked: the IOAPIC
   line, the MSI-X table entry or the MSI mask bit; the driver falls back to the timer tick) and `irq` says so. An MSI
   device without per-vector masking cannot be masked at the source: its flood still costs the interrupt entry, but
   no handler work.
6. **No code signing of programs, and no privilege levels between programs** (see "Guests keep working": they
   must follow the guest's own permissions, not a DerpOS invention).
7. **The `run` of foreign programs trusts the installed system**: when real Windows or Linux libraries are used,
   they are code from the disk. They run in user mode only, never in the kernel.

- **Auto localisation** asks a third party (ip-info.com) only when the user starts it, which shows that service the
  public IP address. HTTPS with a checked certificate, no redirects, 4 KiB limit; the answer is parsed strictly and only
  values from our own tables are used. `LOCATION_URL` can point it elsewhere, never away from HTTPS.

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

- **Auto localisation** asks a third party (ip-info.com) only when the user starts it, which shows that service the
  public IP address. HTTPS with a checked certificate, no redirects, 4 KiB limit; the answer is parsed strictly and only
  values from our own tables are used. `LOCATION_URL` can point it elsewhere, never away from HTTPS.

## Rules for new code

- Every length, count and offset that comes from outside is checked (`checked_add`, `get(..)`) before it is used,
  and allocations from such values have an upper bound.
- No `unwrap` or unchecked indexing on data from disk, network or programs.
- User pointers only through the checked copy functions.
- A new feature is off or read-only until it has a test; a short threat note goes into the commit message.

## Encrypted volumes (LUKS1 and LUKS2)

`unlock d0p1` asks for the passphrase on the text console (not echoed) and shows the volume decrypted; `mount` then
works as usual: read-only, or read-write with `mount d0p1 -w` (`unlock d0p1 -w` does both). LUKS1 with
aes-xts-plain64 and sha256, and LUKS2 as `cryptsetup luksFormat --type luks2` writes it (the default of today's
`cryptsetup`): one data segment with aes-xts-plain64 and 512 to 4096-byte sectors, key slots with argon2id, argon2i
or pbkdf2-sha256, the anti-forensic split with sha256 and a pbkdf2-sha256 digest. `lock` and `logout` forget the
keys of that shell (`lock d0p1` only those of one volume); passphrase, derived keys, the Argon2 memory and the
merged key material are overwritten after use (also after a wrong passphrase). The keys of an unlocked volume stay
in memory while it is unlocked; the duress wipe forgets them like LUKS1 keys.

In the desktop's file explorer a locked LUKS volume is not greyed: a click (or Unlock... in its right-click menu)
opens a passphrase box. The passphrase is kept only in a `Secret`, shown as stars, never written to the trace or the
serial log, and wiped right after the try, whatever the result. The check is the shell's (`Files::unlock_volume`):
the login gate first, then the real passphrase, and only if that fails the duress check (one hash either way). The
decrypted view is then mounted like any volume, read-only unless "Mount read-write" is ticked. Lock (right-click on
the volume, or in the list's menu while it is mounted) unmounts it, writing back, and forgets the key. There is no
extra backoff for wrong passphrases: the key slot's KDF is the cost of each try, and anybody who has the disk can
try passphrases offline anyway.

Writing (`kernel/src/luks/mod.rs`, `Decrypted::write`): every write is whole encryption sectors (the 512-byte view
of a 4096-byte-sector volume reads, changes and rewrites the sectors around a smaller write under a lock), each
encrypted with aes-xts and the same plain64 tweak as reading (the 512-byte unit where the sector starts, counted
from the data segment). The access is checked against the end of the data segment, and the data segment starts
after the header copies and the key slot areas (checked when the header is parsed), so no write can reach the
header or the key slots; `flush` goes through to the disk. The rules of plain volumes apply unchanged: nothing is
written unless the volume is mounted with `-w` or the tick box, and a driver that refuses writes (dirty NTFS, ...)
says so.

NTFS is written only when the volume is not marked dirty, Windows is not hibernated and `$LogFile` has nothing left to
replay. An XFS volume is written only when the last thing in its log is the record of a clean unmount. Writing it
verifies the checksum of every structure it changes, checks free space, reverse map and free list against each other
and refuses unknown features; each operation is one transaction in the XFS log (docs/volumes.md).

Nothing DerpOS writes to NTFS is journaled: `$LogFile` is left as it is. Every metadata change (create, delete,
rename, size change, a growing MFT) instead runs with the volume's dirty flag set, each write flushed before the next,
bitmaps before the records that use them. A crash or a pulled stick then leaves the flag set: DerpOS writes nothing
more, and Windows runs `chkdsk`, which rebuilds directory indexes and bitmaps from the file records. What can be left
behind until then: clusters or records marked used and owned by nobody, a directory entry that is missing, doubled or
in a half updated index, stale sizes in the directory. Content overwritten in place (same size) is not protected: after
a break it can be partly old and partly new, with the flag clear.

Checked once against the real tools (Alpine VM, cryptsetup 2.8.8, e2fsprogs 1.47.4, dosfstools 4.2): cryptsetup made
a LUKS2 container (4096-byte sectors, pbkdf2) with ext4 and a LUKS1 container with FAT32 and wrote a file into each;
DerpOS unlocked both with `unlock d0p1 -w`, wrote a new file, appended to Linux's file, made a folder with a file in
it; then cryptsetup opened both again, `e2fsck -fn` and `fsck.vfat -n` found no errors (fsck.vfat only noted that
the free cluster count in FSInfo is unset, which the FAT specification allows) and Linux read all files with the
right contents. DerpOS's ext4 writes its 1 KiB superblock at byte 1024, inside the first 4096-byte sector, so
that run also covered the read-modify-write of partial sectors through LUKS2. The regress group `luks-write`
repeats the DerpOS side on every run: LUKS1 with FAT32 and the LUKS2 fixture padded to 4 MiB and formatted as
DerpFS through the decrypted view (whole, aligned 4096-byte sectors); each file is read back after `lock` and a new
`unlock`, the header and key slot bytes are compared before and after, and the written text must not appear in
plain form in the image. The desktop side is the group `gui-unlock`.

The header is treated as hostile (`kernel/src/luks/`):

- LUKS1: sizes, offsets, stripe and iteration counts are checked before use.
- LUKS2 binary header: both copies are read; a copy counts only if its magic, version, size (16 KiB to 4 MiB), own
  offset, checksum algorithm (sha256) and SHA-256 over binary part and JSON are right. The newer valid copy is used,
  so a damaged primary still opens through the secondary copy; both damaged is refused.
- LUKS2 JSON: an own strict parser (`json.rs`), bounded in nesting (12), values (4096) and members (256); whole
  numbers only, printable ASCII strings, no `\u`, no repeated keys, only NUL bytes after the object; 64-bit values
  as decimal strings with checked arithmetic, salts and digests in canonical base64. Unknown fields are refused.
- Refused, after the CVE records of this area: any cipher other than aes-xts-plain64, above all `cipher_null`
  (CVE-2025-59054, CVE-2025-58356: a crafted volume that only looks encrypted); integrity segments, more than one
  segment, a non-zero `iv_tweak`, mandatory requirements and `reencrypt` slots (CVE-2021-4122: a crafted header
  started a re-encryption recovery that removed the encryption); offsets and sizes whose sums overflow or leave the
  key slot area or the volume (CVE-2020-14382: an overflow in the segment checks of cryptsetup). DerpOS never writes
  to the header.
- KDF limits: pbkdf2 at most 20 million iterations, Argon2 at most 1000 passes, 64 lanes and 4 GiB. Argon2 memory
  comes from the header, so a slot that needs more than half of the free memory is not tried: `unlock` says how many
  MiB it needs and how many can be spared, instead of running out of memory. The block count is checked against
  overflow before the allocation (the 2026 Argon2 CVEs of pymonocypher were a block count times 1024 that wrapped)
  and the allocation fails cleanly.
- Argon2 (RFC 9106) and BLAKE2b (RFC 7693) are checked with the RFC vectors in `selftest`; the lanes run one after
  the other (same result as parallel). SHA-256 and AES use SHA-NI and AES-NI when the CPU has them; Argon2's
  compression has no vector version yet.
- Tests: the regress group `luks2` opens containers made by the real `cryptsetup` 2.8.8 (`tools/fixtures`, the
  commands are in `tools/derptool/src/regress/luks2.rs`) and variants of them with damaged or hostile headers.

## Encrypted volumes (BitLocker)

`unlock d0p1` also opens BitLocker volumes of Windows 7 and later, including BitLocker To Go (FAT on USB sticks),
with the user password or the 48-digit recovery password (`123456-...`, typed with the dashes); the explorer's
Unlock box takes the same. A suspended volume (BitLocker "clear key") opens with any input, as Windows opens it
without asking; that input is then never checked, so a duress credential typed there does not wipe. `lsblk` then shows `unlocked BitLocker`, `unlock` prints the method, the protector that opened it
and the serial of the file system inside. Code: `kernel/src/bitlocker/` (metadata `meta.rs`, keys `keys.rs`, sector
ciphers `sector.rs`, startup key files `bek.rs`), AES-CCM in `kernel/src/crypto/ccm.rs`.

A volume with a startup key protector opens with its startup key file: `unlock d0p1 --key <path>` reads the
`.BEK` file (Windows names it `<protector GUID>.BEK`) from the mounted volume, e.g. a USB stick mounted with
`mount d1p1` and `unlock d0p1 --key 4381F759-C4F8-4DE0-BB61-FC33A831BDA5.BEK`. In the explorer's Unlock box (and at
the shell's passphrase prompt) the path of the file is typed instead of a password: text that ends in `.BEK` and
names an existing file is read as the key file, anything else is a password (no file picker yet).

- The file is hostile input like the disk: at most 4096 bytes are read (real files are 156 to 180 bytes), its
  header must give its exact length, version 1 and header size 48; exactly one entry "startup key / external key"
  whose size fits the file, the same protector GUID in the header and in the entry, and inside it only the known
  entries (the text "ExternalKey", the volume GUID of Windows 11 files, one 32-byte key), each size checked by the
  same entry parser as the metadata. A volume GUID that is not the volume's refuses the file ("belongs to another
  BitLocker volume"), as does a protector GUID that the volume does not have.
- The 32-byte external key opens the protector's master key with AES-CCM (a damaged key fails the tag); then the
  validation hash and the volume key as for a password. The file's bytes are overwritten after the try, the key
  is wiped when dropped. A protector of TPM and startup key together is refused: the TPM half is missing.
- The startup key file is a key on a stick: whoever copies the file opens the volume, like a written-down recovery
  password. A typed `.BEK` path is checked as a duress credential like any refused text.

- Format sources: libbde's "BitLocker Drive Encryption (BDE) format" documentation (Joachim Metz) and cryptsetup's
  BITLK code (`lib/bitlk/bitlk.c`, read for the format, nothing copied); the Elephant diffuser after Niels
  Ferguson's paper "AES-CBC + Elephant diffuser" (2006) with the same rotations and order as Linux dm-crypt.
- Keys: the password as UTF-16LE is hashed twice with SHA-256; a recovery password is 8 groups of 6 digits, each a
  multiple of 11 below 11 * 65536, giving 16 bytes that are hashed once. Then 2^20 rounds of SHA-256 over (last
  hash, initial hash, salt, counter) give the key that opens the volume master key (AES-CCM, 12-byte nonce, 16-byte
  tag); the master key opens the full volume encryption key. The rounds run with SHA-NI when the CPU has it (in
  regions of 256 rounds with the vector state saved, `hw::sha256::stretch`). Every intermediate (UTF-16 text,
  hashes, stretched key, master key, the CCM output) is overwritten when dropped; a wrong tag zeroes the output.
- Ciphers: AES-XTS 128/256 (Windows 10 and later; tweak = byte offset / sector size, also for 4096-byte sectors),
  AES-CBC 128/256 (Windows 8; IV = AES of the byte offset) and AES-CBC 128/256 with the Elephant diffuser (Windows
  Vista/7 default). All through AES-NI when present; CBC decryption decrypts a whole sector at once, CBC encryption
  is one block after the other (slower, only for writing).
- Layout of the decrypted view: the first bytes (the file system's boot sectors, which BitLocker moved and keeps
  encrypted elsewhere) are read from their new place; the three 64 KiB metadata areas and the moved copy read as
  zeros and refuse writes; everything else is decrypted where it is. The volume's first sector (the BitLocker
  header) and the metadata are never written.
- Hostile metadata: the three copies are tried in order; a copy counts only with signature, version 2, a size that
  fits in its 64 KiB area, its own offset in the right slot and a matching CRC32. Every entry size is checked
  against its parent and must be at least the entry header (dislocker CVE-2026-107634 and CVE-2026-107635 were
  sizes that were trusted or underflowed); wrapped keys are bounded, at most 32 key protectors. The metadata areas
  and the moved boot sectors must lie inside the volume, aligned to the sector size and apart from each other.
- Authenticity: the CRC32 only finds damage. After the master key is open, the validation block (an AES-CCM wrapped
  SHA-256 that only the master key opens) must match the SHA-256 of the metadata copy in use, before the volume key
  is opened; a copy changed with valid CRCs is refused ("the metadata was changed").
- Refused with a message: TPM and TPM+PIN protectors (the key is sealed in the TPM of the computer that encrypted
  the volume, DerpOS cannot ask it: use the recovery password), TPM together with a startup key (same reason),
  smart cards (use the recovery password), Windows Vista volumes, volumes that are still being encrypted or decrypted or were paused
  in between, unknown encryption methods. There is no extra backoff for wrong passwords, as with LUKS: each try costs
  the 2^20 SHA-256 rounds, and the disk can be attacked offline anyway.
- Writing: whole encryption sectors through the same ciphers; a write into a metadata area is refused before
  anything is written. A file system made by DerpOS inside the view does not know the metadata areas (Windows'
  NTFS keeps them in use); a write that would land there fails instead of destroying the metadata.
- Tests: the regress group `bitlocker` uses cryptsetup's test images, made by Windows (`tools/fixtures/bitlocker`,
  stored sparse): every cipher, password and recovery password, 4096-byte sectors, To Go, a suspended volume; the
  serial of the file system inside must be the one Windows wrote. Plus a damaged first copy (falls back), all three
  damaged, metadata changed with valid CRCs, all protectors turned into TPM ones, a smart card volume, a volume
  that is not fully encrypted, a Vista boot code and a volume in conversion. Two of the images also hold a small
  FAT12 that Linux wrote through dm-crypt (XTS-128 and Elephant-256, commands in `regress/bitlocker.rs`), so the
  data sectors are checked against another implementation: DerpOS unlocks it with the recovery password, mounts it
  and reads Linux's file (DerpOS writes no FAT12, so the write test makes a DerpFS in two other images, XTS and
  Elephant, writes a file and reads it back after `lock` and an unlock with the recovery password; the metadata
  bytes and the BitLocker header are compared before and after, and the written text must not be on the disk in
  plain form). Writes into a FAT32 were cross-checked by Linux once (below). Startup keys
  (`regress/bitlocker_bek.rs`): cryptsetup's two startup key images (Windows 10 and Windows 11 files) open with
  their `.BEK` files from a FAT32 disk, by `--key` and typed at the prompt; refused are the other volume's file, a
  cut file, one with a flipped key byte, an oversized and a missing one, and the protector turned into TPM and
  startup key. The kernel `selftest` cuts a made-up file at every length and flips every byte of it.
  Checked once against Linux (Alpine VM, cryptsetup 2.8.8, dosfstools 4.2, mtools): on an XTS-128 and an
  Elephant-256 volume, cryptsetup `bitlkOpen` made FAT32 with a file; DerpOS read it, wrote a file and a folder with
  a file (`unlock d0p1 -w`); cryptsetup opened the volumes again (also with the recovery password), `fsck.vfat -n`
  found no errors (only the unset FSInfo free count, as with LUKS) and Linux read all files.

## USB devices (hostile input)

A USB device is hostile input from the moment it is plugged in: it describes itself, and the host believes the
description. Known attacks that shaped the rules (keep checking new ones, e.g. https://usb2shell.com, CVE-2026-98232:
Linux trusted the lengths of a device's MODE SENSE reply and wrote outside a stack buffer during device scanning):

- Every length a device reports (descriptors, hub descriptor, SCSI replies, report sizes) is clamped or checked before
  it indexes or sizes anything. Buffers are fixed size and zeroed, the number of bytes the device really sent is
  used, never the length it claims.
- The device tree is bounded: at most 16 devices per controller, hubs at most five levels deep (the route string
  limit), at most 15 ports per hub, every wait has a timeout.
- The mass storage driver issues INQUIRY, the capacity and sector transfers; it asks for no mode pages, so nothing
  of that class exists. A device is never given more memory than the transfer asked for, and a block read or write
  that moved less than asked fails.
- UAS: the four pipes must each be named once, with the right direction and the packet size of the speed. A status
  unit counts only with a known kind, the tag of a command that is waiting (on a stream: that stream's number) and
  enough bytes; the sense length it claims is cut to what arrived (`selftest`, after QEMU CVE-2021-3713: stream
  numbers are checked). Data only moves through buffers that live as long as the disk; before a buffer is used
  again the pipe is done or stopped (every stream of it that still had a transfer gets its dequeue pointer moved,
  Linux CVE-2024-40927). A device that does not recover is disabled, which ends all its DMA.
- A keyboard is trusted like any keyboard (BadUSB: a device can claim to be one). Not solved: there is no allow list
  or confirmation for a new input device. Candidate for later: ask before a keyboard appears after the desktop login.
- Linux drivers for USB network adapters (builds with the Linux drivers) run with all rights of the kernel and parse
  what the adapter sends. The layer hands them only devices no DerpOS driver took, uses only whole descriptors within
  the bytes really sent, and stops their transfers when the device is gone or its entry is reused. Any device can claim
  the ID of such an adapter and so reach that driver's code; `rndis_host` matches by class, not by ID. It is shipped
  although Linux itself counts RNDIS as trusting of the device: it is what phones offer for USB tethering, the way to
  a network on a PC whose own chip has no driver.
- The hub descriptor is checked before use: the bytes really sent, its length field, type 0x29/0x2A and at least one
  port (`selftest` feeds hostile ones). A slot whose memory cannot be allocated is disabled again (the slot the command
  gave, Linux CVE-2026-142988).
- Hot plug follows the same rules: root ports are looked at four times a second, hub ports once a second, a port is
  set up at most once a second (root) and at most two hub ports per look (a change that is not handled stays flagged),
  and a removed device's memory stays until its slot is reused, so a late transfer never writes into freed memory.
  A pulled disk changes its medium number, so a volume mounted from it is dropped without another write.

## DOS guest

The DOS machine (`kernel/src/vm`, `docs/dos.md`) runs a hostile real mode program under AMD-V with nested paging or VT-x with EPT: the guest
sees only its own 1 MiB, every port, MSR, CPUID and virtualisation instruction leaves it, and the host never trusts what it hands
over: addresses are checked against the guest's RAM, lengths are bounded, unknown calls end the guest. Its file calls go through the shell's volume like any program's: a volume mounted
read-only stays untouched, one mounted with `-w` can be changed by the program (that is what the user asked for), and
`derpos.users` and `derpos.conf` are closed to it. `logout` clears the screen, the scrollback and the command history. The stub area the guest can overwrite only changes what its own interrupts do.

## Guests on Intel processors

L1TF lets a guest read what lies in the first level data cache. On CPUs that do not report RDCL_NO, DerpOS flushes it
before every VM entry (IA32_FLUSH_CMD, needs the microcode that offers it; without it there is no defence). A flush does
not help against a sibling hyper-thread, which shares that cache while the guest runs: with Hyper-Threading on, a hostile
guest may read data of whatever runs on the sibling. DerpOS does not stop siblings; turn Hyper-Threading off in the
firmware where that matters.

## Linux guest

`guest` (`docs/guest.md`) runs a kernel that is assumed to be hostile. Nested paging (EPT) maps only the guest's own zeroed
memory; there is no DMA, disk or device behind it. Every port and MSR leaves the guest except the registers that
VMLOAD/VMSAVE swap; CPUID is an allow list, so no state the host does not swap is announced. An exit that is not
handled ends the guest, as do a triple fault and memory beyond its RAM. String port access is emulated with every byte
translated through the guest's own page tables (with their rights) into its RAM or firmware copy, a bounded number per
exit. A firmware image (`-f`) is as untrusted as a kernel: only its size is looked at, it runs inside the guest, and its
writes change the guest's copy. #DB and #AC are intercepted
(they can loop inside the processor, CVE-2015-8104 and CVE-2015-5307). Buffers (serial input, output) are bounded, the
time can be limited with `-t`, Ctrl+] always works, control sequences are removed from the guest's output (which can
erase only its own text), and DR0-DR3 are swapped around every entry of this and of the DOS guest. The
kernel file and RAM disk are untrusted: every header field is bounds checked. With `-g` the guest has a frame buffer
of its own RAM that the host only reads; with firmware the guest names its place through `fw_cfg` (the only thing it
may write there), and a picture of another format, outside 320x200 to 1920x1200 or not wholly in the guest's RAM is
not shown. With `-n` it has a network card whose frames a translator checks (DOS programs with `dos -n` send
their packet driver's frames through the same one): it answers
ARP and DHCP itself and lets only TCP, UDP and echo out, from the host's address and a port range of its own; only
answers to those come back, and the host, its link, multicast and broadcast are barred. The local network is reachable
(that is what `-n` asks for). `dos -n --listen` alone opens it from outside, for TCP: a SYN sent by one other
machine to this machine's address, on a port from 1024 up that the host does not listen on or use, reaches the DOS
program (the host then answers nothing there), and later segments only of such a connection, at most 64 of them (a
flood pushes out the half-open ones first). The program's answers keep that port. Not covered: side channels between guest
and host (no flushing of predictors or caches at exits beyond the processor's own).

## Sockets of Linux programs

Programs of an installed Linux are untrusted and get the network with the rights of the session that started them (there
is no separate network permission; the login gate covers `run` and `linux`, and `logout` ends what runs in the
background). Broadcast and group addresses are refused, ports of the network below 1024 cannot be bound (no posing as a
DHCP or name server), and a run holds at most 16 internet sockets and 4 TCP connections of the network. Named Unix
sockets and `/proc` show one run only, loopback too unless the server's run was started with `--listen`. Every pointer and length of a socket call is checked and bounded.

No server of a program is reached from the network without the user asking for it (a UDP client socket has a port and
receives from any host that learns it, as on other systems): `listen` and a `bind` of a UDP port are refused
unless the program was started with `linux --listen` or `run --listen`. Then
a TCP port is open only while a program listens on it (`net/listen.rs`). Only a SYN to such a port, sent to this machine's address from a single
other machine, is answered; other ports stay silent. A flood of SYNs pushes out the oldest of 8 half-open entries (10 s
each) and costs no connection; a connection is made only for the ACK that matches the random initial number; inbound
connections never take the last 2 of the stack's 8. A remote machine can still occupy the few waiting places of a port
(denial of that server, not of the system).

Loopback (127.0.0.0/8 and ::1, `sock/loopback.rs`) never touches the network stack: it is a table of the run, pipes
for connections and queues of at most 16 datagrams of 16 KiB. The TCP ports of a run started with `--listen` are in a
table that the other runs of the same console's session can connect to (a run's own port comes first; no descriptors are
passed over such a connection). A socket bound to it cannot send to or receive from the
network, and frames with a loopback address that arrive on a card are dropped, so no other machine can pass as this one.
Route netlink (`sock/netlink.rs`) only reads: it tells the interfaces, their MAC and IP addresses and the IPv4 routes; every request to
change something is refused, and requests and answers are bounded.

Passed descriptors (`SCM_RIGHTS`, `sock/rights.rs`) cannot form a cycle: Unix sockets that are not connected and `epoll`
descriptors are not passed, and a message that would let a pipe carry itself is refused. Only a number set by the RAM are under way, so a
program cannot pile up kernel memory with them.

## Wayland clients

The compositor (`process/wayland/`) runs on the desktop's thread and reads what programs send, so all of it is hostile:
messages of at most 4096 bytes with checked lengths, 2048 objects and a client count set by the RAM, strings cut, ids checked, 64 KiB of
requests a round and 64 KiB of events waiting, after which a client that does not read is dropped. A protocol error
ends that client only. Descriptors are taken only as what the request needs: a `memfd` for a pool, the writing end of
a pipe for the clipboard (so nothing can come to carry itself). Every other kind is dropped on arrival, and only a few descriptors sent to a client may be under
way untaken. Buffers must lie in their pool, and the server reads
the file with its own bounds instead of mapping it, so a file cut short harms nobody. A commit costs one copy a round,
however many are sent. Only the client with the keyboard gets keys and the clipboard and may set it. The clipboard is one with DerpOS and
Windows programs: its text is at most 1 MiB, a client's is read through a pipe without blocking, and a program that
reads it gets text only. Surface trees are at most 8 deep and 64 large and cannot loop, popups and drags need the
serial of an input event the client got, and all pictures of a program count against one limit. The login screen,
the start menu and notices take the keyboard from all of them. Windows count against the same limits as those of
Windows programs. Any program that runs while the desktop is up may open windows, also one started on a text console.

## Lessons from the CVE records

`derptool cvescan <cvelistV5 cves folder> <report.md>` sorts the published CVE records (the daily "all CVEs" release
of https://github.com/CVEProject/cvelistV5; 443,000 records on 2026-12-09) by the parts DerpOS has: USB, file
systems, network, loaders, firmware, crypto and disks, input. It lists the weakness classes per topic and the newest
records; a reading aid, not a verdict. Run it before and after work on one of these areas and read the newest records
of that topic. First reading (2026-12-09), and what follows for DerpOS:

- **USB**: out-of-bounds reads and writes (CWE-125/122/787) and use after free (CWE-416) lead. The recurring causes:
  a length from the device is trusted (frame, report, packet, descriptor), a report handler runs before its length is
  validated, a request times out while the transfer is still in flight and its buffer is reused or freed, a slot or
  device is not released when setup fails (xhci: "disable the correct slot on alloc_dev failure"). Rules here: reports
  are length checked before use (`usb/hid.rs`, `usb/keyboard.rs`), a failed enumeration gives its slot back
  (`setup_device`), device buffers live as long as the device and are never freed while a transfer may use them.
- **File systems**: CWE-122/125 (a catalog or extent end is not checked against the buffer, e.g. the HFS+ catalog of
  7-Zip), CWE-190 integer overflow in sizes, CWE-362 races, CWE-59/22 links and paths. DerpOS volumes are mounted
  read-only by default and fuzzed; every offset and count of an on-disk structure goes through `get(..)` and
  `checked_*` (see the rules above). HFS+ and XFS need a second fuzz round with structure aware mutations.
- **Network**: CWE-295 (certificate validation) is the largest class, then CWE-918 (requests to internal addresses)
  and CWE-400/770 (unbounded resources). TLS in DerpOS validates the chain against the roots it carries; no
  fallback to "accept" exists and none may be added. Every table fed by packets has a bound.
- **Loaders**: CWE-427/426, an uncontrolled search path for libraries, leads by far. The Windows loader must look
  for system DLLs only in the guest's system folders, not in the current folder or next to the program first. For
  `msvcrt.dll` and `ucrtbase.dll` that is so: the installed Windows' copy wins over one beside the program (which is
  used only when the installation has none). The other runtimes (`vcruntime140`, `msvcp140`) may be shipped with the
  program, as Windows allows.
- **Firmware**: CWE-20/787/121 in parsers and CWE-347 (signature checks that can be bypassed): the kernel reads
  `derpos.res` and the settings file as hostile input (exact forms, bounds) and nothing before `exit_boot_services`
  allocates from a heap.
