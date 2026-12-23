//! fs_ntfs

use super::*;

pub struct Ntfs {
    pub f: fs::File,
    pub start: u64,
    pub cluster: u64,
    pub record: u64,
    pub mft: Vec<(u64, Option<u64>)>, // (count, lcn)
    pub mft_size: u64,
}

pub struct Attr {
    pub kind: u32,
    pub name: Vec<u16>,
    pub data: Vec<u8>,
}

pub fn u16_at(b: &[u8], o: usize) -> u16 {
    u16::from_le_bytes([b[o], b[o + 1]])
}

pub fn u32_at(b: &[u8], o: usize) -> u32 {
    u32::from_le_bytes(b[o..o + 4].try_into().unwrap())
}

pub fn u64_at(b: &[u8], o: usize) -> u64 {
    u64::from_le_bytes(b[o..o + 8].try_into().unwrap())
}

impl Ntfs {
    pub fn open(path: &Path, start_sector: u64) -> Option<Ntfs> {
        let f = fs::File::open(path).ok()?;
        let mut v = Ntfs { f, start: start_sector * 512, cluster: 0, record: 0, mft: Vec::new(), mft_size: 0 };
        let boot = v.read(0, 512)?;
        let sector = u16_at(&boot, 11) as u64;
        v.cluster = sector * boot[13] as u64;
        let mft_lcn = u64_at(&boot, 48);
        let size = boot[64] as i8 as i64;
        v.record = if size > 0 { size as u64 * v.cluster } else { 1u64 << (-size) };
        let first = v.read(mft_lcn * v.cluster, v.record as usize)?;
        let rec = Self::fix(&first)?;
        for a in Self::attrs(&rec) {
            if a.kind == 0x80 && a.name.is_empty() && a.data[8] != 0 {
                v.mft = Self::decode_runs(&a.data)?.into_iter().map(|(_, c, l)| (c, l)).collect();
                v.mft_size = u64_at(&a.data, 0x30);
            }
        }
        Some(v)
    }

    pub fn read(&mut self, offset: u64, length: usize) -> Option<Vec<u8>> {
        self.f.seek(SeekFrom::Start(self.start + offset)).ok()?;
        let mut b = vec![0u8; length];
        self.f.read_exact(&mut b).ok()?;
        Some(b)
    }

    pub fn fix(block: &[u8]) -> Option<Vec<u8>> {
        let mut b = block.to_vec();
        if b.len() < 48 || &b[..4] != b"FILE" {
            return None;
        }
        let off = u16_at(&b, 4) as usize;
        let count = u16_at(&b, 6) as usize;
        if count != b.len() / 512 + 1 || off + count * 2 > b.len() {
            return None;
        }
        for i in 1..count {
            let at = i * 512 - 2;
            let (a, c) = (b[off + 2 * i], b[off + 2 * i + 1]);
            b[at] = a;
            b[at + 1] = c;
        }
        Some(b)
    }

    pub fn attrs(rec: &[u8]) -> Vec<Attr> {
        let mut out = Vec::new();
        let mut at = u16_at(rec, 0x14) as usize;
        while at + 8 <= rec.len() {
            let kind = u32_at(rec, at);
            if kind == 0xFFFF_FFFF {
                break;
            }
            let length = u32_at(rec, at + 4) as usize;
            if length < 0x18 || at + length > rec.len() {
                break;
            }
            let nlen = rec[at + 9] as usize;
            let noff = u16_at(rec, at + 10) as usize;
            let name = (0..nlen).map(|i| u16_at(rec, at + noff + 2 * i)).collect();
            out.push(Attr { kind, name, data: rec[at..at + length].to_vec() });
            at += length;
        }
        out
    }

    pub fn decode_runs(a: &[u8]) -> Option<Vec<(u64, u64, Option<u64>)>> {
        let mut at = u16_at(a, 0x20) as usize;
        let (mut vcn, mut lcn) = (0u64, 0i64);
        let mut runs = Vec::new();
        while at < a.len() && a[at] != 0 {
            let ls = (a[at] & 15) as usize;
            let os = (a[at] >> 4) as usize;
            let mut count = 0u64;
            for i in 0..ls {
                count |= (*a.get(at + 1 + i)? as u64) << (8 * i);
            }
            let mut delta = 0i64;
            for i in 0..os {
                delta |= (*a.get(at + 1 + ls + i)? as i64) << (8 * i);
            }
            if os > 0 && os < 8 && a[at + ls + os] & 0x80 != 0 {
                delta |= -1i64 << (8 * os);
            }
            at += 1 + ls + os;
            if os > 0 {
                lcn += delta;
                runs.push((vcn, count, Some(lcn as u64)));
            } else {
                runs.push((vcn, count, None));
            }
            vcn += count;
        }
        Some(runs)
    }

