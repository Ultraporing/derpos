# USB

DerpOS drives USB through xHCI controllers (`kernel/src/usb/xhci/`): keyboards, mice and tablets (HID), mass storage
(sticks, USB hard disks, CD/DVD and floppy drives) and hubs. `lsusb` lists the devices with their port path.

## Hubs

- A hub is found like any device and then set up through its own control requests: its descriptor is read, its
  ports are powered, reset one by one, and each device behind it gets a slot of its own whose route string names the
  way through the hubs (`kernel/src/usb/xhci/hub.rs`). Full and low speed devices behind a high speed hub use its
  transaction translator.
- Hubs behind hubs work up to the spec's depth of five; `lsusb` shows the path, e.g. `port 5.1.3`: root port 5, hub
  port 1, then port 3 of the hub there. At most 15 ports per hub are used (a route string has one nibble per hub)
  and at most 16 devices per controller.
- The hub descriptor is hostile input: only the bytes the hub really sent count; it must be long enough for the
  fields that are read, its own length field must agree, its type must be a USB 2 (0x29) or USB 3 (0x2A) hub
  descriptor and it must have a port. Otherwise the hub is ignored. `selftest` feeds short, lying, wrong-type,
  zero-port and 255-port descriptors (`hub::selftest`).

## Hot plug

- Root ports are looked at four times a second, hub ports once a second (`kernel/src/usb/xhci/hotplug.rs`). A port
  whose connection changed loses what was behind it (its slot is given back, behind a hub everything below it too)
  and what is plugged in now is set up and handed to the class drivers. Every change bit a hub port reports is
  cleared; at most two set-ups per look, a connection change that is not handled stays flagged for the next one.
- Keyboards and mice that are pulled out are dropped from the input layer.
- A USB disk that is pulled out shows as `dN  removed` in `lsblk` at once. Every USB disk has a medium number that
  changes when it goes, so a volume mounted from it is unmounted at its next access ("the medium was changed or
  removed, unmounted"; what was not yet written is lost), the disk cache drops its blocks and nothing of the old
  stick is read again. A stick plugged in again gets a new disk number.
- A pulled device's memory stays until its slot is reused, so a transfer that was still running never writes into
  freed memory. The entry of a USB disk is never reused (its `BlockDevice` may still be held), so after about 15 USB
  disks plugged in during one run a controller has no entries left for new devices.
- Not used: the hub's status change endpoint. Tried, it made QEMU raise thousands of interrupts per second (without
  events) for a hub behind a hub; the ports are read with one control request each instead.

## Keyboards and key repeat

- PS/2 and USB keyboards share one layout path: both turn their key into a PS/2 set 1 code (USB by
  `keymap::usage_to_scancode`) and call `keymap::translate` and `keymap::control` with the same tables, dead keys and
  layout switching (`docs/input.md`).
- A USB keyboard sends nothing while a key stays down, so its driver repeats the key by itself
  (`kernel/src/usb/keyboard.rs`); a PS/2 keyboard repeats in its own hardware. Both follow the settings
  `Keyboard.RepeatDelay` (250, 500, 750 or 1000 ms; 500) and `Keyboard.RepeatRate` (2 to 30 per second; 30), e.g.
  `settings set repeat_rate 20`. The PS/2 keyboard gets them with its typematic command 0xF3 when they change
  (`kernel/src/input/repeat.rs`); the USB driver reads them from two atomics. USB repeats are timed by the TSC, not by
  ticks, and at most four late ones are caught up at once, so a late look neither slows the rate nor types a burst.
- The input thread sleeps until a held key's next repeat is due; nothing is polled while no key is held.

## Mass storage: UAS and Bulk-Only

- A disk that offers UAS (USB Attached SCSI, any alternate setting of a mass storage interface, protocol 0x62) is
  driven that way, with up to 8 commands in flight (`kernel/src/usb/storage/uas.rs`). Batches of reads
  (`read_many`) and reads or writes above 64 KiB are split into commands of 64 KiB that run at once; each goes
  through a bounce buffer of its own.
- On SuperSpeed every command has a bulk stream on the status and data pipes (`kernel/src/usb/xhci/streams.rs`);
  the device and the controller must offer at least four streams. On high speed there are no streams: the device
  says on the status pipe for which command it wants the data.
- Everything else is Bulk-Only Transport, one command at a time: also a UAS disk on a controller without streams,
  or one whose UAS setting does not get through the identification (INQUIRY, TEST UNIT READY, READ CAPACITY), as
  long as it has a Bulk-Only setting.
- Once the medium has changed (UNIT ATTENTION, also one seen only during a recovery), no further piece of a read or
  write that was meant for the old one is sent, and nothing of the batch that saw it is taken over.
- After a time-out, a halted pipe or a status unit that makes no sense, all four pipes are stopped, the setting is
  selected again and the logical unit is reset; the requests of that batch fail (commands that the device itself
  failed are tried once more). A device that fails twice in a row, or
  that does not come back that way, is disabled.

- A READ whose data all arrived is complete whatever the status block's residue says; a WRITE with a residue and any
  short transfer are errors. Sense data is used only if enough of it arrived. A write-back (SYNCHRONIZE CACHE) is repeated after an
  attention (not one about a new medium or a reset) or while the drive gets ready; if it then fails, that is an error, except when the drive does not know the
  command (ILLEGAL REQUEST: no cache). Deferred sense (data accepted earlier was not written) fails the next write or
  write-back. A drive whose write-back fails is not ejected.

## Tests

- Regress group `fs-usb`: FAT32 on a stick, and a stick whose cache cannot be written back reports an error.
- Regress group `usb`: a keyboard and a stick behind a hub and a mouse behind a second hub are found, a held key
  repeats, a stick plugged in while running (`device_add`) appears and mounts, pulled out under its mounted volume
  (`device_del`) it is unmounted and listed as removed, another stick in the same port mounts.
- Regress group `fs-uas`: a UAS disk plugged in at SuperSpeed and at high speed (`qemu-xhci,p3=0`), FAT32 written
  and checked, an 8 MiB file copied, `bench disk`, pulled out under its mounted volume. `bench-controllers`
  measures UAS next to Bulk-Only, NVMe and AHCI.
- CI (`.github/workflows/ci.yml`): a USB keyboard types and repeats, also behind two hubs; a keyboard is plugged in,
  pulled and plugged in again, on a root port and behind a hub; a stick behind a hub appears, mounts and is unmounted
  when pulled.
- QEMU slows the whole guest down while a device sits behind two hubs (its timer ticks come at about half the rate),
  so the tests check that a key repeats there, not the rate.
