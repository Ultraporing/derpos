//! Groups of devices: the DOS machine, sound, USB, removable media, network cards and the display.

use super::*;

pub const DOS: Group = Group {
    name: "dos",
    needs: 0,
    heavy: false,
    weight: 20,
    checks: &[
        "DOS: INT 21h prints text and ends with an exit code",
        "DOS: a file is read through INT 21h",
        "DOS: a missing program is reported",
        "DOS: timer interrupts reach a hooked INT 8 and wake a halted program",
        "DOS: a key press reaches a hooked INT 9 as scan code 30",
        "DOS: mode 13h is entered, drawn into and left again",
        "DOS: unchained VGA memory keeps four planes apart",
        "DOS: a file is created, written, closed and read back",
        "DOS: an XMS driver reports the extended memory",
        "DOS: a Sound Blaster DMA block ends with its interrupt",
        "DOS: a read behind the end of a file reads nothing",
        "DOS: the guest cannot drop the host's cache (INVD)",
        "DOS: a Sound Blaster 16 plays a 16-bit stereo block on DMA 5 and reports it",
        "DOS: the DPMI host switches a program to protected mode, serves INT 21h and INT 31h",
        "DOS: DPMI gives DOS memory and runs a real mode INT 21h call for the program",
        "DOS: an AdLib card is detected through its timer",
        "USB: a CD-ROM drive with 2048 byte blocks mounts as ISO 9660",
        "DOS: drive D: and MSCDEX give a program the files of a CD image",
        "ISO 9660: an image without partition table mounts and its file reads",
        "DOS: directories: mkdir, chdir, a file created in it, the current directory reported",
        "DOS: INT 13h reads sectors of the floppy (boot sector jump)",
        "DOS: drive A: gives a program the files of a floppy image",
        "DOS: a FAT12 floppy image without partition table mounts and its file reads",
        "DOS: EXEC starts a program and returns its exit code to the parent",
        "DOS: a batch file sets variables, takes parameters, runs a program, tests ERRORLEVEL, loops and calls",
        "DOS: run starts a batch file through the DOS machine",
        "DOS: run starts a .COM and an MZ .EXE of DOS in the DOS machine",
        "DOS: run refuses a damaged 16-bit Windows program (NE) and says so",
        "DOS: the rarer INT 21h functions answer (free disk space)",
        "DOS: expanded memory pages are mapped into the window and keep their contents",
        "DOS: text written straight to the screen memory is shown and kept as text",
        "DOS: a timer faster than the host tick (140 Hz) is delivered in full",
    ],
    run: g_dos,
};

pub const GUEST: Group = Group {
    name: "guest",
    needs: 0,
    heavy: false,
    weight: 60,
    checks: &[
        "guest: a 64-bit kernel image starts, sees no AMD-V and no host MSR, and reboots",
        "guest: memory beyond its own ends it",
        "guest: a triple fault, a halt for good, a virtualisation instruction and string port access end it",
        "guest: an endless loop is ended by the time limit and by Ctrl+]",
        "guest: damaged and oversized kernel images are refused",
        "guest: Linux boots with its RAM disk and a shell answers over the serial port",
        "guest: Linux's timer and serial interrupts work and reboot ends the guest",
    ],
    run: crate::regress::guest::g_guest,
};

pub const MEDIA: Group = Group {
    name: "media",
    needs: 0,
    heavy: false,
    weight: 30,
    checks: &[
        "media: the first disc mounts and its file reads",
        "media: a changed disc unmounts the old volume with a message, nothing of the old disc is read again",
        "media: the new disc mounts and shows its own file (no stale cache)",
        "media: eject unmounts, opens the tray and lsblk shows no medium",
        "media: a disc put in after an eject is found and mounts",
        "media: a disc taken out under a mounted volume gives a clear message and lsblk shows no medium",
        "media: eject of an unknown drive is refused and the shell goes on",
    ],
    run: g_media,
};

