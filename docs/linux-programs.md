# Programs of an installed Linux

`linux <program> [arguments]` runs a program of a Linux that is installed on a disk, without any setup.

    linux ls /etc
    linux bash
    linux python3 -c 'print(1)'
    linux -l py            the programs whose names contain "py"
    linux -s d1p2 grep ... the Linux on that volume (with several)

- The system is found on the volumes (`lsos`); the one on the current volume comes first.
- A name without `/` is looked up in `/usr/local/sbin`, `/usr/local/bin`, `/usr/sbin`, `/usr/bin`, `/sbin`, `/bin`.
- The program sees that system as its root: its libraries and configuration are the distribution's. The volumes its
  `/etc/fstab` mounts appear at their places.
- Volumes are mounted read-only; one that is already mounted `-w` stays writable.
- Windows and DOS programs (MZ, PE, NE) are not started from here, also not by `execve`: use `run`.
- `/tmp` and `/var/tmp` are held in memory (32 MiB at most) and are gone when the program ends.
- `/dev` has `null`, `zero`, `full`, `random`, `urandom`, `stdin`, `stdout`, `stderr` and `input`; `/proc` has `cpuinfo`,
  `meminfo`, `mounts`, `uptime`, `version` and the files of the calling process under `self`.

Tried in QEMU with Alpine 3.25 (bash, coreutils, grep, busybox, python3) and Debian 13 (bash, coreutils, perl, find,
tar, mawk).

## Not yet

- Network and named Unix sockets, so no network programs.
- A list of other processes (`ps` shows none), `statfs` (`df`).
- Background runs (`&`): the program runs in the foreground.
- A 32-bit program gets no environment.
