//! DOS programs in a real mode guest (`dos` command, kernel/src/vm/dos).

use super::*;

/// Two tiny programs: the first prints a string through INT 21h and exits with 7, the second reads HELLO.TXT through
/// INT 21h and prints it.
const T1: &[u8] = b"\xB4\x09\xBA\x0C\x01\xCD\x21\xB8\x07\x4C\xCD\x21Hello from DOS$";
const T2: &[u8] =
    b"\xB4\x3D\xB0\x00\xBA\x2D\x01\xCD\x21\x72\x1D\x89\xC3\xB4\x3F\xB9\x14\x00\xBA\x37\x01\xCD\x21\x89\xC1\xBB\x01\
\x00\xB4\x40\xBA\x37\x01\xCD\x21\xB8\x00\x4C\xCD\x21\xB8\x01\x4C\xCD\x21HELLO.TXT\x00";

/// Hooks INT 8, waits with `sti; hlt` until five ticks came, prints a text.
const T3: &[u8] =
    b"\xB8\x08\x25\xBA\x1D\x01\xCD\x21\xFB\xF4\x83\x3E\x26\x01\x05\x72\xF8\xB4\x09\xBA\x28\x01\xCD\x21\xB8\x00\
\x4C\xCD\x21\xFF\x06\x26\x01\xB0\x20\xE6\x20\xCF\x00\x00Timer ticks arrived$";
/// Hooks INT 9, waits for a key press and exits with its scan code (read from port 60h).
const T4: &[u8] =
    b"\xB8\x09\x25\xBA\x18\x01\xCD\x21\xFB\xF4\x80\x3E\x26\x01\x00\x74\xF8\xA0\x26\x01\xB4\x4C\xCD\x21\xE4\x60\
\xA8\x80\x75\x03\xA2\x26\x01\xB0\x20\xE6\x20\xCF\x00";

/// Mode 13h, fills the screen, waits for a key, back to text mode.
const T6: &[u8] = b"\xB8\x13\x00\xCD\x10\xB8\x00\xA0\x8E\xC0\x31\xFF\xB9\x00\xFA\xB0\x04\xFC\xF3\xAA\xB4\x00\xCD\x16\xB8\x03\x00\xCD\x10\xB8\x00\x4C\xCD\x21";
/// Unchained VGA: writes 1 to plane 0 and 2 to plane 1 at the same address, reads plane 0 back, exits with it.
const T7: &[u8] = b"\xB8\x13\x00\xCD\x10\xBA\xC4\x03\xB8\x04\x06\xEF\xB8\x00\xA0\x8E\xC0\xB8\x02\x01\xEF\x26\xC6\x06\x00\x00\x01\xB8\x02\x02\xEF\x26\xC6\x06\x00\x00\x02\xB8\x02\x01\xEF\x26\xA0\x00\x00\xB4\x4C\xCD\x21";
/// PIT at 140 Hz, counts the interrupts for one second (by the BIOS tick counter), exits with count / 8: 17.
const T8: &[u8] = b"\xB8\x00\x00\x8E\xC0\x26\xC7\x06\x20\x00\x48\x01\x26\x8C\x0E\x22\x00\xB0\x36\xE6\x43\xB0\x35\xE6\x40\xB0\x21\xE6\x40\xFB\xB8\x40\x00\x8E\xD8\xA1\x6C\x00\x89\xC3\xA1\x6C\x00\x39\xD8\x74\xF9\x89\xC3\xA1\x6C\x00\x29\xD8\x83\xF8\x12\x72\xF6\x0E\x1F\xA1\x52\x01\xB1\x03\xD3\xE8\xB4\x4C\xCD\x21\x2E\xFF\x06\x52\x01\xB0\x20\xE6\x20\xCF\x00\x00";
/// INT 33h: resets the driver, waits for mouse movement (function 0Bh), exits with 11.
const T9: &[u8] = b"\xB8\x00\x00\xCD\x33\xB8\x0B\x00\xCD\x33\x09\xD1\x74\xF7\xB4\x4C\xCD\x21";
/// Creates OUT.TXT, writes HELLO, closes it, opens it again, reads and prints it.
const T10: &[u8] = b"\xB4\x3C\x31\xC9\xBA\x3E\x01\xCD\x21\x89\xC3\xB4\x40\xB9\x05\x00\xBA\x46\x01\xCD\x21\xB4\x3E\xCD\x21\xB8\x00\x3D\xBA\x3E\x01\xCD\x21\x89\xC3\xB4\x3F\xB9\x05\x00\xBA\x4B\x01\xCD\x21\xC6\x06\x50\x01\x24\xB4\x09\xBA\x4B\x01\xCD\x21\xB8\x00\x4C\xCD\x21\x4F\x55\x54\x2E\x54\x58\x54\x00\x48\x45\x4C\x4C\x4F\x00\x00\x00\x00\x00\x00\x00";
/// Finds the XMS driver (INT 2Fh 4310h), asks for the free memory (08h) and exits with the high byte of its KiB: 127.
const T11: &[u8] = b"\xB8\x10\x43\xCD\x2F\x89\x1E\x19\x01\x8C\x06\x1B\x01\xB4\x08\xFF\x1E\x19\x01\x88\xF0\xB4\x4C\xCD\x21\x00\x00\x00\x00";
/// Writes "OK" straight into the text screen memory (B800:0000), waits for a key, exits.
const T12: &[u8] =
    b"\xB8\x00\xB8\x8E\xC0\x26\xC7\x06\x00\x00\x4F\x1F\x26\xC7\x06\x02\x00\x4B\x1E\xB4\x00\xCD\x16\xB8\x00\x4C\xCD\x21";