pub const USB: Group = Group {
    name: "usb",
    needs: 0,
    heavy: false,
    weight: 35,
    checks: &[
        "usb: keyboard, stick and a mouse behind two hubs are found",
        "usb: the stick behind the hub is a disk",
        "usb: a held key repeats on the keyboard behind the hub (N times)",
        "usb: a stick plugged in while running appears and mounts",
        "usb: a stick pulled out under its mounted volume unmounts it, the shell goes on",
        "usb: another stick in the same port mounts",
        "usb: after 18 more plug and pull cycles the next stick still appears and mounts",
    ],
    run: g_usb,
};

pub const DOS_DPMI: Group = Group {
    name: "dos-dpmi",
    needs: 0,
    heavy: false,
    weight: 3,
    checks: &[
        "DOS: a DPMI exception (division by zero) reaches the program's handler, which skips the instruction",
        "DOS: DPMI runs real mode procedures, interrupt handlers and EXEC (0300-0302)",
        "DOS: DPMI real mode calls work for a 32 bit program",
        "DOS: a DPMI real mode callback reaches its protected mode handler (0303, 0304)",
        "DOS: DPMI real mode callbacks work for a 32 bit program",
        "DOS: DPMI timer interrupts reach the handler of the other mode",
        "DOS: DPMI timer interrupts reach the handler of the other mode in a 32 bit program",
        "DOS: a VESA mode is set and its linear frame buffer mapped and drawn from protected mode",
        "DOS: a DPMI program started by EXEC ends in either mode and its parent goes on",
        "DOS: the VESA frame buffer works for a 32 bit program",
        "DOS: a file read into the window of a VESA mode lands in the bank it shows, edges too",
        "DOS: DPMI raw mode switches and state save procedures (0305, 0306)",
        "DOS: DPMI raw mode switches work for a 32 bit program",
        "DOS: VESA scan line length, display start, palette and protected mode interface",
        "DOS: VESA modes larger than the screen of the text console are not offered and refused",
    ],
    run: g_dos_dpmi,
};

pub const DOS_SOUND: Group = Group {
    name: "dos-sound",
    needs: 0,
    heavy: false,
    weight: 6,
    checks: &[
        "DOS: the PC speaker plays a 1000 Hz tone through the audio stream (N Hz, N s)",
        "DOS: an AdLib channel plays a 1000 Hz tone through the audio stream (N Hz, N s)",
        "DOS: the AdLib rhythm section plays a 1000 Hz tom-tom (N Hz, N s)",
        "DOS: a Sound Blaster DMA block is played through the audio stream",
        "DOS: Sound Blaster ADPCM of 4, 2.6 and 2 bits plays a 1000 Hz square wave (N Hz, N s)",
        "DOS: the mixer's FM volume silences the AdLib",
        "DOS: the Sound Blaster records from the microphone with `dos -m`",
        "DOS: without `dos -m` the Sound Blaster records silence and opens no microphone",
    ],
    run: g_dos_sound,
};

pub const SOUND: Group = Group {
    name: "sound",
    needs: PROGS | COPY,
    heavy: false,
    weight: 6,
    checks: &[
        "sound card found",
        "beep: 1000 Hz for 0.3 s (N Hz, N s)",
        "sound: played buffers raise the completion interrupt",
        "audio stream: 1000 Hz for 0.4 s through the ring buffer (N Hz, N s)",
        "bad beep arguments are reported",
        "play: WAV file (22.05 kHz mono) at 800 Hz for 0.4 s (N Hz, N s)",
        "missing sound file is reported",
        "sound: duplex codec lists an input",
        "record: 1 s from the microphone into a WAV file",
        "bad record arguments are reported",
        "winmm: buffers are done by event and callback, pause and reset",
        "winmm: a Windows program's 1000 Hz sound reaches the card (N Hz, N s)",
    ],
    run: g_sound,
};

