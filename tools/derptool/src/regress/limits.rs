//! limits: the bounds come from the RAM and the devices (#330): a small machine, and a large one with a device whose
//! BAR of 1 GiB lies above 4 GiB (QEMU's PCI test device).

use super::*;

/// The number that follows `label` in the output of `limits`.
fn value(out: &str, label: &str) -> u64 {
    let rest = out.lines().find_map(|line| line.split_once(label)).map_or("", |(_, rest)| rest);
    rest.split_whitespace().next().and_then(|word| word.parse().ok()).unwrap_or(0)
}

/// The MiB a line of `limits check` reports, 0 if it did not pass.
fn passed(out: &str, name: &str) -> u64 {
    let label = format!("limits: {name}: OK (");
    out.lines()
        .find_map(|line| line.split_once(&label))
        .and_then(|(_, rest)| rest.split(' ').next()?.parse().ok())
        .unwrap_or(0)
}

pub fn g_limits(r: &mut R) {
    let small = r.boot(Vec::new(), steps!["limits", "limits check", "limits program 100", "limits program default"]);
    let memory = value(&small[0], "memory of one program: ");
    r.check(
        "limits: 512 MiB of RAM: a program may have what it could before, /tmp half of the RAM",
        (384..=512).contains(&memory) && value(&small[0], "/tmp: ") > 200,
    );
    r.check(
        "limits: 512 MiB of RAM: memory of a program, contiguous memory, /tmp and the BARs pass",
        ["program memory", "contiguous memory below 4 GiB", "a file in /tmp"].iter().all(|n| passed(&small[1], n) > 40)
            && small[1].contains("limits: device memory: OK"),
    );
    r.check(
        "limits: more memory per program can be granted and taken back",
        value(&small[2], "may now have ") == 100 && value(&small[3], "may now have ") == memory,
    );
    let steps = steps!["mount d0p1 -w", "limits program 64", "run musl.elf hostile", "limits program default"];
    let hostile = r.boot(r.u(), steps);
    r.check(
        "limits: a program that asks for too much gets errors: brk, mappings, threads and open files",
        [
            "brk gave back what did not fit",
            "mapping stops at the file's end",
            "threads are refused",
            "open files are refused",
        ]
        .iter()
        .all(|line| hostile[2].contains(&format!("hostile: {line}"))),
    );
    let device = sv!["-m", "8G", "-device", "pci-testdev,membar=1G"];
    let large = r.boot(device, steps!["limits", "limits check"]);
    let memory = value(&large[0], "memory of one program: ");
    r.check(
        "limits: 8 GiB of RAM: the bounds grow with it",
        memory > 5000
            && value(&large[0], "/tmp: ") > 3500
            && value(&large[0], "threads of one program: ") >= 256
            && value(&large[0], "open files of one program: ") >= 4000,
    );
    r.check(
        "limits: 8 GiB of RAM: more than 1 GiB for a program, 512 MiB contiguous, 256 MiB in /tmp",
        passed(&large[1], "program memory") > 1024
            && passed(&large[1], "contiguous memory below 4 GiB") >= 512
            && passed(&large[1], "a file in /tmp") >= 256,
    );
    r.check(
        "limits: a 1 GiB device BAR above 4 GiB is mapped to its end",
        large[0].lines().any(|l| l.contains("1048576 KiB at 0x") && !l.contains("NOT MAPPED"))
            && passed(&large[1], "device memory") >= 1024,
    );
}
