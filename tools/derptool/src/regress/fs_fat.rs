//! fs_fat

use super::*;

pub(super) fn fat_basic_steps(disk: usize) -> Vec<Step> {
    let p = format!("d{disk}p1");
    steps![
        format!("mount {p} -w"),
        "write new.txt written by DerpOS",
        "mkdir docs",
        "cp hello.txt docs/copy.txt",
        "write hello.txt overwritten",
        "write tmp.txt x",
        "rm tmp.txt",
        format!("mount {p}"),
        "cat new.txt",
        "cat docs/copy.txt",
        "cat hello.txt",
        "ls",
        "irq"
    ]
}

/// FAT32 write and re-read, then (after the boot) the structure of the image and the interrupts.
pub(super) fn fat_basic_checks(r: &mut R, kind: &str, o: &Outs, disk: &Path) {
    r.check(
        &format!("{kind}: FAT32 write and re-read"),
        o[8].contains("written by DerpOS")
            && o[9].contains("Hello from FAT32!")
            && o[10].contains("overwritten")
            && !o[11].to_lowercase().contains("tmp.txt"),
    );
    let ok = r.disk_ok(disk);
    r.check(&format!("{kind}: FAT32 structure"), ok);
    if kind == "nvme" || kind == "ahci" {
        // q35 has an AHCI controller of its own that takes a vector too: the busiest vector counts
        let count = vector_counts(&o[12]).into_iter().max().unwrap_or(0);
        r.check(&format!("{kind}: completion interrupts arrive"), count > 10);
    }
}

pub fn g_fs_nvme(r: &mut R) {
    let disk = r.new_disk("nvme.img");
    let o = r.boot(r.attach("nvme", &base(&disk)), fat_basic_steps(0));
    fat_basic_checks(r, "nvme", &o, &disk);
}

/// The stick shares its controller with a keyboard: a Shift press (no character) must come as the controller's
/// input interrupt, the stick's transfers as its transfer interrupt.
pub fn g_fs_usb(r: &mut R) {
    let disk = r.new_disk("usb.img");
    let mut extra = r.attach("usb", &base(&disk));
    extra.extend(sv!["-device", "usb-kbd,bus=x.0"]);
    let mut steps = fat_basic_steps(0);
    steps.extend([Step::M("sendkey shift".into()), Step::W(0.5), Step::C("irq".into())]);
    // a second stick whose cache cannot be written back (QEMU's blkdebug fails every flush)
    let failing = r.new_disk("usbflush.img");
    let broken = format!(
        "driver=blkdebug,node-name=fl,image.driver=file,image.filename={},inject-error.0.event=none,\
         inject-error.0.iotype=flush,inject-error.0.errno=5",
        base(&failing)
    );
    extra.extend(sv!["-blockdev", broken, "-device", "usb-storage,bus=x.0,drive=fl"]);
    steps.extend(steps!["mount d1p1 -w", "write unsynced.txt x"]);
    let o = r.boot(extra, steps);
    fat_basic_checks(r, "usb", &o, &disk);
    r.check("usb: transfer interrupts arrive", named_count(&o[12], "xhci") > 10);
    r.check("usb: a key press raises the input interrupt", named_count(&o[13], "xhci input") > 0);
    r.check(
        "usb: a write-back the drive refuses is an error",
        o[14].contains("(FAT32) read-write") && o[15].contains("I/O error"),
    );
}

