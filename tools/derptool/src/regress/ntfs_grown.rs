//! Deleting and renaming in a large NTFS directory, emptying a grown folder and growing the MFT; the indexes are
//! walked from outside.

use super::*;

fn long(i: usize) -> String {
    format!("renamed-{i:03}-{}.txt", "to-a-much-longer-name-".repeat(4))
}

fn index_ok(disk: &Path, start: u64, folder: &str, expected: &[String]) -> bool {
    let mut args = vec![s_(disk), start.to_string(), folder.to_string()];
    args.extend_from_slice(expected);
    crate::check::run("ntfs-check", &args) == 0
}

pub fn ntfs_grown_checks(r: &mut R, image: &Path, start: u64) {
    let disk = r.work.join("ntfsgrow.img");
    let _ = fs::copy(image, &disk);
    let mut steps = vec![Step::C("mount d0p1 -w".into())];
    // 250 of the 300 entries of a folder, in an order that hits inner nodes and empties leaves
    steps.extend((0..250).map(|i| Step::C(format!("rm many/f{:03}.txt", i * 7 % 300))));
    let kept: Vec<usize> = (250..300).map(|i| i * 7 % 300).collect();
    steps.extend(kept[..20].iter().map(|&i| Step::C(format!("mv many/f{i:03}.txt many/{}", long(i)))));
    steps.push(Step::C("mkdir grown".into()));
    steps.extend((0..200).map(|i| Step::C(format!("write grown/file-with-a-long-name-{:03}.txt x", i * 13 % 200))));
    steps.extend((0..200).map(|i| Step::C(format!("rm grown/file-with-a-long-name-{:03}.txt", i * 11 % 200))));
    steps.push(Step::C("rm grown".into()));
    steps.extend((0..100).map(|i| Step::C(format!("write new-{i:03}.txt x"))));
    steps.extend(steps!["ls", "ls many"]);
    let count = steps.len();
    let o = r.boot(r.ide_n(&base(&disk), "g0", 1, false), steps);
    let (root, many) = (&o[count - 2], &o[count - 1]);
    let mut names: Vec<String> = kept[..20].iter().map(|&i| long(i)).collect();
    names.extend(kept[20..].iter().map(|i| format!("f{i:03}.txt")));
    r.check(
        "NTFS: delete and rename in a large folder, a grown folder emptied and removed",
        names.iter().all(|n| many.contains(n.as_str()))
            && many.matches(".txt").count() == 50
            && !root.contains("grown"),
    );
    r.check("NTFS: the MFT grows for new files", (0..100).all(|i| root.contains(&format!("new-{i:03}.txt"))));
    r.check(
        "NTFS: the changed indexes are sound, checked from outside",
        index_ok(&disk, start, "many", &names) && index_ok(&disk, start, "", &[]),
    );
}
