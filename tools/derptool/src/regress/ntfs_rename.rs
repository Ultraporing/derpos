//! Renaming on NTFS: moves inside a full folder, and a rename that a write error breaks off in the middle.

use super::*;

/// Offset in the image of the flags byte of $VOLUME_INFORMATION (record 3).
fn flags_at(vol: &mut Ntfs) -> Option<u64> {
    let (cluster, record) = (vol.cluster, vol.record);
    let at = vol.mft.first()?.1? * cluster + 3 * record;
    let fixed = Ntfs::fix(&vol.read(at, record as usize)?)?;
    let mut attr = u16_at(&fixed, 0x14) as usize;
    while u32_at(&fixed, attr) != 0x70 {
        attr += u32_at(&fixed, attr + 4).max(8) as usize;
        if attr + 8 > fixed.len() {
            return None;
        }
    }
    Some(vol.start + at + (attr + u16_at(&fixed, attr + 0x14) as usize + 10) as u64)
}

fn dirty_flag(path: &Path, start: u64) -> Option<bool> {
    let mut vol = Ntfs::open(path, start)?;
    let at = flags_at(&mut vol)? - vol.start;
    Some(vol.read(at, 1)?[0] & 1 != 0)
}

pub fn ntfs_rename_checks(r: &mut R, image: &Path, start: u64) {
    moves(r, image, start);
    interrupted(r, image, start);
}

fn moves(r: &mut R, image: &Path, start: u64) {
    let disk = r.work.join("ntfsmv.img");
    let _ = fs::copy(image, &disk);
    let long = |i: usize| format!("f{i:03}-{}.txt", "a-much-longer-name-".repeat(4));
    let count = 24;
    let mut steps = vec![Step::C("mount d0p1 -w".into())];
    steps.extend((0..count).map(|i| Step::C(format!("mv many/f{i:03}.txt many/{}", long(i)))));
    steps.extend(steps!["ls many"]);
    let o = r.boot(r.ide_n(&base(&disk), "m0", 1, false), steps);
    let listed = &o[count + 1];
    // an entry that is or would become a key above the leaves is refused: copy and remove could not remove it either
    let each = (0..count).all(|i| {
        let (new, old) = (listed.contains(&long(i)), listed.contains(&format!(" f{i:03}.txt")));
        new != old && (new || o[i + 1].contains("would split") || o[i + 1].contains("cannot be removed yet"))
    });
    let moved = (0..count).filter(|&i| listed.contains(&long(i))).count();
    r.check(
        "NTFS: moves in a full folder work or are refused, never leaving two names",
        each && moved > count / 2 && listed.matches(".txt").count() == 300,
    );
    r.check("NTFS: a rename leaves the volume clean", dirty_flag(&disk, start) == Some(false));
}

fn interrupted(r: &mut R, image: &Path, start: u64) {
    let disk = r.work.join("ntfsint.img");
    let _ = fs::copy(image, &disk);
    let found = Ntfs::open(&disk, start).and_then(|mut v| {
        let (number, _) = v.root_record("hello.txt")?;
        Some(start + (v.mft.first()?.1? * v.cluster + number * v.record) / 512)
    });
    let Some(sector) = found else { fatal("hello.txt not found in the NTFS image") };
    // the write of the file's record fails: the new entry is there, record and old entry are as before
    let broken = format!(
        "driver=blkdebug,node-name=nr,image.driver=file,image.filename=ntfsint.img,inject-error.0.event=none,\
         inject-error.0.iotype=write,inject-error.0.errno=5,inject-error.0.sector={sector}"
    );
    let o = r.boot(
        sv!["-blockdev", broken, "-device", "ide-hd,drive=nr,bus=ide.1"],
        steps!["mount d0p1 -w", "mv hello.txt renamed.txt", "write other.txt x"],
    );
    let failed = o[2].contains("read-only");
    let o = r.boot(r.ide_n(&base(&disk), "n0", 1, true), steps!["mount d0p1 -w"]);
    r.check(
        "NTFS: an interrupted rename leaves the volume dirty and nothing more is written",
        dirty_flag(&disk, start) == Some(true) && failed && o[0].contains("dirty"),
    );
    // as if the flag had been lost: the second name must still not free the file
    if let Some(at) = Ntfs::open(&disk, start).and_then(|mut v| flags_at(&mut v))
        && let Ok(mut file) = fs::OpenOptions::new().read(true).write(true).open(&disk)
    {
        let mut byte = [0u8];
        let _ = file.seek(SeekFrom::Start(at)).and_then(|_| file.read_exact(&mut byte));
        byte[0] &= !1;
        let _ = file.seek(SeekFrom::Start(at)).and_then(|_| file.write_all(&byte));
    }
    let o =
        r.boot(r.ide_n(&base(&disk), "i0", 1, false), steps!["mount d0p1 -w", "ls", "rm renamed.txt", "sum hello.txt"]);
    r.check(
        "NTFS: the leftover name of an interrupted rename is not deleted",
        o[1].contains("renamed.txt") && o[2].contains("does not match") && o[3].contains("sum 1486"),
    );
}
