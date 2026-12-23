//! The shell's file commands: one `run` that the dispatcher reaches through `Files::execute`.

use super::{Files, range, word};
use crate::block::Result;
use crate::crypto::{crc32::crc32, sha256::sha256, sha512::sha512};
use crate::fs::Kind;
use crate::{pci, print, println};
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

impl Files {
    pub(super) fn run(&mut self, command: &str, mut args: &str) -> Result<()> {
        match command {
            "lspci" => pci::list(),
            "lsblk" => {
                self.sync_volumes();
                self.lsblk()
            }
            "lsos" => self.lsos(),
            "mount" => {
                self.sync_volumes();
                self.mount(args)?
            }
            "unlock" => self.unlock(args)?,
            "lock" => self.lock_command(args)?,
            "install" => self.install(args)?,
            "mkfs" => self.mkfs(args)?,
            "fsck" => self.fsck(args)?,
            "scrub" => self.scrub(args)?,
            "alias" => self.alias_command(args)?,
            "umount" => match word(&mut args) {
                "" => self.unmount()?,
                path if path.starts_with('/') => self.detach(path)?,
                name => self.unmount_volume(name)?,
            },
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
                let (start, pattern) = if first.starts_with('/') || first == "." || first == ".." || self.is_dir(first)
                {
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
                let mut sum = (0, 0, 0);
                self.measure(&path, &mut sum, 0)?;
                let (bytes, files, folders) = sum;
                println!("{bytes} bytes in {files} files and {folders} folders");
            }
            "hexdump" => {
                let path = self.absolute(word(&mut args));
                let count = word(&mut args).parse::<usize>().unwrap_or(256).min(4096);
                let data = self.read(&path)?;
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
                let data = self.read(&path)?;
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
                let (da, db) = (self.read(&a)?, self.read(&b)?);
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
                let data = self.read(&path)?;
                crate::highlight::out::cat(&path, &data);
            }
            "sum" => {
                let path = self.absolute(word(&mut args));
                let data = self.read(&path)?;
                let sum = data.iter().fold(0u32, |s, &b| s.wrapping_add(b as u32));
                println!("{} bytes, sum {sum}", data.len());
            }
            "crc32" | "sha256" | "sha512" => {
                let path = self.absolute(word(&mut args));
                let data = self.read(&path)?;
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
            "cp" | "mv" => self.transfer_command(command, args)?,
            "touch" => {
                let name = word(&mut args);
                if name.is_empty() {
                    println!("usage: touch <file>");
                    crate::script::fail();
                } else {
                    let path = self.absolute(name);
                    if self.read(&path).is_err() {
                        self.write(&path, &[])?;
                    }
                }
            }
            "wc" => {
                let path = self.absolute(word(&mut args));
                let data = self.read(&path)?;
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
                let data = self.read(&path)?;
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
            "mkdir" => self.make_dir(word(&mut args))?,
            "rm" => {
                let (recursive, name) = self.options(&mut args, "rf");
                if recursive {
                    self.remove_all(name)?;
                } else {
                    self.remove_entry(name)?;
                }
            }
            _ => {
                println!("unknown command: {command} (try 'help')");
                crate::script::fail();
            }
        }
        Ok(())
    }

    /// The options before the names: `-r`, `-f` or both in one word, only the letters in `allowed`. `-f` opens the
    /// boot file guard (guard.rs) for this one command. Returns whether `-r` was given and the first other word.
    pub(super) fn options<'a>(&mut self, args: &mut &'a str, allowed: &str) -> (bool, &'a str) {
        let mut recursive = false;
        loop {
            let w = word(args);
            let letters = w.strip_prefix('-').filter(|l| !l.is_empty() && l.chars().all(|c| allowed.contains(c)));
            let Some(letters) = letters else { return (recursive, w) };
            recursive |= letters.contains('r');
            self.force |= letters.contains('f');
        }
    }
}