    pub fn read_runs(&mut self, runs: &[(u64, u64, Option<u64>)], size: u64) -> Option<Vec<u8>> {
        let mut out = Vec::new();
        for &(_, count, lcn) in runs {
            match lcn {
                Some(l) => out.extend(self.read(l * self.cluster, (count * self.cluster) as usize)?),
                None => out.extend(vec![0u8; (count * self.cluster) as usize]),
            }
        }
        out.truncate(size as usize);
        Some(out)
    }

    /// The unnamed $DATA of a record.
    pub fn data_of(&mut self, rec: &[u8]) -> Option<Vec<u8>> {
        for a in Self::attrs(rec) {
            if a.kind == 0x80 && a.name.is_empty() {
                if a.data[8] == 0 {
                    let off = u16_at(&a.data, 0x14) as usize;
                    let len = u32_at(&a.data, 0x10) as usize;
                    return a.data.get(off..off + len).map(|s| s.to_vec());
                }
                let size = u64_at(&a.data, 0x30);
                let runs = Self::decode_runs(&a.data)?;
                return self.read_runs(&runs, size);
            }
        }
        None
    }

    /// The content of a file in the root directory.
    pub fn root_file(&mut self, name: &str) -> Option<Vec<u8>> {
        let (_, record) = self.root_record(name)?;
        self.data_of(&record)
    }

    /// Number and record of a file in the root directory (MFT record 5), found by a scan of the MFT.
    pub fn root_record(&mut self, name: &str) -> Option<(u64, Vec<u8>)> {
        let all = {
            let runs: Vec<(u64, u64, Option<u64>)> = self.mft.iter().map(|&(c, l)| (0, c, l)).collect();
            let size = self.mft_size;
            self.read_runs(&runs, size)?
        };
        let want: Vec<u16> = name.encode_utf16().collect();
        for (number, rec_bytes) in all.chunks(self.record as usize).enumerate() {
            if rec_bytes.len() < self.record as usize {
                break;
            }
            let Some(rec) = Self::fix(rec_bytes) else { continue };
            if u16_at(&rec, 0x16) & 1 == 0 {
                continue;
            }
            for a in Self::attrs(&rec) {
                if a.kind != 0x30 || a.data[8] != 0 {
                    continue;
                }
                let off = u16_at(&a.data, 0x14) as usize;
                let v = &a.data[off..];
                if v.len() < 0x42 || u64_at(v, 0) & 0xFFFF_FFFF_FFFF != 5 || v[0x41] == 2 {
                    continue;
                }
                let nlen = v[0x40] as usize;
                if v.len() < 0x42 + nlen * 2 {
                    continue;
                }
                let n: Vec<u16> = (0..nlen).map(|i| u16_at(v, 0x42 + 2 * i)).collect();
                if n == want {
                    return Some((number as u64, rec));
                }
            }
        }
        None
    }
}

/// The plan of the positional I/O test on NTFS (a copy of the Linux made image, as disk d1 of the boot).
pub struct NtfsRange {
    pub nimg: PathBuf,
    pub ntfs_start: u64,
    pub model: Vec<(String, Vec<u8>)>,
    pub ops: Vec<String>,
    pub marks: Vec<Option<String>>,
    pub names: Vec<String>,
}

