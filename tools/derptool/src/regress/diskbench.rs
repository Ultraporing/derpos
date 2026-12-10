//! disk-bench: `bench disk` measures, writes only through a file and cleans up. No speeds are checked.

use super::*;

pub fn g_disk_bench(r: &mut R) {
    let o = r.boot(
        r.u(),
        steps![
            "bench disk d0 1",
            "mount d0p1",
            "bench disk write 1",
            "umount",
            "mount d0p1 -w",
            "bench disk write 1",
            "ls"
        ],
    );
    r.check(
        "disk-bench: reads straight from the driver and through the cache",
        o[0].contains("raw seq 64 KiB") && o[0].contains("cached random 4 KiB") && !o[0].contains("bench disk:"),
    );
    r.check("disk-bench: no write on a read-only mount", o[2].contains("bench disk:") && !o[2].contains("MB/s"));
    r.check(
        "disk-bench: writes a temporary file and removes it",
        o[5].contains("MB/s")
            && !o[5].contains("bench disk:")
            && o[6].to_lowercase().contains("hello")
            && !o[6].to_lowercase().contains("derpbench"),
    );
}

/// bench-controllers: `bench disk` on an NVMe, an AHCI and a USB disk, one boot each (so the disk is d0); the numbers
/// are reported, not checked (QEMU speeds vary too much from machine to machine).
pub fn g_bench_controllers(r: &mut R) {
    let mut all = true;
    // 32 MiB: twice the cache, so read-ahead shows in every pass, not only the first
    let big = r.work.join("big.bin");
    let _ =
        std::fs::write(&big, (0..32u32 << 20).map(|i| (i.wrapping_mul(2_654_435_761) >> 24) as u8).collect::<Vec<_>>());
    for kind in ["nvme", "ahci", "usb"] {
        let disk = r.work.join(format!("{kind}.img"));
        let _ = std::fs::remove_file(&disk);
        r.tool_ok("mkdisk", &[s_(&disk), format!("BIG.BIN={}", big.display())]);
        let o = r.boot(r.attach(kind, &s_(&disk)), steps!["bench disk d0 32", "mount d0p1", "bench disk read big.bin"]);
        all &= o[0].contains("raw random 4 KiB") && !o[0].contains("bench disk:");
        all &= o[2].contains("file read 1024 KiB") && !o[2].contains("bench disk:");
        r.say(format!("{kind}:\n{}\n{}", o[0].trim_end(), o[2].trim_end()));
    }
    r.check("bench-controllers: bench disk on NVMe, AHCI and USB", all);
}
