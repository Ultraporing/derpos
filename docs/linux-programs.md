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
- `/tmp` and `/var/tmp` are held in memory (up to half of the RAM, [limits.md](limits.md)) and are gone when the program ends.
- `/dev` has `null`, `zero`, `full`, `random`, `urandom`, `stdin`, `stdout`, `stderr` and `input`; `/proc` has `cpuinfo`,
  `meminfo`, `mounts`, `uptime`, `version` and the files of the calling process under `self`.

Tried in QEMU with Alpine 3.25 (bash, coreutils, grep, busybox, python3, procps, wget, curl, dig, nslookup, apk
queries) and Debian 13 (bash, coreutils, perl, find, tar, mawk, procps, wget, curl, dig, host, python3, apt and dpkg
queries). The volume is read-only, so package managers only answer questions.

## Network

Programs use the network with the rights of the session that started them, like `http` and `fetch`; `linux` needs a
login, and `logout` ends the programs in the background.

- TCP and UDP over IPv4. Broadcast and multicast addresses are refused; ports of the network below 1024 cannot be
  bound; a datagram of the network is at most 1472 bytes.
- Loopback: `127.0.0.1` and `::1` connect the processes of one run without `--listen`; nothing outside the machine can
  reach it. A datagram there is at most 16 KiB.
- Between runs: a TCP server of a run started with `--listen` is also reached over loopback by the other programs of the
  same console's session, e.g. `linux --listen python3 -m http.server -b 127.0.0.1 &`, then
  `linux curl http://127.0.0.1:8000/`. UDP stays within its run.
- IPv6 sockets work: `::1`, IPv4 as `::ffff:a.b.c.d`, and a server on `::` takes IPv4 (with `IPV6_V6ONLY` it is one of
  loopback only). There is no IPv6 on the network: other addresses say "network unreachable".
- `ping` works (ICMP ping sockets, datagram as iputils uses them and raw as busybox does): echo requests to one
  machine at a time, and `127.0.0.1`, `::1` and the own address answer by themselves. The kernel chooses the
  identifier on the wire, and nothing but echo requests leaves the machine. Errors on the way (unreachable, TTL
  exceeded) are not told to the program, IPv6 beyond `::1` is unreachable, and `-t` (TTL) has no effect.
- `ip addr`, `ip link`, `ip route` and `getifaddrs` (route netlink) show `lo` and the network card with its IPv4
  address, its default route and the route to its network; nothing can be changed.
- A run holds at most 16 internet sockets, 4 of them open TCP connections (the kernel has 8 to 64 in all, by memory).
- Nobody on the network reaches a server of a program unless it was started with `--listen` (`linux --listen`, `run --listen` for a
  Linux program of a volume): without it `listen` and a `bind` of a UDP port fail with EACCES, and that is said once.
  A UDP client socket still has a port, and datagrams from any host that learns it are received, as on other systems.
- With `--listen` a program can listen on a TCP port (`linux --listen python3 -m http.server -b 0.0.0.0`; without `-b`
  it asks for `::`, which takes IPv4 too): **the port is then open to the network**, until the program closes the socket
  or ends. A server meant for 127.0.0.1 or ::1 only needs no `--listen` and stays closed to the network. There are 4 listening ports with 4 waiting connections each,
  8 half-open ones (dropped after 10 s), and inbound connections never take the stack's last 2 places.
- `/etc/resolv.conf` names the name server the kernel uses, whatever the file on the volume says.
- Named Unix stream sockets (paths and abstract names) connect the processes of one run; nothing is written to a volume
  and another run cannot connect.
- Descriptors can be passed over a connected Unix socket (`SCM_RIGHTS`): 253 in a message, as on Linux; how many are under way in all goes by the RAM. Unix
  sockets that are not connected, `epoll` descriptors and whatever would end up carrying itself are refused.

## Processes, volumes, background

- `mmap` follows an address hint if nothing is there and it lies above the first 64 KiB of the program's window, below
  the stack and outside the room of the heap; else the kernel chooses (`MAP_FIXED_NOREPLACE`: it fails instead).
- Everything runs as root: `setuid` and the like accept only that, `capget` reports all capabilities.
- `memfd_create` gives files in memory with shared mappings and seals; their pages count against the program's
  memory. `MAP_SHARED` of a file of a volume stays read-only.
- `alarm` and `setitimer`/`getitimer` with `ITIMER_REAL` send `SIGALRM` (to the accuracy of a timer tick, 10 ms);
  the virtual and profiling timers and `timer_create` are not there.
- `/proc` has a folder per process of the run (`ps`); other programs and the kernel's threads are not listed.
- `statfs` and `/proc/mounts` (`df`) tell the volumes of the system. The free space is known for ext4, FAT32, XFS,
  btrfs and writable exFAT volumes; others show no size.
- `linux <program> &` runs in the background like `run <file> &`; its files are served at the prompt and while another program runs in the foreground there, `ps` and `kill` of
  DerpOS list and end it.

## Windows (Wayland)

While the desktop runs, Linux programs (32 and 64 bit) open windows on it as they do on Linux: the kernel is the
Wayland compositor (`kernel/src/process/wayland/`), at `$XDG_RUNTIME_DIR/wayland-0` (`/run/user/0`, both variables are
set). Nothing of an installed Linux is used; the program brings `libwayland-client` and what else it needs.

