//! Shell commands for disks and files.

mod claims;
mod places;
pub use places::Place;
mod range;
mod unlock;
pub use unlock::volumes_generation;
mod write;

use crate::block::Result;
use crate::crypto::{crc32::crc32, sha256::sha256, sha512::sha512};
use crate::fs::{DirEntry, FileSystem, Kind};
use crate::part::{self, Volume};
use crate::{btrfs, derpfs, exfat, ext4, fat16, fat32, hfsplus, iso9660, ntfs, pci, print, println, xfs};
use alloc::boxed::Box;
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

type Mounter = fn(&Volume, bool) -> Result<Option<Box<dyn FileSystem>>>;
const DRIVERS: [(&str, Mounter); 10] = [
    ("DerpFS", derpfs::mount),
    ("FAT32", fat32::mount),
    ("FAT12/16", fat16::mount),
    ("ISO 9660", iso9660::mount),
    ("exFAT", exfat::mount),
    ("ext4", ext4::mount),
    ("NTFS", ntfs::mount),
    ("XFS", xfs::mount),
    ("btrfs", btrfs::mount),
    ("HFS+", hfsplus::mount),
];

pub struct Files {
    volumes: Vec<Volume>,
    mounted: Option<Box<dyn FileSystem>>,
    mounted_volume: Option<(String, bool)>, // name and writable of the mounted volume
    medium: Option<(usize, u32)>,           // disk and medium number of a mounted volume on a removable drive
    cwd: String,
    blocks: u32, // block::generation() when the volumes were looked for
}

/// Cuts the next word, or a "quoted string", off `rest`.
fn word<'a>(rest: &mut &'a str) -> &'a str {
    let s = rest.trim_start_matches([' ', '\t']); // other spaces may start a name
    let (stop, s) = match s.strip_prefix('"') {
        Some(inner) => ('"', inner),
        None => (' ', s),
    };
    let (head, tail) = s.split_once(stop).unwrap_or((s, ""));
    // after a closing quote the separating space belongs to the quote
    *rest = if stop == '"' { tail.strip_prefix(' ').unwrap_or(tail) } else { tail };
    head
}

impl Files {
    pub fn new() -> Files {
        Files {
            volumes: part::scan(),
            mounted: None,
            mounted_volume: None,
            medium: None,
            cwd: String::from("/"),
            blocks: crate::block::generation(),
        }
    }

    /// Looks for the volumes again if a disk came or went (USB sticks) and nothing is mounted (a mounted volume
    /// keeps its place in the list). An unlocked LUKS volume stays unlocked. True if the list was read again.
    pub fn sync_volumes(&mut self) -> bool {
        self.drop_stale();
        let now = crate::block::generation();
        if now == self.blocks || self.mounted.is_some() {
            return false;
        }
        self.blocks = now;
        let old = core::mem::take(&mut self.volumes);
        self.volumes = part::scan();
        for kept in old.into_iter().filter(|v| v.kind == "unlocked LUKS") {
            if let Some(v) = self.volumes.iter_mut().find(|v| v.disk == kept.disk && v.number == kept.number) {
                *v = kept;
            }
        }
        true
    }

