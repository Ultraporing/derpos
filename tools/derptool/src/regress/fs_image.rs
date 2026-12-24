//! fs_image

use super::*;

/// ext4 and NTFS from an image made by real Linux tools, in one boot: the image is disk d0 (snapshot=on, nothing is
/// written back; the reading tests come first, then the ext4 changes), a copy of it is d1 for the NTFS range
/// writes (checked from outside afterwards, then read back in a boot of its own).
pub fn g_fs_images(r: &mut R) {
    let Some(image) = r.image.clone() else { return };
    let nt = ntfs_range_prepare(r, &image);
    let mut p = Plan::default();
    let e1 = p.add(mount_steps("d0p2"));
    let e2 = p.add(steps!["mount d0p2", "ls"]);
    let n1 = p.add(mount_steps("d0p1"));
    let n2 = p.add(steps!["mount d0p1", "ls"]);
    let e3 = p.add(ext4_name_steps("d0p2"));
    let rt = p.add(ext4_poke_steps("d0p2"));
    let ms = p.add(ext4_extent_steps("d0p2"));
    let range = p.add(nt.ops.iter().map(|s| Step::C(s.clone())).collect());
    let mut extra = r.ide_n(&s_(&image), "d1", 1, true);
    extra.extend(r.ide_n(&base(&nt.nimg), "d2", 2, false));
    let all = r.boot(extra, p.steps);

    mount_checks(r, "ext4", (1432, 2869, 3559), &all.seg(e1), &all.seg(e2));
    ext4_checks(r, &all.seg(e3), &all.seg(rt), &all.seg(ms));
    mount_checks(r, "NTFS", (1486, 2923, 3613), &all.seg(n1), &all.seg(n2));
    ntfs_range_checks(r, &nt, &all.seg(range));
    ntfs_rename_checks(r, &image, nt.ntfs_start);
    ntfs_grown_checks(r, &image, nt.ntfs_start);
}

fn mount_steps(part: &str) -> Vec<Step> {
    steps![
        format!("mount {part}"),
        "sum hello.txt",
        "sum big.bin",
        "sum \"A long name with spaces.txt\"",
        "sum Grüße.txt",
        "sum dir/sub/deep.txt",
        "sum many/f299.txt",
        "ls many"
    ]
}

fn mount_checks(r: &mut R, fs_name: &str, sums: (u32, u32, u32), o: &Outs, ls: &Outs) {
    let (hello_sum, long_sum, umlaut_sum) = sums;
    r.check(&format!("{fs_name}: mount"), o[0].contains(&format!("({fs_name}) read-only")));
    r.check(
        &format!("{fs_name}: sums"),
        o[1].contains(&format!("sum {hello_sum}"))
            && o[2].contains("5243657 bytes, sum 668735857")
            && o[3].contains(&format!("sum {long_sum}"))
            && o[4].contains(&format!("sum {umlaut_sum}"))
            && o[6].contains("sum 622"),
    );
    r.check(&format!("{fs_name}: 300 files listed"), o[7].matches(".txt").count() == 300);
    r.check(&format!("{fs_name}: non-ASCII name listed"), ls[1].contains("Grüße.txt"));
}

const NAME: &str = "Ünï €中文 😀.txt";

fn ext4_name_steps(part: &str) -> Vec<Step> {
    steps![
        format!("mount {part} -w"),
        format!("write \"{NAME}\" Inhalt"),
        format!("mount {part}"),
        "ls",
        format!("cat \"{NAME}\"")
    ]
}

/// Native positional I/O: across a block boundary, a gap (hole), cut and grow, in place inside a big file.
fn ext4_poke_steps(part: &str) -> Vec<Step> {
    steps![
        format!("mount {part} -w"),
        "write rt.bin 0123456789\\n",
        "poke rt.bin 4090 ABCDEFGHIJKL",
        "peek rt.bin 4088 14",
        "poke rt.bin 20000 XY",
        "stat rt.bin",
        "peek rt.bin 19998 4",
        "truncate rt.bin 4093",
        "peek rt.bin 4088 16",
        "truncate rt.bin 9000",
        "sum rt.bin",
        "poke big.bin 8190 ABCDEFGH",
        "peek big.bin 8188 12",
        "stat big.bin",
        format!("mount {part}"),
        "sum rt.bin",
        "peek big.bin 8188 12"
    ]
}

/// Seven separate extents (the tree gets a leaf block), cut back below that, remount.
fn ext4_extent_steps(part: &str) -> Vec<Step> {
    steps![
        format!("mount {part} -w"),
        "write ms.bin a\\n",
        "poke ms.bin 4096 B",
        "poke ms.bin 12288 C",
        "poke ms.bin 20480 D",
        "poke ms.bin 28672 E",
        "poke ms.bin 36864 F",
        "poke ms.bin 45056 G",
        "sum ms.bin",
        "truncate ms.bin 20000",
        "sum ms.bin",
        "truncate ms.bin 100",
        "sum ms.bin",
        format!("mount {part}"),
        "sum ms.bin"
    ]
}

fn ext4_checks(r: &mut R, o: &Outs, rt: &Outs, ms: &Outs) {
    r.check("ext4: non-ASCII name round-trip", o[3].contains(&format!("  {NAME}\n")) && o[4].contains("Inhalt\n"));
    r.check("ext4: poke across a block boundary", rt[3].contains("41 42 43 44 45 46 47 48 49 4a 4b 4c"));
    r.check(
        "ext4: poke past the end leaves a gap of zeros",
        rt[5].contains("file, 20002 bytes") && rt[6].contains("00 00 58 59"),
    );
    r.check(
        "ext4: truncate cuts, truncate grows with zeros",
        rt[8].contains("41 42 43") && !rt[8].contains("44 45") && rt[10].contains("9000 bytes, sum 733"),
    );
    r.check(
        "ext4: poke inside a big file keeps its size",
        rt[12].contains("41 42 43 44 45 46 47 48") && rt[13].contains("file, 5243657 bytes"),
    );
    r.check("ext4: file with several extents", ms[8].contains("45057 bytes, sum 518"));
    r.check(
        "ext4: truncating a file with several extents",
        ms[10].contains("20000 bytes, sum 240") && ms[12].contains("100 bytes, sum 107"),
    );
    r.check("ext4: several-extent changes survive a remount", ms[14].contains("100 bytes, sum 107"));
    r.check(
        "ext4: positional changes survive a remount",
        rt[15].contains("9000 bytes, sum 733") && rt[16].contains("41 42 43 44 45 46 47 48"),
    );
}
