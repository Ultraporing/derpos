//! fs_fat

use super::*;

pub fn g_fs_fat(r: &mut R) {
    // FAT32 on AHCI, NVMe and USB
    for kind in ["ahci", "nvme", "usb"] {
        let disk = r.new_disk(&format!("{kind}.img"));
        let o = r.boot(
            r.attach(kind, &base(&disk)),
            steps![
                "mount d0p1 -w",
                "write new.txt written by DerpOS",
                "mkdir docs",
                "cp hello.txt docs/copy.txt",
                "write hello.txt overwritten",
                "write tmp.txt x",
                "rm tmp.txt",
                "mount d0p1",
                "cat new.txt",
                "cat docs/copy.txt",
                "cat hello.txt",
                "ls",
                "irq"
            ],
        );
        r.check(
            &format!("{kind}: FAT32 write and re-read"),
            o[8].contains("written by DerpOS")
                && o[9].contains("Hello from FAT32!")
                && o[10].contains("overwritten")
                && !o[11].to_lowercase().contains("tmp.txt"),
        );
        let ok = r.disk_ok(&disk);
        r.check(&format!("{kind}: FAT32 structure"), ok);
        if kind == "nvme" || kind == "ahci" {
            // q35 has an AHCI controller of its own that takes a vector too: the busiest vector counts
            let count = vector_counts(&o[12]).into_iter().max().unwrap_or(0);
            r.check(&format!("{kind}: completion interrupts arrive"), count > 10);
        }
    }

    // a disk with 4096-byte sectors (NVMe): partitions, reading and writing through the 512-byte view
    let d512 = r.new_disk("d512.img");
    let d4k = r.work.join("d4k.img");
    r.tool_ok("mk4k", &[s_(&d512), s_(&d4k)]);
    let o = r.boot(
        sv![
            "-drive",
            "format=raw,file=d4k.img,if=none,id=d1",
            "-device",
            "nvme,drive=d1,serial=derp4k,logical_block_size=4096,physical_block_size=4096"
        ],
        steps![
            "lsblk",
            "mount d0p1 -w",
            "write new.txt written on 4K",
            "cp hello.txt copy.txt",
            "mount d0p1",
            "cat new.txt",
            "cat copy.txt"
        ],
    );
    r.check(
        "4K sectors: partitions found",
        o[0].contains("d0p1") && o[0].contains("d0p2"),
    );
    r.check(
        "4K sectors: FAT32 write and re-read",
        o[5].contains("written on 4K") && o[6].contains("Hello from FAT32!"),
    );
}

pub fn g_fs_fat_files(r: &mut R) {
    r.new_disk("early.img");

    // file commands on a FAT32 volume: recursive copy, move into a folder, recursive remove
    let o = r.boot(
        r.ide("early.img", false),
        steps![
            "mount d0p1 -w",
            "mkdir a",
            "write a/x.txt one",
            "mkdir a/b",
            "write a/b/y.txt two",
            "cp -r a c",
            "cat c/b/y.txt",
            "mv hello.txt c",
            "ls c",
            "touch t.txt",
            "wc a/x.txt",
            "head -1 a/b/y.txt",
            "rm -r a",
            "rm -r c",
            "ls",
            "rm -r /"
        ],
    );
    r.check("cp -r copies a folder tree", o[6].contains("two"));
    r.check(
        "mv moves a file into a folder",
        o[8].contains("hello.txt") && !o[14].to_lowercase().contains("hello.txt"),
    );
    r.check(
        "touch, wc and head",
        o[14].contains("t.txt") && o[10].contains("1 lines, 1 words, 4 bytes") && o[11].contains("two"),
    );
    r.check("rm -r removes folders", !o[14].contains("<DIR>"));
    r.check("rm -r / is refused", o[15].contains("refusing"));

    // positional access: read a range, write inside a file, grow it with a gap, cut it
    let o = r.boot(
        r.ide("early.img", false),
        steps![
            "mount d0p1 -w",
            "write range.txt 0123456789",
            "peek range.txt 2 5",
            "poke range.txt 3 ABC",
            "cat range.txt",
            "poke range.txt 14 Z",
            "stat range.txt",
            "truncate range.txt 4",
            "cat range.txt",
            "stat range.txt"
        ],
    );
    r.check(
        "positional I/O (peek, poke, truncate)",
        o[2].contains("23456")
            && o[4].contains("012ABC6789")
            && o[6].contains("file, 15 bytes")
            && o[8].contains("012A")
            && o[9].contains("file, 4 bytes"),
    );

    // long names on FAT32: created, listed, read back after a remount, removed
    let o = r.boot(
        r.ide("early.img", false),
        steps![
            "mount d0p1 -w",
            "write MixedCase.txt one",
            "mkdir Dokumente_und_Bilder",
            "write Dokumente_und_Bilder/Datei_äöü_€.txt two",
            "write a_really_long_file_name_number_two.document three",
            "write a_really_long_file_name_number_three.document four",
            "umount",
            "mount d0p1",
            "ls",
            "cat Dokumente_und_Bilder/Datei_äöü_€.txt",
            "mount d0p1 -w",
            "rm a_really_long_file_name_number_two.document",
            "write bad:name.txt x",
            "ls",
            "write \"My Notes.txt\" hello there",
            "cat \"My Notes.txt\""
        ],
    );
    r.check(
        "long names survive a remount",
        has_all(
            &o[8],
            &[
                "MixedCase.txt",
                "Dokumente_und_Bilder",
                "a_really_long_file_name_number_two.document",
                "a_really_long_file_name_number_three.document",
            ],
        ),
    );
    r.check("long name with Unicode in a folder", o[9].contains("two"));
    r.check("quoted name with a space", o[15].contains("\nhello there\n"));
    // the entry of a file made by DerpOS carries the time of the clock (QEMU's clock is the host's, UTC)
    let fat_image = fs::read(r.work.join("early.img")).unwrap_or_default();
    let needle = b"MYNOTE~1TXT";
    let at = (1usize << 20..fat_image.len().saturating_sub(needle.len()))
        .find(|&i| fat_image[i] == b'M' && &fat_image[i..i + needle.len()] == needle);
    match at {
        None => r.check("FAT timestamp from the clock", false),
        Some(at) => {
            let f = &fat_image;
            let mtime = u16_at(f, at + 22) as i64;
            let mdate = u16_at(f, at + 24) as i64;
            let made = timegm(
                1980 + (mdate >> 9),
                mdate >> 5 & 15,
                mdate & 31,
                mtime >> 11,
                mtime >> 5 & 63,
                (mtime & 31) * 2,
            );
            let off = (now_secs() - made).abs();
            r.check(&format!("FAT timestamp from the clock ({off:.0} s off)"), off < 600.0);
        }
    }
    r.check(
        "long name removed, bad name refused",
        !o[13].contains("number_two") && o[13].contains("number_three") && o[12].contains("not allowed"),
    );
}

