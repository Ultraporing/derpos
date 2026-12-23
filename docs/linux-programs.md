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

Tried in QEMU with Alpine 3.25 (bash, coreutils, grep, busybox, python3, procps, wget, curl, dig, nslookup, apk
queries) and Debian 13 (bash, coreutils, perl, find, tar, mawk, procps, wget, curl, dig, host, python3, apt and dpkg
queries). The volume is read-only, so package managers only answer questions.

## Network

Programs use the network with the rights of the session that started them, like `http` and `fetch`; `linux` needs a
login, and `logout` ends the programs in the background.

- TCP and UDP. Loopback (127.0.0.0/8), broadcast and multicast addresses are refused; ports below 1024 cannot be
  bound; a datagram is at most 1472 bytes.
- A run holds at most 16 internet sockets, 4 of them open TCP connections (the kernel has 8 in all).
- Nobody on the network reaches a server of a program unless it was started with `--listen` (`linux --listen`, `run --listen` for a
  Linux program of a volume): without it `listen` and a `bind` of a UDP port fail with EACCES, and that is said once.
  A UDP client socket still has a port, and datagrams from any host that learns it are received, as on other systems.
- With `--listen` a program can listen on a TCP port (`linux --listen python3 -m http.server -b 0.0.0.0`; without `-b`
  it asks for IPv6, which is not there): **the port is then open to the network**, until the program closes the socket
  or ends. A socket is bound to all addresses or this machine's own one; a server meant for
  127.0.0.1 only is refused, not opened to the network. There are 4 listening ports with 4 waiting connections each,
  8 half-open ones (dropped after 10 s), and inbound connections never take the stack's last 2 places.
- `/etc/resolv.conf` names the name server the kernel uses, whatever the file on the volume says.
- Named Unix stream sockets (paths and abstract names) connect the processes of one run; nothing is written to a volume
  and another run cannot connect.
- Descriptors can be passed over a connected Unix socket (`SCM_RIGHTS`): 16 in a message, 64 under way in all. Unix
  sockets that are not connected, `epoll` descriptors and whatever would end up carrying itself are refused.

## Processes, volumes, background

- `/proc` has a folder per process of the run (`ps`); other programs and the kernel's threads are not listed.
- `statfs` and `/proc/mounts` (`df`) tell the volumes of the system. The free space is known for ext4, FAT32, XFS,
  btrfs and writable exFAT volumes; others show no size.
- `linux <program> &` runs in the background like `run <file> &`; its files are served at the prompt, `ps` and `kill` of
  DerpOS list and end it.

## Not yet

- IPv6, raw sockets (`ping`), netlink (`ip addr`), loopback.
- Sockets, `statfs` for 32-bit programs, and an environment for them.
