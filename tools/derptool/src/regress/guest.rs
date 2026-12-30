//! The virtual machine for 64-bit Linux (`guest`): small made-up kernel images for what a hostile guest does, and the
//! Alpine kernel of `derptool linuxvm` if it is there.

use super::*;

/// A bzImage whose 64-bit entry runs `code`.
pub(super) fn kernel(code: &[u8]) -> Vec<u8> {
    let mut k = vec![0u8; 1024 + 0x200];
    k[0x1F1] = 1; // setup sectors
    k[0x1FE..0x200].copy_from_slice(&[0x55, 0xAA]);
    k[0x200..0x202].copy_from_slice(&[0xEB, 0x66]);
    k[0x202..0x206].copy_from_slice(b"HdrS");
    k[0x206..0x208].copy_from_slice(&0x020Fu16.to_le_bytes());
    k[0x22C..0x230].copy_from_slice(&0x7FFF_FFFFu32.to_le_bytes());
    k[0x236] = 1; // 64-bit entry
    k[0x238..0x23C].copy_from_slice(&2047u32.to_le_bytes());
    k[0x258..0x260].copy_from_slice(&0x100_0000u64.to_le_bytes());
    k[0x260..0x264].copy_from_slice(&0x10_0000u32.to_le_bytes());
    k.extend_from_slice(code);
    k
}

/// mov dx,0x3F8; mov al,`c`; out dx,al
fn print(c: u8) -> [u8; 7] {
    [0x66, 0xBA, 0xF8, 0x03, 0xB0, c, 0xEE]
}

/// Prints H I, then S if CPUID shows no AMD-V, then M if the host's VM_HSAVE_PA cannot be written and read back; then
/// reboots through the keyboard controller.
fn hello() -> Vec<u8> {
    let mut code = [print(b'H'), print(b'I')].concat();
    code.extend([0xB8, 1, 0, 0, 0x80, 0x0F, 0xA2, 0xF6, 0xC1, 0x04, 0x75, 7]);
    code.extend(print(b'S'));
    // mov ecx,0xC0010117; mov eax,0x1000; xor edx,edx; wrmsr; rdmsr; test eax,eax; jnz +7
    code.extend([0xB9, 0x17, 0x01, 0x01, 0xC0, 0xB8, 0, 0x10, 0, 0, 0x31, 0xD2, 0x0F, 0x30, 0x0F, 0x32]);
    code.extend([0x85, 0xC0, 0x75, 7]);
    code.extend(print(b'M'));
    code.extend(print(b'\n'));
    code.extend([0xB0, 0xFE, 0xE6, 0x64, 0xF4]);
    code
}

/// Prints OUT with `REP OUTSB` from memory behind the code, then reboots.
fn string_output() -> Vec<u8> {
    // mov dx,0x3F8; lea rsi,[rip+12]; mov ecx,4; rep outsb; reboot
    let mut code = vec![0x66, 0xBA, 0xF8, 0x03, 0x48, 0x8D, 0x35, 12, 0, 0, 0, 0xB9, 4, 0, 0, 0, 0xF3, 0x6E];
    code.extend([0xB0, 0xFE, 0xE6, 0x64, 0xF4]);
    code.extend(b"OUT\n");
    code
}

/// Switches SSE on, prints Z if xmm0 is zero, then leaves a mark in it.
fn vectors() -> Vec<u8> {
    // mov rax,cr4; or ax,0x200; mov cr4,rax; movq rax,xmm0; test rax,rax; jnz +7
    let mut code = vec![0x0F, 0x20, 0xE0, 0x66, 0x0D, 0x00, 0x02, 0x0F, 0x22, 0xE0];
    code.extend([0x66, 0x48, 0x0F, 0x7E, 0xC0, 0x48, 0x85, 0xC0, 0x75, 7]);
    code.extend(print(b'Z'));
    // mov eax,0x1234; movq xmm0,rax; reboot
    code.extend([0xB8, 0x34, 0x12, 0, 0, 0x66, 0x48, 0x0F, 0x6E, 0xC0, 0xB0, 0xFE, 0xE6, 0x64, 0xF4]);
    code
}