/// Positional I/O on NTFS (checked from outside after the writes): resident files that stay in the record or move
/// out, fragmented files, gaps, shrinking and growing again, remount.
pub fn ntfs_range_prepare(r: &mut R, image: &Path) -> NtfsRange {
    let ntfs_start = {
        let mut f = fs::File::open(image).unwrap_or_else(|e| fatal(&format!("{}: {e}", image.display())));
        let mut b = [0u8; 128];
        let _ = f.seek(SeekFrom::Start(1024));
        let _ = f.read_exact(&mut b);
        u64_at(&b, 32)
    };
    let Some(mut vol) = Ntfs::open(image, ntfs_start) else { fatal("cannot read the NTFS volume of the image") };
    let hello = vol.root_file("hello.txt").unwrap_or_else(|| fatal("hello.txt not found in the NTFS image"));
    let big = vol.root_file("big.bin").unwrap_or_else(|| fatal("big.bin not found in the NTFS image"));
    let nimg = r.work.join("ntfsrange.img");
    let _ = fs::copy(image, &nimg);
    let mut model: Vec<(String, Vec<u8>)> = vec![("hello.txt".into(), hello), ("big.bin".into(), big)];
    let mut ops: Vec<String> = vec!["mount d1p1 -w".into()];
    let mut marks: Vec<Option<String>> = vec![None];

    fn find<'a>(model: &'a mut Vec<(String, Vec<u8>)>, name: &str) -> &'a mut Vec<u8> {
        &mut model.iter_mut().find(|(n, _)| n == name).unwrap().1
    }
    struct Rec<'a> {
        model: &'a mut Vec<(String, Vec<u8>)>,
        ops: &'a mut Vec<String>,
        marks: &'a mut Vec<Option<String>>,
    }
    impl Rec<'_> {
        fn mk(&mut self, name: &str, text: &str) {
            let mut d = text.as_bytes().to_vec();
            d.push(b'\n');
            match self.model.iter_mut().find(|(n, _)| n == name) {
                Some(e) => e.1 = d,
                None => self.model.push((name.to_string(), d)),
            }
            self.ops.push(format!("write {name} {text}\\n"));
            self.marks.push(None);
        }
        fn poke(&mut self, name: &str, off: usize, text: &str) {
            let m = find(self.model, name);
            if m.len() < off {
                m.resize(off, 0);
            }
            if m.len() < off + text.len() {
                m.resize(off + text.len(), 0);
            }
            m[off..off + text.len()].copy_from_slice(text.as_bytes());
            self.ops.push(format!("poke {name} {off} {text}"));
            self.marks.push(Some(format!("wrote {} bytes at {off}", text.len())));
        }
        /// Reads on the same mount: what was written just before must be seen.
        fn peek(&mut self, name: &str, off: usize) {
            let m = find(self.model, name);
            let row = &m[off.min(m.len())..(off + 16).min(m.len())];
            let hex: String = row.iter().map(|b| format!("{b:02x} ")).collect();
            self.ops.push(format!("peek {name} {off} 16"));
            // an empty read prints no row, only the count
            self.marks.push(Some(if hex.is_empty() { "0 bytes".to_string() } else { format!("{hex:<48}") }));
        }
        fn trunc(&mut self, name: &str, n: usize) {
            find(self.model, name).resize(n, 0);
            self.ops.push(format!("truncate {name} {n}"));
            self.marks.push(Some("is now".to_string()));
        }
    }
    let mut rec = Rec { model: &mut model, ops: &mut ops, marks: &mut marks };
    // resident: in the record, with a gap, shorter, longer
    rec.mk("r1.txt", "hello");
    rec.poke("r1.txt", 2, "XY");
    rec.poke("r1.txt", 10, "Q");
    rec.trunc("r1.txt", 3);
    rec.trunc("r1.txt", 20);
    // resident that outgrows its record: a gap, then bytes across a cluster boundary, then the head
    rec.mk("r2.txt", "hello");
    rec.poke("r2.txt", 5000, "TAIL");
    rec.poke("r2.txt", 4090, "ACROSS-BOUNDARY");
    rec.poke("r2.txt", 0, "H");
    // an existing resident file from Linux tools becomes a file of clusters through a plain extension
    rec.poke("hello.txt", 0, "J");
    rec.poke("hello.txt", 9000, "END");
    // a file of clusters: grows, is cut short, is extended again (what was cut off must read as zeros), emptied
    rec.mk("c.bin", "start");
    rec.poke("c.bin", 20000, "AAAAAAAAAAAAAAAAAAAAAAAA");
    rec.trunc("c.bin", 100);
    rec.trunc("c.bin", 30000);
    rec.poke("c.bin", 8190, "CROSS");
    rec.trunc("c.bin", 0);
    rec.poke("c.bin", 0, "Z");
    rec.mk("d.bin", "start");
    rec.poke("d.bin", 20000, "AAAAAAAAAAAAAAAAAAAAAAAA");
    rec.trunc("d.bin", 100);
    rec.trunc("d.bin", 30000);
    rec.poke("d.bin", 8190, "CROSS");
    rec.poke("d.bin", 29990, "TAIL-TAIL-TAIL-TAIL");
    // reads between changes of the same file (the driver keeps the file read last)
    rec.mk("s.bin", "start");
    rec.poke("s.bin", 9000, "first");
    rec.peek("s.bin", 9000);
    rec.poke("s.bin", 9000, "fresh");
    rec.peek("s.bin", 9000);
    rec.trunc("s.bin", 9002);
    rec.peek("s.bin", 9000);
    rec.peek("s.bin", 0);
    rec.trunc("s.bin", 0);
    rec.peek("s.bin", 0);
    rec.ops.push("rm s.bin".into());
    rec.marks.push(None);
    rec.mk("s.bin", "again");
    rec.peek("s.bin", 0);
    // two files that grow in turns: many fragments
    for name in ["a.bin", "b.bin"] {
        rec.mk(name, "x");
        rec.poke(name, 5000, name);
    }
    for i in 1..8 {
        for name in ["a.bin", "b.bin"] {
            rec.poke(name, 4096 * (1 + i) + 100, &format!("{name}-{i}-"));
        }
    }
    rec.poke("a.bin", 8092, &"inside-over-bound-".repeat(8));
    // a long gap
    rec.mk("g.bin", "g");
    rec.poke("g.bin", 1000000, "END-OF-GAP");
    rec.poke("g.bin", 500000, "middle");
    // a file made by Linux tools: in place, across its clusters, past its end, cut short
    rec.poke("big.bin", 4090, "in-place-across-cluster");
    rec.poke("big.bin", 1048570, "MiB");
    let blen = find(rec.model, "big.bin").len();
    rec.poke("big.bin", blen + 5000, "past-the-end");
    let names: Vec<String> = model.iter().map(|(n, _)| n.clone()).collect();
    ops.push("umount".into());
    NtfsRange { nimg, ntfs_start, model, ops, marks, names }
}

