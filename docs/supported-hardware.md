# Supported hardware

What DerpOS runs on, by kind of device. **Works** means it has been run on virtual hardware in QEMU by the
regression tests. **Untested on a real PC** means the code exists and builds, but no real machine has run it yet.
DerpOS starts only through **UEFI** (64-bit PCs, also with Secure Boot, see [secureboot.md](secureboot.md)).

## Network cards (wired)

DerpOS has its own drivers for a few cards and runs the **Linux drivers** for the rest through a translation layer
([linux-drivers.md](linux-drivers.md)). The goal is every network driver that Linux itself has for PCs: if Linux
supports a card, DerpOS should too, so that there is always a network.

| Card or family | Driver | State |
|---|---|---|
| Intel e1000 (82540EM, 82545EM) | own and Linux `e1000` | works |
| Intel 82574L and other PCIe/onboard (e1000e) | own and Linux `e1000e` | works |
| Intel 82576 and other gigabit (igb) | own and Linux `igb` | works |
| Intel I225, I226 (2.5 Gbit/s, igc) | own and Linux `igc` | untested on a real PC |
| Realtek RTL8139 | own | works |
| Realtek RTL8111/8168 and RTL8125 (2.5 Gbit/s, `r8169`) | Linux `r8169` | untested on a real PC |
| virtio-net (QEMU, many clouds) | own | works |
| USB Ethernet adapters of the CDC ECM class | own | works |
| ASIX USB adapters, among them the common AX88179 gigabit ones | Linux `asix`, `ax88179_178a` | untested on a real PC |
| Other USB adapters with their own protocol (Aquantia, SMSC/Microchip LAN75xx, LAN95xx and LAN78xx, Davicom, CoreChip, MosChip), CDC NCM | Linux `aqc111`, `smsc75xx`, `smsc95xx`, `lan78xx`, `dm9601`, `sr9700`, `sr9800`, `mcs7830`, `cdc_ncm` | untested on a real PC |
| USB tethering of phones that speak RNDIS | Linux `rndis_host` | untested on a real phone |
| Intel 8255x fast ethernet (PRO/100) | Linux `e100` | works |
| AMD PCnet | Linux `pcnet32` | works |
| NE2000 compatible PCI cards | Linux `ne2k-pci` | works |
| DEC 21x4x ("Tulip") and compatibles | Linux `tulip` | works |
| VMware vmxnet3 (VMware virtual machines) | Linux `vmxnet3` | works |
| Broadcom gigabit (BCM57xx) | Linux `tg3` | untested on a real PC |
| Atheros and Killer (`alx`, `atl1c`, `atl1e`, `atl1`, `atl2`) | Linux | untested on a real PC |
| Aquantia / Marvell AQtion 2.5 to 10 Gbit/s | Linux `atlantic` | untested on a real PC |
| Marvell Yukon | Linux `sky2`, `skge` | untested on a real PC |
| NVIDIA nForce, VIA, JMicron, SiS onboard | Linux `forcedeth`, `via-rhine`, `via-velocity`, `jme`, `sis900` | untested on a real PC |
| All other Linux network drivers of the PC kind (Broadcom `bnx2x`, Intel `ixgbe`/`i40e`/`ice`, Mellanox `mlx4`/`mlx5`, ... about 370 modules, the same set that Debian's installer carries) | Linux, being added | in progress ([#39](https://github.com/Ultraporing/derpos/issues/39)) |

## Wireless (WLAN)

Not yet. Planned with the Linux drivers `iwlwifi` (Intel), `ath*` (Qualcomm Atheros), `mt76` (MediaTek), `rtw88` and
`rtw89` (Realtek) and `brcmfmac` (Broadcom), including the firmware files that these chips need (shipped with
DerpOS, since there is no network to fetch them before the first connection) and WPA2/WPA3 login
([#159](https://github.com/Ultraporing/derpos/issues/159)). Bluetooth is not planned yet.

## Storage

| Device | State |
|---|---|
| SATA through AHCI (hard disks, SSDs, optical drives as disks) | works |
| NVMe (also 4 KiB sectors) | works |
| USB mass storage (sticks, USB disks) over xHCI, also behind hubs, also plugged in later | works |
| UAS (USB Attached SCSI, several commands at once) on disks and enclosures that offer it, high speed and SuperSpeed | works in QEMU, untested on a real device |
| Legacy IDE, SCSI, SD card readers without USB, floppy drives | not supported (floppy and CD images can be read as files) |

A SATA or NVMe command that fails or does not finish in 30 seconds resets the port or controller and is repeated.
A drive is given up only when the reset does not bring it back or it times out three times in a row.
When written data may have been lost, every volume of that drive reports an error at its next flush.

Partitions: GPT and MBR. File systems: DerpFS (own), FAT12/16/32, exFAT, NTFS, ext2/3/4, XFS, Btrfs, HFS+,
APFS (read only), ISO 9660; BitLocker and LUKS volumes can be opened. Details: [volumes.md](volumes.md).

## USB

| Part | State |
|---|---|
| xHCI host controllers (USB 3 and the USB 2 ports behind them) | works |
| Hubs, also several levels, hot plug | works |
| Keyboards and mice (HID boot protocol) | works |
| Mass storage | works |
| Ethernet adapters (CDC ECM) | works |
| EHCI, OHCI and UHCI host controllers (old USB 1/2 controllers) | not supported |
| Other USB devices (audio, cameras, game controllers, printers, ...) | not yet |

Details: [usb.md](usb.md).

## Keyboard, mouse, touchpad

PS/2 and USB keyboards (19 layouts) and mice work. Laptop touchpads and touch screens: only as far as they appear
as an ordinary mouse. Game controllers: not yet.

## Graphics

| Device | State |
|---|---|
| Any PC: the firmware's UEFI framebuffer (no acceleration, no GPU driver needed) | works |
| Standard VGA of QEMU and `bochs-display`: resolution changes at run time | works |
| virtio-gpu (QEMU) with mode changes | works |
| virtio-gpu (QEMU) under Linux's DRM driver (`display linux`, builds with Linux drivers) | works, 2D |
| Graphics card drivers with acceleration (Intel, AMD, NVIDIA) | not yet; planned from the Linux drivers |

On a real PC the resolution is one of the firmware's modes and counts from the next start (Settings page Display).

## Sound

| Device | State |
|---|---|
| Intel High Definition Audio (onboard sound of nearly every PC, e.g. Realtek ALC codecs) | works in QEMU; untested on a real PC |
| USB audio, HDMI/DisplayPort audio of graphics cards, AC'97, Bluetooth audio | not yet |

Details: [sound.md](sound.md).

## Processors and machines

64-bit x86 (Intel and AMD), all cores (SMP), the CPU's own hardware instructions where available. Real machines
tried so far: see the README. QEMU is the reference machine for the tests. ARM and Apple silicon: no.
`cpuinfo` shows what the processor offers and what DerpOS uses of it; processors without XSAVE work too. Which
instructions programs may use, AMX included, is listed in [cpu-features.md](cpu-features.md).

## What happens with a device that has no driver

DerpOS starts anyway: the screen comes from the firmware's framebuffer, storage and keyboard from the drivers above.
Only a missing network driver is serious, so network drivers are the first priority and ship with DerpOS.
Other drivers are meant to be built from the Linux source after the start ([#157](https://github.com/Ultraporing/derpos/issues/157)).