/// EMS: allocates 2 pages, writes 5Ah into page 0 and 6Bh into page 1 through the same window, reads page 0 again: 90.
const T13: &[u8] = b"\xB4\x43\xBB\x02\x00\xCD\x67\xB8\x00\x44\x31\xDB\xCD\x67\xB8\x00\xE0\x8E\xC0\x26\xC6\x06\x00\x00\x5A\xB8\x00\x44\xBB\x01\x00\xCD\x67\x26\xC6\x06\x00\x00\x6B\xB8\x00\x44\x31\xDB\xCD\x67\x26\xA0\x00\x00\xB4\x4C\xCD\x21";
/// Free disk space (INT 21h 36h): AX = sectors per cluster = 4, which becomes the exit code.
const T14: &[u8] = b"\xB4\x36\xB2\x00\xCD\x21\xB4\x4C\xCD\x21";
/// EXEC: shrinks its memory, starts T1.COM (exit code 7) with INT 21h 4Bh, asks 4Dh for the code and exits with it.
const T15: &[u8] = b"\xB4\x4A\xBB\x00\x10\xCD\x21\x8C\x0E\x2A\x01\xB8\x00\x4B\xBA\x40\x01\xBB\x26\x01\xCD\x21\xB4\x4D\xCD\x21\xB4\x4C\xCD\x21\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x80\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x54\x31\x2E\x43\x4F\x4D\x00";
/// Opens A:HELLO.COM, reads one byte and exits with it.
const T16: &[u8] = b"\xB8\x00\x3D\xBA\x20\x01\xCD\x21\x89\xC3\xB4\x3F\xB9\x01\x00\xBA\x30\x01\xCD\x21\xA0\x30\x01\xB4\x4C\xCD\x21\x00\x00\x00\x00\x00\x41\x3A\x48\x45\x4C\x4C\x4F\x2E\x43\x4F\x4D\x00\x00\x00\x00\x00\x00";
/// INT 13h: reads sector 0 of drive A: and exits with its first byte (EBh, the jump of the boot sector).
const T17: &[u8] = b"\xB8\x01\x02\xB9\x01\x00\xBA\x00\x00\xBB\x30\x01\xCD\x13\xA0\x30\x01\xB4\x4C\xCD\x21\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00";
/// Directories: mkdir SUB, chdir SUB, creates X.TXT there, asks for the current directory and exits with its first letter (S = 83).
const T18: &[u8] = b"\xB4\x39\xBA\x40\x01\xCD\x21\xB4\x3B\xBA\x40\x01\xCD\x21\xB4\x3C\x31\xC9\xBA\x48\x01\xCD\x21\xB4\x47\x31\xD2\xBE\x60\x01\xCD\x21\xA0\x60\x01\xB4\x4C\xCD\x21\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x53\x55\x42\x00\x00\x00\x00\x00\x58\x2E\x54\x58\x54\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00";
/// MSCDEX: INT 2Fh 1500h (one CD drive) plus the first byte of D:HELLO.TXT ('H' = 72): exit code 73.
const T19: &[u8] = b"\xB8\x00\x15\x31\xDB\xCD\x2F\x88\x1E\x70\x01\xB8\x00\x3D\xBA\x40\x01\xCD\x21\x89\xC3\xB4\x3F\xB9\x01\x00\xBA\x50\x01\xCD\x21\xA0\x50\x01\x02\x06\x70\x01\xB4\x4C\xCD\x21\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x44\x3A\x48\x45\x4C\x4C\x4F\x2E\x54\x58\x54\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00";
/// AdLib detection: timer 1 of the OPL2 overflows (status C0h): exit code 192.
const T21: &[u8] = b"\xBA\x88\x03\xB0\x04\xEE\x42\xB0\x60\xEE\x4A\xB0\x04\xEE\x42\xB0\x80\xEE\x4A\xEC\x24\xE0\x88\xC3\xB0\x02\xEE\x42\xB0\xFF\xEE\x4A\xB0\x04\xEE\x42\xB0\x21\xEE\x4A\xB9\x00\x10\xEC\xE2\xFD\x24\xE0\x88\xC7\xB0\x04\xEE\x42\xB0\x60\xEE\x4A\xB0\x04\xEE\x42\xB0\x80\xEE\x4A\x84\xDB\x75\x06\x88\xF8\xB4\x4C\xCD\x21\xB8\x01\x4C\xCD\x21";
/// Sound Blaster: resets the DSP, plays 256 bytes by DMA (INT 0Fh handler = IRQ 7) and waits for the end-of-block interrupt: exit code 5.
/// DPMI: finds the host (INT 2Fh 1687h), switches to protected mode, prints, makes a descriptor with INT 31h, uses it, ends: exit code 7 (3 without the host).
/// DPMI: DOS memory (INT 31h 0100) written from protected mode, then INT 21h AH=09 through a real mode call (0300): prints OK, exit code 9.
const T25: &[u8] = b"\xBB\x00\x10\xB4\x4A\xCD\x21\xB8\x87\x16\xCD\x2F\x85\xC0\x75\x64\x89\x3E\xF0\x01\x8C\x06\xF2\x01\x31\xC0\xFF\x1E\xF0\x01\xB8\x00\x01\xBB\x10\x00\xCD\x31\x72\x47\xA3\xF6\x01\x8E\xC2\x26\xC6\x06\x00\x00\x4F\x26\xC6\x06\x01\x00\x4B\x26\xC6\x06\x02\x00\x0D\x26\xC6\x06\x03\x00\x0A\x26\xC6\x06\x04\x00\x24\xC7\x06\x1C\x02\x00\x09\xA1\xF6\x01\xA3\x24\x02\x8C\xD8\x8E\xC0\xBF\x00\x02\xB8\x00\x03\xBB\x21\x00\x31\xC9\xCD\x31\x72\x05\xB8\x09\x4C\xCD\x21\xB8\x02\x4C\xCD\x21\xB8\x03\x4C\xCD\x21\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00";
const T24: &[u8] = b"\xB8\x87\x16\xCD\x2F\x85\xC0\x75\x69\x89\x3E\xF0\x01\x8C\x06\xF2\x01\x31\xC0\xFF\x1E\xF0\x01\xBA\xF8\x01\xB4\x09\xCD\x21\xB8\x00\x04\xCD\x31\x72\x48\x3D\x5A\x00\x75\x43\xB8\x00\x00\xB9\x01\x00\xCD\x31\x72\x39\x89\xC3\xB8\x07\x00\xB9\x01\x00\x31\xD2\xCD\x31\x72\x2B\xB8\x08\x00\x31\xC9\xBA\xFF\x0F\xCD\x31\x72\x1F\xB8\x09\x00\xB9\x92\x00\xCD\x31\x72\x15\x8E\xC3\x26\xC6\x06\x00\x00\x5A\x26\x80\x3E\x00\x00\x5A\x75\x05\xB8\x07\x4C\xCD\x21\xB8\x02\x4C\xCD\x21\xB8\x03\x4C\xCD\x21\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x44\x50\x4D\x49\x20\x6F\x6B\x0D\x0A\x24";
const T23: &[u8] = b"\x31\xC0\x8E\xC0\x26\xC7\x06\x3C\x00\x00\x02\x8C\xC8\x26\xA3\x3E\x00\x0E\x07\xE4\x21\x24\x7F\xE6\x21\xBA\x26\x02\xB0\x01\xEE\xB0\x00\xEE\xBA\x2A\x02\xEC\x3C\xAA\x74\x05\xB8\x02\x4C\xCD\x21\xBA\x2C\x02\xB0\xD1\xEE\xFC\xB9\x00\x01\xB8\xA0\x60\xBF\x00\x04\xF3\xAB\x8C\xCB\x89\xD8\xB1\x0C\xD3\xEB\xB1\x04\xD3\xE0\x05\x00\x04\x80\xD3\x00\xB0\x05\xE6\x0A\xB0\x00\xE6\x0C\xB0\x49\xE6\x0B\xE6\x02\x8A\xC4\xE6\x02\x8A\xC3\xE6\x83\xB0\xFF\xE6\x03\xB0\x00\xE6\x03\xB0\x01\xE6\x0A\xBA\x2C\x02\xB0\x40\xEE\xB0\xCE\xEE\xB0\x14\xEE\xB0\xFF\xEE\xB0\x00\xEE\xFB\xF4\x80\x3E\x00\x05\x00\x74\xF8\xA0\x00\x05\xB4\x4C\xCD\x21\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x50\xC6\x06\x00\x05\x05\xBA\x2E\x02\xEC\xB0\x20\xE6\x20\x58\xCF";
/// Sound Blaster 16: DSP version 4.05, the mixer's IRQ 7 and DMA 1+5, a 16-bit stereo block on DMA channel 5
/// at 22050 Hz (41h, B0h) whose interrupt shows as 16-bit in mixer register 82h and is acknowledged at 22Fh: exit
/// code 16 (2 no DSP, 3 version, 4 mixer, 6 wrong interrupt source). Source: tools/derptool/src/regress/t26.s.
const T26: &[u8] = b"\x31\xc0\x8e\xc0\xbb\xf9\x01\x26\x89\x1e\x3c\x00\x26\x8c\x0e\x3e\x00\x0e\x07\xc6\x06\x00\x05\x00\xe4\x21\x24\x7f\xe6\x21\xba\x26\x02\xb0\x01\xee\xb0\x00\xee\xba\x2a\x02\xec\xb4\x02\x3c\xaa\x0f\x85\xc0\x00\xba\x2c\x02\xb0\xe1\xee\xba\x2a\x02\xec\xb4\x03\x3c\x04\x0f\x85\xae\x00\xec\x3c\x05\x0f\x85\xa7\x00\xba\x24\x02\xb0\x80\xee\x42\xec\xb4\x04\x3c\x04\x0f\x85\x97\x00\x4a\xb0\x81\xee\x42\xec\x3c\x22\x0f\x85\x8b\x00\xba\x2c\x02\xb0\xd1\xee\xfc\xbf\x00\x06\xb9\x20\x00\xb8\x00\x30\xab\x31\xc0\xab\xe2\xf7\x8c\xc8\x89\xc2\xc1\xe0\x04\xc1\xea\x0c\x05\x00\x06\x83\xd2\x00\x89\xc3\xd1\xeb\xf6\xc2\x01\x74\x04\x81\xcb\x00\x80\x80\xe2\xfe\x88\xd1\xb0\x05\xe6\xd4\xe6\xd8\xb0\x49\xe6\xd6\x88\xd8\xe6\xc4\x88\xf8\xe6\xc4\x88\xc8\xe6\x8b\xb0\x3f\xe6\xc6\xb0\x00\xe6\xc6\xb0\x01\xe6\xd4\xba\x2c\x02\xb0\x41\xee\xb0\x56\xee\xb0\x22\xee\xb0\xb0\xee\xb0\x30\xee\xb0\x3f\xee\xb0\x00\xee\xfb\xf4\x80\x3e\x00\x05\x00\x74\xf8\xa0\x01\x05\x24\x03\xb4\x06\x3c\x02\x75\x05\xb8\x10\x4c\xcd\x21\x88\xe0\xb4\x4c\xcd\x21\x50\x52\xba\x24\x02\xb0\x82\xee\x42\xec\x2e\xa2\x01\x05\x2e\xc6\x06\x00\x05\x01\xba\x2f\x02\xec\xb0\x20\xe6\x20\x5a\x58\xcf";
/// AdLib rhythm mode: a 1000 Hz tom-tom keyed only through register BDh, about 0.5 s: exit code 27. Source: t27.s.
const T27: &[u8] = b"\xbe\x00\x00\xbb\x42\x01\x8b\x00\x3c\x00\x74\x08\xe8\x21\x00\x83\xc6\x02\xeb\xef\xb4\x00\xcd\x1a\x89\xd3\xb4\x00\xcd\x1a\x29\xda\x83\xfa\x09\x72\xf5\xb8\xbd\x20\xe8\x05\x00\xb8\x1b\x4c\xcd\x21\xba\x88\x03\xee\xec\xec\x42\x88\xe0\xee\x4a\xb9\x23\x00\xec\xe2\xfd\xc3\x01\x20\x32\x01\x52\x00\x72\xf0\x92\x0f\xa8\x93\xb8\x16\xbd\x24\x00\x00";
const T5: &[u8] = b"\xB8\x13\x00\xCD\x10\xB8\x00\xA0\x8E\xC0\x26\xC6\x06\x00\x00\x05\xB8\x03\x00\xCD\x10\xB4\x09\xBA\x21\x01\xCD\x21\xB8\x00\x4C\xCD\x21VGA ok$";

