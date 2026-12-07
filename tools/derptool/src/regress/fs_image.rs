//! fs_image

use super::*;

pub fn g_fs_ext4(r: &mut R) {
    if let Some(image) = r.image.clone() {
        image_tests(r, &image, "ext4");
    }
}

/// ext4 or NTFS from an image made by real Linux tools (mounted with snapshot=on, nothing is written back).
pub fn image_tests(r: &mut R, image: &Path, only: &str) {
    let args = r.ide_d1(&s_(image), true);
    for (part, fs_name, hello_sum, long_sum, umlaut_sum) in
        [("d0p2", "ext4", 1432, 2869, 3559), ("d0p1", "NTFS", 1486, 2923, 3613)]
    {
        if fs_name != only {
            continue;
        }
        let o = r.boot(
            args.clone(),
            steps![
                format!("mount {part}"),
                "sum hello.txt",
                "sum big.bin",
                "sum \"A long name with spaces.txt\"",
                "sum Grüße.txt",
                "sum dir/sub/deep.txt",
                "sum many/f299.txt",
                "ls many"
            ],
        );
        r.check(
            &format!("{fs_name}: mount"),
            o[0].contains(&format!("({fs_name}) read-only")),
        );
        r.check(
            &format!("{fs_name}: sums"),
            o[1].contains(&format!("sum {hello_sum}"))
                && o[2].contains("5243657 bytes, sum 668735857")
                && o[3].contains(&format!("sum {long_sum}"))
                && o[4].contains(&format!("sum {umlaut_sum}"))
                && o[6].contains("sum 622"),
        );
        r.check(
            &format!("{fs_name}: 300 files listed"),
            o[7].matches(".txt").count() == 300,
        );
        let o = r.boot(args.clone(), steps![format!("mount {part}"), "ls"]);
        r.check(&format!("{fs_name}: non-ASCII name listed"), o[1].contains("Grüße.txt"));
        if fs_name == "ext4" {
            let name = "Ünï €中文 😀.txt";
            let o = r.boot(
                args.clone(),
                steps![
                    format!("mount {part} -w"),
                    format!("write \"{name}\" Inhalt"),
                    format!("mount {part}"),
                    "ls",
                    format!("cat \"{name}\"")
                ],
            );
            r.check(
                "ext4: non-ASCII name round-trip",
                o[3].contains(&format!("  {name}\n")) && o[4].contains("Inhalt\n"),
            );
            // native positional I/O: across a block boundary, a gap (hole), cut and grow, in place inside a big file
            let rt = r.boot(
                args.clone(),
                steps![
                    format!("mount {part} -w"),
                    "write rt.bin 0123456789",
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
                ],
            );
            r.check(
                "ext4: poke across a block boundary",
                rt[3].contains("41 42 43 44 45 46 47 48 49 4a 4b 4c"),
            );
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
            // seven separate extents (the tree gets a leaf block), cut back below that, remount
            let o = r.boot(
                args.clone(),
                steps![
                    format!("mount {part} -w"),
                    "write ms.bin a",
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
                ],
            );
            r.check("ext4: file with several extents", o[8].contains("45057 bytes, sum 518"));
            r.check(
                "ext4: truncating a file with several extents",
                o[10].contains("20000 bytes, sum 240") && o[12].contains("100 bytes, sum 107"),
            );
            r.check(
                "ext4: several-extent changes survive a remount",
                o[14].contains("100 bytes, sum 107"),
            );
            r.check(
                "ext4: positional changes survive a remount",
                rt[15].contains("9000 bytes, sum 733") && rt[16].contains("41 42 43 44 45 46 47 48"),
            );
        }
    }
}
