//! DOS machine checks of the DPMI host that need a program of their own (hand assembled machine code).

use super::dpmi_programs::*;
use super::*;

/// DPMI exception: sets a handler for #DE (INT 31h 0203), divides by zero, the handler adds 2 to the IP of its frame
/// (skips the DIV) and returns with a far return: the program goes on and exits with 11 (2 no handler could be set,
/// 3 no DPMI host, 4 the handler did not run).
const T30: &[u8] = b"\xB8\x87\x16\xCD\x2F\x85\xC0\x75\x3E\x89\x3E\xF0\x01\x8C\x06\xF2\x01\x31\xC0\xFF\x1E\xF0\x01\xC6\x06\xFE\x01\x00\xB8\x03\x02\x31\xDB\x8C\xC9\xBA\x4C\x01\xCD\x31\x72\x13\xB8\x01\x00\x31\xDB\xF7\xF3\x80\x3E\xFE\x01\x01\x75\x0A\xB8\x0B\x4C\xCD\x21\xB8\x02\x4C\xCD\x21\xB8\x04\x4C\xCD\x21\xB8\x03\x4C\xCD\x21\x55\x89\xE5\xC6\x06\xFE\x01\x01\x83\x46\x08\x02\x5D\xCB";

/// The programs with a source of their own: (name on the disk, code, exit code, check).
const PROGRAMS: [(&str, &[u8], u8, &str); 15] = [
    ("T31.COM", T31, 31, "DOS: DPMI runs real mode procedures, interrupt handlers and EXEC (0300-0302)"),
    ("T31W.COM", T31W, 31, "DOS: DPMI real mode calls work for a 32 bit program"),
    ("T32.COM", T32, 32, "DOS: a DPMI real mode callback reaches its protected mode handler (0303, 0304)"),
    ("T32W.COM", T32W, 32, "DOS: DPMI real mode callbacks work for a 32 bit program"),
    ("T33.COM", T33, 33, "DOS: DPMI timer interrupts reach the handler of the other mode"),
    ("T33W.COM", T33W, 33, "DOS: DPMI timer interrupts reach the handler of the other mode in a 32 bit program"),
    ("T34.COM", T34, 34, "DOS: a VESA mode is set and its linear frame buffer mapped and drawn from protected mode"),
    ("T35.COM", T35, 35, "DOS: a DPMI program started by EXEC ends in either mode and its parent goes on"),
    ("T34W.COM", T34W, 34, "DOS: the VESA frame buffer works for a 32 bit program"),
    ("T37.COM", T37, 37, "DOS: a file read into the window of a VESA mode lands in the bank it shows, edges too"),
    ("T39.COM", T39, 39, "DOS: DPMI raw mode switches and state save procedures (0305, 0306)"),
    ("T39W.COM", T39W, 39, "DOS: DPMI raw mode switches work for a 32 bit program"),
    ("T40.COM", T40, 40, "DOS: VESA scan line length, display start, palette and protected mode interface"),
    ("T44.COM", T44, 44, "DOS: real mode INT 1Ch, 23h and 24h reach the protected mode handlers of a DPMI program"),
    ("T44W.COM", T44W, 44, "DOS: real mode INT 1Ch, 23h and 24h reach the handlers of a 32 bit DPMI program"),
];

/// Did `virt` say that no guest can run here? (A boot that never answered is a failure, not a reason to skip.)
fn no_svm(virt: &str) -> bool {
    virt.contains("AMD-V (SVM): no") || virt.contains("nested paging: no")
}

pub fn g_dos_dpmi(r: &mut R) {
    let image = r.work.join("dos-dpmi.img");
    let _ = fs::remove_file(&image);
    let mut files = vec![s_(&image)];
    let mut steps = steps!["virt", "mount d0p1", "dos -p T30.COM"];
    let data: Vec<u8> = (1..=64).collect();
    let programs = PROGRAMS.iter().map(|p| (p.0, p.1));
    for (name, code) in
        programs.chain([("T30.COM", T30), ("T36.COM", T36), ("T38.COM", T38), ("T1.COM", T1), ("T37.DAT", &data)])
    {
        let path = r.work.join(name.to_lowercase());
        let _ = fs::write(&path, code);
        files.push(format!("{name}={}", path.display()));
    }
    steps.extend(PROGRAMS.iter().map(|p| Step::from(format!("dos -p {}", p.0))));
    r.tool_ok("mkdisk", &files);
    let mut disk = r.ide("dos-dpmi.img", false);
    disk.extend(sv!["-cpu", "max"]);
    let o = r.boot(disk.clone(), steps);
    // without AMD-V (the host's QEMU does not offer it) there is nothing to run
    let skip = no_svm(&o[0]);
    r.check(
        "DOS: a DPMI exception (division by zero) reaches the program's handler, which skips the instruction",
        skip || o[2].contains("exit code 11"),
    );
    for (n, (_, _, code, check)) in PROGRAMS.iter().enumerate() {
        r.check(check, skip || o[3 + n].contains(&format!("exit code {code}")));
    }
    disk.extend(sv!["-vga", "none", "-device", "VGA,edid=on,xres=800,yres=600"]);
    let o = r.boot(disk, steps!["virt", "mount d0p1", "dos T38.COM"]);
    r.check(
        "DOS: VESA modes larger than the screen of the text console are not offered and refused",
        no_svm(&o[0]) || o[2].contains("exit code 38"),
    );
    let _ = fs::remove_file(&image);
}
