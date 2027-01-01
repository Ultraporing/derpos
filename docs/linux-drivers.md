# Linux drivers

DerpOS is to use Linux drivers as they are (#39): compile them, do not port them. This is being built; the normal
kernel does not contain it (feature `linux-drivers`).

## How it fits together

| Part | Where | Built by |
|---|---|---|
| The driver (`*.ko`) | unchanged Linux source | kbuild |
| Emulation layer (`emul.ko`): the functions drivers import, against the real Linux headers | `kernel/lx/emul` | kbuild |
| The few functions the emulation layer asks of DerpOS (`dk_*`) | `kernel/lx/derp.h`, `kernel/src/lx/exports.rs` | cargo |
| Loader | `kernel/src/lx/load.rs` | cargo |

Module code runs on the identity map, which the kernel's page tables and the programs' do not have: every call into it
goes through `lx::code()`, which takes the one turn there is and switches the calling thread to the tables with the
map (`task::IdentityMap`). A new call path into a module has to use it.

DerpOS never mirrors a Linux structure: whatever depends on one is C in the emulation layer. A Linux version change
is a rebuild.

## Building

On Windows `derptool lxbuild` builds the modules in the Linux VM (set `QEMU_ACCEL=whpx` if the Windows hypervisor
platform is available). On Linux: `sh kernel/lx/build.sh <work dir> <output dir>` and `DERP_LX_MODULES=<output dir>`.
Then `cargo build --release --features linux-drivers`. The shell command `lxmod` loads the test driver.

The Linux version and the checksum of its source are in `kernel/lx/build.sh`, the configuration in
`kernel/lx/config`. Options that patch code at run time or need Linux's own entry code are off; the build fails if
Linux drops one of the lines.

## State

These network drivers of Linux are built in, unchanged, and in a kernel with the feature they take the card before
DerpOS's own driver does.

A built-in driver is loaded only if it serves a device in the machine, so code for hardware that is not there does not
run. The kernel reads the `alias=` names in the module's `.modinfo` section and leaves out a module with `pci:` names
of which none fits a PCI function; one line at the start says how many were left out. Device tree (`of:`) names, which
`via-rhine` and `via-velocity` carry too, do not count: there is no device tree on these PCs. A module with any other
name (USB) or with no `pci:` name is loaded as before.

| Driver | Chips | Tested (QEMU only) |
|---|---|---|
| `e1000` | old PCI Intel cards | the whole regression suite |
| `e1000e` | PCI Express and many Intel onboard chips | DHCP, ping, 100 downloads |
| `igb` | Intel gigabit server and desktop cards | DHCP, ping, 100 downloads |
| `igc` | Intel I225/I226 (2.5 Gbit/s) | **not at all**: it loads, no emulated card exists |
| `r8169` | Realtek RTL8111/8125 (the DeskMeet X600 has an RTL8125BG) | **not at all**: it builds and links, QEMU has no such card. The PHY library is a small own replacement (`emul/phy.c`): link polled twice a second, the PHY negotiates by itself. Firmware: optional, `firmware get r8169`. |
| `pcnet32` | AMD PCnet (also QEMU's `pcnet`) | DHCP, ping |
| `e100` | Intel 8255x fast ethernet | DHCP, ping |
| `ne2k-pci` (with the 8390 core of Linux) | NE2000 compatible | DHCP, ping |
| `tulip` | DEC 21x4x and compatibles (I/O ports) | DHCP, ping |
| `vmxnet3` | VMware virtual NIC (page pools) | DHCP, ping |
| `tg3` | Broadcom BCM57xx gigabit | **not at all**: loads and registers, QEMU has no such card. Firmware: `firmware get tg3` (some chips). |
| `alx`, `atl1c`, `atl1e`, `atl1`, `atl2` | Atheros / Qualcomm Atheros, Killer | **not at all** (as above) |
| `atlantic` | Aquantia / Marvell AQtion (2.5 to 10 Gbit/s) | **not at all** (as above) |
| `sky2`, `skge` | Marvell Yukon | **not at all** (as above) |
| `forcedeth` | NVIDIA nForce | **not at all** (as above) |
| `via-rhine`, `via-velocity` | VIA | **not at all** (as above) |
| `jme`, `sis900` | JMicron, SiS | **not at all** (as above) |
| USB adapters: `asix`, `ax88179_178a`, `aqc111`, `smsc75xx`, `smsc95xx`, `lan78xx`, `dm9601`, `sr9700`, `sr9800`, `mcs7830`, `rndis_host` | see "USB network adapters" below | **not at all** (`rndis_host`: once in QEMU) |

Built but not put into the image: `8139cp` (DHCP and ping in a test kernel; it would take the RTL8139 from DerpOS's
own driver, which works). A driver that does not load or start is named on the console and left out; the others are
not affected. A new one goes into `kernel/lx/config`, the list in `kernel/lx/build.sh` and `DRIVERS` in
`kernel/build.rs`; `build.sh` fails if a driver asks for a function the emulation layer does not have.

**The rule: module code never runs twice at once.** Linux is configured for one processor without preemption, so its
atomics have no `lock` prefix and `spin_lock` does nothing. One lock (`lx::threads`, a ticket lock) is that
processor: every call from DerpOS into a module holds it, and its holder gives it up only where Linux would
schedule. An interrupt handler of DerpOS may only count and wake; the Linux handlers run on the layer's own thread
or on whoever looks for packets, never in interrupt context.

### Threads

Drivers sleep for real: a thread that waits (for a device, a mutex, a completion, a time) gives the processor to the
others, so a driver waiting on its hardware does not stop the network. Each thread of the layer is a DerpOS thread
(`dk_thread`), and each caller from DerpOS has a `task_struct` while it is inside, so `current` is right.

| What | How |
|---|---|
| `schedule`, `schedule_timeout`, `msleep`, `usleep_range`, `wake_up_process`, `wake_q` | `emul/sched.c` |
| Wait queues, completions, bit waits, mutexes, `ww_mutex`, rwsems, semaphores, SRCU, rbtree, timerqueue | Linux's own files, compiled into the layer (`emul/lx_*.c`) |
| `kthread_*`, kthread workers | `emul/kthread.c` |
| Work queues | `emul/workqueue.c`: one pool of workers, a new one whenever work waits and none is free, `max_active`, `flush`/`cancel`/`disable` wait |
| Timers and hrtimers (microseconds) | `emul/timer.c` |
| Interrupts (also threaded), tasklets, `irq_work`, bottom halves | `emul/irq.c`: a thread for the bottom halves, one per threaded handler |
| `call_rcu`, `kfree_rcu`, the rtnl lock | `emul/rcu.c`; `synchronize_rcu` has nothing to wait for (readers cannot sleep) |

A thread waiting for a USB control transfer (`usb_control_msg`, control URBs, `usb_set_interface`) gives the processor
away, too. `lxmod` runs a
self test of all of this (`probe/threads_test.h`) and leaves a thread asleep for 8 seconds, so that the network can be
tried meanwhile.

Limits so far:
- Interrupts: a driver that enables MSI (`pci_enable_msi`, e1000e and igb do) gets one message routed by DerpOS
  (`dk_pci_msi`, once per device). Its DerpOS handler only wakes the layer's interrupt thread and the network's
  waiter, so the network sleeps until a frame arrives instead of looking every tick. MSI-X is given only to a driver
  that asks for nothing else (virtio-pci); without MSI (e1000) the handler is asked every 10 ms and whenever the
  network looks for packets.
  The pin interrupt would need ACPI routing.
- XDP, traffic shaping, IPv6 checksum offload and flash access stop with the name of the missing function. ethtool,
  module parameters and power management do nothing.
- `WARN_ON` is reported with its source line and the driver goes on; `BUG_ON` stops the system, as it would in
  Linux's own panic.
- Up to 8 network devices of Linux drivers. All of them are opened, so that the one with a cable is found; frames of
  the cards that wait are kept apart and dropped. The place of a removed device is taken again by the next one.

With several cards in the PC (Linux drivers, DerpOS's own PCI drivers, USB CDC ECM) the first with a link is used, in
this order: the Linux drivers' cards as they registered, DerpOS's PCI drivers, USB; without any link the first. DerpOS's own drivers leave alone what a
Linux driver has enabled. The choice is made again when the network is used (`net`, `ping`, a connection, a request),
never while a connection is open, so a link that comes up late is found; after the cable is plugged in, a Linux
driver may need a second use before it reports the link. A card that had no link when DHCP gave up is asked again.
`derptool drive --nic2 <model> --before "set_link n0 off"` sets up such machines in QEMU.

A driver that imports something missing is refused with the name of the symbol.

A loaded driver runs with all rights of the kernel. Only modules inside the signed kernel image, or in a set the
owner's key signed (next section), are loaded.

## Signed modules from the boot volume (first step, done)

`/drivers/manifest.txt` (serial, then `module <name>.ko <size> <sha256>` per module) and `/drivers/manifest.sig` (RSA
PKCS#1 v1.5 over SHA-256 of the manifest) lie on the boot volume next to the modules. At the start of the network
driver the kernel (`lx/disk.rs`) loads a module only if the signature verifies against the public key built into the
image, the serial is not below the kernel's minimum (raising `DERP_DRIVER_MIN_SERIAL` revokes older sets), the
name is a plain `name.ko`, and size and hash of the file match. The manifest also carries the device names each
module serves (`alias <module> <pattern>`, taken from the module's `MODULE_DEVICE_TABLE` by `derptool drivers
sign`, e.g. `pci:v00008086d0000100Esv*sd*bc*sc*i*` or `usb:v0B95p1790d*...`); a module is loaded only if a pattern
fits a PCI function in the machine or a USB device that no DerpOS driver has, so code for hardware that is not there
does not run. USB devices are known only after the USB controllers are up: their modules are added at the second look
for a network card, which happens if no card has a link by then (and only then).

`drivers update <https://folder>` (Linux-driver build) fetches `manifest.txt`, `manifest.sig` and the modules that fit
this machine from a folder on a web server and writes them to `/drivers/` of the boot volume; they are used at the
next start. Nothing about the server is trusted: only `https://` is used, the manifest must verify against the key
in the kernel with a serial above the installed one (no roll-back), and size and SHA-256 of every module must match.
Modules are written first and the manifest last, so an interrupted update leaves a set that does not verify and
loads nothing. The GPU drivers are fetched as sets, each for a machine with its card (NVIDIA's for a display
function of vendor 10DE). Not yet done: running it by itself at start and on hot plug, and a server that the project
hosts.
Without a key in the image nothing is loaded from disk.

    derptool drivers keygen <dir>                         # once; driver.key stays offline, driver-key.bin is public
    derptool drivers sign <driver.key> <modules> <out> N  # N: the serial, raised with every set
    # kernel/lx/driver-key.bin (or DERP_DRIVER_KEY) is built in; DERP_LX_BUILTIN=e1000 embeds fewer drivers
    derptool bootstick <img> <BOOTX64.EFI> - - drivers=<out>   # a test stick with /DRIVERS

CI builds a kernel with only e1000 inside and a key of that run, boots it with an e1000e card from a stick with the
signed set (five of the modules: the test stick holds 14 files with short names; the network works), and with the serial changed after signing (nothing loaded, DerpOS's own e1000e driver takes the card).

## Device firmware (#323)

Many devices need firmware that is not free. DerpOS ships none of it; the user can download what the machine wants.

    firmware                        # what the present hardware wants, and whether it is installed
    firmware list                   # every group that is known
    firmware get r8169              # shows the licence; after a typed "yes" the files are loaded
    mount d1p2 /linux
    firmware get r8169 /linux/lib/firmware    # from an installed Linux (plain or .zst) where the files match
    firmware licence r8169          # the accepted licence again
    firmware remove r8169

- **Source.** The official linux-firmware repository on git.kernel.org over HTTPS, at the release tag in the manifest
  (now 20261224). The shell variable `FIRMWARE_URL` (`https://[name@]host[:port]/folder`) names a mirror instead.
  Redirects are not followed. The request holds the file name and `User-Agent: DerpOS`, nothing about the machine,
  and nothing is sent unless `firmware get` is typed.
- **Manifest.** `kernel/firmware/<group>.txt`, built into the kernel (so covered by its signature): device patterns,
  licence files, the licence text of `WHENCE`, and size and SHA-256 of every file. A file that differs is not written,
  and one that was changed on the disk is not used. Groups: `r8169`, `tg3`, `amdgpu`, `i915`, `xe`, `nouveau`
  (and `derptest`, two small files the tests serve for QEMU's `edu` device).
- **Licence.** The licence files are fetched and shown before anything else. Only "yes" typed at the text console
  accepts: not in a script, pipe, mux pane or desktop terminal; what was typed before the question is thrown away,
  and keys of `autorun.txt` or ones DerpOS types itself do not count. Ctrl+C stops `firmware get`. The acceptance (release and hashes of the licence files) is kept
  in `/firmware/<group>.accepted`, closed to programs (who also cannot make, move or
  remove `/firmware`); a new release or licence asks again.
- **Storage.** `/firmware/` of the system volume DSystem, else of the boot partition; licence files in
  `/firmware/LICENSES/`. Before anything is asked, the volume has to hold what is missing and 8 MiB besides.
  `firmware` calls files "present, not verified": it looks at names and sizes; the hash is checked when a file is
  loaded or used.
- **Drivers.** `request_firmware` (and `_direct`, `firmware_request_nowarn`) gets an installed file of an accepted
  group, checked again, else `-ENOENT`. So far no driver of the image needs one to work (`r8169` runs without), and
  no driver of real hardware has been tried with downloaded firmware.

A new release: check out the tag of linux-firmware and run
`derptool firmware-manifest <tree> <tag> kernel/firmware`.

## Planned: finding, fetching and updating drivers

The wish: DerpOS recognises a device, and if Linux has a driver for it, fetches that driver and keeps it up to date,
without configuration. A driver is code that runs with all rights of the kernel, so this is built so that nothing
unsigned ever runs, and in stages that each work alone:

1. **Modules from disk** (done, see above): ET_REL modules from `/drivers/` of the boot volume, loaded only if
   their SHA-256 is in a manifest whose signature verifies against the key built into the kernel.
2. **Matching** (PCI and USB at start done; USB on hot plug takes the same path, untested): the manifest is the
   index, device name patterns per module.
3. **Fetching.** Modules are built from Linux 6.18 LTS by the CI (free runners) or by the owner, signed offline with
   the owner's key (the same way the EFI image is signed), and published as release files. The kernel's own HTTPS
   client fetches the signed manifest, compares versions with `drivers/`, downloads what is missing or newer into a
   temporary name, verifies hash and signature, and only then renames. Nothing is fetched without a network and
   nothing is loaded before the check.
4. **Updates.** The manifest carries a version and a minimum version: an older manifest than the one on disk is
   refused (no rollback to a module with a known hole); a module can be revoked by listing its hash.

Open questions that decide the details: where the signing key lives so that a break-in at the CI cannot sign
(offline key, CI only builds), whether the first fetch asks the user once, and isolating the loaded module (IOMMU or an
own address space) so that a hole in a driver is not a hole in the kernel.

## Licence

The modules are built from Linux (GPL-2.0 only). DerpOS is GPL-2.0-or-later, so a kernel with embedded modules is
distributed under GPL-2.0, together with the pinned Linux source. The nightly and release builds embed the network drivers (so there is always a network); a plain `cargo build` embeds none.

## How drivers reach a machine (plan)

- **Offline set, shipped.** The installer image carries a signed set with every driver the layer supports. It is a
  state of the day it was built and may be out of date; it needs no network.
- **Driver for an unknown device (done, development side).** `derptool lxbuild <vendor:device>...` (hex, e.g.
  `10ec:8168`) runs `kernel/lx/buildid.sh` in the Linux VM: it reads the PCI device tables of the Linux source
  (macros resolved, `finddev.awk`), finds the folder that lists the device, switches on the CONFIG symbol of that
  driver and what its Kconfig entry needs (`kconfigdeps.awk`), builds the unchanged source and lists the functions
  the module imports that the emulation layer does not have yet. Result in `.scratch/lxbuild/extra`. Tried with
  `8086:10d3` (e1000e) and `8086:1533` (igb): both found and built, nothing missing; `10ec:8168` (Realtek r8169):
  found and built, and now complete (the PHY library is `emul/phy.c`); it was refused at load time with the first
  missing name before. On the machine itself `drivers wanted` lists the IDs of the network cards.
- **Before the first start.** The installer lists the PCI devices of the machine (`drivers wanted` shows the IDs) and
  prepares the set: modules from the offline set, and for a device without a binary module `derptool lxbuild
  <vendor:device>` finds the driver in the Linux source, builds it on the development side and signs it.
- **Newest version.** With a network connection `drivers update <https-folder>` replaces the set by a newer signed one.

## Coverage of the Linux sources (translation layer, #39)

`derptool lxbuild all` builds every PCI, USB and virtio network driver of Linux 6.18.67 with `allmodconfig` and lists
which functions each module imports that `emul.ko` does not provide (`.scratch/lxbuild/all/report.txt`). The layer
grows in batches (`kernel/lx/emul/batch1.c` to `batch19.c`: register access, PCI helpers, waiting, tasklets, power
management, clocks, PTP, MDIO bus, DMA pools, page pools, XDP/devlink stubs; the MII library and the 8390 core are
compiled in from the Linux source). After batch 19, 122 of 173 modules have nothing missing and 8 more lack one to
three functions (debug helpers that only the `allmodconfig` build asks for are not counted). Nothing missing means the
every import resolves, not that the driver has been loaded or seen to work; the rest mostly wait for libraries of their own (stmmac,
enetc), interrupt domains and server-card extras.
Drivers are tested in QEMU where QEMU has the card (`derptool drive --nic <model>`; `DRIVE_PCAP=<file>` records the
card's packets).

## PHYs and phylink

`emul/phy.c` stands in for the Linux PHY library: it scans the bus a driver registers, lets the PHY negotiate and
polls its link twice a second (a Realtek PHY through its own status register, any other through the standard ones).
`emul/phylink.c` stands in for `phylink` on top of it: it limits the PHY to the MAC's speeds, calls `mac_config`,
`mac_link_up` and `mac_link_down` and switches the carrier. Not there: SFP cages, PCS (SerDes) links, in-band
negotiation, pause frames, `phy_connect` by bus name. No card QEMU emulates uses `phylink`, so `lxmod` runs it
against a simulated PHY.

## USB network adapters (the Linux USB core on DerpOS's xHCI)

`kernel/lx/emul/usb.c` (devices and drivers), `usb_desc.c` (descriptors) and `usb_urb.c` (transfers) are a small USB
core for Linux drivers: DerpOS's devices become `struct usb_device` with interfaces and endpoints parsed from the
descriptors, `usb_register_driver` matches the drivers' ID tables against every interface, and URBs are queued per
endpoint and run one at a time through the xHCI driver (`kernel/src/usb/lx.rs`, `kernel/src/lx/usbdk.rs`);
completions run from `lx_run`. `usbnet.c`, `cdc_ether.c` and `cdc_ncm.c` of Linux are compiled into the layer
(`batch6.c`, `batch7.c`, `batch14.c`), so every driver that sits on `usbnet` can follow.

**Who gets an adapter.** The layer only sees devices that no driver of DerpOS took (never a keyboard, mouse, stick or
hub). Adapters of the CDC ECM class stay with DerpOS's own driver, also those that offer ECM only in a later
configuration (most Realtek RTL815x). Everything else is for the Linux drivers:

| Driver | Adapters | Tested |
|---|---|---|
| `asix` | ASIX AX88172/178/772 (very common 100 Mbit and 1 Gbit adapters) | **not at all** |
| `ax88179_178a` | ASIX AX88179/178A and many USB 3 gigabit adapters built on them | **not at all** |
| `aqc111` | Aquantia AQC111U (2.5 and 5 Gbit/s) | **not at all** |
| `smsc75xx` | SMSC/Microchip LAN75xx gigabit | **not at all** |
| `smsc95xx` | SMSC/Microchip LAN95xx 100 Mbit (older adapters, hubs with a network port, Raspberry Pi) | **not at all** |
| `lan78xx` | Microchip LAN7800/7850/7801 gigabit | **not at all** |
| `dm9601`, `sr9700`, `sr9800` | cheap Davicom and CoreChip 100 Mbit adapters | **not at all** |
| `mcs7830` | MosChip 7830/7832 | **not at all** |
| `rndis_host` | devices that only speak RNDIS (USB tethering of many Android phones) | DHCP and ping in QEMU with a test build, see below |
| `cdc_ncm` (part of the layer) | adapters and phones of the CDC NCM class | **not at all** |

QEMU emulates only `usb-net` (CDC ECM and RNDIS), so the vendor drivers have only been shown to load and register.
`rndis_host` was run once against QEMU's `usb-net` with a build changed by hand to leave the adapter in its RNDIS
configuration; no normal test covers it. Linux's own documentation warns that the RNDIS protocol trusts the device.

**Hot plug.** An adapter may be plugged in or pulled out while the system runs. When it goes, its URBs end with
`-ESHUTDOWN`, every driver's `disconnect` runs (a network device that is up is stopped first) and everything said to
the old device fails from then on; a new one is probed, and signed driver sets are looked at as at boot (untested
on hot plug). Tested in QEMU with `usb-net` and `cdc_ether` only, not with one of the drivers in the table above or on
real hardware. A driver keeps pointers to its removed device, so the few kilobytes of its structures are not given back: each plug cycle
costs that much memory until the restart.

Not there: isochronous transfers, suspend. A build with `DERP_LX_USB=1` hands CDC ECM adapters to Linux's
`cdc_ether` as well (for tests of the layer). The interrupt `smsc95xx` and `lan78xx` set up for their PHY is a number
of the layer's own (`emul/irqdomain.c`): the PHY is polled like every other one. The `AX88172A` variant in `asix`
finds its PHY by name (`emul/mdio.c`). Both are only run against a made-up PHY in the self-test.

Left out: `r8152` and with it `r8153_ecm` (RTL815x adapters have a CDC ECM configuration, which DerpOS's own driver
takes, so Linux's driver would get none of them); the old 10/100 chips `pegasus`, `rtl8150`, `ch9200` and the
host-to-host cables (they build, but every driver in the image is code with all rights of the kernel).

## GPU drivers (DRM, #321): virtio-gpu as display and `/dev/dri`

A kernel with the Linux drivers can hand the virtio-gpu to Linux's driver: the shell command `display linux` (in
`/autorun.txt` for every start). DerpOS's own driver (`virtio/gpu.rs`) is the default; if Linux's does not come up,
it takes the screen back. Once switched there is no way back until the restart; if the device fails, it is
reset, the firmware's framebuffer stays and `display linux` refuses until then. Modes (`display mode`, Settings),
the desktop and text mode work on Linux's driver as before. `display selftest` checks a fence signalled from another
thread, a reservation object, and four page flips of the running screen, each waiting for its fence.

**Modules**, unchanged Linux 6.18.67, in this order: `virtio_ring`, `virtio`, the `virtio_pci` family,
`virtio_dma_buf`, `drm_panel_orientation_quirks`, `i2c-core`, `drm`, `drm_shmem_helper`, `drm_kms_helper`, `virtio-gpu`; before
them `lxgpu.ko` and before `virtio-gpu` also `derpkms.ko` (both `kernel/lx/gpu`). They are built by
`derptool lxbuild`, built into the image like the network drivers, or taken from the signed set of the boot volume
(`lx/gpu.rs`); `lx/build.sh` fails if a module lacks a name that the layer and the modules before it do not have.

| Part | How |
|---|---|
| dma-buf, fences, reservations, sync files | Linux's `drivers/dma-buf/`, scatter lists and HDMI info frames too |
| Driver core: buses with match and probe, devices, classes, devres | own, small (`gpu/core.c`); nothing is unplugged |
| GEM shmem memory | own pages per object (`gpu/gem.c`); `vmap` maps them into a window of the kernel (`paging::VMAP`) |
| Interrupts | MSI-X, one DerpOS vector per entry, for drivers that ask for MSI-X only |
| Files, `fd`s, character devices | `gpu/files.c`; the descriptors are the calling program's |
| Programs | `gpu/chardev.c`, `emul/user.c` (user memory), `process/dri.rs`, `process/dri_calls.rs` |
| Display | `gpu/kms.c` is an in-kernel DRM client in the place of `drm_client_setup`: dumb buffer, atomic commits, damage rectangles as `dirtyfb` |

### amdgpu

`amdgpu` (with DC, TTM, `gpu-sched`, `drm_buddy`, the DRM display helpers, Linux's I2C, backlight and hwmon cores) is
built unchanged and embedded like the other GPU drivers; every name it imports is there. **It has never run on a
card**: QEMU has none. What is tested is that all modules load and start without one (`lxmod gpu`, in CI) and that
what the layer gives them works. `lxmod gpu` keeps every AMD function of the machine from the drivers: it takes no
card, and `display linux` needs a restart after it.

On a machine with an AMD card and no virtio-gpu: `firmware get amdgpu`, then `display linux`. DerpOS has no AMD
driver of its own and nothing resets the card to the firmware's state, so a failed start may leave the screen dark
until the restart; the message that asks for it is on the console and the serial port.

What the layer adds for it:

| Part | How |
|---|---|
| Caching attributes (`set_pages_array_wc/uc`, `ioremap_wc/cache`, `memremap`, `vmap`, mappings of programs) | `paging::set_caching` splits 2 MiB pages and sets PAT bits in the kernel's maps |
| FPU for DC (`kernel_fpu_begin`) | `lx/hw.rs` saves the vector state, interrupts stay off until the end |
| Buffers programs or DerpOS have mapped | pinned with `amdgpu_bo_pin` (`gpu/derpttm.c`): DerpOS cannot take mappings back; in video memory all the CPU reaches but an eighth (kept for the display), in RAM within the program's memory limit (`limits program`) |
| Devres with groups and actions, shrinkers, split pages, processor and memory facts | `emul/devres.c`, `shrink.c`, `cpu.c` |
| PCI Express link, ROM BAR, saved configuration, the firmware's display card | `emul/pci_express.c` |
| GPU buddy allocator, kobjects, CEC notifiers, UUIDs | Linux's own files, compiled into `lxgpu.ko` |

Missing, and said to the driver as such: resizable BARs (the CPU sees only the part of video memory the firmware
mapped), PCIe atomics, performance counters (`perf`), power management and suspend, ACPI, HSA/KFD (compute), user
pointers, swap. A pinned mapped buffer cannot be evicted: beyond those bounds, or with no video memory left to move, a
mapping is `ENOMEM` where Linux would move buffers out. Not done: `/sys` for the card (Mesa's RADV needs it), more than one GPU,
the HDMI audio function, 32-bit programs.

### i915 and xe (Intel)

Linux's `i915` (chips up to Arrow Lake and the Arc A series) and `xe` (Lunar Lake, Battlemage and newer) are built
unchanged with their display code and embedded; every name they import is there. Each takes only its own devices.
**They have never run on a GPU**: QEMU emulates none (its only way to one is passing through a real card, which needs a
Linux host), so what is tested is that all modules load and start without one (`lxmod intel`, in CI; no Intel function
is given to a driver, but the IOSF mailbox driver of Atom chips may take its host bridge) and that what the layer gives
them works.

On a machine with an Intel GPU and no virtio-gpu: `firmware get i915` (display microcontroller and GuC/HuC; for the
newer chips also `firmware get xe`), then `display linux`. With an AMD and an Intel card, the one the firmware draws on
is taken. DerpOS has no Intel driver of its own, so a failed start may leave the screen dark until the restart.

What the layer adds for them:

| Part | How |
|---|---|
| Inline accesses to a program's memory (`__copy_from_user`, `unsafe_put_user`, ...) | `gpu/uaccess_lx.h`, force-included into every GPU driver's build, turns them into checked calls; `lx/build.sh` fails on a module with a `stac` left |
| Mappings of programs (`apply_to_page_range`, `zap_vma_ptes`) | `gpu/chardev.c`; the pages of a mapped object are pinned (`gpu/derpi915.c`, `gpu/derpxe.c`), pins in the card's memory count against the program's memory limit |
| Stolen memory, the processor's clock, PCI resources, the host bridge's configuration, IOSF mailbox | `lxintel.ko` (`gpu/intel_*.c`; Linux's early quirk code and `iosf_mbi.c`) |
| DerpOS's picture | the layer's display client attaches to the first card (`gpu/kms.c`): the drivers start one only through Linux's frame buffer console |
| Platform devices, bus notifiers, interrupt numbers, sheaves, MIPI DSI, zlib, maple and interval trees | `gpu/platform.c`, `emul/irqdomain.c`, `emul/mem.c`, Linux's own files |

Missing, and said to the driver as such: the legacy `GEM_MMAP` ioctl (`ENODEV`) and mappings through the graphics
aperture (`I915_MMAP_OFFSET_GTT`: the aperture is taken back and handed on, which DerpOS cannot follow); user pointers
and shared virtual memory; ACPI, so no OpRegion (the display's table comes from the card's ROM or the driver's
defaults: laptop panels may stay dark); audio over HDMI, the management engine parts (HDCP, PXP); relay and debugfs
logs, sysfs, perf counters, configfs; xe's I2C link to the controller of add-in cards; suspend.

**Hardware test (#329), never tried.** Intel GPU, no virtio-gpu, a kernel with the Linux drivers, serial log or boot log
to the stick on:

1. `firmware get i915` (xe chips: `firmware get xe` too), then `display linux`.
2. Report the whole log with the PCI ID, which driver took the card, every `i915`/`xe`/`drm` line, whether GuC, HuC and
   DMC loaded, and the picture on each connector (laptop panel, HDMI, DP).
3. `display modes` and `display mode`, `display selftest`, the desktop, `run hello-std dri` and `dri card` (some checks
   assume virtio-gpu: report all lines), interrupts in `irq`, and stability after 30 minutes.

### `/dev/dri` for programs

While Linux's driver runs the display, Linux programs have `/dev/dri/card0` and `/dev/dri/renderD128` with Linux's ABI
(native programs too: the same system calls): `open`, `stat` (character device 226:0 and 226:128), `ioctl` with its
nested pointers, `read` of the card's events, `poll`, `mmap` of GEM and dumb buffers (`MAP_SHARED`, writable; shared
with children after `fork`; kept until the last page is unmapped), and the dma-buf and sync file descriptors the
driver hands out (`poll`, `lseek`, `mmap`, `ioctl`). Closing, `execve` and the end of the program clean up.

**Rights.** The render node is for every program (programs only run within a session). The card node, which sets
display modes, is for a program that has the screen: started in the foreground on the text console that is shown,
with no desktop running; else `EACCES`. When it closes the card (or drops the DRM master), DerpOS's picture comes
back. Switching to another console or starting the desktop takes the master away; `SET_MASTER` is refused until the
program's console is shown again.

**Limits.** The GPU buffers a program makes count against its memory limit (`limits`; one account for it and its
forked children), also after it has closed the card file they came from, and so do the pages of all its mappings of them (at most 65530 mappings, as Linux's
`vm.max_map_count`); else `ENOMEM`. A mapping of a dma-buf that was exported without `DRM_RDWR` never becomes
writable (`mmap`, `mprotect`: `EACCES`).

**Programs are hostile.** The drivers never dereference a program's address: module code runs on tables without the
program's pages, so `copy_from_user`, `get_user` and their relatives go through DerpOS, which checks every page
against what the program may read or write. Buffers come out of the kernel's memory and fail with `ENOMEM` before its
reserve is touched. A number a driver call has reserved for a new descriptor is no file yet, and `close` and `dup2`
on it give `EBUSY`. A program waiting in the driver (a fence, an event) is interrupted by signals and by its end. The
DRM core checks which client may map which object.

A test program is `hello-std dri [sysfs|card|show|hostile|security|budget|hold]` (`userland/linux/std/src/dri/`); CI
runs it, and it runs on Linux too.

**Finding the device.** libdrm, and so Mesa, reads `/sys`: while Linux's driver runs, DerpOS answers for the
virtio-gpu what Linux has there (`process/sysfs.rs`): `/sys/dev/char/226:*`, `/sys/class/drm`, and the PCI function
with `vendor`, `device`, `subsystem_*`, `revision`, `class`, `config` (the standard header), `uevent`, its DRM nodes
and its virtio device, with the symbolic links. Nothing else of `/sys` is made up.

Not there yet: 32-bit programs (`ENODEV`: the drivers' compat layer is not built); udev; DRM leases and `eventfd` on
syncobjs; mappings of memory on the device itself (virtio blob "vram").

Tested in QEMU only (`virtio-vga`, `virtio-gpu-pci` and `virtio-vga-gl`). Limits: one display device;
a changed host window size is not followed;
the panic message of a system on Linux's driver is shown on the firmware's framebuffer only, so not at all with
`virtio-gpu-pci`. `derptool lxbuild gpu` lists what `emul.ko` and `lxgpu.ko` lack for the GPU modules.

### Mesa (stage 3, first step)

`derptool mesa` builds Mesa 26.3.3 in the Linux VM (`userland/mesa/build.sh`) and writes `.scratch/mesa/out/mesa.img`,
a disk with one ext4 volume, and `manifest.txt` with the checksum of every file. Set `QEMU_ACCEL=whpx` or `kvm`; the
work disk (16 GiB) keeps the build system and the objects. On the volume: musl and its loader, the Vulkan loader, the
Vulkan drivers lavapipe (CPU) and venus (virtio-gpu), EGL, GLES and GBM with llvmpipe and virgl, LLVM linked into the
drivers, and two test programs. The Mesa source is pinned by SHA-256, venus-protocol by its commit; the compiler and
the libraries are the signed packages of one Alpine release (their versions are in the manifest). Nothing of it is
committed or shipped; besides Mesa (MIT) the image holds LLVM (Apache-2.0 with LLVM exception), libstdc++ and libgcc
(GPL-3.0 with runtime exception), musl, libdrm (MIT), zlib, zstd and the Vulkan loader (Apache-2.0).

    derptool mesa
    derptool drive --work <dir> --disk .scratch/mesa/out/mesa.img --smp 4 --mem 3072 \
        'cmd:mount d0p1' 'type:run /bin/vkcompute' 'wait:40' 'expect:vkcompute: OK'
    # OpenGL ES on the host's GPU: a kernel with the Linux drivers
    derptool drive ... --efi <linux-drivers kernel> --gpu virtio-vga-gl --qemu -display --qemu egl-headless \
        'cmd:display linux' 'cmd:mount d0p1' 'type:run /bin/eglrender' 'wait:30' 'expect:eglrender: OK'

Which 3D paths can be tested (tried with QEMU 11.1 on a Windows host with an NVIDIA card):

| Path | Where it works | Seen |
|---|---|---|
| lavapipe (Vulkan on the CPU) | everywhere, no special device | `vkcompute` passes on DerpOS |
| virgl (OpenGL through virtio-gpu) | Windows host: `virtio-vga-gl` with `egl-headless` | `eglrender` passes on DerpOS and renders on the host's GPU; OpenGL 2.1 / ES 2.0 in a Linux guest (ANGLE) |
| venus (Vulkan through virtio-gpu) | not on this host: with `venus=true` a Linux guest's driver times out reading the capability sets | needs a Linux host whose virglrenderer has venus; not tried |

Not done yet: CI does not build Mesa (nor run the test programs); venus has never run on DerpOS; no window system
(Vulkan and EGL surfaces) and no `libderp` use of it; the shader cache is off where the volume is read-only.

### Scope (owner's decision)

All acceleration drivers come from Linux: AMD, Intel and NVIDIA (its open kernel modules, #328). Device firmware is
not shipped with them; it is downloaded on request, after the user was shown its licence and accepted it (#321, #323).

## NVIDIA's open kernel modules (#328): built, linked and loaded without a card

`derptool lxbuild nvidia` downloads the source of
[open-gpu-kernel-modules](https://github.com/NVIDIA/open-gpu-kernel-modules) 620.85.02 (MIT/GPL, Turing and later; the
newest release on GitHub not marked as a pre-release, pinned by SHA-256) and builds `nvidia`, `nvidia-modeset`,
`nvidia-drm` and `nvidia-uvm` against Linux 6.18.67 into `.scratch/lxbuild/extra`, with the DRM modules above. No
firmware, binaries or user-space libraries are fetched for it. One line is changed in the script's copy of the source:
`nvidia/nv-vm.c` tests `percpu_counter.counters`, which Linux has only with SMP, and DerpOS builds Linux for one
processor (stripped: `nvidia.ko` 19.6 MB, `nvidia-modeset` 2.0 MB, `nvidia-uvm` 1.8 MB, `nvidia-drm` 0.15 MB).

**No symbol is missing** (`nvidia.summary`; 72 were after amdgpu came, 172 at the start). What the four ask beyond the
layer and DRM is in `lxnv.ko` (`kernel/lx/gpu/nv_*.c`, DerpOS's own code, part of the normal driver build, so CI checks
that it links): character devices, a `/proc` tree, files by path and without a name, the calling program's driver
descriptors, pinning its pages (a held frame is not reused until the driver lets go), caching attributes,
`pfn_valid` and `NODE_DATA`, a few PCI functions (function level reset, DVSEC) and library helpers. `seq_file` and
`remap_pfn_range` are real now.

**Nothing of NVIDIA's is in the repository or in an image.** A kernel embeds the four modules only if it is built with
`DERP_LX_NVIDIA=<folder of the .ko files>` (for one's own machine and for tests); else they come from a signed driver
set on the boot volume. The firmware is taken out of NVIDIA's own driver package, on request:

    derptool lxbuild nvidia-firmware --accept-licence   # downloads 550 MB from NVIDIA, result in .scratch/nvfirmware/out
    firmware get nvidia <folder>                        # in DerpOS: shows NVIDIA's licence, checks size and SHA-256

**Test without a card.** `lxmod nvidia` loads the DRM modules, `lxnv` (which checks itself) and NVIDIA's four. No
NVIDIA function of the machine is given to them, so `nvidia` answers "No NVIDIA GPU found" and does not start, and the
other three, which sit on it, are not started either. This proves loading, relocation and the start of the first
module, not that it drives a card.

    DERP_LX_NVIDIA=../.scratch/lxbuild/extra   # for the build of the test kernel
    derptool drive --efi <that kernel> --mem 2048 'cmd:lxmod nvidia' 'expect:nvidia layer:' 'expect:No NVIDIA GPU'

**With a card (hardware test, #329), never tried:** `lxmod nvidia card` lets the modules probe the card and then opens
`nvidiactl` and `nvidia0`, which starts the GPU System Processor with its firmware. It does not set a mode and does not
change what the screen shows on purpose, but the driver takes the card: the picture may stop until a restart. Programs
do not see the devices yet (that is the driver capsule), and `display linux` does not take NVIDIA cards.

Test steps for an RTX 40 card (no release blocker):

1. On the build computer: `derptool lxbuild`, `derptool lxbuild nvidia`, `derptool lxbuild nvidia-firmware
   --accept-licence`; build the kernel with `DERP_LX_NVIDIA` set, serial log or boot log to the stick on.
2. In DerpOS: `firmware get nvidia <folder>`, then `lxmod nvidia card`.
3. Report the whole log (the card's PCI ID, every `NVRM:` line, whether `nvidiactl` and `nvidia0` opened, the line of
   `/proc/driver/nvidia/version`, `irq` afterwards) and whether the screen still showed text.

Not done: programs' `ioctl`/`mmap` on `/dev/nvidia*`, `nvidia-uvm`'s view of a program's memory (there is no
`mm_struct` for the drivers, so what needs one gets errors), a display through `nvidia-drm`, and suspend. The build has
no ACPI, no HMM and no peer-to-peer DMA.
