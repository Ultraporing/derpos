//! scenario

use super::*;

pub struct Scenario {
    pub files: Vec<(String, Vec<u8>)>,
    pub steps: Vec<String>,
    pub expected: Vec<(String, String, usize)>,
}

impl Scenario {
    pub fn file(&mut self, f: &str) -> &mut Vec<u8> {
        &mut self.files.iter_mut().find(|(n, _)| n == f).unwrap().1
    }
    pub fn checked(&mut self, f: &str) {
        self.steps.push(format!("sha256 {f}"));
        self.steps.push(format!("stat {f}"));
        let b = self.file(f).clone();
        self.expected.push((f.to_string(), sha_hex(&b), b.len()));
    }
    pub fn write(&mut self, f: &str, t: &str) {
        let mut data = t.as_bytes().to_vec();
        data.push(b'\n');
        match self.files.iter_mut().find(|(n, _)| n == f) {
            Some(e) => e.1 = data,
            None => self.files.push((f.to_string(), data)),
        }
        self.steps.push(format!("write {f} {t}\\n"));
        self.checked(f);
    }
    pub fn poke(&mut self, f: &str, off: usize, t: &str) {
        let b = self.file(f);
        if b.len() < off + t.len() {
            b.resize(off + t.len(), 0);
        }
        b[off..off + t.len()].copy_from_slice(t.as_bytes());
        self.steps.push(format!("poke {f} {off} {t}"));
        self.checked(f);
    }
    pub fn trunc(&mut self, f: &str, n: usize) {
        self.file(f).resize(n, 0);
        self.steps.push(format!("truncate {f} {n}"));
        self.checked(f);
    }
}

pub fn range_scenario(mount: &str, wide: bool) -> (Vec<String>, Vec<(String, String, usize)>) {
    let mut sc = Scenario { files: Vec::new(), steps: vec![format!("mount {mount} -w")], expected: Vec::new() };
    if wide {
        // 4 KiB clusters, two files side by side so that growing one has to give up its contiguity
        sc.write("a.bin", &"A".repeat(100));
        sc.write("b.bin", &"B".repeat(100));
        for k in 1..40 {
            sc.poke("a.bin", 100 * k + 1, &format!("a{k:02}").repeat(33));
        }
        sc.trunc("a.bin", 8192);
        sc.poke("a.bin", 4090, "0123456789ABCDEF");
        sc.poke("b.bin", 4090, "boundary-crossing");
        sc.poke("a.bin", 4096 * 3 + 5, "gap-write");
        sc.poke("b.bin", 16000, "far");
        sc.trunc("b.bin", 4096);
        sc.trunc("b.bin", 4097);
        sc.poke("a.bin", 8190, "xy");
        sc.trunc("a.bin", 0);
        sc.poke("a.bin", 4096, "after-empty");
        sc.trunc("b.bin", 100000);
        sc.poke("b.bin", 4096 * 10 - 3, "end-of-cluster");
    } else {
        // holes of one cluster each between files that stay: what grows afterwards is fragmented
        for i in 0..12 {
            sc.write(&format!("h{i}.tmp"), "hole");
        }
        for i in (0..12).step_by(2) {
            let name = format!("h{i}.tmp");
            sc.steps.push(format!("rm {name}"));
            sc.files.retain(|(n, _)| *n != name);
        }
        sc.write("t.txt", "0123456789");
        sc.poke("t.txt", 3, "ABC");
        sc.trunc("t.txt", 4);
        sc.write("big.txt", &"x".repeat(100));
        for k in 1..13u8 {
            sc.poke("big.txt", 100 * k as usize + 1, &((65 + k) as char).to_string().repeat(100));
        }
        sc.poke("big.txt", 510, "XYZW");
        sc.poke("big.txt", 1020, "0123456789");
        sc.poke("big.txt", 5000, "END");
        for n in [700, 3000, 1024, 1025, 0] {
            sc.trunc("big.txt", n);
        }
        sc.poke("big.txt", 0, "again");
        // a long gap of zeros: the run crosses several sectors of the table
        sc.poke("big.txt", 200_000, "far");
        sc.write("e.txt", "x");
        sc.trunc("e.txt", 0);
        sc.poke("e.txt", 1030, "Q");
        sc.write("f.txt", &"z".repeat(100));
        sc.trunc("f.txt", 512);
        sc.poke("f.txt", 512, "tail");
        sc.trunc("f.txt", 1024);
    }
    sc.steps.push("umount".into());
    sc.steps.push(format!("mount {mount}"));
    let names: Vec<String> = sc.files.iter().map(|(n, _)| n.clone()).collect();
    for f in &names {
        sc.steps.push(format!("sha256 {f}"));
        sc.steps.push(format!("stat {f}"));
        let b = sc.file(f).clone();
        sc.expected.push((f.clone(), sha_hex(&b), b.len()));
    }
    let first = names[0].clone();
    sc.steps.push(format!("peek {first} 2 5"));
    sc.steps.push(format!("peek {first} 100000 5"));
    (sc.steps, sc.expected)
}

/// All 64-digit hex numbers at the start of a line that are followed by two spaces and a slash.
pub fn find_shas(text: &str) -> Vec<String> {
    text.split('\n')
        .filter_map(|l| {
            let b = l.as_bytes();
            if b.len() >= 67 && b[..64].iter().all(|c| matches!(c, b'0'..=b'9' | b'a'..=b'f')) && &b[64..67] == b"  /" {
                Some(l[..64].to_string())
            } else {
                None
            }
        })
        .collect()
}

/// All numbers N in "file, N bytes".
pub fn find_sizes(text: &str) -> Vec<usize> {
    let mut out = Vec::new();
    for (i, _) in text.match_indices("file, ") {
        let rest = &text[i + 6..];
        let digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
        if !digits.is_empty() && rest[digits.len()..].starts_with(" bytes") {
            if let Ok(n) = digits.parse() {
                out.push(n);
            }
        }
    }
    out
}
