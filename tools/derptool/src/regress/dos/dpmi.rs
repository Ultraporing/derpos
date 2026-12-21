//! DOS machine checks of the DPMI host that need a program of their own (hand assembled machine code).

use super::*;

/// DPMI exception: sets a handler for #DE (INT 31h 0203), divides by zero, the handler adds 2 to the IP of its frame
/// (skips the DIV) and returns with a far return: the program goes on and exits with 11 (2 no handler could be set,
/// 3 no DPMI host, 4 the handler did not run).
const T30: &[u8] = b"\xB8\x87\x16\xCD\x2F\x85\xC0\x75\x3E\x89\x3E\xF0\x01\x8C\x06\xF2\x01\x31\xC0\xFF\x1E\xF0\x01\xC6\x06\xFE\x01\x00\xB8\x03\x02\x31\xDB\x8C\xC9\xBA\x4C\x01\xCD\x31\x72\x13\xB8\x01\x00\x31\xDB\xF7\xF3\x80\x3E\xFE\x01\x01\x75\x0A\xB8\x0B\x4C\xCD\x21\xB8\x02\x4C\xCD\x21\xB8\x04\x4C\xCD\x21\xB8\x03\x4C\xCD\x21\x55\x89\xE5\xC6\x06\xFE\x01\x01\x83\x46\x08\x02\x5D\xCB";

pub fn g_dos_dpmi(r: &mut R) {
    let t30 = r.work.join("t30.com");
    let _ = fs::write(&t30, T30);
    let image = r.work.join("dos-dpmi.img");
    let _ = fs::remove_file(&image);
    r.tool_ok("mkdisk", &[s_(&image), format!("T30.COM={}", t30.display())]);
    let mut disk = r.ide("dos-dpmi.img", false);
    disk.extend(sv!["-cpu", "max"]);
    let o = r.boot(disk, steps!["virt", "mount d0p1", "dos -p T30.COM"]);
    // without AMD-V (the host's QEMU does not offer it) there is nothing to run
    let skip = !o[0].contains("nested paging: yes");
    r.check(
        "DOS: a DPMI exception (division by zero) reaches the program's handler, which skips the instruction",
        skip || o[2].contains("exit code 11"),
    );
    let _ = fs::remove_file(&image);
}
