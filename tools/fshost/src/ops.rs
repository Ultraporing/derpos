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
