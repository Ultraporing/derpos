# Linux in a virtual machine (`guest`)

`guest [-m MiB] [-t seconds] [-c "kernel arguments"] <bzImage> [initrd]` boots a 64-bit Linux kernel under AMD-V
(SVM) with nested paging. This is the first slice of the hypervisor route (#26, design in #41): a serial console in
RAM. There is no disk, no network and no device of the host in the guest.

    mount d1p1
    guest -c "rdinit=/bin/sh" vmlinuz-virt initramfs-virt

- Keys go to the guest (also Ctrl+C); **Ctrl+]** stops it, as does `-t` after that many seconds.
- Without `-m` the guest gets half of the free memory, 128 MiB to 2 GiB.
- The files are only read, from any mounted volume. Command line: `console=ttyS0 reboot=k panic=-1 nolapic noapic
  pci=off tsc=reliable tsc_early_khz=<host rate>`, then the `-c` text.
- `reboot -f` in the guest ends it (keyboard controller reset); so does a triple fault.
- Control sequences of the guest are removed from its output; a backspace erases only what the guest printed on the
  current line.

## What the guest sees

| Part | How |
| --- | --- |
| Memory | one zeroed block, mapped with 2 MiB nested pages at guest address 0; at most 3 GiB |
| Processor | one, 64-bit, started by the 64-bit Linux boot protocol (`vm/guest/boot.rs`) |
| CPUID | an allow list: no AMD-V, APIC, MTRR, XSAVE/AVX, MONITOR, RDTSCP, performance counters, speculation controls |
| MSRs | those swapped by VMLOAD/VMSAVE pass; EFER and PAT are checked; the rest reads 0 and ignores writes |
| Interrupts | two 8259A (`vm/guest/pic.rs`) |
| Timer | 8254 (`vm/guest/pit.rs`), and the time stamp counter |
| Console | 16550A at 0x3F8, interrupt 4 (`vm/guest/uart.rs`) |
| Clock | CMOS time of the host, UTC |

The source is in `kernel/src/vm/guest/` and `kernel/src/vm/svm/long.rs`; the command in `kernel/src/shellcmd/guest.rs`.

## Not yet

Disks (the installed system from its partition), a local APIC and more processors, ACPI and UEFI firmware (needed for
Windows), network, graphics, AMD-Vi with device passthrough, XSAVE/AVX for the guest, VT-x.

## Tests

`derptool regress --only guest` boots made-up kernel images that misbehave and, if `derptool linuxvm`'s Alpine files
(`.scratch/linux`, or `LINUXVM_CACHE`) are there, Alpine Linux. The loader and the device models also have host tests
(`cargo test --manifest-path tools/derptool/Cargo.toml kerneltests`).
