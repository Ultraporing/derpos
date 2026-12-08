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

Works: loading, PCI device matching, base address registers, `ioremap`, `printk`.

Missing, in this order: interrupts; DMA, timers, work queues and sleeping; per CPU data behind GS (`e1000.ko` uses
it) and traps for `WARN` and `BUG`; the network interfaces. The first full driver is `e1000`, which `build.sh`
already builds. A driver that imports something missing is refused with the name of the symbol.

A loaded driver runs with all rights of the kernel. Only the modules inside the signed kernel image are loaded.

## Licence

The modules are built from Linux (GPL-2.0 only). DerpOS is GPL-2.0-or-later, so a kernel with embedded modules is
distributed under GPL-2.0, together with the pinned Linux source; the normal build embeds none.