/// The checks after the writes: the outputs `o` of the plan, the image from outside, a boot of its own that reads it.
pub fn ntfs_range_checks(r: &mut R, nt: &NtfsRange, o: &Outs) {
    let NtfsRange { nimg, ntfs_start, model, marks, names, .. } = nt;
    let mut ran = true;
    for (i, m) in marks.iter().enumerate() {
        if let Some(m) = m.as_ref().filter(|m| !o[i].contains(m.as_str())) {
            ran = false;
            r.say(format!("step {i}: wanted '{}', got: {}", m.trim_end(), o[i].trim_end()));
        }
    }
    r.check("NTFS positional writes ran", ran);
    let mut targs = vec![s_(nimg), ntfs_start.to_string(), String::new()];
    for n in names {
        let d = &model.iter().find(|(x, _)| x == n).unwrap().1;
        targs.push(format!("file:{n}={}:{}", d.len(), sha_hex(d)));
    }
    let (code, out, err) = r.tool("ntfs-check", &targs);
    let t = format!("{} {}", last_chars(&out, 600), last_chars(&err, 300));
    r.say(t);
    r.check(
        "NTFS positional writes: structure, sizes and content checked from outside",
        code == 0 && out.matches("NTFS FILE OK").count() == names.len(),
    );

    // the kernel reads it back by ranges after a remount
    let mut reads: Vec<(String, i64, usize)> = Vec::new();
    for n in names {
        let size = model.iter().find(|(x, _)| x == n).unwrap().1.len() as i64;
        let mut offsets: BTreeSet<i64> =
            [0, (size - 70).max(0), 4090, 4096 * 3 - 5, size - 1, size].into_iter().collect();
        if size <= 70000 {
            let mut k = 0;
            while k < size {
                offsets.insert(k);
                k += 4096;
            }
        }
        for off in offsets {
            reads.push((n.clone(), off, 64));
        }
        reads.push((n.clone(), size + 10, 8)); // beyond the end
    }
    let mut st: Vec<String> = vec!["mount d0p1".into()];
    st.extend(reads.iter().map(|(n, off, ln)| format!("peek {n} {off} {ln}")));
    st.extend(names.iter().map(|n| format!("stat {n}")));
    let o = r.boot(r.ide_n(&base(nimg), "d1", 1, true), st.iter().map(|s| Step::C(s.clone())).collect());
    let mut good = true;
    for (i, (n, off, ln)) in reads.iter().enumerate() {
        let m = &model.iter().find(|(x, _)| x == n).unwrap().1;
        let from = (*off).max(0) as usize;
        let want: &[u8] = if from >= m.len() { &[] } else { &m[from..(from + ln).min(m.len())] };
        let got = hexbytes(&o[1 + i]);
        if got != want {
            good = false;
            let t =
                format!("peek mismatch {n} {off} {:?} {:?}", &got[..got.len().min(40)], &want[..want.len().min(40)]);
            r.say(t);
        }
    }
    r.check("NTFS read_at: ranges over clusters, fragments, gaps and the end", good);
    r.check(
        "NTFS stat sizes",
        names.iter().enumerate().all(|(i, n)| {
            o[1 + reads.len() + i]
                .contains(&format!("file, {} bytes", model.iter().find(|(x, _)| x == n).unwrap().1.len()))
        }),
    );
}
