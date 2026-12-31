//! `derptool firmware-manifest <linux-firmware tree> <release> <out folder>`: writes the manifests the kernel is
//! built with (`kernel/firmware/<group>.txt`): for every file of a group its size and SHA-256, the licence files and
//! the licence text of `WHENCE`. The tree is a checkout of the release tag; nothing of it goes into the repository.

use crate::check::sha256::{hex, sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;

struct Group {
    name: &'static str,
    title: &'static str,
    /// the `Driver:` names of WHENCE
    drivers: &'static [&'static str],
    /// patterns of the devices (Linux modalias) that want it
    devices: &'static [&'static str],
}

const GROUPS: &[Group] = &[
    Group {
        name: "r8169",
        title: "Realtek network cards (r8169) and USB adapters (r8152)",
        drivers: &["r8169", "r8152"],
        devices: &[
            "pci:v000010ECd00008125*",
            "pci:v000010ECd00008126*",
            "pci:v000010ECd00008136*",
            "pci:v000010ECd0000816[1278]*",
            "pci:v000010ECd00008169*",
            "pci:v000010ECd00005000*",
            "pci:v000010ECd00003000*",
            "usb:v0BDAp815*",
        ],
    },
    Group {
        name: "tg3",
        title: "Broadcom gigabit network cards (tg3)",
        drivers: &["tg3"],
        devices: &["pci:v000014E4d000016??sv*sd*bc02*"],
    },
    Group {
        name: "amdgpu",
        title: "AMD Radeon graphics (amdgpu)",
        drivers: &["amdgpu"],
        devices: &["pci:v00001002d*bc03*"],
    },
    Group { name: "i915", title: "Intel graphics (i915)", drivers: &["i915"], devices: &["pci:v00008086d*bc03*"] },
    Group { name: "xe", title: "Intel graphics, newest (xe)", drivers: &["xe"], devices: &["pci:v00008086d*bc03*"] },
    Group {
        name: "nouveau",
        title: "NVIDIA graphics (nouveau)",
        drivers: &["nouveau"],
        devices: &["pci:v000010DEd*bc03*"],
    },
];

/// The patterns of the kernel know `*` and `?` only: `[1278]` is written out.
fn expand(pattern: &str) -> Vec<String> {
    let Some((head, rest)) = pattern.split_once('[') else { return vec![pattern.to_string()] };
    let Some((set, tail)) = rest.split_once(']') else { return vec![pattern.to_string()] };
    set.chars().map(|c| format!("{head}{c}{tail}")).collect()
}

/// One entry of WHENCE: the lines between two rules of dashes.
#[derive(Default)]
struct Section {
    driver: String,
    files: Vec<String>,
    links: Vec<(String, String)>,
    licence: Vec<String>,
}

fn unquoted(text: &str) -> String {
    text.trim().trim_matches('"').replace("\\ ", " ")
}

fn sections(whence: &str) -> Vec<Section> {
    let mut all = vec![Section::default()];
    let mut licence = false;
    for line in whence.lines() {
        let last = all.len() - 1;
        let section = &mut all[last];
        if line.starts_with("-----") {
            all.push(Section::default());
            licence = false;
        } else if let Some(name) = line.strip_prefix("Driver:") {
            section.driver = name.split_whitespace().next().unwrap_or("").trim_end_matches(':').to_string();
            licence = false;
        } else if let Some(file) = line.strip_prefix("File:").or_else(|| line.strip_prefix("RawFile:")) {
            section.files.push(unquoted(file));
            licence = false;
        } else if let Some(link) = line.strip_prefix("Link:") {
            if let Some((name, to)) = link.split_once("->") {
                section.links.push((unquoted(name), unquoted(to)));
            }
            licence = false;
        } else {
            licence |= line.starts_with("Licence:") || line.starts_with("License:");
            if licence && !line.starts_with("SPDX-License-Identifier:") && !line.trim().is_empty() {
                section.licence.push(line.trim_end().to_string());
            }
        }
    }
    all
}

/// A name the kernel takes: relative, plain characters, no `.` or `..` part.
fn plain(path: &str) -> bool {
    path.len() <= 128
        && path.split('/').count() <= 6
        && path.split('/').all(|part| {
            !part.is_empty()
                && part != "."
                && part != ".."
                && part.bytes().all(|b| b.is_ascii_alphanumeric() || b"._+-".contains(&b))
        })
}

