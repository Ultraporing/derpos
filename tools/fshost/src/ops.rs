//! The changes made while the power may fail: every kind the drivers can make, sized to split and free tree blocks.

use crate::block::Result;
use crate::fs::FileSystem;

pub type Op = (String, Box<dyn Fn(&mut dyn FileSystem) -> Result<()>>);

pub fn pattern(seed: u32, length: usize) -> Vec<u8> {
    (0..length).map(|i| (i as u32).wrapping_mul(2654435761).wrapping_add(seed).to_le_bytes()[2]).collect()
}

fn op(name: impl Into<String>, run: impl Fn(&mut dyn FileSystem) -> Result<()> + 'static) -> Op {
    (name.into(), Box::new(run))
}

fn write(path: &str, seed: u32, length: usize) -> Op {
    let path = path.to_string();
    op(format!("write {path} {length}"), move |fs| fs.write_file(&path, &pattern(seed, length)))
}

/// Changes to the folder of `fshost/xfs-split`: 600 names of one file, its directory blocks partly spread over single
/// filesystem blocks.
pub fn split_folder() -> Vec<Op> {
    let long =
        |i: usize| format!("/frag/a-name-long-enough-that-only-a-few-fit-into-one-directory-block-of-four-kib-{i}");
    let mut out = Vec::new();
    // every block of the folder loses names, then blocks at its end
    for i in (100..700).step_by(83).chain(690..700) {
        let path = long(i);
        out.push(op(format!("remove {i}"), move |fs| fs.remove(&path)));
    }
    let (from, to) = (long(400), "/frag/short".to_string());
    out.push(op("rename in the folder", move |fs| fs.rename(&from, &to).map(|_| ())));
    out.push(write("/frag/new", 8, 3000));
    out.push(op("mkdir /frag/d", |fs| fs.mkdir("/frag/d")));
    let from = long(401);
    out.push(op("rename into a folder", move |fs| fs.rename(&from, "/frag/d/moved").map(|_| ())));
    out
}

fn rename(from: String, to: String) -> Op {
    op(format!("rename {from:.40} to {to:.40}"), move |fs| fs.rename(&from, &to).map(|_| ()))
}

fn remove(path: &'static str) -> Op {
    op(format!("remove {path}"), move |fs| fs.remove(path))
}

/// The change has to be refused: `what` is in the message.
fn refused(name: &'static str, what: &'static str, run: impl Fn(&mut dyn FileSystem) -> Result<()> + 'static) -> Op {
    op(name, move |fs| match run(fs) {
        Err(e) if e.contains(what) => Ok(()),
        Err(e) => Err(e),
        Ok(()) => Err("was not refused"),
    })
}

/// Changes to the names of `fshost/xfs-parent`, a volume as `mkfs.xfs` 7 makes it (parent pointers, metadata
/// directory): hard links, names too long to leave room for the data of the file, a symbolic link, a device, and a
/// file whose names lie outside its inode.
pub fn parents() -> Vec<Op> {
    let long = |first: &str| format!("{first}{}", "n".repeat(254));
    let mut out = vec![op("mkdir /s", |fs| fs.mkdir("/s"))];
    // names that fit into the inode of the folder until its own name takes the room
    out.extend((0..6).map(|i| write(&format!("/s/a-name-in-the-short-folder-{i}"), i, 10)));
    out.push(rename("/s".into(), long("/s")));
    // a folder in pieces (files written between its blocks), moved to another folder under a name that leaves so
    // little room that its extent list becomes a tree
    out.push(op("mkdir /t", |fs| fs.mkdir("/t")));
    out.extend((0..90).map(|i| write(&format!("/t/{}-{i}", "t".repeat(200)), i, 4096)));
    out.push(rename("/t".into(), format!("/d/{}", "t".repeat(254))));
    out.extend([
        rename("/d/link1".into(), "/d/link-renamed".into()),
        remove("/d/link2"),
        rename("/d/link3".into(), format!("/d/{}", "a".repeat(150))),
        rename("/d/plain".into(), "/plain".into()),
        // the data fork of these has to make room for the longer name
        rename("/frag".into(), long("/d/b")),
        rename("/short".into(), long("/c")),
        rename("/dev".into(), long("/d/e")),
        rename("/labelled".into(), format!("/d/{}", "l".repeat(120))),
        rename("/d".into(), long("/f")),
        rename(long("/f"), "/d".into()),
        write("/d/new", 9, 9000),
        rename("/d/new".into(), long("/g")),
        remove("/plain"),
        op("mkdir long", move |fs| fs.mkdir(&long("/h"))),
        refused("rename a file of many names", "names or attributes", |fs| fs.rename("/many", "/more").map(|_| ())),
        refused("remove one of many names", "names or attributes", |fs| fs.remove("/many")),
        // it would leave the data less than Linux leaves it
        refused("rename to a name that leaves the data no room", "names or attributes", |fs| {
            let from = format!("/d/{}", "l".repeat(120));
            fs.rename(&from, &format!("/d/{}", "l".repeat(200))).map(|_| ())
        }),
    ]);
    out
}

/// `many` files in one folder make directories and trees grow past their first block.
pub fn script(many: usize) -> Vec<Op> {
    let mut out = vec![
        op("mkdir /pc", |fs| fs.mkdir("/pc")),
        write("/pc/small", 1, 100),
        write("/pc/big", 2, 300_000),
        write("/pc/small", 3, 5_000),
        write("/pc/empty", 4, 0),
        op("mkdir /pc/sub", |fs| fs.mkdir("/pc/sub")),
        op("mkdir /pc/many", |fs| fs.mkdir("/pc/many")),
    ];
    for i in 0..many {
        out.push(write(&format!("/pc/many/a-rather-long-file-name-{i:04}"), i as u32, i % 3 * 700));
    }
    out.push(write("/pc/big", 5, 700_000));
    out.push(op("write_at /pc/big", |fs| match fs.ranges() {
        true => fs.write_at("/pc/big", 100_000, &pattern(6, 5000)),
        false => fs.write_file("/pc/big", &pattern(6, 5000)),
    }));
    out.push(op("set_len /pc/big", |fs| match fs.ranges() {
        true => fs.set_len("/pc/big", 1234),
        false => fs.write_file("/pc/big", &pattern(7, 1234)),
    }));
    out.push(op("rename file", |fs| fs.rename("/pc/big", "/pc/sub/moved").map(|_| ())));
    out.push(op("rename folder", |fs| fs.rename("/pc/sub", "/pc/many/sub-moved").map(|_| ())));
    for i in 0..many * 2 / 3 {
        let path = format!("/pc/many/a-rather-long-file-name-{i:04}");
        out.push(op(format!("remove {path}"), move |fs| fs.remove(&path)));
    }
    out.push(op("remove moved", |fs| fs.remove("/pc/many/sub-moved/moved")));
    out.push(op("rmdir", |fs| fs.remove("/pc/many/sub-moved")));
    out
}