/// A 1.44 MB FAT12 floppy image without partition table, holding one file in the root directory.
fn floppy_image(name: &[u8; 11], data: &[u8]) -> Vec<u8> {
    let mut img = vec![0u8; 1_474_560];
    img[0..3].copy_from_slice(&[0xEB, 0x3C, 0x90]);
    img[3..11].copy_from_slice(b"MSDOS5.0");
    let fields: [(usize, &[u8]); 9] = [
        (11, &512u16.to_le_bytes()),
        (13, &[1]),
        (14, &1u16.to_le_bytes()),
        (16, &[2]),
        (17, &224u16.to_le_bytes()),
        (19, &2880u16.to_le_bytes()),
        (21, &[0xF0]),
        (22, &9u16.to_le_bytes()),
        (24, &18u16.to_le_bytes()),
    ];
    for (at, bytes) in fields {
        img[at..at + bytes.len()].copy_from_slice(bytes);
    }
    img[26] = 2; // heads
    img[510..512].copy_from_slice(&[0x55, 0xAA]);
    for copy in 0..2 {
        let fat = 512 + copy * 9 * 512;
        img[fat..fat + 6].copy_from_slice(&[0xF0, 0xFF, 0xFF, 0xFF, 0x0F, 0x00]); // media, end, cluster 2 ends
    }
    let root = 512 * 19;
    img[root..root + 11].copy_from_slice(name);
    img[root + 11] = 0x20;
    img[root + 26..root + 28].copy_from_slice(&2u16.to_le_bytes());
    img[root + 28..root + 32].copy_from_slice(&(data.len() as u32).to_le_bytes());
    let start = 512 * (19 + 14);
    img[start..start + data.len()].copy_from_slice(data);
    img
}