    pub fn mounted_name(&self) -> Option<&'static str> {
        self.mounted.as_ref().map(|fs| fs.name())
    }

    /// (name for `mount`, description) of every volume.
    pub fn volume_list(&self) -> Vec<(String, String)> {
        self.volumes
            .iter()
            .map(|v| {
                let name = format!("d{}p{}", v.disk, v.number);
                let text = format!("{name}  {} MiB  {}", v.sectors / 2048, v.kind);
                (name, text)
            })
            .collect()
    }

    /// `path` must be absolute and normalized.
    pub fn list_dir(&mut self, path: &str) -> Result<Vec<DirEntry>> {
        match self.fs()?.list(path) {
            Err(e) => match self.resolve(path)? {
                resolved if resolved != path => self.fs()?.list(&resolved),
                _ => Err(e),
            },
            ok => ok,
        }
    }

    /// The entries of a directory, `path` relative to the current one or absolute.
    pub fn list(&mut self, path: &str) -> Result<Vec<DirEntry>> {
        let path = self.absolute(path);
        self.list_dir(&path)
    }

    pub fn read(&mut self, path: &str) -> Result<Vec<u8>> {
        let path = self.absolute(path);
        self.read_abs(&path)
    }

    /// Reads an absolute path, following symbolic links.
    fn read_abs(&mut self, path: &str) -> Result<Vec<u8>> {
        match self.fs()?.read_file(path) {
            Err(e) => match self.resolve(path)? {
                resolved if resolved != path => self.fs()?.read_file(&resolved),
                _ => Err(e),
            },
            ok => ok,
        }
    }

    /// Size and kind of a path (symbolic links followed), without reading the file.
    pub fn stat(&mut self, path: &str) -> Result<DirEntry> {
        let path = self.absolute(path);
        match self.fs()?.stat(&path) {
            Err(e) => match self.resolve(&path)? {
                resolved if resolved != path => self.fs()?.stat(&resolved),
                _ => Err(e),
            },
            ok => ok,
        }
    }

    /// Reads up to `out.len()` bytes at `offset` (symbolic links followed); how many were read.
    pub fn read_at(&mut self, path: &str, offset: u64, out: &mut [u8]) -> Result<usize> {
        let path = self.absolute(path);
        let path = self.resolve(&path)?;
        self.fs()?.read_at(&path, offset, out)
    }

    /// Writes at `offset`, growing the file if needed.
    pub fn write_at(&mut self, path: &str, offset: u64, data: &[u8]) -> Result<()> {
        let path = self.absolute(path);
        let path = self.resolve(&path)?;
        self.fs()?.write_at(&path, offset, data)
    }

    /// Cuts or extends a file.
    pub fn set_len(&mut self, path: &str, len: u64) -> Result<()> {
        let path = self.absolute(path);
        let path = self.resolve(&path)?;
        self.fs()?.set_len(&path, len)
    }

    /// Follows symbolic links in an absolute path; the path itself if there are none
    /// (or the part that cannot be looked up: the caller's error stands).
    fn resolve(&mut self, path: &str) -> Result<String> {
        let mut path = String::from(path);
        'again: for _ in 0..16 {
            let parts: Vec<String> = path.split('/').filter(|p| !p.is_empty()).map(String::from).collect();
            let mut prefix = String::new();
            for (i, part) in parts.iter().enumerate() {
                let entries = match self.fs()?.list(if prefix.is_empty() { "/" } else { &prefix }) {
                    Ok(entries) => entries,
                    Err(_) => return Ok(path),
                };
                match entries.into_iter().find(|e| e.name == *part) {
                    Some(DirEntry { kind: Kind::Symlink(target), .. }) if !target.is_empty() => {
                        let base = if target.starts_with('/') { target } else { format!("{prefix}/{target}") };
                        path = self.absolute(&format!("{base}/{}", parts[i + 1..].join("/")));
                        continue 'again;
                    }
                    Some(_) => {}
                    None => return Ok(path),
                }
                prefix = format!("{prefix}/{part}");
            }
            return Ok(path);
        }
        Err("too many levels of symbolic links")
    }

    /// Creates or replaces a file.
    pub fn write(&mut self, path: &str, data: &[u8]) -> Result<()> {
        let path = self.absolute(path);
        self.fs()?.write_file(&path, data)
    }

    /// Joins cwd and path and resolves "." and "..".
    fn absolute(&self, path: &str) -> String {
        let joined = if path.starts_with('/') { String::from(path) } else { format!("{}/{path}", self.cwd) };
        let mut parts: Vec<&str> = Vec::new();
        for p in joined.split('/') {
            match p {
                "" | "." => {}
                ".." => {
                    parts.pop();
                }
                _ => parts.push(p),
            }
        }
        format!("/{}", parts.join("/"))
    }

    fn fs(&mut self) -> Result<&mut Box<dyn FileSystem>> {
        self.drop_stale();
        self.mounted.as_mut().ok_or("nothing mounted")
    }

    pub fn make_dir(&mut self, path: &str) -> Result<()> {
        let path = self.absolute(path);
        self.fs()?.mkdir(&path)
    }

    /// Removes one file or one empty folder (what unlink and rmdir do).
    pub fn remove_entry(&mut self, path: &str) -> Result<()> {
        let path = self.absolute(path);
        if path == "/" {
            return Err("refusing to remove the root");
        }
        self.fs()?.remove(&path)
    }

    /// Removes a file, or a folder with everything in it.
    pub fn remove_all(&mut self, path: &str) -> Result<()> {
        let path = self.absolute(path);
        if path == "/" {
            return Err("refusing to remove the root");
        }
        self.remove_tree(&path)
    }

    /// Copies a file or a folder to a name that is not taken.
    pub fn copy_any(&mut self, from: &str, to: &str) -> Result<()> {
        let (from, to) = (self.absolute(from), self.absolute(to));
        if from == to || to.starts_with(&format!("{}/", from.trim_end_matches('/'))) {
            return Err("cannot copy onto itself or into itself");
        }
        if self.exists(&to) {
            return Err("the target exists");
        }
        if self.is_dir(&from) {
            self.copy_tree(&from, &to)
        } else {
            let data = self.read_abs(&from)?;
            self.fs()?.write_file(&to, &data)
        }
    }

    /// Moves a file or folder to a name that is not taken: renamed where the file system can, else copied,
    /// checked, then removed.
    pub fn move_any(&mut self, from: &str, to: &str) -> Result<()> {
        let (from, to) = (self.absolute(from), self.absolute(to));
        let inside = to.starts_with(&format!("{}/", from.trim_end_matches('/')));
        if from != "/" && !inside && self.fs()?.rename(&from, &to)? {
            return Ok(());
        }
        let file = !self.is_dir(&from);
        self.copy_any(&from, &to)?;
        if file && self.read_abs(&to)? != self.read_abs(&from)? {
            return Err("the copy does not match, the original is kept");
        }
        self.remove_all(&from)
    }

    pub fn exists(&mut self, path: &str) -> bool {
        let path = self.absolute(path);
        self.fs().is_ok_and(|fs| fs.stat(&path).is_ok())
            || self.is_dir(&path)
            || self.fs().is_ok_and(|fs| fs.read_file(&path).is_ok())
    }

    fn is_dir(&mut self, path: &str) -> bool {
        self.fs().is_ok_and(|fs| fs.list(path).is_ok())
    }

    /// Prints the paths below `dir` whose names contain `pattern`.
    fn find(&mut self, dir: &str, pattern: &str, found: &mut u32, depth: u32) -> Result<()> {
        if depth > 32 || *found >= 5000 {
            return Ok(());
        }
        for entry in self.list_dir(dir)?.into_iter().filter(|e| e.name != "." && e.name != "..") {
            let path = format!("{}/{}", dir.trim_end_matches('/'), entry.name);
            if pattern.is_empty() || entry.name.to_lowercase().contains(pattern) {
                println!("{path}");
                *found += 1;
            }
            if matches!(entry.kind, Kind::Directory) {
                self.find(&path, pattern, found, depth + 1)?;
            }
        }
        Ok(())
    }

    fn measure(&mut self, path: &str, bytes: &mut u64, files: &mut u64, folders: &mut u64, depth: u32) -> Result<()> {
        if depth > 32 {
            return Ok(());
        }
        for entry in self.list_dir(path)?.into_iter().filter(|e| e.name != "." && e.name != "..") {
            match entry.kind {
                Kind::Directory => {
                    *folders += 1;
                    self.measure(
                        &format!("{}/{}", path.trim_end_matches('/'), entry.name),
                        bytes,
                        files,
                        folders,
                        depth + 1,
                    )?;
                }
                Kind::File => {
                    *files += 1;
                    *bytes += entry.size;
                }
                Kind::Symlink(_) => {}
            }
        }
        Ok(())
    }

    /// Copies a folder with everything in it. Links are skipped.
    fn copy_tree(&mut self, from: &str, to: &str) -> Result<()> {
        if !self.is_dir(to) {
            self.fs()?.mkdir(to)?;
        }
        for entry in self.list_dir(from)?.into_iter().filter(|e| e.name != "." && e.name != "..") {
            let (source, target) = (
                format!("{}/{}", from.trim_end_matches('/'), entry.name),
                format!("{}/{}", to.trim_end_matches('/'), entry.name),
            );
            match entry.kind {
                Kind::Directory => self.copy_tree(&source, &target)?,
                Kind::File => {
                    let data = self.read_abs(&source)?;
                    self.fs()?.write_file(&target, &data)?;
                }
                Kind::Symlink(_) => println!("skipping the link {source}"),
            }
        }
        Ok(())
    }

    /// Removes a file, or a folder with everything in it. Links are removed, not followed.
    fn remove_tree(&mut self, path: &str) -> Result<()> {
        // a link to a folder is removed itself: its target is not touched
        let (parent, name) = path.rsplit_once('/').unwrap_or(("", path));
        let parent = if parent.is_empty() { "/" } else { parent };
        let is_link = self.list_dir(parent)?.iter().any(|e| e.name == name && matches!(e.kind, Kind::Symlink(_)));
        if !is_link && self.list_dir(path).is_ok() {
            for entry in self.list_dir(path)?.into_iter().filter(|e| e.name != "." && e.name != "..") {
                let child = format!("{}/{}", path.trim_end_matches('/'), entry.name);
                match entry.kind {
                    Kind::Directory => self.remove_tree(&child)?,
                    _ => self.fs()?.remove(&child)?,
                }
            }
        }
        self.fs()?.remove(path)
    }

    pub fn unmount(&mut self) -> Result<()> {
        claims::release();
        self.cwd = String::from("/");
        self.mounted_volume = None;
        self.medium = None;
        match self.mounted.take() {
            Some(mut fs) => fs.sync(),
            None => Ok(()),
        }
    }

    /// Mounts the volume of the setting `Storage.Mount`, if one is set and nothing is mounted. With a login this
    /// happens when somebody has logged in.
    pub fn mount_at_start(&mut self) {
        let target = crate::settings::get().mount;
        let allowed = crate::session::gate() == crate::session::Gate::Open || crate::session::logged_in().is_some();
        if !target.is_empty() && allowed && self.mounted.is_none() {
            if let Err(e) = self.mount(&target) {
                println!("mount at start ({target}): {e}");
            }
        }
    }

    fn mount(&mut self, mut args: &str) -> Result<()> {
        let (name, flag) = (word(&mut args), word(&mut args));
        let known = self.volumes.iter().any(|v| format!("d{}p{}", v.disk, v.number) == name);
        let (true, "" | "-w") = (known, flag) else {
            println!("usage: mount <volume from lsblk> [-w]");
            crate::script::fail();
            return Ok(());
        };
        let writable = flag == "-w";
        match self.mount_volume(name, writable) {
            Ok(fs) => {
                println!("mounted {name} ({fs}) {}", if writable { "read-write" } else { "read-only" });
                Ok(())
            }
            Err(e) => {
                if let Some(driver) = e.driver {
                    print!("{driver}: ");
                } else if let Some(what) = e.identified {
                    println!("{what}");
                }
                Err(e.reason)
            }
        }
    }

    fn mkfs(&mut self, mut args: &str) -> Result<()> {
        let (name, flag) = (word(&mut args), word(&mut args));
        let volume = self.volumes.iter().find(|v| format!("d{}p{}", v.disk, v.number) == name).cloned();
        let (Some(volume), "" | "--force") = (volume, flag) else {
            println!("usage: mkfs <volume from lsblk> [--force]");
            crate::script::fail();
            return Ok(());
        };
        let force = flag == "--force";
        if self.mounted.is_some() {
            self.unmount()?;
            println!("unmounted the current volume");
        }
        let found = DRIVERS.iter().find(|(_, mount)| matches!(mount(&volume, false), Ok(Some(_)))).map(|d| d.0);
        println!(
            "{name}: {} MiB, partition type {}, {}{}",
            volume.sectors / 2048,
            volume.kind,
            if found.is_some() { "contains " } else { "no filesystem recognized" },
            found.unwrap_or("")
        );
        // Only a partition typed DerpFS that holds no filesystem may be
        // formatted without --force.
        if !force && (volume.kind != "DerpFS" || found.is_some()) {
            println!("refusing: this would destroy all data on {name}. Use: mkfs {name} --force");
            return Ok(());
        }
        println!("erasing {name} and creating DerpFS...");
        derpfs::format(&volume)?;
        println!("done. mount {name} -w");
        Ok(())
    }

    fn run(&mut self, command: &str, mut args: &str) -> Result<()> {
        match command {
            "lspci" => pci::list(),
            "lsblk" => {
                self.sync_volumes();
                part::list(&self.volumes)
            }
            "mount" => {
                self.sync_volumes();
                self.mount(args)?
            }
            "unlock" => self.unlock(args)?,
            "lock" => self.lock_command(args)?,
            "mkfs" => self.mkfs(args)?,
            "umount" => self.unmount()?,
            "eject" => {
                let drive = word(&mut args);
                if drive.is_empty() {
                    println!("usage: eject <drive from lsblk, e.g. d1>");
                    crate::script::fail();
                } else {
                    self.eject(drive)?
                }
            }
            "pwd" => println!("{}", self.cwd),
            "find" => {
                let first = word(&mut args);
                let (start, pattern) =
                    if first.starts_with('/') || first == "." || first == ".." || self.is_dir(&self.absolute(first)) {
                        (self.absolute(first), word(&mut args).to_lowercase())
                    } else {
                        (self.cwd.clone(), first.to_lowercase())
                    };
                let mut found = 0;
                self.find(&start, &pattern, &mut found, 0)?;
                println!("{found} found");
            }
            "du" => {
                let path = self.absolute(word(&mut args));
                let (mut bytes, mut files, mut folders) = (0u64, 0u64, 0u64);
                self.measure(&path, &mut bytes, &mut files, &mut folders, 0)?;
                println!("{bytes} bytes in {files} files and {folders} folders");
            }
            "hexdump" => {
                let path = self.absolute(word(&mut args));
                let count = word(&mut args).parse::<usize>().unwrap_or(256).min(4096);
                let data = self.read_abs(&path)?;
                for (n, row) in data.iter().take(count).copied().collect::<Vec<u8>>().chunks(16).enumerate() {
                    let hex: String =
                        (0..16).map(|i| row.get(i).map_or(String::from("   "), |b| format!("{b:02x} "))).collect();
                    let text: String =
                        row.iter().map(|&b| if (0x20..0x7F).contains(&b) { b as char } else { '.' }).collect();
                    println!("{:08x}  {hex} {text}", n * 16);
                }
                if data.len() > count {
                    println!("... {} bytes in all", data.len());
                }
            }
            // reg <hive file> [key]: a Windows registry hive (SOFTWARE, SYSTEM, NTUSER.DAT or `reg save`), read only
            "reg" => {
                let path = self.absolute(word(&mut args));
                let key_path = word(&mut args);
                let data = self.read_abs(&path)?;
                let hive = crate::registry::Hive::new(&data).ok_or("not a registry hive")?;
                let key = hive.find(&key_path).ok_or("no such key")?;
                println!(
                    "[{}]",
                    if key_path.is_empty() {
                        hive.key_name(key).unwrap_or_default()
                    } else {
                        String::from(key_path.trim_matches(['\\', '/']))
                    }
                );
                for value in hive.values(key) {
                    let name = if value.name.is_empty() { "(Default)" } else { &value.name };
                    println!("  {name} = {}", crate::registry::describe(value.kind, &value.data));
                }
                for (name, _) in hive.subkeys(key) {
                    println!("  [{name}]");
                }
            }
            "cmp" => {
                let (a, b) = (self.absolute(word(&mut args)), self.absolute(word(&mut args)));
                let (da, db) = (self.read_abs(&a)?, self.read_abs(&b)?);
                match da.iter().zip(&db).position(|(x, y)| x != y) {
                    Some(at) => println!("differ at byte {at}: {:02x} and {:02x}", da[at], db[at]),
                    None if da.len() != db.len() => println!(
                        "one file ends after {} bytes, the other has {}",
                        da.len().min(db.len()),
                        da.len().max(db.len())
                    ),
                    None => println!("identical, {} bytes", da.len()),
                }
            }
            "stat" => {
                let path = self.absolute(word(&mut args));
                if path == "/" || self.is_dir(&path) {
                    let entries = self.list_dir(&path)?.into_iter().filter(|e| e.name != "." && e.name != "..").count();
                    println!("{path}: folder, {entries} entries");
                } else {
                    let size = self.stat(&path)?.size;
                    println!("{path}: file, {size} bytes");
                }
            }
            // peek <file> <offset> [length]: a hex dump of a range, without reading the whole file
            "peek" => {
                let path = word(&mut args).to_string();
                let offset: u64 = word(&mut args).parse().map_err(|_| "usage: peek <file> <offset> [length]")?;
                let length: usize = match word(&mut args) {
                    "" => 64,
                    n => n.parse().map_err(|_| "usage: peek <file> <offset> [length]")?,
                };
                let mut buffer = alloc::vec![0u8; length.min(4096)];
                let n = self.read_at(&path, offset, &mut buffer)?;
                for (i, row) in buffer[..n].chunks(16).enumerate() {
                    let hex: String = row.iter().map(|b| format!("{b:02x} ")).collect();
                    let text: String =
                        row.iter().map(|&b| if (0x20..0x7F).contains(&b) { b as char } else { '.' }).collect();
                    println!("{:08x}  {hex:<48} {text}", offset + (i * 16) as u64);
                }
                println!("{n} bytes");
            }
            // poke <file> <offset> <text>: writes text at a position inside the file
            "poke" => {
                let path = word(&mut args).to_string();
                if let Some(offset) = range::number_arg(&mut args, "offset", "usage: poke <file> <offset> <text>") {
                    self.write_at(&path, offset, args.as_bytes())?;
                    println!("wrote {} bytes at {offset}", args.len());
                }
            }
            "truncate" => {
                let path = word(&mut args).to_string();
                let len: u64 = word(&mut args).parse().map_err(|_| "usage: truncate <file> <length>")?;
                self.set_len(&path, len)?;
                println!("{path} is now {len} bytes");
            }
            "cd" => {
                let path = self.absolute(word(&mut args));
                self.list_dir(&path)?;
                self.cwd = path;
            }
            "ls" => {
                let arg = word(&mut args);
                let path = self.absolute(arg);
                use crate::highlight::{Class, file_class, out::ls_entry};
                let colors = crate::highlight::out::active();
                for e in self.list_dir(&path)? {
                    match e.kind {
                        Kind::Directory => ls_entry("     <DIR>  ", &e.name, Class::Directory, "", colors),
                        Kind::Symlink(target) => {
                            ls_entry("     <LNK>  ", &e.name, Class::Symlink, &format!(" -> {target}"), colors)
                        }
                        Kind::File => {
                            let class = file_class(&e.name, false, false);
                            ls_entry(&format!("{}  ", e.size), &e.name, class, "", colors)
                        }
                    }
                }
            }
            "cat" => {
                let path = self.absolute(word(&mut args));
                let data = self.read_abs(&path)?;
                crate::highlight::out::cat(&path, &data);
            }
            "sum" => {
                let path = self.absolute(word(&mut args));
                let data = self.read_abs(&path)?;
                let sum = data.iter().fold(0u32, |s, &b| s.wrapping_add(b as u32));
                println!("{} bytes, sum {sum}", data.len());
            }
            "crc32" | "sha256" | "sha512" => {
                let path = self.absolute(word(&mut args));
                let data = self.read_abs(&path)?;
                let digest = match command {
                    "crc32" => crc32(&data).to_be_bytes().to_vec(),
                    "sha256" => sha256(&data).to_vec(),
                    _ => sha512(&data).to_vec(),
                };
                for byte in digest {
                    print!("{byte:02x}");
                }
                println!("  {path}");
            }
            "write" => self.write_command(args)?,
            "cut" => self.cut_command(args),
            "cp" | "mv" => {
                let mut first = word(&mut args);
                let recursive = command == "cp" && first == "-r";
                if recursive {
                    first = word(&mut args);
                }
                let to = word(&mut args);
                if first.is_empty() || to.is_empty() {
                    println!("usage: {command} {}<from> <to or folder>", if command == "cp" { "[-r] " } else { "" });
                    crate::script::fail();
                } else {
                    let from = self.absolute(first);
                    let mut to = self.absolute(to);
                    if self.is_dir(&to) {
                        // into the folder, under the same name
                        let name = from.rsplit('/').next().unwrap_or("");
                        to = self.absolute(&format!("{}/{name}", to.trim_end_matches('/')));
                    }
                    if from == to || to.starts_with(&format!("{}/", from.trim_end_matches('/'))) {
                        println!("{command}: cannot copy a file onto itself or a folder into itself");
                    } else if self.is_dir(&from) {
                        if command == "cp" && !recursive {
                            println!("cp: {first} is a folder (use cp -r)");
                        } else {
                            self.copy_tree(&from, &to)?;
                            if command == "mv" {
                                self.remove_tree(&from)?;
                            }
                        }
                    } else {
                        let data = self.read_abs(&from)?;
                        self.fs()?.write_file(&to, &data)?;
                        if command == "mv" {
                            // only after the copy reads back the same
                            if self.read_abs(&to)? != data {
                                return Err("mv: the copy does not match, the original is kept");
                            }
                            self.fs()?.remove(&from)?;
                        }
                    }
                }
            }
            "touch" => {
                let name = word(&mut args);
                if name.is_empty() {
                    println!("usage: touch <file>");
                    crate::script::fail();
                } else {
                    let path = self.absolute(name);
                    if self.read_abs(&path).is_err() {
                        self.fs()?.write_file(&path, &[])?;
                    }
                }
            }
            "wc" => {
                let path = self.absolute(word(&mut args));
                let data = self.read_abs(&path)?;
                let words = String::from_utf8_lossy(&data).split_whitespace().count();
                println!("{} lines, {words} words, {} bytes", data.iter().filter(|&&b| b == b'\n').count(), data.len());
            }
            "head" | "tail" => {
                let first = word(&mut args);
                let (count, name) = match first.strip_prefix('-').and_then(|n| n.parse::<usize>().ok()) {
                    Some(n) => (n, word(&mut args)),
                    None => (10, first),
                };
                let path = self.absolute(name);
                let data = self.read_abs(&path)?;
                let text = String::from_utf8_lossy(&data);
                let lines: Vec<&str> = text.lines().collect();
                let shown = if command == "head" {
                    &lines[..count.min(lines.len())]
                } else {
                    &lines[lines.len().saturating_sub(count)..]
                };
                for line in shown {
                    println!("{}", line.chars().filter(|c| !c.is_control()).collect::<String>());
                }
            }
            "mkdir" => {
                let path = self.absolute(word(&mut args));
                self.fs()?.mkdir(&path)?;
            }
            "rm" => {
                let mut name = word(&mut args);
                let recursive = name == "-r";
                if recursive {
                    name = word(&mut args);
                }
                let path = self.absolute(name);
                if path == "/" {
                    return Err("rm: refusing to remove the root");
                }
                if recursive {
                    self.remove_tree(&path)?;
                } else {
                    self.fs()?.remove(&path)?;
                }
            }
            _ => {
                println!("unknown command: {command} (try 'help')");
                crate::script::fail();
            }
        }
        Ok(())
    }

    pub fn execute(&mut self, command: &str, args: &str) {
        if let Err(e) = self.run(command, args) {
            println!("error: {e}");
            crate::script::fail();
        }
    }
}