pub const NET: Group = Group {
    name: "net",
    needs: PROGS | WEB,
    heavy: false,
    weight: 45,
    checks: &[
        "network card found",
        "address by DHCP",
        "ping gets answers",
        "web page over TCP",
        "large answer over TCP",
        "a server that trickles is given up",
        "two TCP connections at once",
        "sockets of a Linux program: TCP to a web server",
        "sockets of a Linux program: UDP datagrams",
        "sockets of a Linux program: no loopback, no server socket, bad arguments refused",
        "fetch: downloads a file",
        "fetch: follows a redirect",
        "fetch: errors are reported",
        "AVX registers survive task switches",
        "https: unknown CA is refused",
        "https: TLS 1.3 page with a trusted CA",
        "https: wrong host name is refused",
        "location: HTTPS answer applies only the chosen items and names the third party",
        "location: a certificate for another name is refused",
    ],
    run: g_net,
};

pub const NTP: Group = Group {
    name: "ntp",
    needs: 0,
    heavy: false,
    weight: 45,
    checks: &[
        "ntp: synchronises by itself after boot, server and offset shown",
        "ntp: the clock has the server's time",
        "ntp: a server is not asked twice within 64 s",
        "ntp: spoofed, kiss-o'-death, implausible and short answers are refused",
        "ntp: refused answers leave the clock alone",
        "ntp sync sets the clock from the server named",
        "ntp server: add, set, del with validation and the limit of four",
        "ntp auto off is shown",
        "settings save writes the boot partition",
        "settings survive a reboot (derpos.conf on the boot partition)",
    ],
    run: g_ntp,
};

pub const NET_CARDS: Group = Group {
    name: "net-cards",
    needs: WEB,
    heavy: false,
    weight: 26,
    checks: &[
        "e1000e: found, address by DHCP",
        "e1000e: ping and a 60 KB page over TCP",
        "e1000e: received frames raise its MSI message",
        "igb: found, address by DHCP",
        "igb: ping and a 60 KB page over TCP",
        "igb: received frames raise its MSI message",
        "rtl8139: found, address by DHCP",
        "rtl8139: ping and a 60 KB page over TCP",
        "usb-net: found as a USB Ethernet adapter, address by DHCP",
        "usb-net: ping and a 60 KB page over TCP",
    ],
    run: g_net_cards,
};

pub const NET_VIRTIO: Group = Group {
    name: "net-virtio",
    needs: WEB,
    heavy: false,
    weight: 14,
    checks: &[
        "virtio-net: received frames raise the interrupt",
        "virtio-net: found, address by DHCP",
        "virtio-net: ping and a 60 KB page over TCP",
    ],
    run: g_net_virtio,
};

pub const CPU_MODELS: Group = Group {
    name: "cpu-models",
    needs: 0,
    heavy: false,
    weight: 30,
    checks: &[
        "cpu core2duo: cpuinfo names what is saved and used",
        "cpu core2duo: the self tests pass",
        "cpu max: cpuinfo names what is saved and used",
        "cpu max: the self tests pass",
    ],
    run: g_cpu_models,
};

pub const DISPLAY_VIRTIO: Group = Group {
    name: "display-virtio",
    needs: 0,
    heavy: false,
    weight: 40,
    checks: &[
        "virtio-gpu: the driver takes the screen from the firmware",
        "virtio-gpu: answers raise its MSI-X interrupt",
        "virtio-gpu: the desktop renders through it and changes to 1024x768 at run time",
        "virtio-gpu: text mode after the desktop keeps the new size",
        "virtio-gpu: starts without a firmware framebuffer (virtio-gpu-pci) and shows the desktop",
        "virtio-gpu: Settings > Display sets another size at once",
        "virtio-gpu: a size from Settings goes back after 15 s unless Keep resolution is clicked",
        "virtio-gpu: without the device the firmware framebuffer is used and the mode stays",
        "virtio-gpu: every screen of the device is listed (max_outputs=2)",
        "standard VGA: the size changes at run time, on the desktop and in text mode",
        "bochs-display: the size changes at run time, on the desktop and in text mode",
        "standard VGA: a size from Settings goes back after 15 s unless kept",
    ],
    run: g_display_virtio,
};