/// A tiny ISO 9660 image (no Joliet): HELLO.TXT in the root directory.
pub fn iso_image(data: &[u8]) -> Vec<u8> {
    let mut img = vec![0u8; 2048 * 24];
    let both32 = |img: &mut [u8], at: usize, v: u32| {
        img[at..at + 4].copy_from_slice(&v.to_le_bytes());
        img[at + 4..at + 8].copy_from_slice(&v.to_be_bytes());
    };
    let record = |img: &mut [u8], at: usize, name: &[u8], extent: u32, size: u32| -> usize {
        let length = (33 + name.len() + 1) & !1;
        img[at] = length as u8;
        both32(img, at + 2, extent);
        both32(img, at + 10, size);
        img[at + 32] = name.len() as u8;
        img[at + 33..at + 33 + name.len()].copy_from_slice(name);
        length
    };
    let pvd = 2048 * 16;
    img[pvd] = 1;
    img[pvd + 1..pvd + 6].copy_from_slice(b"CD001");
    img[pvd + 6] = 1;
    both32(&mut img, pvd + 80, 24);
    img[pvd + 128..pvd + 130].copy_from_slice(&2048u16.to_le_bytes());
    img[pvd + 130..pvd + 132].copy_from_slice(&2048u16.to_be_bytes());
    record(&mut img, pvd + 156, &[0], 18, 2048);
    let end = 2048 * 17;
    img[end] = 255;
    img[end + 1..end + 6].copy_from_slice(b"CD001");
    let mut at = 2048 * 18;
    at += record(&mut img, at, &[0], 18, 2048);
    at += record(&mut img, at, &[1], 18, 2048);
    record(&mut img, at, b"HELLO.TXT;1", 19, data.len() as u32);
    img[2048 * 19..2048 * 19 + data.len()].copy_from_slice(data);
    img
}

