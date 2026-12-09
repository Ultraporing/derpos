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
DerpOS's own driver does:

| Driver | Chips | Tested (QEMU only) |
|---|---|---|
| `e1000` | old PCI Intel cards | the whole regression suite |
| `e1000e` | PCI Express and many Intel onboard chips | DHCP, ping, 100 downloads |
| `igb` | Intel gigabit server and desktop cards | DHCP, ping, 100 downloads |
| `igc` | Intel I225/I226 (2.5 Gbit/s) | **not at all**: it loads, no emulated card exists |

**The rule: module code never runs twice at once.** Linux is configured for one processor, so its atomics have no
`lock` prefix and `spin_lock` does nothing. Every call from DerpOS into a module holds one lock (`lx::CODE`). An
interrupt handler of DerpOS may only set a flag or wake; the Linux interrupt handler runs from `lx_run` under that
lock, never in interrupt context.

Limits so far:
- Interrupts are not delivered. The handler is asked whenever the network stack looks for packets, as DerpOS's own
  drivers are polled. MSI is next; the pin interrupt would need ACPI routing.
- XDP, traffic shaping, IPv6 checksum offload and flash access stop with the name of the missing function. ethtool,
  module parameters and power management do nothing.
- `WARN_ON` is reported with its source line and the driver goes on; `BUG_ON` stops the system, as it would in
  Linux's own panic.
- One network device.

A driver that imports something missing is refused with the name of the symbol. To add a driver, build it in
`kernel/lx/build.sh` and add what `llvm-nm -u` lists to the emulation layer.

A loaded driver runs with all rights of the kernel. Only the modules inside the signed kernel image are loaded.

## Planned: finding, fetching and updating drivers

The wish: DerpOS recognises a device, and if Linux has a driver for it, fetches that driver and keeps it up to date,
without configuration. A driver is code that runs with all rights of the kernel, so this is built so that nothing
unsigned ever runs, and in stages that each work alone:

1. **Modules from disk.** The loader (`lx/load.rs`) already takes ET_REL files; it reads them from a `drivers/`
   folder of the boot volume instead of only from the kernel image. A module is loaded only if its SHA-256 is in a
   manifest and the manifest's signature verifies against the public key built into the kernel. No signature, no
   load.
2. **Matching.** `derptool lxbuild` writes an index from each module's `MODULE_DEVICE_TABLE` (PCI vendor/device,
   USB class/ID): device ID to module. At start, and on hot plug, every PCI function and USB device without a
   driver is looked up in the index.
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
distributed under GPL-2.0, together with the pinned Linux source; the normal build embeds none.
