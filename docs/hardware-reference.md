# DerpOS hardware and interrupt reference

> **Status of this file:** written from memory by a research agent, not checked against the sources, except for the
> points listed here, which were read in the QEMU source (master): ICH9 AHCI supports MSI with one vector (`hw/ide/ich.c`,
> `msi_init` at config offset 0x80, INTx fallback); xHCI (`qemu-xhci`) supports MSI (default off) and MSI-X (default auto)
> (`hw/usb/hcd-xhci-pci.c`); Intel HDA supports MSI (`msi=auto`, one vector, config offset 0x60); NVMe `msix_qsize`
> defaults to 65 (QEMU docs); on i440fx the SCI is attached to GSI 9, level, active high, and on q35 the PCI interrupt
> links use GSI 0x10 to 0x17 (`hw/i386/acpi-build.c`). Everything marked "(verify)" below is still unchecked.


Compiled from knowledge of QEMU, Linux and the OSDev wiki. Not every claim was re-verified against current
sources; items marked (verify) deserve a check before relying on them.

## 1. QEMU x86 machine types

Sources: https://www.qemu.org/docs/master/system/i386/pc.html , https://www.qemu.org/docs/master/system/i386/microvm.html ,
https://www.qemu.org/docs/master/specs/ (pci-ids, pvpanic, vmgenid), https://gitlab.com/qemu-project/qemu (hw/i386/pc_q35.c, pc_piix.c, hw/ide/ich.c).

### 1.1 Chipset and always-present devices

| Item | q35 (`-M q35`) | i440fx (`-M pc`) |
|---|---|---|
| Chipset | Q35 host bridge (8086:29c0) + ICH9 LPC (8086:2918) | 440FX (8086:1237) + PIIX3 (8086:7000) |
| PCIe | Yes, root ports / pcie-pci-bridge, ECAM MMIO config | No, PCI only, CF8/CFC |
| IDE/SATA | ICH9 AHCI 00:1f.2 (8086:2922), 6 ports, built in | PIIX3 IDE (legacy, no AHCI by default) |
| SMBus/PM | ICH9 SMBus 1f.3, ACPI PM in LPC | PIIX4 PM (8086:7113) at 01.3 |
| IOAPIC | 24 pins, MMIO 0xFEC00000 | same |
| PIC/PIT | 8259 pair, 8254 (IRQ0 -> GSI2 via ISO) | same |
| RTC | MC146818 CMOS, IRQ8 | same |
| HPET | present (-no-hpet to disable), 3 timers, IRQ via IOAPIC | same |
| i8042 | PS/2 kbd IRQ1, mouse IRQ12, edge | same |
| Serial | 16550A COM1 0x3F8 IRQ4 via `-serial`; `isa-serial` extra ports | same |
| fw_cfg | I/O 0x510/0x511 + DMA, optionally MMIO | same |
| VGA | std VGA 1234:1111 (default `-vga std`) | same |
| ACPI | FADT, MADT, MCFG(q35), DSDT with _PRT, HPET, SRAT; PM1a_CNT at 0x604 (q35 and pc since 2.x; verify per FADT) | PM base 0x600 (verify per FADT) |
| Reset | port 0xCF9 (q35 ICH9 RCR), 0x64 pulse also works | same |

Always read the PM1a_CNT_BLK, SLP_TYP and reset register from FADT; do not hardcode the above.
ACPI shutdown: `-device isa-debug-exit` is a separate test device. Standard poweroff = write
`SLP_TYPa<<10 | SLP_EN(1<<13)` to PM1a_CNT; QEMU's \_S5 SLP_TYP is 5 (so value 0x3400). Without an AML
interpreter, hardcoding 5 works on QEMU. Old fallback ports 0x604 (value 0x2000) / 0xB004 / 0x4004 are QEMU/Bochs/VBox specific.

### 1.2 Optional devices, command line and interrupt behaviour