![An unmodified LVGL demo in a window of the desktop](screenshots/wayland.png)

![The popup menu of Weston's unmodified stacking test](screenshots/wayland-menu.png)

- Globals: `wl_compositor` 4, `wl_subcompositor` 1, `wl_shm` 1 (ARGB8888, XRGB8888), `wl_seat` 5 (keyboard and
  pointer), `wl_output` 2, `xdg_wm_base` 3, `wl_data_device_manager` 3, `zxdg_decoration_manager_v1`.
- Pictures are shared memory: `memfd_create` or `shm_open` (`/dev/shm`, names of one run).
- Subsurfaces (synchronised and not) are composed into their window with alpha. A window of one opaque surface is
  copied directly.
- Menus and other popups (`xdg_popup`) are placed by the client's positioner, kept on the screen (flipping, sliding,
  resizing), drawn over the window and take the keyboard when they grab; a click elsewhere dismisses them.
- A client's cursor picture replaces the arrow over its windows.
- The desktop draws the frame. Moving, resizing, maximising, minimising and the close button work; the client is told
  the new size and the close as `xdg_toplevel` events.
- The keyboard layout of DerpOS comes as an XKB keymap, so toolkits type what the shell would type. Dead keys are in
  the keymap; composing them needs the locale's Compose file, which is not there.
- One text clipboard (up to 1 MiB) for Wayland programs, DerpOS and Windows programs: it stays when the program that
  set it ends. In the editor `Ctrl+C`, `Ctrl+X` and `Ctrl+V` copy, cut and paste a line; a Windows program's edit
  control copies and pastes its text; `Shift+Insert` or `Ctrl+Shift+V` pastes into the terminal; Windows programs have
  user32's clipboard functions (text formats only). Only the client with the keyboard reads or sets it.
- Drag and drop between and within Wayland programs (`wl_data_device.start_drag`), with its icon and the copy and
  move actions. Nothing is dragged to or from DerpOS and Windows programs.
- 16 to 128 clients, by the RAM; all connections of one program share its limit of windows and of picture memory.

Tried: Weston's `weston-simple-shm`, `weston-stacking` (popup menus), `weston-dnd`, the widgets demo of LVGL 9.3 and `wl-copy`/`wl-paste` 2.2.1, 32 and 64 bit,
static. `derptool wayland` builds them in the Linux VM from pinned sources
([userland/wayland/build.sh](../userland/wayland/build.sh)) into `.scratch/wayland/out/wayland.img`, which the
regression group `gui-wayland` uses when it is there.

OpenGL, OpenGL ES and Vulkan windows work with Mesa's software drivers (llvmpipe, lavapipe): Mesa hands their
pictures over as shared memory. `derptool mesa` builds Mesa with its Wayland platform, SDL 3.4.22 (`testgles2`,
`testvulkan`, `testpopup`, `testcustomcursor`) and Weston's `simple-egl` and `subsurfaces` from pinned sources
([userland/mesa/build.sh](../userland/mesa/build.sh)); the same regression group runs them when the disk is there.

Not there yet (#313): X11 clients (no X server, no Xwayland), GPU-drawn windows (`zwp_linux_dmabuf`, which virgl and
venus need), the primary selection, pictures or files in the clipboard, pointer locking and relative motion, touch,
scaling, and fonts and XKB data of a desktop distribution. Xwayland would have to be built from pinned source with its
X libraries, pixman, libxfont2, libxcvt, xkbcomp and xkeyboard-config, and the compositor would need an X window
manager for its windows (`xwayland_shell_v1`, the selections and the ICCCM/EWMH properties). dmabuf needs the
compositor to import the DRM driver's buffers and read them back from the host.

## /bin/sh

`system()`, `popen()`, `#!/bin/sh` scripts and a debugger that starts programs through `$SHELL` run `/bin/sh`.
`linux <program>` has the one of the installed system. For `run <file>` the kernel itself holds one: **dash**
(BSD licence, static), there as `/bin/sh` on every volume without one of its own; a `/bin/sh` on the volume goes first. It is only there to be read and run: an open for writing or an
exclusive creation meets the volume, so a program can make its own.
Programs can run, read and `stat` it, and `run /bin/sh -c <command>` works too. Nothing else comes with it: the shell's
own commands work, programs such as `ls` or `chmod` have to be on the volume.

The kernel build takes the shell from `.scratch/dash/out/sh`, or from the file `DERP_SH` names; without one it warns
and the kernel has no `/bin/sh`. `derptool dash` builds it in the Linux VM from the source that
[userland/dash/build.sh](../userland/dash/build.sh) pins by its SHA-256 (on Linux:
`sh userland/dash/build.sh <work dir> .scratch/dash/out`, with `musl-gcc` from `musl-tools`).

## Not yet

- IPv6 on the network, raw sockets other than ping's (`traceroute`), `ip route get`, changing interfaces and routes.
- `statfs` for 32-bit programs. Their sockets work, passing descriptors included
  (`socketcall` and the direct i386 numbers).