/// Opens HELLO.TXT, seeks behind its end and reads one byte: nothing is read, exit code 33.
const T28: &[u8] = b"\xB8\x00\x3D\xBA\x24\x01\xCD\x21\x89\xC3\xB8\x00\x42\x31\xC9\xBA\x64\x00\xCD\x21\xB4\x3F\xB9\x01\x00\xBA\x2E\x01\xCD\x21\x04\x21\xB4\x4C\xCD\x21HELLO.TXT\x00";
/// INVD throws the cache of the whole machine away: the guest is ended, not run on to its exit code 5.
const T29: &[u8] = b"\x0F\x08\xB8\x05\x4C\xCD\x21";

/// An MZ `.EXE` of DOS (32 byte header, 29 byte module): prints a text and exits with 7, like T1.
const EXE1: &[u8] =
    b"MZ\x3D\x00\x01\x00\x00\x00\x02\x00\x00\x00\xFF\xFF\x00\x00\x00\x01\x00\x00\x00\x00\x00\x00\x1C\x00\
\x00\x00\x00\x00\x00\x00\x0E\x1F\xB4\x09\xBA\x0E\x00\xCD\x21\xB8\x07\x4C\xCD\x21Hello from DOS$";

/// An MZ file with an NE header at 0x40: a 16-bit Windows program.
fn ne_exe() -> Vec<u8> {
    let mut v = vec![0u8; 0x44];
    v[..2].copy_from_slice(b"MZ");
    v[0x3C] = 0x40;
    v[0x40..0x42].copy_from_slice(b"NE");
    v
}

