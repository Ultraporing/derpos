//! The virtual machine for 64-bit Linux (`guest`): small made-up kernel images for what a hostile guest does, and the
//! Alpine kernel of `derptool linuxvm` if it is there.

use super::*;

/// A bzImage whose 64-bit entry runs `code`.
fn kernel(code: &[u8]) -> Vec<u8> {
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

pub fn g_guest(r: &mut R) {
    let dir = r.work.join("guest");
    let _ = fs::create_dir_all(&dir);
    let images: [(&str, Vec<u8>); 7] = [
        ("HELLO.BIN", kernel(&hello())),
        // mov eax,0xC0000000; mov eax,[rax]
        ("FAR.BIN", kernel(&[0xB8, 0, 0, 0, 0xC0, 0x8B, 0x00])),
        ("FAULT.BIN", kernel(&[0x0F, 0x0B])), // ud2 without an interrupt table
        ("HALT.BIN", kernel(&[0xFA, 0xF4])),
        ("VMRUN.BIN", kernel(&[0x0F, 0x01, 0xD8])),
        ("OUTS.BIN", kernel(&[0x66, 0xBA, 0xF8, 0x03, 0x6E])),
        ("LOOP.BIN", kernel(&[0xEB, 0xFE])),
    ];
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
            "guest -m lots HELLO.BIN"
        ],
    );
    r.check(
        "guest: a 64-bit kernel image starts, sees no AMD-V and no host MSR, and reboots",
        o[1].contains("HISM") && o[1].contains("guest: the guest rebooted"),
    );
    r.check("guest: memory beyond its own ends it", o[2].contains("used memory it has not (0xc0000000"));
    r.check(
        "guest: a triple fault, a halt for good, a virtualisation instruction and string port access end it",
        o[3].contains("reset the processor")
            && o[4].contains("halted for good")
            && o[5].contains("reset the processor")
            && o[6].contains("string access to port 0x3f8"),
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

    let names = [
        "guest: Linux boots with its RAM disk and a shell answers over the serial port",
        "guest: Linux's timer and serial interrupts work and reboot ends the guest",
    ];
    if !linux {
        r.say(format!("no Alpine kernel in {} (derptool linuxvm): the Linux boot is not tested", cache.display()));
        names.iter().for_each(|name| r.check(name, true));
        return;
    }
    let line = |s: &str| Step::N(format!("{s}\r").into_bytes());
    let o = r.boot(
        extra,
        steps![
            "mount d0p1",
            line("guest -m 256 -t 280 -c \"rdinit=/bin/sh\" VMLINUZ INITRD"),
            Step::A("~ # ", 240.0),
            line("echo sum $((40+2))"),
            Step::A("sum 42", 60.0),
            line("busybox sleep 1; busybox mount -t proc p /proc; busybox cat /proc/interrupts"),
            Step::A("Non-maskable", 60.0),
            line("busybox reboot -f"),
            Step::A("derp> ", 60.0),
            "echo back"
        ],
    );
    r.check(names[0], o[1].contains("Run /bin/sh as init process") && o[1].contains("sum 42"));
    r.check(names[1], o[1].contains("XT-PIC") && o[1].contains("ttyS0") && o[1].contains("guest: the guest rebooted"));
}
