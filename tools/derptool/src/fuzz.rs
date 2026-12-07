//! Port of tools/fuzz.py: damages a disk image in random places and lets DerpOS mount and walk every
//! partition. A foreign disk is hostile input, so no damage may panic or hang the kernel.
//!
//!     derptool fuzz <image> [rounds] [seed] [work dir]
//!
//! Each round copies the image, overwrites a few random bytes in sectors that hold data (zero sectors are
//! skipped), boots (driver::Vm, in-process), mounts every partition and lists, finds and sums it up. A round
//! fails when the kernel panics, the prompt does not come back, or QEMU dies; the damaged image is kept as
//! <work>/fail-<seed>-<round>.img. The same seed gives the same damage (own splitmix64 generator).

use crate::driver::{Vm, VmConfig};
use std::fs;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }
    /// Number in lo..=hi.
    fn range(&mut self, lo: u64, hi: u64) -> u64 {
        lo + self.next() % (hi - lo + 1)
    }
}

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("..").join("..")
}

/// One boot: runs the steps as shell commands, returns (ok, whole serial log).
fn boot(work: &Path, disk: &Path, steps: &[String]) -> (bool, String) {
    let _ = fs::remove_dir_all(work);
    if fs::create_dir_all(work).is_err() {
        return (false, "cannot create work dir".into());
    }
    let mut cfg = VmConfig::new(work);
    cfg.disk = Some(disk.to_path_buf());
    let mut vm = match Vm::start(&cfg) {
        Ok(v) => v,
        Err(e) => return (false, e),
    };
    let mut ok = true;
    let mut why = String::new();
    for s in steps {
        if let Err(e) = vm.cmd(s) {
            ok = false;
            why = e;
            break;
        }
    }
    vm.drain();
    vm.kill();
    let mut text = vm.log_text();
    if !ok {
        text.push_str(&format!("\n{why}"));
    }
    (ok, text)
}

/// All distinct words of the form d<digits>p<digits>, sorted.
fn volumes_of(text: &str) -> Vec<String> {
    let word = |c: char| c.is_ascii_alphanumeric() || c == '_';
    let mut v: Vec<String> = Vec::new();
    for w in text.split(|c: char| !word(c)) {
        let b = w.as_bytes();
        if b.first() != Some(&b'd') {
            continue;
        }
        if let Some((a, p)) = w[1..].split_once('p') {
            if !a.is_empty()
                && !p.is_empty()
                && a.bytes().all(|c| c.is_ascii_digit())
                && p.bytes().all(|c| c.is_ascii_digit())
            {
                v.push(w.to_string());
            }
        }
    }
    v.sort();
    v.dedup();
    v
}

pub fn run(args: &[String]) -> i32 {
    if args.is_empty() {
        eprintln!("usage: derptool fuzz <image> [rounds] [seed] [work dir]");
        return 2;
    }
    let image = Path::new(&args[0]);
    let num = |i: usize, name: &str| -> Result<Option<u64>, i32> {
        match args.get(i) {
            None => Ok(None),
            Some(s) => s.parse().map(Some).map_err(|_| {
                eprintln!("fuzz: bad {name} {s}");
                2
            }),
        }
    };
    let rounds = match num(1, "rounds") {
        Ok(n) => n.unwrap_or(10),
        Err(c) => return c,
    };
    let seed = match num(2, "seed") {
        Ok(Some(n)) => n,
        Ok(None) => {
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| (d.subsec_nanos() as u64) ^ d.as_secs())
                .unwrap_or(1)
                & ((1 << 30) - 1)
        }
        Err(c) => return c,
    };
    let work = match args.get(3) {
        Some(w) => PathBuf::from(w),
        None => root().join(".scratch").join("fuzz"),
    };
    let work = std::path::absolute(&work).unwrap_or(work);
    let _ = fs::create_dir_all(root().join(".scratch").join("tmp"));
    if let Err(e) = fs::create_dir_all(&work) {
        eprintln!("fuzz: cannot create {}: {e}", work.display());
        return 1;
    }

    // sectors that hold data
    let mut file = match fs::File::open(image) {
        Ok(f) => f,
        Err(e) => {
            eprintln!("fuzz: cannot open {}: {e}", image.display());
            return 1;
        }
    };
    let size = file.metadata().map(|m| m.len()).unwrap_or(0);
    let mut sectors: Vec<u64> = Vec::new();
    let mut buf = [0u8; 512];
    for n in 0..size / 512 {
        if file.seek(SeekFrom::Start(n * 512)).is_ok()
            && file.read_exact(&mut buf).is_ok()
            && buf.iter().any(|&b| b != 0)
        {
            sectors.push(n);
        }
    }
    drop(file);
    if sectors.is_empty() {
        eprintln!("fuzz: {} has no data sectors", image.display());
        return 1;
    }
    println!("seed {seed}: {} sectors with data in {}", sectors.len(), image.display());

    let (_, out) = boot(&work.join("probe"), image, &["lsblk".to_string()]);
    let volumes = volumes_of(&out);
    println!("volumes: {}", volumes.join(" "));

    let mut failures = 0u64;
    let mut rng = Rng(seed);
    let disk = work.join("damaged.img");
    for n in 0..rounds {
        if let Err(e) = fs::copy(image, &disk) {
            eprintln!("fuzz: cannot copy image: {e}");
            return 1;
        }
        let mut f = match fs::OpenOptions::new().read(true).write(true).open(&disk) {
            Ok(f) => f,
            Err(e) => {
                eprintln!("fuzz: cannot open {}: {e}", disk.display());
                return 1;
            }
        };
        for _ in 0..rng.range(1, 6) {
            let sector = sectors[rng.range(0, sectors.len() as u64 - 1) as usize];
            for _ in 0..rng.range(1, 8) {
                let pos = sector * 512 + rng.range(0, 511);
                let value = match rng.range(0, 4) {
                    0 => 0u8,
                    1 => 0xFF,
                    2 => 0x80,
                    3 => 0x7F,
                    _ => rng.range(0, 255) as u8,
                };
                let _ = f.seek(SeekFrom::Start(pos));
                let _ = f.write_all(&[value]);
            }
        }
        drop(f);
        let mut steps: Vec<String> = Vec::new();
        for v in &volumes {
            steps.push(format!("mount {v}"));
            steps.push("ls".into());
            steps.push("find /".into());
            steps.push("du /".into());
            steps.push("umount".into());
        }
        steps.push("echo fuzz-alive".into());
        let (ok, text) = boot(&work.join("round"), &disk, &steps);
        let bad = !ok || text.contains("kernel panic") || !text.contains("fuzz-alive");
        println!("round {n}: {}", if bad { "FAIL" } else { "ok" });
        if bad {
            failures += 1;
            let keep = work.join(format!("fail-{seed}-{n}.img"));
            let _ = fs::copy(&disk, &keep);
            println!("   kept {}", keep.display());
            for line in text.lines() {
                if line.contains("panic") || line.contains("FAILED") || line.to_lowercase().contains("fault") {
                    let t: String = line.trim().chars().take(200).collect();
                    println!("    {t}");
                }
            }
        }
    }
    println!("{failures} of {rounds} rounds failed (seed {seed})");
    if failures > 0 { 1 } else { 0 }
}