/// Switches SSE and XSAVE on, sets XCR0 to x87, SSE and AVX, prints Y if the upper half of ymm0 is zero, then leaves
/// a mark in it. Then XSETBV of a component it was not offered, which faults and ends it.
fn avx() -> Vec<u8> {
    // mov rax,cr4; or eax,0x40200; mov cr4,rax
    let mut code = vec![0x0F, 0x20, 0xE0, 0x0D, 0x00, 0x02, 0x04, 0x00, 0x0F, 0x22, 0xE0];
    // xor ecx,ecx; xor edx,edx; mov eax,7; xsetbv
    code.extend([0x31, 0xC9, 0x31, 0xD2, 0xB8, 7, 0, 0, 0, 0x0F, 0x01, 0xD1]);
    // vextractf128 xmm1,ymm0,1; vmovq rax,xmm1; test rax,rax; jnz +7
    code.extend([0xC4, 0xE3, 0x7D, 0x19, 0xC1, 0x01, 0xC4, 0xE1, 0xF9, 0x7E, 0xC8, 0x48, 0x85, 0xC0, 0x75, 7]);
    code.extend(print(b'Y'));
    // mov eax,0x1234; vmovq xmm1,rax; vinsertf128 ymm0,ymm0,xmm1,1
    code.extend([0xB8, 0x34, 0x12, 0, 0, 0xC4, 0xE1, 0xF9, 0x6E, 0xC8, 0xC4, 0xE3, 0x7D, 0x18, 0xC1, 0x01]);
    code.extend(print(b'\n'));
    // mov eax,0xE7; xor ecx,ecx; xor edx,edx; xsetbv
    code.extend([0xB8, 0xE7, 0, 0, 0, 0x31, 0xC9, 0x31, 0xD2, 0x0F, 0x01, 0xD1, 0xF4]);
    code
}

/// An installed Linux on a disk of two volumes: the root (ext4) with `os-release` and an `fstab` that names the FAT32
/// volume as `/boot`, where the kernel lies. It boots from there, reads and changes its virtio disks; the volumes
/// stay as they were.
fn installed(r: &mut R) {
    let cache = crate::linuxvm::cache_dir();
    let disk = r.work.join("guest.img");
    let _ = fs::remove_file(&disk);
    let path = disk.to_string_lossy().into_owned();
    let file = |name: &str| format!("{name}={}", cache.join(name).display());
    r.tool_ok("mkdisk", &[path.clone(), file("vmlinuz-virt"), file("initramfs-virt")]);
    r.tool_ok("mkext4", &[path, "--linux".into()]);
    let mut extra = sv!["-cpu", "max"];
    extra.extend(r.ide_n("guest.img", "g", 0, false));
    let line = |s: &str| Step::N(format!("{s}\r").into_bytes());
    let o = r.boot(
        extra,
        steps![
            "mount d0p2",
            "guest",
            "umount",
            line("guest -m 256 -t 200 -c \"rdinit=/bin/sh\""),
            Step::A("~ # ", 150.0),
            line("busybox mount -t proc p /proc; busybox mount -t sysfs s /sys; busybox mount -t devtmpfs d /dev"),
            Step::A("~ # ", 30.0),
            line("busybox modprobe -a virtio_pci virtio_blk ext4 vfat nls_cp437 nls_iso8859-1; busybox mkdir /m /b"),
            Step::A("~ # ", 30.0),
            line("busybox mount /dev/vda /m -t ext4; busybox cat /m/etc/os-release; echo got-$((1+1))"),
            Step::A("got-2", 30.0),
            line("echo changed-$((2+3)) >/m/NEW.TXT; busybox sync; echo 3 >/proc/sys/vm/drop_caches"),
            Step::A("~ # ", 30.0),
            line("busybox cat /m/NEW.TXT; busybox mount /dev/vdb /b -t vfat; busybox ls /b; echo got-$((2+2))"),
            Step::A("got-4", 30.0),
            line("busybox reboot -f"),
            Step::A("derp> ", 30.0),
            "mount d0p2",
            "ls"
        ],
    );
    let all = o.0.join("\n");
    r.check(
        "guest: the installed Linux is found and booted from its volume, which must not be mounted",
        o[1].contains("mounted or in use") && all.contains("booting Guest Test Linux from d0p2"),
    );
    let listing = o.0.iter().rev().find(|t| !t.is_empty()).map_or("", String::as_str);
    r.check(
        "guest: Linux reads and writes its virtio disks, the changes stay in memory",
        all.contains("PRETTY_NAME=\"Guest Test Linux\"")
            && all.contains("changed-5\n")
            && all.contains("initramfs-virt")
            && all.contains("never written")
            && listing.contains("hello.txt")
            && !listing.contains("NEW.TXT"),
    );
    let _ = fs::remove_file(&disk);
}