/// Native range I/O on FAT32 and exFAT: peek, poke and truncate against a model, across cluster borders, with gaps,
/// after a remount; then a structure check of the image.
pub fn range_check(r: &mut R, fs_name: &str, disk: PathBuf, wide: bool) {
    let (st, expected) = range_scenario("d0p1", wide || fs_name == "exFAT"); // exFAT clusters are 4 KiB too
    let o = r.boot(
        r.attach("ahci", &base(&disk)),
        st.iter().map(|s| Step::C(s.clone())).collect(),
    );
    let texts: Vec<&String> = o.0.iter().take(st.len()).collect();
    let shas: Vec<String> = texts.iter().flat_map(|t| find_shas(t)).collect();
    let sizes: Vec<usize> = texts.iter().flat_map(|t| find_sizes(t)).collect();
    let ok = shas == expected.iter().map(|e| e.1.clone()).collect::<Vec<_>>()
        && sizes == expected.iter().map(|e| e.2).collect::<Vec<_>>();
    r.check(
        &format!("{fs_name}: range I/O (peek, poke, truncate) matches the model"),
        ok && o[st.len() - 1].contains("0 bytes"),
    );
    let structure = if fs_name == "exFAT" {
        exfat_disk_problem(&disk).is_none()
    } else {
        r.disk_ok(&disk)
    };
    r.check(&format!("{fs_name}: structure after range I/O"), structure);
}

pub fn g_fs_fat_range(r: &mut R) {
    let d = r.new_disk("range.img");
    range_check(r, "FAT32", d, false);
    let d = r.new_disk("range2.img");
    range_check(r, "FAT32 (wide)", d, true);
}

pub fn g_fs_exfat(r: &mut R) {
    let exfat_disk = r.work.join("exfat.img");
    make_exfat_disk(&exfat_disk);
    range_check(r, "exFAT", exfat_disk, false);
}

pub fn g_fs_derpfs(r: &mut R) {
    let disk = r.new_disk("derpfs.img");
    let o = r.boot(
        r.attach("ahci", &base(&disk)),
        steps![
            "mkfs d0p2 --force",
            "mount d0p2 -w",
            "mkdir d",
            "write d/a.txt kept",
            "cp d/a.txt b.txt",
            "rm d/a.txt",
            "mount d0p2",
            "cat b.txt",
            "ls d",
            "mount d0p2 -w",
            "mkdir \"Ordner €\"",
            "write \"Ordner €/中文 é.txt\" Inhalt ßЖ",
            "mount d0p2",
            "ls \"Ordner €\"",
            "cat \"Ordner €/中文 é.txt\"",
            "ls"
        ],
    );
    r.check(
        "DerpFS: write and re-read",
        o[7].contains("kept") && !o[8].contains("a.txt"),
    );
    r.check(
        "DerpFS: non-ASCII names round-trip",
        o[13].contains("  中文 é.txt\n") && o[14].contains("Inhalt ßЖ\n") && o[15].contains("Ordner €"),
    );
    let ok = r.tool("mkderpfs", &["check".to_string(), s_(&disk), "2".to_string()]).0 == 0;
    r.check("DerpFS: structure", ok);
}

pub fn g_fs_detect(r: &mut R) {
    // signatures of filesystems DerpOS cannot mount are named: BitLocker in partition 1, APFS in partition 2
    let det = r.work.join("detect.img");
    let _ = fs::copy(&r.udisk, &det);
    {
        let mut img = fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(&det)
            .unwrap_or_else(|e| fatal(&format!("detect.img: {e}")));
        let mut entries = vec![0u8; 512];
        let _ = img.seek(SeekFrom::Start(2 * 512));
        let _ = img.read_exact(&mut entries);
        let starts: Vec<u64> = (0..2).map(|i| u64_at(&entries, 128 * i + 32)).collect();
        let _ = img.seek(SeekFrom::Start(starts[0] * 512 + 3));
        let _ = img.write_all(b"-FVE-FS-");
        let _ = img.seek(SeekFrom::Start(starts[1] * 512 + 32));
        let _ = img.write_all(b"NXSB");
    }
    let od = r.boot(r.ide("detect.img", false), steps!["lsblk", "mount d0p1", "mount d0p2"]);
    r.check(
        "lsblk names BitLocker and APFS",
        od[0].contains("BitLocker") && od[0].contains("APFS"),
    );
    r.check(
        "mount explains an unsupported volume",
        od[2].contains("APFS") && od[2].contains("not supported yet"),
    );
}