/// `to`, written relative to the folder of `name`, as a path from the top; None if it leaves the tree.
fn resolve(name: &str, to: &str) -> Option<String> {
    let mut parts: Vec<&str> = name.split('/').collect();
    parts.pop();
    for part in to.split('/') {
        match part {
            "." | "" => {}
            ".." => {
                parts.pop()?;
            }
            other => parts.push(other),
        }
    }
    Some(parts.join("/"))
}

fn entry(tree: &Path, kind: &str, path: &str) -> Result<(String, u64), String> {
    let data = fs::read(tree.join(path)).map_err(|e| format!("{path}: {e}"))?;
    Ok((format!("{kind} {path} {} {}\n", data.len(), hex(&sha256(&data))), data.len() as u64))
}

/// The licence files a text names, where the tree has them.
fn licence_files(tree: &Path, text: &[String], found: &mut BTreeSet<String>) {
    for word in text.iter().flat_map(|l| l.split(|c: char| c.is_whitespace() || c == ',')) {
        let word = word.trim_end_matches(['.', ';', ')']).trim_start_matches('(');
        if ["LICENSE", "LICENCE", "NOTICE", "GPL-"].iter().any(|p| word.starts_with(p)) && plain(word) {
            for at in [format!("LICENSES/{word}"), word.to_string()] {
                if tree.join(&at).is_file() {
                    found.insert(at);
                    break;
                }
            }
        }
    }
}

fn manifest(tree: &Path, release: &str, group: &Group, all: &[Section]) -> Result<String, String> {
    let mine: Vec<&Section> = all.iter().filter(|s| group.drivers.contains(&s.driver.as_str())).collect();
    if mine.is_empty() {
        return Err(format!("{}: nothing in WHENCE", group.name));
    }
    let mut out = format!("group {}\ntitle {}\nrelease {release}\n", group.name, group.title);
    for pattern in group.devices.iter().flat_map(|p| expand(p)) {
        out += &format!("device {pattern}\n");
    }
    let mut licences = BTreeSet::new();
    let mut notes = BTreeSet::new();
    for section in &mine {
        licence_files(tree, &section.licence, &mut licences);
        notes.insert(section.licence.join("\n"));
    }
    for file in &licences {
        out += &entry(tree, "licence", file)?.0;
    }
    for note in notes.iter().filter(|n| !n.is_empty()) {
        for line in note.lines() {
            out += &format!("note {line}\n");
        }
    }
    let mut files = BTreeMap::new();
    for file in mine.iter().flat_map(|s| &s.files) {
        if plain(file) && tree.join(file).is_file() {
            files.insert(file.clone(), entry(tree, "file", file)?.0);
        } else {
            eprintln!("firmware-manifest: {}: left out {file}", group.name);
        }
    }
    out.extend(files.values().map(String::as_str));
    let links: BTreeMap<String, String> =
        mine.iter().flat_map(|s| &s.links).filter_map(|(name, to)| Some((name.clone(), resolve(name, to)?))).collect();
    for (name, to) in &links {
        // a link may lead to a link, or to a folder of files
        let mut end = to.clone();
        for _ in 0..4 {
            end = links.get(&end).cloned().unwrap_or(end);
        }
        let below = format!("{end}/");
        let reached: Vec<(String, String)> = match files.contains_key(&end) {
            true => vec![(name.clone(), end)],
            false => files
                .keys()
                .filter_map(|f| f.strip_prefix(&below).map(|rest| (format!("{name}/{rest}"), f.clone())))
                .collect(),
        };
        if reached.is_empty() {
            eprintln!("firmware-manifest: {}: left out the link {name} -> {to}", group.name);
        }
        for (name, to) in reached.iter().filter(|(n, _)| plain(n)) {
            out += &format!("link {name} {to}\n");
        }
    }
    Ok(out)
}

pub fn run(args: &[String]) -> i32 {
    let [tree, release, out] = args else {
        eprintln!("usage: derptool firmware-manifest <linux-firmware tree> <release> <out folder>");
        return 2;
    };
    let tree = Path::new(tree);
    let written = fs::read_to_string(tree.join("WHENCE")).map_err(|e| format!("WHENCE: {e}")).and_then(|whence| {
        let all = sections(&whence);
        for group in GROUPS {
            let text = manifest(tree, release, group, &all)?;
            let at = Path::new(out).join(format!("{}.txt", group.name));
            fs::write(&at, text).map_err(|e| format!("{}: {e}", at.display()))?;
        }
        Ok(())
    });
    match written {
        Ok(()) => 0,
        Err(e) => {
            eprintln!("firmware-manifest: {e}");
            1
        }
    }
}