pub fn g_dos(r: &mut R) {
    let (exe1, ne) = (r.work.join("h.exe"), r.work.join("w16.exe"));
    let _ = fs::write(&exe1, EXE1);
    let _ = fs::write(&ne, ne_exe());
    let (t28, t29) = (r.work.join("t28.com"), r.work.join("t29.com"));
    let _ = fs::write(&t28, T28);
    let _ = fs::write(&t29, T29);
    let (t1, t2, hello) = (r.work.join("t1.com"), r.work.join("t2.com"), r.work.join("hello.txt"));
    let _ = fs::write(&t1, T1);
    let _ = fs::write(&t2, T2);
    let (t3, t4) = (r.work.join("t3.com"), r.work.join("t4.com"));
    let _ = fs::write(&t3, T3);
    let _ = fs::write(&t4, T4);
    let t5 = r.work.join("t5.com");
    let _ = fs::write(&t5, T5);
    let t7 = r.work.join("t7.com");
    let _ = fs::write(&t7, T7);
    let t10 = r.work.join("t10.com");
    let _ = fs::write(&t10, T10);
    let t11 = r.work.join("t11.com");
    let _ = fs::write(&t11, T11);
    let t12 = r.work.join("t12.com");
    let _ = fs::write(&t12, T12);
    let t13 = r.work.join("t13.com");
    let _ = fs::write(&t13, T13);
    let t14 = r.work.join("t14.com");
    let _ = fs::write(&t14, T14);
    let t15 = r.work.join("t15.com");
    let _ = fs::write(&t15, T15);
    let t16 = r.work.join("t16.com");
    let _ = fs::write(&t16, T16);
    let t17 = r.work.join("t17.com");
    let _ = fs::write(&t17, T17);
    let t18 = r.work.join("t18.com");
    let _ = fs::write(&t18, T18);
    let t19 = r.work.join("t19.com");
    let _ = fs::write(&t19, T19);
    let t21 = r.work.join("t21.com");
    let _ = fs::write(&t21, T21);
    let t23 = r.work.join("t23.com");
    let _ = fs::write(&t23, T23);
    let t24 = r.work.join("t24.com");
    let _ = fs::write(&t24, T24);
    let t25 = r.work.join("t25.com");
    let _ = fs::write(&t25, T25);
    let t26 = r.work.join("t26.com");
    let _ = fs::write(&t26, T26);
    let t8 = r.work.join("t8.com");
    let _ = fs::write(&t8, T8);
    let _ = fs::write(&hello, "Hello from FAT32!\n");
    let image = r.work.join("dos.img");
    let _ = fs::remove_file(&image);
    r.tool_ok(
        "mkdisk",
        &[
            s_(&image),
            format!("T1.COM={}", t1.display()),
            format!("T2.COM={}", t2.display()),
            format!("T3.COM={}", t3.display()),
            format!("T4.COM={}", t4.display()),
            format!("T5.COM={}", t5.display()),
            format!("T7.COM={}", t7.display()),
            format!("T8.COM={}", t8.display()),
            format!("T10.COM={}", t10.display()),
            format!("T11.COM={}", t11.display()),
            format!("T12.COM={}", t12.display()),
            format!("T13.COM={}", t13.display()),
            format!("T14.COM={}", t14.display()),
            format!("T15.COM={}", t15.display()),
            format!("T16.COM={}", t16.display()),
            format!("T17.COM={}", t17.display()),
            format!("T18.COM={}", t18.display()),
            format!("T19.COM={}", t19.display()),
            format!("T21.COM={}", t21.display()),
            format!("T23.COM={}", t23.display()),
            format!("T24.COM={}", t24.display()),
            format!("T25.COM={}", t25.display()),
            format!("T26.COM={}", t26.display()),
            format!("HELLO.TXT={}", hello.display()),
            format!("T28.COM={}", t28.display()),
            format!("T29.COM={}", t29.display()),
            format!("H.EXE={}", exe1.display()),
            format!("W16.EXE={}", ne.display()),
        ],
    );
    let _ = fs::write(r.work.join("floppy.img"), floppy_image(b"HELLO   COM", T1));
    let _ = fs::write(r.work.join("iso.img"), iso_image(b"Hello from ISO 9660\n"));
    let mut disk = r.ide("dos.img", false);
    disk.extend(r.ide_n("floppy.img", "f", 2, true));
    disk.extend(r.ide_n("iso.img", "i", 3, true));
    disk.extend(sv!["-cpu", "max"]);
    let o = r.boot(
        disk.clone(),
        steps![
            "virt",
            "mount d0p1",
            "dos T1.COM",
            "dos T2.COM",
            "dos NOPE.COM",
            "dos T3.COM",
            Step::N(b"dos T4.COM\r".to_vec()),
            Step::W(2.0),
            Step::N(b"a".to_vec()),
            Step::U("exit code 30", 20.0),
            "echo done",
            "dos T5.COM",
            "dos T7.COM",
            "dos T8.COM",
            "umount",
            "mount d0p1 -w",
            "dos T10.COM",
            "dos T11.COM",
            Step::N(b"dos T12.COM\r".to_vec()),
            Step::W(2.0),
            Step::N(b"a".to_vec()),
            Step::U("OK", 20.0),
            "echo text-done",
            "dos T13.COM",
            "dos T14.COM",
            "dos T15.COM",
            "dos T18.COM",
            "ls SUB",
            "umount",
            "mount d1p1",
            "cat HELLO.COM",
            "mount d0p1",
            "dos -a d1p1 T16.COM",
            "dos -a d1p1 T17.COM",
            "mount d2p1",
            "cat HELLO.TXT",
            "mount d0p1",
            "dos -d d2p1 T19.COM",
            "dos T21.COM",
            "dos T23.COM",
            "dos -p T24.COM",
            "dos T24.COM",
            "dos -p T25.COM",
            "dos T26.COM",
            "dos T28.COM",
            "dos T29.COM"
        ],
    );
    // without AMD-V (the host's QEMU does not offer it) there is nothing to run
    let skip = !o[0].contains("nested paging: yes");
    r.check(
        "DOS: INT 21h prints text and ends with an exit code",
        skip || o[2].contains("Hello from DOS") && o[2].contains("exit code 7"),
    );
    r.check("DOS: a file is read through INT 21h", skip || o[3].contains("Hello from FAT32!"));
    r.check("DOS: a missing program is reported", skip || o[4].contains("NOPE.COM"));
    r.check(
        "DOS: timer interrupts reach a hooked INT 8 and wake a halted program",
        skip || o[5].contains("Timer ticks arrived"),
    );
    r.check("DOS: mode 13h is entered, drawn into and left again", skip || o[7].contains("VGA ok"));
    r.check("DOS: unchained VGA memory keeps four planes apart", skip || o[8].contains("exit code 1"));
    r.check(
        "DOS: a timer faster than the host tick (140 Hz) is delivered in full",
        skip || ["16", "17", "18"].iter().any(|n| o[9].contains(&format!("exit code {n}"))),
    );
    r.check("DOS: a file is created, written, closed and read back", skip || o[12].contains("HELLO"));
    r.check("DOS: an XMS driver reports the extended memory", skip || o[13].contains("exit code 127"));
    r.check("DOS: text written straight to the screen memory is shown and kept as text", skip || o[14].contains("OK"));
    r.check(
        "DOS: expanded memory pages are mapped into the window and keep their contents",
        skip || o[15].contains("exit code 90"),
    );
    r.check("DOS: the rarer INT 21h functions answer (free disk space)", skip || o[16].contains("exit code 4"));
    r.check(
        "DOS: EXEC starts a program and returns its exit code to the parent",
        skip || (o[17].contains("Hello from DOS") && o[17].contains("exit code 7")),
    );
    r.check(
        "DOS: a FAT12 floppy image without partition table mounts and its file reads",
        o[22].contains("Hello from DOS"),
    );
    r.check(
        "DOS: drive A: gives a program the files of a floppy image",
        o[24].contains(&format!("exit code {}", T1[0])),
    );
    r.check("DOS: INT 13h reads sectors of the floppy (boot sector jump)", o[25].contains("exit code 235"));
    r.check(
        "DOS: directories: mkdir, chdir, a file created in it, the current directory reported",
        o[18].contains("exit code 83") && o[19].to_uppercase().contains("X.TXT"),
    );
    r.check(
        "ISO 9660: an image without partition table mounts and its file reads",
        o[27].contains("Hello from ISO 9660"),
    );
    // a USB CD-ROM drive (2048 byte blocks, SCSI MMC): the disc mounts and its file reads
    let cd =
        r.boot(r.usb_cd(&r.work.join("iso.img").to_string_lossy()), steps!["lsblk", "mount d0p1", "cat HELLO.TXT"]);
    r.check("USB: a CD-ROM drive with 2048 byte blocks mounts as ISO 9660", cd[2].contains("Hello from ISO 9660"));
    r.check("DOS: drive D: and MSCDEX give a program the files of a CD image", o[29].contains("exit code 73"));
    r.check("DOS: an AdLib card is detected through its timer", o[30].contains("exit code 192"));
    r.check("DOS: a Sound Blaster DMA block ends with its interrupt", o[31].contains("exit code 5"));
    r.check(
        "DOS: a Sound Blaster 16 plays a 16-bit stereo block on DMA 5 and reports it",
        o[35].contains("exit code 16"),
    );
    r.check("DOS: a read behind the end of a file reads nothing", skip || o[36].contains("exit code 33"));
    r.check(
        "DOS: the guest cannot drop the host's cache (INVD)",
        skip || (o[37].contains("the guest stopped") && !o[37].contains("exit code 5")),
    );
    r.check(
        "DOS: the DPMI host switches a program to protected mode, serves INT 21h and INT 31h",
        o[32].contains("DPMI ok") && o[32].contains("exit code 7") && o[33].contains("exit code 3"),
    );
    r.check(
        "DOS: DPMI gives DOS memory and runs a real mode INT 21h call for the program",
        o[34].contains("OK") && o[34].contains("exit code 9"),
    );
    r.check("DOS: a key press reaches a hooked INT 9 as scan code 30", skip || o[6].contains("exit code 30"));
    // a batch file: variables, the exit code of a program as ERRORLEVEL, a call with parameters, and `run` finds it too
    let o = r.boot(
        disk,
        steps![
            "virt",
            "mount d0p1 -w",
            "write TEST.BAT @echo off\\nset W=batch\\necho hello %W% %1\\nT1.COM\\nif errorlevel 7 echo level-seven\\nif not errorlevel 8 echo not-eight\\nfor %%f in (a b) do echo item %%f\\n",
            "write -a TEST.BAT call :s x\\ngoto :eof\\n:s\\necho sub %1\\n",
            "mount d0p1",
            "dos TEST.BAT first",
            "run TEST.BAT second",
            "run T1.COM",
            "run H.EXE",
            "run W16.EXE"
        ],
    );
    let skip = !o[0].contains("nested paging: yes");
    r.check(
        "DOS: a batch file sets variables, takes parameters, runs a program, tests ERRORLEVEL, loops and calls",
        skip || ["hello batch first", "Hello from DOS", "level-seven", "not-eight", "item a", "item b", "sub x"]
            .iter()
            .all(|t| o[5].contains(t)),
    );
    r.check("DOS: run starts a batch file through the DOS machine", skip || o[6].contains("hello batch second"));
    r.check(
        "DOS: run starts a .COM and an MZ .EXE of DOS in the DOS machine",
        skip || (o[7].contains("Hello from DOS") && o[8].contains("Hello from DOS") && o[8].contains("exit code 7")),
    );
    r.check(
        "DOS: run refuses a 16-bit Windows program (NE) and says so",
        skip || (o[9].contains("16-bit Windows") && !o[9].contains("Hello")),
    );
}

