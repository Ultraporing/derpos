//! Shell commands for disks and files.

use crate::block::Result;
use crate::crypto::{crc32::crc32, sha256::sha256, sha512::sha512};
use crate::fs::{DirEntry, FileSystem, Kind};
use crate::part::{self, Volume};
use crate::{console, derpfs, exfat, ext4, fat32, ntfs, pci, print, println};
use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

type Mounter = fn(&Volume, bool) -> Result<Option<Box<dyn FileSystem>>>;
const DRIVERS: [(&str, Mounter); 5] = [
    ("DerpFS", derpfs::mount),
    ("FAT32", fat32::mount),
    ("exFAT", exfat::mount),
    ("ext4", ext4::mount),
    ("NTFS", ntfs::mount),
];

pub struct Files {
    volumes: Vec<Volume>,
    mounted: Option<Box<dyn FileSystem>>,
    cwd: String,
}

/// Cuts the next word, or a "quoted string", off `rest`.
fn word<'a>(rest: &mut &'a str) -> &'a str {
    let s = rest.trim_start_matches([' ', '\t']); // other spaces may start a name
    let (stop, s) = match s.strip_prefix('"') {
        Some(inner) => ('"', inner),
        None => (' ', s),
    };
    let (head, tail) = s.split_once(stop).unwrap_or((s, ""));
    *rest = tail;
    head
}

impl Files {
    pub fn new() -> Files {
        Files { volumes: part::scan(), mounted: None, cwd: String::from("/") }
    }

    pub fn mounted_name(&self) -> Option<&'static str> {
        self.mounted.as_ref().map(|fs| fs.name())
    }

    /// (name for `mount`, description) of every volume.
    pub fn volume_list(&self) -> Vec<(String, String)> {
        self.volumes.iter()
            .map(|v| {
                let name = format!("d{}p{}", v.disk, v.number);
                let text = format!("{name}  {} MiB  {}", v.sectors / 2048, v.kind);
                (name, text)
            })
            .collect()
    }

    /// `path` must be absolute and normalized.
    pub fn list_dir(&mut self, path: &str) -> Result<Vec<DirEntry>> {
        self.fs()?.list(path)
    }

    /// The entries of a directory, `path` relative to the current one or absolute.
    pub fn list(&mut self, path: &str) -> Result<Vec<DirEntry>> {
        let path = self.absolute(path);
        self.fs()?.list(&path)
    }

    pub fn read(&mut self, path: &str) -> Result<Vec<u8>> {
        let path = self.absolute(path);
        self.fs()?.read_file(&path)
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
        self.mounted.as_mut().ok_or("nothing mounted")
    }

    fn unmount(&mut self) -> Result<()> {
        self.cwd = String::from("/");
        match self.mounted.take() {
            Some(mut fs) => fs.sync(),
            None => Ok(()),
        }
    }

    fn mount(&mut self, mut args: &str) -> Result<()> {
        let (name, flag) = (word(&mut args), word(&mut args));
        let volume = self.volumes.iter().find(|v| format!("d{}p{}", v.disk, v.number) == name).cloned();
        let (Some(volume), "" | "-w") = (volume, flag) else {
            println!("usage: mount <volume from lsblk> [-w]");
            return Ok(());
        };
        let writable = flag == "-w";
        self.unmount()?;
        let mut error = "no supported filesystem (DerpFS, FAT32, exFAT, ext4, NTFS)";
        for (driver, mount) in DRIVERS {
            match mount(&volume, writable) {
                Ok(Some(fs)) => {
                    println!("mounted {name} ({}) {}", fs.name(), if writable { "read-write" } else { "read-only" });
                    self.mounted = Some(fs);
                    return Ok(());
                }
                Ok(None) => {}
                Err(e) => {
                    // recognized, but could not mount
                    print!("{driver}: ");
                    error = e;
                }
            }
        }
        Err(error)
    }

    fn mkfs(&mut self, mut args: &str) -> Result<()> {
        let (name, flag) = (word(&mut args), word(&mut args));
        let volume = self.volumes.iter().find(|v| format!("d{}p{}", v.disk, v.number) == name).cloned();
        let (Some(volume), "" | "--force") = (volume, flag) else {
            println!("usage: mkfs <volume from lsblk> [--force]");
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
            "lsblk" => part::list(&self.volumes),
            "mount" => self.mount(args)?,
            "mkfs" => self.mkfs(args)?,
            "umount" => self.unmount()?,
            "pwd" => println!("{}", self.cwd),
            "cd" => {
                let path = self.absolute(word(&mut args));
                self.fs()?.list(&path)?;
                self.cwd = path;
            }
            "ls" => {
                let arg = word(&mut args);
                let path = self.absolute(arg);
                for e in self.fs()?.list(&path)? {
                    match e.kind {
                        Kind::Directory => println!("     <DIR>  {}", e.name),
                        Kind::Symlink(target) => println!("     <LNK>  {} -> {target}", e.name),
                        Kind::File => println!("{}  {}", e.size, e.name),
                    }
                }
            }
            "cat" => {
                let path = self.absolute(word(&mut args));
                let data = self.fs()?.read_file(&path)?;
                for c in String::from_utf8_lossy(&data).chars() {
                    if c == '\n' || !c.is_control() {
                        console::put(c);
                    }
                }
                if data.last().is_some_and(|&b| b != b'\n') {
                    print!("\n");
                }
            }
            "sum" => {
                let path = self.absolute(word(&mut args));
                let data = self.fs()?.read_file(&path)?;
                let sum = data.iter().fold(0u32, |s, &b| s.wrapping_add(b as u32));
                println!("{} bytes, sum {sum}", data.len());
            }
            "crc32" | "sha256" | "sha512" => {
                let path = self.absolute(word(&mut args));
                let data = self.fs()?.read_file(&path)?;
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
            "write" => {
                let name = word(&mut args);
                if name.is_empty() {
                    println!("usage: write <file> <text>");
                } else {
                    let path = self.absolute(name);
                    self.fs()?.write_file(&path, format!("{args}\n").as_bytes())?;
                }
            }
            "cp" => {
                let (from, to) = (word(&mut args), word(&mut args));
                if from.is_empty() || to.is_empty() {
                    println!("usage: cp <from> <to>");
                } else {
                    let (from, to) = (self.absolute(from), self.absolute(to));
                    let data = self.fs()?.read_file(&from)?;
                    self.fs()?.write_file(&to, &data)?;
                }
            }
            "mkdir" => {
                let path = self.absolute(word(&mut args));
                self.fs()?.mkdir(&path)?;
            }
            "rm" => {
                let path = self.absolute(word(&mut args));
                self.fs()?.remove(&path)?;
            }
            _ => println!("unknown command: {command} (try 'help')"),
        }
        Ok(())
    }

    pub fn execute(&mut self, command: &str, args: &str) {
        if let Err(e) = self.run(command, args) {
            println!("error: {e}");
        }
    }
}