/// Everything that runs on a stick on the AHCI controller shares one boot, each test with a disk of its own (the
/// first one first: its interrupt count is read right after it). Every test starts with its own `mount`.
pub fn g_fs_ahci(r: &mut R) {
    let ahci = r.new_disk("ahci.img");
    let early = r.new_disk("early.img");
    let range = r.new_disk("range.img");
    let range2 = r.new_disk("range2.img");
    let exfat = r.work.join("exfat.img");
    make_exfat_disk(&exfat);
    let derpfs = r.new_disk("derpfs.img");
    let disks = [&ahci, &early, &range, &range2, &exfat, &derpfs];
    let mut extra = Vec::new();
    for (i, d) in disks.iter().enumerate() {
        extra.extend(r.ide_n(&base(d), &format!("a{i}"), i, false));
    }
    let mut p = Plan::default();
    let basic = p.add(fat_basic_steps(0));
    let files = fat_files_plan(&mut p, 1);
    let (st1, ex1) = range_scenario("d2p1", false);
    let range1 = p.add(st1.iter().map(|s| Step::C(s.clone())).collect());
    let (st2, ex2) = range_scenario("d3p1", true);
    let range2s = p.add(st2.iter().map(|s| Step::C(s.clone())).collect());
    let (st3, ex3) = range_scenario("d4p1", true); // exFAT clusters are 4 KiB too
    let range3 = p.add(st3.iter().map(|s| Step::C(s.clone())).collect());
    let cursor = p.add(exfat_cursor_steps("d4p1"));
    let derp = p.add(derpfs_steps(5));
    let names = p.add(steps!["lsblk"]);
    let renamed = p.add(rename_steps("d4p1"));
    let renamed2 = p.add(rename_steps("d5p2"));
    let all = r.boot(extra, p.steps);

    fat_basic_checks(r, "ahci", &all.seg(basic), &ahci);
    fat_files_checks(r, &files.iter().map(|&s| all.seg(s)).collect::<Vec<_>>(), &early);
    range_checks(r, "FAT32", &all.seg(range1), st1.len(), &ex1, false, &range);
    range_checks(r, "FAT32 (wide)", &all.seg(range2s), st2.len(), &ex2, false, &range2);
    range_checks(r, "exFAT", &all.seg(range3), st3.len(), &ex3, true, &exfat);
    exfat_cursor_checks(r, &all.seg(cursor));
    r.check("exFAT: structure after the changes between reads", exfat_disk_problem(&exfat).is_none());
    r.check("exFAT: lsblk shows the label of the volume", all.seg(names)[0].contains("Stick One"));
    derpfs_checks(r, &all.seg(derp), &derpfs);
    rename_checks(r, "exFAT", &all.seg(renamed));
    rename_checks(r, "DerpFS", &all.seg(renamed2));
    r.check("exFAT: structure after renaming", exfat_disk_problem(&exfat).is_none());
    r.check(
        "DerpFS: structure after renaming",
        r.tool("mkderpfs", &["check".to_string(), s_(&derpfs), "2".to_string()]).0 == 0,
    );
}

/// A disk with 4096-byte sectors (NVMe): partitions, reading and writing through the 512-byte view.
pub fn g_fs_4k(r: &mut R) {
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
    r.check("4K sectors: partitions found", o[0].contains("d0p1") && o[0].contains("d0p2"));
    r.check(
        "4K sectors: FAT32 write and re-read",
        o[5].contains("written on 4K") && o[6].contains("Hello from FAT32!"),
    );
}

/// The steps of the three boots that share the disk early.img (it is disk number `disk`): file commands, positional
/// access, long names. Returns the parts of the plan.
fn fat_files_plan(p: &mut Plan, disk: usize) -> Vec<Seg> {
    let m = format!("mount d{disk}p1");
    // file commands on a FAT32 volume: recursive copy, move into a folder, recursive remove
    let a = p.add(steps![
        format!("{m} -w"),
        "mkdir a",
        "write a/x.txt one\\n",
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
    ]);
    // positional access: read a range, write inside a file, grow it with a gap, cut it
    let b = p.add(steps![
        format!("{m} -w"),
        "write range.txt 0123456789",
        "peek range.txt 2 5",
        "poke range.txt 3 ABC",
        "cat range.txt",
        "poke range.txt 14 Z",
        "stat range.txt",
        "truncate range.txt 4",
        "cat range.txt",
        "stat range.txt"
    ]);
    // long names on FAT32: created, listed, read back after a remount, removed
    let c = p.add(steps![
        format!("{m} -w"),
        "write MixedCase.txt one",
        "mkdir Dokumente_und_Bilder",
        "write Dokumente_und_Bilder/Datei_äöü_€.txt two",
        "write a_really_long_file_name_number_two.document three",
        "write a_really_long_file_name_number_three.document four",
        "umount",
        m.clone(),
        "ls",
        "cat Dokumente_und_Bilder/Datei_äöü_€.txt",
        format!("{m} -w"),
        "rm a_really_long_file_name_number_two.document",
        "write bad:name.txt x",
        "ls",
        "write \"My Notes.txt\" hello there",
        "cat \"My Notes.txt\""
    ]);
    vec![a, b, c]
}