/// A graphics program on the desktop gets a window and ends with a key typed into it.
pub fn g_gui_dos(r: &mut R) {
    let t6 = r.work.join("t6.com");
    let _ = fs::write(&t6, T6);
    let t9 = r.work.join("t9.com");
    let _ = fs::write(&t9, T9);
    let image = r.work.join("dosgui.img");
    let _ = fs::remove_file(&image);
    r.tool_ok("mkdisk", &[s_(&image), format!("T6.COM={}", t6.display()), format!("T9.COM={}", t9.display())]);
    let (ok, _) = r.gui_with(
        "gui-dos",
        Some(&image),
        &["--cpu", "max"],
        &[
            "cmd:mount d0p1",
            "type:gui trace",
            // every step waits for the line that says the desktop is ready for the next one, however busy the host is
            "expect:gui: terminal 1 opened",
            "type:dos T6.COM",
            "expect:gui: program window 1 opened",
            "key:a",
            "expect:gui: program window 1 closed",
            "type:echo after-dos",
            "expect:\nafter-dos",
            // T9 stays in the terminal window (text mode with the mouse)
            "type:dos T9.COM",
            "expect:gui: a DOS program reads the mouse",
            "move:300,300",
            "move:400,380",
            "expect:exit code 11",
            "type:echo mouse-ok",
            "expect:\nmouse-ok",
            // the text console hands the mouse to the program in front, too (the trace stays on)
            "key:ctrl-alt-q",
            "expect:back in text mode",
            "type:dos T9.COM",
            "new:gui: a DOS program reads the mouse",
            "mon:mouse_move 20 20",
            "new:exit code 11",
        ],
    );
    r.check("desktop: a DOS graphics program gets a window, keys and the mouse", ok);
}

/// The PC speaker: PIT channel 2 at divisor 1193 (1000 Hz), port 61h on for 8 BIOS ticks (about 0.44 s), off, exit.
const T20: &[u8] = b"\xB0\xB6\xE6\x43\xB8\xA9\x04\xE6\x42\x8A\xC4\xE6\x42\xE4\x61\x0C\x03\xE6\x61\xB4\x00\xCD\x1A\x89\xD3\x83\xC3\x08\xB4\x00\xCD\x1A\x39\xDA\x72\xF8\xE4\x61\x24\xFC\xE6\x61\xB4\x4C\xCD\x21";

