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

pub fn g_dos(r: &mut R) {
    let (t1, t2, hello) = (r.work.join("t1.com"), r.work.join("t2.com"), r.work.join("hello.txt"));
    let _ = fs::write(&t1, T1);
    let _ = fs::write(&t2, T2);
    let (t3, t4) = (r.work.join("t3.com"), r.work.join("t4.com"));
    let _ = fs::write(&t3, T3);
    let _ = fs::write(&t4, T4);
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
            format!("HELLO.TXT={}", hello.display()),
        ],
    );
    let mut disk = r.ide("dos.img", false);
    disk.extend(sv!["-cpu", "max"]);
    let o = r.boot(
        disk,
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
            "echo done"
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
    r.check("DOS: a key press reaches a hooked INT 9 as scan code 30", skip || o[6].contains("exit code 30"));
}