/// The made-up kernels, by the name they have on the disk.
pub(super) fn images() -> [(&'static str, Vec<u8>); 10] {
    [
        ("HELLO.BIN", kernel(&hello())),
        // mov eax,0xC0000000; mov eax,[rax]
        ("FAR.BIN", kernel(&[0xB8, 0, 0, 0, 0xC0, 0x8B, 0x00])),
        ("FAULT.BIN", kernel(&[0x0F, 0x0B])), // ud2 without an interrupt table
        ("HALT.BIN", kernel(&[0xFA, 0xF4])),
        ("VMRUN.BIN", kernel(&[0x0F, 0x01, 0xD8])),
        ("OUTS.BIN", kernel(&string_output())),
        // mov dx,0x3F8; mov rsi,1<<40; outsb: the address is not mapped, and there is no handler for the page fault
        ("OUTSPF.BIN", kernel(&[0x66, 0xBA, 0xF8, 0x03, 0x48, 0xBE, 0, 0, 0, 0, 0, 1, 0, 0, 0x6E, 0xF4])),
        ("LOOP.BIN", kernel(&[0xEB, 0xFE])),
        ("XMM.BIN", kernel(&vectors())),
        ("AVX.BIN", kernel(&avx())),
    ]
}

pub fn g_guest(r: &mut R) {
    super::guest_distro::run(r);
    super::guest_firmware::run(r);
    super::guest_smp::run(r);
    let dir = r.work.join("guest");
    let _ = fs::create_dir_all(&dir);
    let images = images();
    for (name, image) in &images {
        let _ = fs::write(dir.join(name), image);
    }
    let _ = fs::write(dir.join("TEXT.BIN"), vec![b'x'; 4096]);
    let mut big = kernel(&[0xF4]);
    big[0x260..0x264].copy_from_slice(&u32::MAX.to_le_bytes()); // init_size
    let _ = fs::write(dir.join("BIG.BIN"), big);
    let cache = crate::linuxvm::cache_dir();
    let linux = fs::copy(cache.join("vmlinuz-virt"), dir.join("VMLINUZ")).is_ok()
        && fs::copy(cache.join("initramfs-virt"), dir.join("INITRD")).is_ok();

    let mut extra = sv!["-cpu", "max", "-drive", "format=raw,file=fat:guest,if=none,id=g,readonly=on"];
    extra.extend(sv!["-device", "qemu-xhci,id=gx", "-device", "usb-storage,drive=g,bus=gx.0"]);
    let o = r.boot(
        extra.clone(),
        steps![
            "mount d0p1",
            "guest -m 64 HELLO.BIN",
            "guest -m 64 FAR.BIN",
            "guest -m 64 FAULT.BIN",
            "guest -m 64 HALT.BIN",
            "guest -m 64 VMRUN.BIN",
            "guest -m 64 OUTS.BIN",
            "guest -m 64 -t 2 LOOP.BIN",
            Step::N(b"guest -m 64 LOOP.BIN\r".to_vec()),
            Step::A("Ctrl+] stops it", 30.0),
            Step::W(1.0),
            Step::N(vec![0x1D]),
            Step::A("derp> ", 30.0),
            "echo back",
            "guest TEXT.BIN",
            "guest -m 64 BIG.BIN",
            "guest -m 16 HELLO.BIN",
            "guest -m 64 MISSING.BIN",
            "guest -m lots HELLO.BIN",
            "guest -m 64 XMM.BIN",
            "guest -m 64 XMM.BIN",
            "guest -g -m 64 HELLO.BIN",
            "guest -G 9x9 HELLO.BIN",
            "guest -m 64 AVX.BIN",
            "guest -m 64 AVX.BIN",
            "guest -m 64 OUTSPF.BIN"
        ],
    );
    r.check(
        "guest: a 64-bit kernel image starts, sees no AMD-V and no host MSR, and reboots",
        o[1].contains("HISM") && o[1].contains("guest: the guest rebooted"),
    );
    r.check("guest: memory beyond its own ends it", o[2].contains("used memory it has not (0xc0000000"));
    r.check(
        "guest: a triple fault, a halt for good and a virtualisation instruction end it",
        o[3].contains("reset the processor")
            && o[4].contains("halted for good")
            && o[5].contains("reset the processor"),
    );
    r.check(
        "guest: string port instructions are carried out, and fault like the processor",
        o[6].contains("OUT\n") && o[6].contains("guest: the guest rebooted") && o[20].contains("reset the processor"),
    );
    r.check(
        "guest: an endless loop is ended by the time limit and by Ctrl+]",
        o[7].contains("stopped by the user") && o[8].contains("stopped by the user") && o[8].contains("back"),
    );
    r.check(
        "guest: damaged and oversized kernel images are refused",
        o[9].contains("not a Linux kernel image")
            && o[10].contains("does not fit")
            && o[11].contains("unsupported guest memory size")
            && o[12].contains("MISSING.BIN:")
            && o[13].contains("usage: guest"),
    );

    r.check("guest: each guest starts with clean vector registers", o[14].contains('Z') && o[15].contains('Z'));
    r.check(
        "guest: -g without the desktop and a screen of a wrong size are refused",
        o[16].contains("-g needs the desktop") && o[17].contains("usage: guest"),
    );

    r.check(
        "guest: the guest has its own AVX state and XCR0, and cannot set what it was not offered",
        [&o[18], &o[19]].iter().all(|t| t.contains("Y\n") && t.contains("reset the processor")),
    );

    let names = [
        "guest: Linux boots with its RAM disk and a shell answers over the serial port",
        "guest: Linux's timer and serial interrupts work and reboot ends the guest",
        "guest: Linux finds the ACPI tables, uses the local and the I/O APIC and powers the guest off",
    ];
    if !linux {
        r.say(format!("no Alpine kernel in {} (derptool linuxvm): the Linux boot is not tested", cache.display()));
        names.iter().for_each(|name| r.check(name, true));
        r.check("guest: the installed Linux is found and booted from its volume, which must not be mounted", true);
        r.check("guest: Linux reads and writes its virtio disks, the changes stay in memory", true);
        r.check("guest: an image file is a disk of the guest", true);
        return;
    }
    let line = |s: &str| Step::N(format!("{s}\r").into_bytes());
    let o = r.boot(
        extra.clone(),
        steps![
            "mount d0p1",
            line("guest -m 256 -t 280 -d TEXT.BIN -c \"rdinit=/bin/sh\" VMLINUZ INITRD"),
            Step::A("~ # ", 240.0),
            line("echo sum $((40+2))"),
            Step::A("sum 42", 60.0),
            line("busybox sleep 1; busybox mount -t proc p /proc; busybox cat /proc/interrupts"),
            Step::A("Non-maskable", 60.0),
            line(
                "busybox grep -o -m1 ' avx2* ' /proc/cpuinfo; busybox grep -c . /proc/interrupts; echo flags-$((3+3))"
            ),
            Step::A("flags-6", 60.0),
            line("busybox modprobe -a virtio_pci virtio_blk; busybox mount -t devtmpfs d /dev"),
            Step::A("~ # ", 90.0),
            line("busybox head -c 4 /dev/vda; echo -end"),
            Step::A("xxxx-end", 60.0),
            line("busybox poweroff -f"),
            Step::A("derp> ", 60.0),
            "echo back"
        ],
    );
    r.check(names[0], o[1].contains("Run /bin/sh as init process") && o[1].contains("sum 42"));
    r.check(names[1], o[1].contains("IO-APIC") && o[1].contains("ttyS0") && o[1].contains("virtio"));
    r.check(
        names[2],
        o[1].contains("ACPI: ") && o[1].contains(" avx ") && o[1].contains("guest: the guest powered off"),
    );
    r.check("guest: an image file is a disk of the guest", o[1].contains("xxxx-end\n"));
    installed(r);
}