| Device | Flags | Interrupt support |
|---|---|---|
| ICH9 AHCI (q35 default, any machine: `-device ich9-ahci,id=ahci`) | `-drive if=none,id=d0,file=..` `-device ide-hd,drive=d0,bus=ahci.0` | MSI (1 vector, since QEMU 2.x, cap present on q35 AHCI) + INTx. Legacy INTx is level, routed via ICH9 PIRQ (A-H) to IOAPIC. |
| NVMe | `-device nvme,serial=X,drive=d0,max_ioqpairs=N,msix_qsize=N` (default 65 MSI-X vectors per `msix_qsize`, default 65) | MSI-X (preferred) and INTx pin-based (QEMU supports pin-based via INTMS/INTMC). Default has MSI-X table in BAR0 region. Admin CQ vector 0. `-device nvme-subsys` for multipath. |
| virtio-blk-pci / virtio-net-pci / virtio-gpu-pci / virtio-keyboard-pci / virtio-tablet-pci / virtio-rng-pci / virtio-balloon-pci | `-device virtio-blk-pci,drive=d0,num-queues=N,vectors=N` ; `-device virtio-net-pci,netdev=n0,mq=on,vectors=N` ; `disable-legacy=on` forces modern only (1af4:1041+type) | MSI-X default (`vectors` default = queues+1 for blk; 3 for net single-queue; set `vectors=0` to disable MSI-X, then INTx level). `ioeventfd=on` default under KVM; has no guest-visible effect for TCG besides notify path. |
| xHCI | `-device qemu-xhci,id=xhci,p2=N,p3=N` (1b36:000d) then `-device usb-kbd,bus=xhci.0`, `usb-tablet`, `usb-storage` | MSI-X (default `msix=on`, 16 vectors) and MSI and INTx; `intrs=N` interrupters (default 16), `msi=off/msix=off` to test fallbacks. |
| EHCI | `-device usb-ehci,id=ehci` (8086:24cd or ich9-usb-ehci1 on q35) | INTx level only (MSI not implemented) |
| UHCI | `-device piix3-usb-uhci` / ich9-usb-uhci1..6 (q35 companions) | INTx level only; port I/O BAR4 |
| e1000 (82540EM) | `-nic model=e1000` / `-device e1000,netdev=n0` | INTx level only (no MSI) |
| e1000e (82574L) | `-device e1000e,netdev=n0` | MSI-X (5 vectors) and MSI and INTx. DerpOS drives it with legacy descriptors and plain MSI (`pci::msi_interrupt`, no IVAR setup); regress group `net-cards`. |
| usb-net (CDC ECM) | `-device qemu-xhci,id=usbnet -netdev user,id=n0 -device usb-net,netdev=n0,bus=usbnet.0` (`derptool drive --net --nic usb-net`) | QEMU's adapter lists RNDIS first and CDC ECM in the second configuration: DerpOS switches to it. Data interface alternate setting 1, one bulk transfer per frame, a frame that is a multiple of the packet size gets one more byte, MAC address from the string descriptor, polled. The link counts as up while the device is there, so an adapter without a cable looks linked. Regress group `net-cards`. |
| igc (I225-V/LM/IT, I226) | none (QEMU has no model) | DerpOS: same queue registers as igb, advanced receive and transmit descriptors, no forced speed, the internal PHY negotiates by itself after the NVM was loaded. Untested on real hardware (#78). |
| igb (82576) | `-device igb,netdev=n0` | MSI-X and MSI. DerpOS: queue 0 at 0xC000/0xE000, RXDCTL/TXDCTL enable, advanced receive descriptors (QEMU writes them even with SRRCTL type 0), PHY autoneg restart via MDIC for link up, plain MSI; regress group `net-cards`. |
| rtl8139 | `-device rtl8139` | INTx level only. DerpOS: memory BAR, 8 KiB WRAP receive ring, polled; regress group `net-cards`. |
| virtio-vga / virtio-gpu | `-device virtio-gpu-pci` | MSI-X |
| Intel HDA | `-device intel-hda,id=hda -device hda-duplex` (ich6) or `ich9-intel-hda` on q35 | MSI (1 vector, `msi=auto`), INTx fallback. |
| AC97 | `-device AC97` | INTx level |
| SB16 | `-device sb16` | ISA IRQ5 (DMA1), edge |
| TPM | `-tpmdev emulator,id=tpm0,chardev=c -device tpm-tis` (MMIO 0xFED40000) or `tpm-crb` | TIS: IRQ via IOAPIC (GSI 5-ish, optional); CRB: no IRQ |
| pvpanic | `-device pvpanic` (ISA, 0x505) or `pvpanic-pci` | none (guest writes event bits) |
| vmgenid | `-device vmgenid,guid=auto` | ACPI notify only (GED / _GPE), needs AML |
| ACPI GED / PM | built in | SCI on GSI 9, level, active-high via FADT SCI_INT (ISO for IRQ9 often has level+high) |
| intel-iommu | `-device intel-iommu,intremap=on,caching-mode=on` (q35, `-M q35,kernel-irqchip=split` for intremap) | DMAR/IVRS tables; x2APIC with >255 CPUs needs intremap |
| ivshmem, edu | `-device edu` MSI | demo only |
| IOAPIC GSI | `-M q35,accel=kvm,kernel-irqchip=on/split` | |

Interrupt mechanics on QEMU:
- ISA IRQs 0-15 are wired to IOAPIC pins 0-15 except PIT: IRQ0 -> pin 2 (MADT ISO bus 0 src 0 -> GSI 2). IRQ9 (SCI) is level/active-high per the ISO (QEMU sets ISO for 9 as level, high; verify in MADT).
- PCI INTx: devices on bus 0 use PIRQ swizzle: pin = (slot + intx) % 4 -> PIRQ A..D. i440fx PIIX3 routes PIRQA-D via config 0x60-0x63 to GSI 10/10/11/11 (SeaBIOS/OVMF program them). q35 uses PIRQA-H (config 0x60-0x63 & 0x68-0x6B) to GSI 16-23. All PCI INTx are level, active-low at the IOAPIC.
- The "Interrupt Line" register (0x3C) is written by firmware (OVMF/SeaBIOS) with the PIC IRQ number (i440fx), or 0xFF/unrouted on q35 with APIC mode; do not trust it for q35. See _PRT.
- `-M q35,kernel-irqchip=on` (KVM) uses in-kernel IOAPIC. TCG always emulates it.
- `-smp` APIC IDs: x2APIC mode visible via `-cpu max` (CPUID 1.ECX[21]); topology IDs from CPUID 0xB.
- Debugging: `-d int,cpu_reset -D log.txt`, `info pic`, `info irq`, `info lapic`, `info pci`, `info qtree` in monitor; `-trace 'pci_nvme_*'` for NVMe.

## 2. What Linux does

### 2.1 IOAPIC, MADT, ISO, trigger, polarity
Sources: https://wiki.osdev.org/IOAPIC , https://wiki.osdev.org/MADT , https://github.com/torvalds/linux/blob/master/arch/x86/kernel/apic/io_apic.c , https://github.com/torvalds/linux/blob/master/arch/x86/kernel/acpi/boot.c , ACPI spec 6.x section 5.2.12.
- Parse MADT: type 1 (IOAPIC id, address, GSI base), type 2 (Interrupt Source Override: bus 0, source IRQ, GSI, flags), type 4/0x0A (NMI/LAPIC NMI), type 5 (LAPIC address override), type 9 (x2APIC).
- ISO flags: bits 0-1 polarity (00 bus default, 01 high, 11 low), bits 2-3 trigger (00 default, 01 edge, 11 level). For ISA bus default = edge, active high. For PCI default = level, active low.
- Redirection entry (64-bit, regs 0x10 + 2*pin): vector[7:0], delivery mode[10:8], dest mode[11], polarity[13] (1 = low), trigger[15] (1 = level), mask[16], dest[63:56] (physical APIC ID, or x2APIC-compatible in remap mode).
- Linux masks all entries at boot, then programs on request_irq. Level interrupts: EOI at LAPIC (EOI register 0xB0) is enough on modern IOAPICs with IOAPIC version >= 0x20 (EOI register at IOAPIC+0x40, used when LAPIC suppress-EOI-broadcast is enabled; Linux does not enable broadcast suppression without remapping). Edge: LAPIC EOI only.
- Identity: GSI = ISA IRQ unless ISO says otherwise (IRQ0 -> GSI2 on QEMU; IRQ9 -> level/high is often listed). Always mask 8259 (write 0xFF to 0x21 and 0xA1; possibly reprogram base to 0x20-0x2F if using Virtual Wire first) and set IMCR (0x22/0x23) when firmware says PIC mode (APIC mode is entered by the IOAPIC route; IMCR exists only on real MP hardware, not on QEMU).
- Spurious vector: SVR bit 8 enable + spurious vector 0xFF; do not EOI on spurious.

### 2.2 PCI INTx routing, _PRT
Sources: https://wiki.osdev.org/PCI#Interrupt_Handling , https://wiki.osdev.org/ACPI , https://docs.kernel.org/PCI/pci.html , drivers/acpi/pci_irq.c.
- Linux evaluates \_SB.PCI0._PRT (package of [address 0xSSSSFFFF, pin 0-3, source, source index/GSI]) per root bridge. Entries with source = 0 give a fixed GSI; otherwise a link device (LNKA..) with _CRS/_PRS/_SRS to set the PIRQ line. Swizzle across PCI-PCI bridges: pin' = (pin + slot) % 4 up to the root.
- Without an AML interpreter (DerpOS): on QEMU use heuristics. q35 default static _PRT (verify in hw/i386/acpi-build.c): slot s, pin p (0=INTA) -> GSI 16 + ((s + p) % 4) for slots 0..31 in a pattern where `gsi = 16 + (slot*? ...)`. The reliable alternative: prefer MSI/MSI-X on every device (QEMU supports on NVMe, virtio, xHCI, HDA, AHCI, e1000e). MSI avoids _PRT entirely. For INTx-only devices (e1000, rtl8139, EHCI, UHCI) on i440fx, read the PIIX3 PIRQ routing regs (0x60..0x63 at 00:01.0) and swizzle: PIRQ = (slot + pin) & 3, GSI = routed value (IRQ number, which = IOAPIC pin). On q35 ICH9 LPC (00:1f.0) PIRQA-D at 0x60..0x63, E-H at 0x68..0x6B; slot->PIRQ mapping in QEMU's q35 is `((slot + pin) % 4)` for slots 0..24ish and ICH9 internal devices use fixed PIRQ per device (e.g. AHCI uses PIRQ? and the "Interrupt Pin" register). Cheapest robust approach: use the Interrupt Line the firmware wrote (OVMF writes the GSI of the _PRT-resolved link on UEFI; verify empirically in QEMU with `info pci`, which prints "IRQ n, pin A").
- Always dumping `info pci` in the QEMU monitor shows the routed IRQ, use to validate heuristic.
- Fallback to polling in the timer tick (current DerpOS) is acceptable for IRQ-less devices.

### 2.3 MSI and MSI-X
Sources: https://wiki.osdev.org/PCI#Message_Signaled_Interrupts , https://docs.kernel.org/PCI/msi-howto.html , https://github.com/torvalds/linux/blob/master/drivers/pci/msi/msi.c , PCI Local Bus Spec 3.0 section 6.8; Intel SDM vol 3 section 10.11.
- Find capabilities: status register bit 4 -> cap pointer at 0x34; chain of (id, next). MSI = 0x05, MSI-X = 0x11, PCIe = 0x10.
- Message address: 0xFEE00000 | (dest APIC ID << 12) | RH/DM bits (0 for physical, fixed). Data: vector | (delivery mode fixed 0 << 8) | (trigger edge 0). MSI is always edge, no EOI to IOAPIC, only LAPIC EOI.
- MSI order (Linux): disable INTx via Command bit 10 (Interrupt Disable) -> program address(low/high) and data -> set multiple-message-enable (0 = 1 vector; QEMU devices mostly 1) -> set MSI Enable. 64-bit capable if control bit 7; data register at +0x0C (64-bit) or +0x08 (32-bit). Per-vector masking only if control bit 8.
- MSI-X: control word at cap+2: bit 15 enable, bit 14 function mask, table size = bits[10:0] + 1. Table BIR/offset at cap+4, PBA at cap+8 (low 3 bits BIR). Each table entry 16 bytes: addr lo, addr hi, data, vector control (bit0 mask). Order (Linux): set Function Mask (bit 14) + Enable (bit 15) -> write all entries with masked vectors -> unmask individual entries -> clear Function Mask. Map BAR region uncached (UC, via PAT/PCD+PWT) as an MMIO mapping. Entries must be written with 32-bit accesses. Never write entry address/data while the vector is unmasked.
- Also set Command bit 10 (INTx disable) when MSI-X on. Bus master (bit 2) must be set for the device to send MSIs (MSIs are DMA writes). Forgetting bus-master is a classic cause for no interrupts.
- Allocate unique vectors per core (0x20..0xEF), avoid 0x80 if using it for int 0x80 syscall; vectors 0xF0-0xFF for IPIs/spurious.
- Affinity: dest APIC ID written into message address, rewrite while masked.

### 2.4 Per-device programming

xHCI (https://www.intel.com/content/dam/www/public/us/en/documents/technical-specifications/extensible-host-controler-interface-usb-xhci.pdf; drivers/usb/host/xhci.c, xhci-ring.c, xhci-pci.c; https://wiki.osdev.org/XHCI)
- After reset (USBCMD.HCRST, wait USBSTS.CNR=0), program DCBAAP, CRCR, Config (MaxSlotsEn), ERST for interrupter 0: ERSTSZ, ERDP, ERSTBA (in this order, ERSTBA last).
- Interrupter 0 runtime regs at RTSoff + 0x20: IMAN (bit 0 IP, write 1 to clear; bit 1 IE), IMOD (interval in 250 ns units, default 4000 = 1 ms; Linux uses 40 -> 160 µs), ERSTSZ, ERSTBA, ERDP (bit 3 EHB, write 1 to clear Event Handler Busy; always write ERDP with the new dequeue ptr after processing events).
- Enable: USBCMD.INTE (bit 2), IMAN.IE. ISR: read USBSTS, write 1 to clear EINT (bit 3); clear IMAN.IP (write 1); process event ring; write ERDP | EHB.
- With MSI-X on QEMU, device may report multiple interrupters; use 1 (interrupter 0) with vector 0 initially. QEMU `msix=on` default; `qemu-xhci,intrs=N`.
- Handle Port Status Change Events (type 34) for hotplug, enable slot / address device commands via command ring with doorbell 0.

AHCI (https://www.intel.com/content/www/us/en/io/serial-ata/serial-ata-ahci-spec-rev1-3-1.html; drivers/ata/ahci.c, libahci.c; https://wiki.osdev.org/AHCI)
- GHC.AE (bit 31) must be set first. GHC.IE (bit 1) = global interrupt enable. Per-port PxIE enables (typical Linux mask: DHRS, PSS, DSS, SDBS, UFS, TFES, HBFS, HBDS, IFS, OFS, PRCS, PCS, CPDS, DPS). PxIS: write 1 to clear; IS (HBA-level, 0x08) bit n: write 1 to clear after clearing PxIS.
- ISR order: read HBA IS, for each set bit read PxIS, write PxIS (ack), then write HBA IS, handle completions via PxCI/PxSACT diffs (compare slot bitmap).
- If MSI on: single vector (QEMU AHCI only supports 1); use `pci_enable_msi`. Spec says MSI is "single message" mode with multiple-message-capable up to 16.
- Level INTx: clear the status in the device before EOI or the line stays asserted (storm).

NVMe (https://nvmexpress.org/specifications/ NVMe base spec 2.0; drivers/nvme/host/pci.c; https://wiki.osdev.org/NVMe)
- Controller: set CC.EN=0, wait CSTS.RDY=0; program AQA, ASQ, ACQ; CC (IOSQES=6, IOCQES=4, MPS, CSS, EN=1); wait RDY.
- Create IO CQ via admin opcode 0x05 with CDW11: PC (bit0 physically contiguous), IEN (bit 1 interrupts enabled), IV (bits 31:16 interrupt vector = MSI-X table index). Create IO SQ (0x01) after, referencing CQID.
- Admin CQ always uses vector 0. Set Features (0x09) FID 0x07 requests number of queues.
- MSI-X: one vector per IO queue ideally; Linux uses per-CPU queue pairs. For polling, set CQ IEN=0.
- Pin-based/MSI (non-MSI-X): use INTMS (0x0C, write 1 bits to mask) / INTMC (0x10, write 1 to unmask). Linux's NVMe masks via INTMS in ISR with pin/MSI only, not with MSI-X.
- ISR: walk CQ while phase tag matches; write CQ head doorbell (0x1000 + (2*qid+1) * (4 << CAP.DSTRD)). Phase bit flips on wrap.
- Check CAP.TO, CAP.MQES, CAP.DSTRD, CAP.CSS; on QEMU `msix_qsize` bounds the vectors (default 65), so IV < msix_qsize.

virtio (https://docs.oasis-open.org/virtio/virtio/v1.2/virtio-v1.2.html section 4.1; drivers/virtio/virtio_pci_modern.c, virtio_pci_common.c; https://wiki.osdev.org/Virtio)
- Modern PCI device IDs 0x1041 + (device type) (net 0x1041, blk 0x1042, gpu 0x1050, input 0x1052); transitional legacy 0x1000-0x103F rev 0 (legacy BAR0 I/O). QEMU default is transitional (legacy+modern) unless `disable-legacy=on`.
- Vendor capability (id 0x09) structs with cfg_type: 1 common cfg, 2 notify cfg (with notify_off_multiplier), 3 ISR cfg, 4 device cfg, 5 PCI cfg access. Each says BAR, offset, length.
- Common cfg: device_feature_select/device_feature, driver_feature_select/driver_feature, `msix_config` (u16, config change vector, 0xFFFF = none), num_queues, device_status, config_generation, queue_select, queue_size, `queue_msix_vector` (u16), queue_enable, queue_notify_off, queue_desc/avail/used (u64).
- Init (spec 3.1): reset (status 0) -> ACKNOWLEDGE -> DRIVER -> read features, accept VIRTIO_F_VERSION_1 (bit 32) -> write FEATURES_OK, re-read to verify -> set up queues (select, size, addrs, `queue_msix_vector`=n, read back; value 0xFFFF on read-back = failure -> fall back), queue_enable=1 -> DRIVER_OK.
- With MSI-X: write `msix_config`, per-queue `queue_msix_vector`; read back each (device may refuse). MSI-X vectors can be shared (one vector for all queues). Without MSI-X: INTx level; read the ISR cfg byte (read clears): bit 0 queue interrupt, bit 1 config change.
- Notify: write queue index (u16) to notify_base + queue_notify_off * notify_off_multiplier.
- Used ring processing: compare used->idx to last_seen; with event idx (VIRTIO_F_EVENT_IDX) optional. For polled operation set VRING_AVAIL_F_NO_INTERRUPT flag in avail ring to suppress interrupts; to enable clear it.

e1000 (Intel 8254x SDM, https://www.intel.com/content/www/us/en/content-details/317453/pci-pci-x-family-of-gigabit-ethernet-controllers-software-developer-s-manual.html ; drivers/net/ethernet/intel/e1000/e1000_main.c)
- ICR (0xC0) read-clears causes; IMS (0xD0) set mask; IMC (0xD8) clear mask; ICS (0xC8) software trigger; ITR (0xC4) moderation. Typical IMS: RXT0 (bit 7), RXDMT0 (4), RXSEQ(3), LSC (2), TXDW (0), RXO (6). ISR: read ICR (ack), handle link change, RX ring head vs tail, TX reclaim by DD bit. Set RDTR/RADV delays; RDT = last valid descriptor index.
- e1000e (82574): MSI-X causes, auto-mask, `IVAR` mapping, EIAC/EIAM; with MSI use IMS same as e1000 but must read ICR.

Intel HDA (https://www.intel.com/content/dam/www/public/us/en/documents/product-specifications/high-definition-audio-specification.pdf ; sound/pci/hda/hda_intel.c; https://wiki.osdev.org/Intel_High_Definition_Audio)
- INTCTL (0x20): bit 31 GIE, bit 30 CIE (controller interrupts: CORB mem err, RIRB, wake), bits 0..29 per-stream SIE. INTSTS (0x24): bit 31 GIS, bit 30 CIS, bits [29:0] stream status. Stream descriptor SD_STS at +0x03: BCIS (bit 2 buffer completion; requires IOCE in SD_CTL bit 2), FIFOE, DESE. Clear by writing 1.
- RIRB: RIRBCTL bit 0 RINTCTL (response interrupt), RIRBSTS bit 0 RINTFL (write 1 to clear); RIRBWP then read entries. Response count interrupt via RINTCNT (0x5A).
- Linux uses MSI when available (`snd_hda_intel` `enable_msi`), QEMU hda supports it. Uses position buffer (DPLBASE/DPUBASE with enable bit) or LPIB reading.

i8042, 16550 (https://wiki.osdev.org/%228042%22_PS/2_Controller , https://wiki.osdev.org/Serial_Ports; drivers/input/serio/i8042.c, drivers/tty/serial/8250/)
- i8042: data 0x60, status/command 0x64. Command 0x20/0x60 read/write config byte: bit 0 kbd IRQ1 enable, bit 1 mouse IRQ12 enable, bit 6 translation. Keyboard IRQ1 (GSI1, edge, active high on ISA), mouse IRQ12. Reading 0x60 clears the interrupt; must read in ISR even if ignoring (drain while status bit 0 set; bit 5 tells mouse byte). Enable mouse with 0xA8 then 0xD4 0xF4.
- 16550 COM1 IRQ4 (COM2 IRQ3): IER (base+1) bit 0 RX avail, bit 1 THRE, bit 2 line status, bit 3 modem; MCR bit 3 (OUT2) must be set to gate the IRQ line; IIR (base+2) tells cause (read for THRE clears). FIFO enable via FCR 0xC7. Edge, high.
- QEMU `-serial stdio` / `-serial file:..` / `-chardev` backends; OVMF serial output uses same port.

### 2.5 EOI handling
Sources: Intel SDM vol 3 ch. 10; https://wiki.osdev.org/APIC.
- xAPIC: write 0 to LAPIC+0xB0 at end of each ISR (or early for edge; Linux acks at the start for edge, end for level to prevent re-entry). x2APIC: wrmsr 0x80B = 0. Required for all APIC-delivered interrupts including MSI and LAPIC timer, NOT for spurious (0xFF) and NMI. If using PIC (legacy mode), EOI 0x20 (and 0xA0 for slaves).
- TPR/ISR priority: vector>>4 is priority class; keep handlers' vector classes sensible.
- Unmask in IOAPIC only after the handler is installed; level-triggered line stuck high = interrupt storm (symptom: system freezes). Detect and mask the offending IOAPIC pin (Linux "nobody cared" logic, `irqpoll`).

### 2.6 Timers: LAPIC, HPET, PIT, TSC
Sources: https://wiki.osdev.org/APIC_timer , https://wiki.osdev.org/HPET , https://docs.kernel.org/timers/ , arch/x86/kernel/apic/apic.c, arch/x86/kernel/hpet.c, tsc.c.
- LAPIC timer: calibrate against PIT/HPET/ACPI PM timer (or CPUID 0x15/0x16 and TSC). Prefer TSC-deadline mode (CPUID 1.ECX[24], MSR 0x6E0 IA32_TSC_DEADLINE, LVT timer mode 10b) for one-shot tickless; ARAT (CPUID 6.EAX[2]) says timer does not stop in deep C-states.
- HPET: table from ACPI "HPET"; MMIO base; GCAP/ID (0x00; counter period fs in upper 32 bits), GEN_CONF (0x10: bit 0 ENABLE, bit 1 LEG_RT), main counter 0xF0, timer N cfg 0x100+0x20*N (bit 2 INT_ENB, bit 1 level trigger, route field bits 13:9 to IOAPIC). 64-bit reads on 32-bit access only OK for 64-bit mode.
- PIT (0x40-0x43, 1.193182 MHz) for early calibration only. ACPI PM timer (24/32-bit at PM_TMR_BLK, 3.579545 MHz) is a stable reference without HPET.
- Invariant TSC: CPUID 0x80000007.EDX[8]; used as clocksource; sync across CPUs with MSR 0x10 writes in AP bring-up.

### 2.7 ACPI power management and reboot
Sources: https://wiki.osdev.org/ACPI#Shutdown , https://wiki.osdev.org/Reboot , ACPI spec chapter 4 and 7, https://github.com/torvalds/linux/blob/master/drivers/acpi/sleep.c , arch/x86/kernel/reboot.c.
- Needs FADT: PM1a_CNT_BLK, PM1b_CNT_BLK, SLP_TYP from DSDT \_S5 object (AML package; without interpreter, scan DSDT bytes for "_S5_" followed by 0x12 PkgOp and parse the first two byte-constants), SMI_CMD/ACPI_ENABLE (write ACPI_ENABLE to SMI_CMD if PM1a_CNT.SCI_EN (bit 0) is 0 and wait). Then outw(PM1a_CNT, (SLP_TYPa << 10) | (1 << 13)), also PM1b.
- Reset: FADT RESET_REG (GAS) + RESET_VALUE (flag bit 10 RESET_REG_SUP) -> commonly I/O 0xCF9 value 0x06 (then 0x0E); alternates: pulse 0xFE to i8042 command port 0x64, triple fault, UEFI `ResetSystem` runtime service (Linux prefers `reboot=efi` on UEFI machines, then ACPI, then kbd). On QEMU UEFI, `ResetSystem(EfiResetShutdown)` is also reliable if runtime services are preserved.
- UEFI runtime services `ResetSystem` is the lowest-effort portable path for DerpOS since it boots via UEFI; keep the runtime services pointer and virtual address map handling.
- SCI (GSI9), ACPI events: power button via PM1_STS bit 8 (PWRBTN_STS), enable in PM1_EN. Handling requires clearing STS bits by writing 1.
- Sleep S3/S4: out of scope, needs AML + device quiescence.

### 2.8 CPU features
Sources: https://wiki.osdev.org/CPUID , https://wiki.osdev.org/SSE , https://wiki.osdev.org/MTRR , https://wiki.osdev.org/PAT , https://wiki.osdev.org/X2APIC , Intel SDM vol 1 ch 13, vol 3 ch 11, 10.12; arch/x86/kernel/fpu/xstate.c, cpu/mtrr/, mm/pat/memtype.c.
- XSAVE: CPUID 1.ECX[26]; set CR4.OSXSAVE (bit 18); XCR0 via `xsetbv` (x87 bit0, SSE bit1, AVX bit2; AVX-512 bits 5-7); size per CPUID 0xD ECX=0 (EBX = current enabled size). Use `xsaveopt/xsavec` in context switch, 64-byte aligned area. Needed before using AVX; verify OS-enabled via XGETBV.
- PAT (MSR 0x277): default is WB, WT, UC-, UC, WB, WT, UC-, UC. Linux reprograms entry 1 to WC and 4..7 as needed ([WB, WC, UC-, UC, WB, WC, UC-, UC] on modern kernels). Page bits PAT/PCD/PWT select entry. Use UC for MMIO, WC for framebuffer (large speedup for GUI blits), WB for RAM.
- MTRR: on UEFI hardware firmware sets MTRRs (variable ranges cover framebuffer maybe WC), the effective type = combine(MTRR, PAT) by the SDM table (PAT can override UC->WC only if MTRR is WC/UC-...). To be safe set PAT entries explicitly and map MMIO with UC; do NOT rewrite MTRRs. Compare MTRR across APs.
- x2APIC: CPUID 1.ECX[21]; enable via IA32_APIC_BASE (MSR 0x1B) bits 10 (EXTD) and 11 (EN); MSRs 0x800+(offset>>4); ICR is single 64-bit wrmsr 0x830 with dest in [63:32]; needed for APIC ID > 255, then MADT type 9 entries. Firmware may have already enabled x2APIC (check MSR 0x1B). IPIs need no busy-wait on delivery status bit. QEMU: needs `-cpu max` or `-cpu host` with KVM; with TCG `-cpu qemu64` lacks x2APIC? (verify).
- Others: SMEP/SMAP (CR4 bits 20/21), NX (EFER.NXE), PCID/INVPCID, FSGSBASE (CR4.FSGSBASE bit 16), `rdtscp` for CPU ID, `syscall/sysret` MSRs STAR/LSTAR/SFMASK, Spectre mitigations (IBRS/STIBP) - optional.
- TLB shootdown IPIs on SMP; per-CPU GS base for per-CPU data.

## 3. DerpOS gap checklist (prioritized)

DerpOS has: UEFI boot, page tables, LAPIC timer, SMP, drivers (AHCI, NVMe, xHCI, virtio-net, HDA) all polled, many filesystems, GUI, Linux/Windows layers. Missing vs mature Linux:

Priority 1 (interrupt foundation, QEMU and real HW)
1. ACPI table parsing: MADT (LAPIC/IOAPIC/ISO/NMI/x2APIC), FADT, MCFG (ECAM PCIe config), HPET, DMAR. Probably partially done for SMP; extend to IOAPIC + ISO.
2. IDT with proper vector allocator, spurious/error vectors, per-CPU IPI vectors; LAPIC EOI everywhere; mask the 8259 PIC.
3. IOAPIC driver: read pins, program RTEs with correct polarity/trigger; GSI mapping with ISO. Enables keyboard IRQ1, mouse IRQ12, COM1 IRQ4.
4. MSI/MSI-X support in PCI layer: cap parsing, vector allocation, mask/unmask, per-CPU target; set bus master and disable INTx. Start with NVMe (per-queue vector), virtio-net, xHCI, HDA, AHCI (MSI).
5. Convert polled drivers to interrupt completion with a polled fallback (timeout + poll) to remain robust on odd hardware: wait-queue / completion primitive in task.rs.
6. Reboot/poweroff: FADT parse, \_S5 byte scan, PM1a_CNT write, RESET_REG, UEFI ResetSystem fallback.

Priority 2 (hardware robustness)
7. PCI INTx fallback routing (PIIX3/ICH9 PIRQ regs, interrupt line); the real fix is an AML interpreter (Linux uses ACPICA). Consider embedding a small AML parser (e.g. Rust `acpi` / `aml` crates from rust-osdev) to evaluate _PRT, _CRS, _S5, _STA, _OSC. Needed on real PCs for GPIO/I2C touchpads, embedded controller (battery, lid), thermal.
8. PCIe: ECAM config access (MCFG), extended capabilities (AER, ARI, SR-IOV), bridge enumeration with proper bus number assignment, BAR sizing/assignment when firmware did not assign, hot-plug (low).
9. PAT/WC for framebuffer and virtio-gpu; make sure MMIO is UC and DMA buffers WB (coherent on x86).
10. xsave/xrstor context switching, with AVX state; FPU lazy/eager policy; verify per-AP CR4/XCR0 setup.
11. TSC-deadline timer, ARAT check, tickless idle with `hlt`/`mwait`; calibrate with HPET/PM timer on real hardware (PIT may be absent on newer chipsets).
12. IOMMU awareness: at least do not break when DMAR present; use bounce buffers/identity map; Intel VT-d / AMD-Vi driver is large (low priority, needed for safe USB/Thunderbolt DMA).

Priority 3 (device coverage for real hardware)
13. NVMe: real drives require multiple queues, proper `CC.MPS`, shutdown notification (CC.SHN) before power-off, Flush on sync, APST disabled/quirks, `Identify` namespace list, 4K LBA.
14. AHCI: port multiplier skip, COMRESET/staggered spin-up, hotplug via PCS/PRCS, NCQ (`PxSACT`) with FIS-based switching, 64-bit addressing check (CAP.S64A), controllers in IDE/RAID mode on some laptops (Intel RST/VMD remapped NVMe: needs VMD or switching BIOS option).
15. xHCI: handoff from BIOS (USB Legacy Support extended cap, USBLEGSUP BIOS owned -> OS owned), hubs and TT, isochronous (audio/video), USB HID boot protocol + report descriptors, mass storage UAS, hotplug events through interrupts, suspend (low).
16. Networking: e1000e/igb/igc, r8169 (Realtek, very common on desktops), Wi-Fi (huge: firmware blobs, rarely feasible), MSI-X per-queue, checksum offload, interrupt moderation.
17. Audio: HDA codec widget graph parsing (pin default config, jack detection), multiple codecs; USB audio class.
18. GPU: UEFI GOP framebuffer only. Native drivers (i915, amdgpu, nouveau) not realistic; virtio-gpu 2D and bochs/QXL for VMs; keep GOP with WC mapping and fast blits (AVX/ERMS `rep movsb`).
19. Input: i8042 interrupt-driven path, USB HID, I2C-HID touchpads (needs ACPI + GPIO), PS/2 on laptops via ACPI-reported legacy; ACPI EC for battery/lid.
20. Power: ACPI SCI handling, power button event, CPU idle (C-states via `mwait`), P-states / HWP (MSR 0x774, 0x770), thermal throttling safety, S3 suspend (low), battery status via EC/_BST.
21. SMBIOS parse (identify machine for quirks), UEFI memory map reclaim after ExitBootServices, UEFI runtime variables (boot entries), RTC read via CMOS or EFI GetTime with century handling.
22. Secure Boot: signed shim path (user's PC has Secure Boot on): boot via shim + MOK enrolled key, or sign with own key. Also `memory attributes table` / NX requirements of newer firmware (W^X for runtime services regions; EFI_MEMORY_ATTRIBUTES_TABLE).
23. Kernel robustness: NMI handler, machine check (MCE) logging, panic output to serial + framebuffer, watchdog, per-CPU stacks with IST for double-fault/NMI/MCE.

Suggested order of work: (1)->(2)->(3) with IRQ1/12/4 and a test via QEMU `-M q35` and `-M pc`; then (4)+(5) for NVMe first (largest QEMU/real-HW win, per-queue MSI-X), then xHCI and virtio-net; (6) and (9)-(11) are cheap wins; (7) when real hardware testing starts.

## 4. QEMU validation recipes
- `-M q35 -cpu max -smp 4 -device nvme,drive=d0,serial=1,msix_qsize=16 -device qemu-xhci -device virtio-net-pci,netdev=n0,vectors=4 -device ich9-intel-hda -device hda-duplex`
- Force fallback paths: `-device virtio-net-pci,vectors=0` (INTx), `-device qemu-xhci,msix=off,msi=off`, `-device nvme,msix_qsize=1` (shared vector).
- Compare `-M pc` for PIRQ routing (GSI 10/11) versus `-M q35` (GSI 16-23).
- Monitor commands: `info pci`, `info qtree`, `info irq`, `info lapic`, `info mtree`; `-d int` logs delivered vectors; `-trace 'virtio_*'`.
- Real-hardware advice: log ACPI MADT/FADT/MCFG dumps to serial first, compare with `acpidump` (Linux) or Windows `RWEverything`; test with Linux `lspci -vv` for each device's MSI capabilities to confirm what hardware offers.

## Source index
- QEMU docs: https://www.qemu.org/docs/master/system/i386/pc.html ; device docs https://www.qemu.org/docs/master/system/devices/
- QEMU source: https://gitlab.com/qemu-project/qemu (hw/nvme/ctrl.c, hw/usb/hcd-xhci.c, hw/ide/ich.c, hw/virtio/virtio-pci.c, hw/audio/intel-hda.c, hw/net/e1000.c, hw/i386/acpi-build.c)
- Linux docs/source: https://docs.kernel.org/PCI/msi-howto.html , https://github.com/torvalds/linux
- OSDev: APIC, IOAPIC, PCI, ACPI, AHCI, NVMe, XHCI, Virtio, HPET, Serial_Ports, 8042 pages under https://wiki.osdev.org/
- Specs: virtio 1.2 (OASIS), NVMe base spec, xHCI 1.2, AHCI 1.3.1, Intel HDA 1.0a, ACPI 6.x, Intel SDM.