/// AdLib: channel 0 plays a 1000 Hz sine (modulator silent) for 8 BIOS ticks, then key off.
const T22: &[u8] = b"\xBA\x88\x03\xB0\x01\xEE\x42\xB0\x20\xEE\x4A\xB0\x20\xEE\x42\xB0\x01\xEE\x4A\xB0\x23\xEE\x42\xB0\x21\xEE\x4A\xB0\x40\xEE\x42\xB0\x3F\xEE\x4A\xB0\x43\xEE\x42\xB0\x00\xEE\x4A\xB0\x60\xEE\x42\xB0\xF0\xEE\x4A\xB0\x63\xEE\x42\xB0\xF0\xEE\x4A\xB0\x80\xEE\x42\xB0\x07\xEE\x4A\xB0\x83\xEE\x42\xB0\x07\xEE\x4A\xB0\xC0\xEE\x42\xB0\x00\xEE\x4A\xB0\xA0\xEE\x42\xB0\x93\xEE\x4A\xB0\xB0\xEE\x42\xB0\x36\xEE\x4A\xB4\x00\xCD\x1A\x89\xD3\x83\xC3\x08\xB4\x00\xCD\x1A\x39\xDA\x72\xF8\xB0\xB0\xEE\x42\xB0\x16\xEE\x4A\xB4\x4C\xCD\x21";

pub fn g_dos_sound(r: &mut R) {
    let t20 = r.work.join("t20.com");
    let _ = fs::write(&t20, T20);
    let image = r.work.join("dos-sound.img");
    let _ = fs::remove_file(&image);
    let t22 = r.work.join("t22.com");
    let _ = fs::write(&t22, T22);
    let t23 = r.work.join("t23s.com");
    let t27 = r.work.join("t27.com");
    let _ = fs::write(&t27, T27);
    let _ = fs::write(&t23, T23);
    r.tool_ok(
        "mkdisk",
        &[
            s_(&image),
            format!("T20.COM={}", t20.display()),
            format!("T22.COM={}", t22.display()),
            format!("T27.COM={}", t27.display()),
            format!("T23.COM={}", t23.display()),
        ],
    );
    let wav = r.work.join("out.wav");
    let _ = fs::remove_file(&wav);
    let mut extra = r.ide("dos-sound.img", false);
    extra.extend(sv![
        "-cpu",
        "max",
        "-audiodev",
        format!("wav,id=snd0,path={}", wav.display()),
        "-device",
        "intel-hda",
        "-device",
        "hda-output,audiodev=snd0"
    ]);
    let o = r.boot(extra.clone(), steps!["virt", "mount d0p1", "dos T20.COM"]);
    let skip = !o[0].contains("nested paging: yes");
    let m = if wav.exists() { measure_first(&wav) } else { None };
    let seen = m.map(|m| format!(" ({:.0} Hz, {:.2} s)", m.0, m.1)).unwrap_or(String::from(" (0 Hz, 0 s)"));
    r.check(
        &format!("DOS: the PC speaker plays a 1000 Hz tone through the audio stream{seen}"),
        skip || m.map(|m| (m.0 - 1000.0).abs() < 100.0 && m.1 > 0.3 && m.1 < 0.8).unwrap_or(false),
    );
    let _ = fs::remove_file(&wav);
    let extra_sb = extra.clone();
    let o = r.boot(extra, steps!["virt", "mount d0p1", "dos T22.COM"]);
    let skip = !o[0].contains("nested paging: yes");
    let m = if wav.exists() { measure_first(&wav) } else { None };
    let seen = m.map(|m| format!(" ({:.0} Hz, {:.2} s)", m.0, m.1)).unwrap_or(String::from(" (0 Hz, 0 s)"));
    r.check(
        &format!("DOS: an AdLib channel plays a 1000 Hz tone through the audio stream{seen}"),
        skip || m.map(|m| (m.0 - 1000.0).abs() < 100.0 && m.1 > 0.3 && m.1 < 0.9).unwrap_or(false),
    );
    let _ = fs::remove_file(&wav);
    let o = r.boot(extra_sb.clone(), steps!["virt", "mount d0p1", "dos T27.COM"]);
    let skip = !o[0].contains("nested paging: yes");
    let m = if wav.exists() { measure_first(&wav) } else { None };
    let seen = m.map(|m| format!(" ({:.0} Hz, {:.2} s)", m.0, m.1)).unwrap_or(String::from(" (0 Hz, 0 s)"));
    r.check(
        &format!("DOS: the AdLib rhythm section plays a 1000 Hz tom-tom{seen}"),
        skip || o[2].contains("exit code 27") && m.map(|m| (m.0 - 1000.0).abs() < 100.0 && m.1 > 0.3).unwrap_or(false),
    );
    let _ = fs::remove_file(&wav);
    let o = r.boot(extra_sb, steps!["virt", "mount d0p1", "dos T23.COM"]);
    let skip = !o[0].contains("nested paging: yes");
    let m = if wav.exists() { measure_first(&wav) } else { None };
    r.check(
        "DOS: a Sound Blaster DMA block is played through the audio stream",
        skip || (o[2].contains("exit code 5") && m.is_some_and(|m| m.2 > 1000)),
    );
}
