//! `derptool guestroot <image> [MiB]`: makes a disk image with an installed Alpine Linux on it, with its own tools,
//! through `derptool linuxvm` (it needs the network). `guest` boots such a system from its root (docs/guest.md).
//! The disk has one partition with an ext4 file system; root logs in without a password on the serial port and the screen.

use crate::linuxvm;
use std::fs::File;

const SCRIPT: [&str; 6] = [
    "echo start=2048,type=83 | sfdisk -q /dev/sda; sleep 1; mdev -s; mkfs.ext4 -q -F -L alpine /dev/sda1 && \
     modprobe ext4 && mount -t ext4 /dev/sda1 /mnt",
    "mkdir -p /mnt/etc/apk; cp -r /etc/apk/keys /etc/apk/repositories /mnt/etc/apk/; \
     apk add -q --root /mnt --initdb -U alpine-base linux-virt 2>&1 | tail -5; test -e /mnt/boot/initramfs-virt",
    // the services that find the devices and load their modules (screen, keyboard, mouse)
    "for s in devfs dmesg mdev hwdrivers; do ln -s /etc/init.d/$s /mnt/etc/runlevels/sysinit/$s; done; \
     for s in modules hostname bootmisc; do ln -s /etc/init.d/$s /mnt/etc/runlevels/boot/$s; done; \
     printf 'atkbd\\npsmouse\\nevdev\\nsimpledrm\\nvirtio_net\\naf_packet\\n' >>/mnt/etc/modules; echo derp-guest >/mnt/etc/hostname",
    "sed -i 's/^#ttyS0/ttyS0/' /mnt/etc/inittab; sed -i 's/^root:[^:]*:/root::/' /mnt/etc/shadow; \
     echo ttyS0 >>/mnt/etc/securetty",
    // the address by DHCP, if the guest has a network card (`guest -n`)
    "printf 'auto lo\\niface lo inet loopback\\nauto eth0\\niface eth0 inet dhcp\\n' >/mnt/etc/network/interfaces; \
     ln -s /etc/init.d/networking /mnt/etc/runlevels/boot/networking",
    "umount /mnt && sync",
];

pub fn run(args: &[String]) -> i32 {
    let mib = args.get(1).map_or(Some(768), |n| n.parse::<u64>().ok().filter(|n| (256..=65536).contains(n)));
    let (Some(image), Some(mib)) = (args.first(), mib) else {
        eprintln!("usage: derptool guestroot <image> [MiB]");
        return 2;
    };
    if let Err(e) = File::create_new(image).and_then(|f| f.set_len(mib << 20)) {
        eprintln!("guestroot: {image}: {e}");
        return 1;
    }
    let mut vm: Vec<String> =
        ["--disk", image, "--mem", "1536", "--pkg", "e2fsprogs,sfdisk"].iter().map(|s| s.to_string()).collect();
    vm.extend(SCRIPT.iter().map(|s| s.to_string()));
    linuxvm::run(&vm)
}