fn fat_files_checks(r: &mut R, parts: &[Outs], early: &Path) {
    let o = &parts[0];
    r.check("cp -r copies a folder tree", o[6].contains("two"));
    r.check("mv moves a file into a folder", o[8].contains("hello.txt") && !o[14].to_lowercase().contains("hello.txt"));
    r.check(
        "touch, wc and head",
        o[14].contains("t.txt") && o[10].contains("1 lines, 1 words, 4 bytes") && o[11].contains("two"),
    );
    r.check("rm -r removes folders", !o[14].contains("<DIR>"));
    r.check("rm -r / is refused", o[15].contains("refusing"));

    let o = &parts[1];
    r.check(
        "positional I/O (peek, poke, truncate)",
        o[2].contains("23456")
            && o[4].contains("012ABC6789")
            && o[6].contains("file, 15 bytes")
            && o[8].contains("012A")
            && o[9].contains("file, 4 bytes"),
    );

    let o = &parts[2];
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
    let fat_image = fs::read(early).unwrap_or_default();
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
fn range_checks(
    r: &mut R,
    fs_name: &str,
    o: &Outs,
    n: usize,
    expected: &[(String, String, usize)],
    exfat: bool,
    disk: &Path,
) {
    let texts: Vec<&String> = o.0.iter().take(n).collect();
    let shas: Vec<String> = texts.iter().flat_map(|t| find_shas(t)).collect();
    let sizes: Vec<usize> = texts.iter().flat_map(|t| find_sizes(t)).collect();
    let ok = shas == expected.iter().map(|e| e.1.clone()).collect::<Vec<_>>()
        && sizes == expected.iter().map(|e| e.2).collect::<Vec<_>>();
    r.check(
        &format!("{fs_name}: range I/O (peek, poke, truncate) matches the model"),
        ok && o[n - 1].contains("0 bytes"),
    );
    let structure = if exfat { exfat_disk_problem(disk).is_none() } else { r.disk_ok(disk) };
    r.check(&format!("{fs_name}: structure after range I/O"), structure);
}

/// Renaming and moving in place: a longer name (another entry set, another probe slot), a folder into another folder
/// and not into itself, a move to another folder, only the case.
fn rename_steps(mount: &str) -> Vec<Step> {
    steps![
        format!("mount {mount} -w"),
        "mkdir rn",
        "mkdir rn/dir",
        "write rn/dir/in.txt inner-text",
        "write rn/a.txt alpha-text",
        "mv rn/a.txt rn/renamed_to_a_much_longer_name_than_before.txt",
        "mkdir rn/t",
        "mv rn/dir rn/t/moved",
        "mv rn/t rn/t/moved/self",
        "mv rn/renamed_to_a_much_longer_name_than_before.txt rn/t/b.txt",
        "mv rn/t/b.txt rn/t/B.TXT",
        "cat rn/t/B.TXT",
        "cat rn/t/moved/in.txt",
        "ls rn",
        "ls rn/t",
    ]
}

fn rename_checks(r: &mut R, fs: &str, o: &Outs) {
    let kept = o[11].contains("alpha-text") && o[12].contains("inner-text");
    let names = !o[13].contains("a.txt") && !o[13].contains("dir") && !o[13].contains("renamed");
    let moved = o[14].contains("moved") && o[14].contains("B.TXT") && !o[14].contains("b.txt");
    r.check(&format!("{fs}: rename and move keep the content, only the new names are left"), kept && names && moved);
    r.check(&format!("{fs}: a folder is not moved into itself"), o[8].contains("itself"));
}
fn derpfs_steps(disk: usize) -> Vec<Step> {
    let p = format!("d{disk}p2");
    steps![
        format!("mkfs {p} --force"),
        format!("mount {p} -w"),
        "mkdir d",
        "write d/a.txt kept",
        "cp d/a.txt b.txt",
        "rm d/a.txt",
        format!("mount {p}"),
        "cat b.txt",
        "ls d",
        format!("mount {p} -w"),
        "mkdir \"Ordner €\"",
        "write \"Ordner €/中文 é.txt\" Inhalt ßЖ",
        format!("mount {p}"),
        "ls \"Ordner €\"",
        "cat \"Ordner €/中文 é.txt\"",
        "ls"
    ]
}

fn derpfs_checks(r: &mut R, o: &Outs, disk: &Path) {
    r.check("DerpFS: write and re-read", o[7].contains("kept") && !o[8].contains("a.txt"));
    r.check(
        "DerpFS: non-ASCII names round-trip",
        o[13].contains("  中文 é.txt\n") && o[14].contains("Inhalt ßЖ\n") && o[15].contains("Ordner €"),
    );
    // the partition number of the check is the 2 of d{n}p2
    let ok = r.tool("mkderpfs", &["check".to_string(), s_(disk), "2".to_string()]).0 == 0;
    r.check("DerpFS: structure", ok);
}
