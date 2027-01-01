//! The manifests of `kernel/firmware/` (`derptool firmware-manifest`), built into the kernel: what may be downloaded,
//! with size and SHA-256 of every file. Nothing that is not in here is ever written or handed to a driver.

use alloc::vec::Vec;

/// The biggest file a manifest may name (NVIDIA's GSP firmware is about 70 MiB).
const MAX_FILE: usize = 128 << 20;

static TEXTS: [&str; 8] = [
    include_str!("../../firmware/r8169.txt"),
    include_str!("../../firmware/tg3.txt"),
    include_str!("../../firmware/amdgpu.txt"),
    include_str!("../../firmware/i915.txt"),
    include_str!("../../firmware/xe.txt"),
    include_str!("../../firmware/nouveau.txt"),
    include_str!("../../firmware/nvidia.txt"),
    // files the tests serve themselves, for QEMU's teaching device
    include_str!("../../firmware/derptest.txt"),
];

#[derive(Clone, Copy)]
pub struct Item {
    pub path: &'static str,
    pub size: usize,
    pub sha: &'static str,
}

pub struct Group {
    pub name: &'static str,
    pub title: &'static str,
    /// the tag of linux-firmware the files are from
    pub release: &'static str,
    /// the command that makes the folder the files come from, for a group that linux-firmware does not carry
    pub folder: Option<&'static str>,
    /// patterns of Linux's device names
    pub devices: Vec<&'static str>,
    pub licences: Vec<Item>,
    /// the licence text of `WHENCE`
    pub notes: Vec<&'static str>,
    pub files: Vec<Item>,
    /// other names drivers ask for: (name, file)
    pub links: Vec<(&'static str, &'static str)>,
}

impl Group {
    /// Bytes of all firmware files.
    pub fn size(&self) -> u64 {
        self.files.iter().map(|f| f.size as u64).sum()
    }

    /// The file a driver means by `name`, which may be one of the other names.
    pub fn file(&self, name: &str) -> Option<&Item> {
        let name = self.links.iter().find(|(n, _)| *n == name).map_or(name, |l| l.1);
        self.files.iter().find(|f| f.path == name)
    }
}

/// A relative path of plain names: it is put below `/firmware` and behind a web address.
pub fn plain(path: &str) -> bool {
    path.len() <= 128
        && path.split('/').count() <= 6
        && path.split('/').all(|part| {
            !part.is_empty()
                && part != "."
                && part != ".."
                && part.bytes().all(|b| b.is_ascii_alphanumeric() || b"._+-".contains(&b))
        })
}

fn item(text: &'static str) -> Option<Item> {
    let mut words = text.split(' ');
    let (path, size, sha) = (words.next()?, words.next()?.parse::<usize>().ok()?, words.next()?);
    let hex = sha.len() == 64 && sha.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'));
    (plain(path) && (1..=MAX_FILE).contains(&size) && hex && words.next().is_none()).then_some(Item { path, size, sha })
}

/// None if any line is not understood: a manifest is taken as a whole or not at all.
fn parse(text: &'static str) -> Option<Group> {
    let mut group = Group {
        name: "",
        title: "",
        release: "",
        folder: None,
        devices: Vec::new(),
        licences: Vec::new(),
        notes: Vec::new(),
        files: Vec::new(),
        links: Vec::new(),
    };
    for line in text.lines().filter(|l| !l.is_empty()) {
        let (key, value) = line.split_once(' ')?;
        match key {
            "group" => group.name = value,
            "title" => group.title = value,
            "release" => group.release = value,
            "folder" => group.folder = Some(value),
            "device" => group.devices.push(value),
            "licence" => group.licences.push(item(value)?),
            "note" => group.notes.push(value),
            "file" => group.files.push(item(value)?),
            "link" => {
                let (name, to) = value.split_once(' ')?;
                if !plain(name) || !plain(to) {
                    return None;
                }
                group.links.push((name, to));
            }
            _ => return None,
        }
    }
    let named = plain(group.name) && plain(group.release) && !group.files.is_empty();
    let licensed = !group.licences.is_empty() || !group.notes.is_empty();
    (named && licensed).then_some(group)
}

pub fn groups() -> Vec<Group> {
    TEXTS.iter().filter_map(|t| parse(t)).collect()
}

pub fn group(name: &str) -> Option<Group> {
    groups().into_iter().find(|g| g.name == name)
}

pub fn selftest() -> bool {
    let sha = "0000000000000000000000000000000000000000000000000000000000000000";
    let refused = |text: alloc::string::String| parse(text.leak()).is_none();
    let with = |line: &str| alloc::format!("group g\nrelease 1\nnote n\nfile a 1 {sha}\n{line}\n");
    let all = groups();
    all.len() == TEXTS.len()
        && all.iter().all(|g| g.links.iter().all(|l| g.file(l.0).is_some()))
        && !refused(with("link b a"))
        && refused(with(&alloc::format!("file ../x 1 {sha}")))
        && refused(with(&alloc::format!("file /x 1 {sha}")))
        && refused(with(&alloc::format!("file x\\y 1 {sha}")))
        && refused(with(&alloc::format!("file b 0 {sha}")))
        && refused(with(&alloc::format!("file b 999999999999 {sha}")))
        && refused(with("file b 1 abc"))
        && refused(with("link ../b a"))
        && refused(with("surprise 1"))
}
