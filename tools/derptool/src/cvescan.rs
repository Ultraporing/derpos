//! `derptool cvescan <cvelistV5 folder> <report.md> [topic ...]`: sorts the published CVE records (the `cves` folder
//! of https://github.com/CVEProject/cvelistV5, JSON 5) by the parts of DerpOS they could concern, and counts the
//! weakness classes (CWE) of each, so that new code avoids the mistakes that are known to recur there. A record
//! belongs to a topic when its description or product names one of the topic's words: this is a reading aid, not
//! a verdict. The text is read by plain search, no JSON parser (std only); the records are foreign input and only
//! ever read as text.

use std::collections::HashMap;
use std::fs;
use std::path::Path;

/// (topic, words of the lowercased "vendor product description", padded with a space at both ends)
const TOPICS: &[(&str, &[&str])] = &[
    (
        "usb",
        &[
            "xhci",
            "usb hub",
            "usb host",
            "usb core",
            "usb-storage",
            "usb mass storage",
            "usbhid",
            "usb hid",
            "hid report",
            "usb descriptor",
            "usb keyboard",
            "usb mouse",
            "usb stack",
            "usb driver",
            "usb device",
            "usbnet",
            "rndis",
            "drivers/net/usb",
        ],
    ),
    (
        "filesystems",
        &["ext4", "exfat", "vfat", " fat32", "ntfs", "btrfs", " xfs ", "hfsplus", "hfs+", "file system image"],
    ),
    (
        "network",
        &[" dhcp", " dns ", " tls ", " ntp ", "tcp/ip", "tcp stack", "ip fragment", " icmp", " arp ", "network stack"],
    ),
    ("loaders", &[" elf ", "elf binary", "elf file", "portable executable", " pe file", "pe loader", "dll search"]),
    ("firmware", &["uefi", "edk2", "secure boot", " shim ", " grub"]),
    ("crypto-and-disks", &["luks", "aes-xts", "x.509", "asn.1", "bitlocker"]),
    ("hid-and-input", &["keyboard driver", "ps/2", "input subsystem", "evdev"]),
];

/// The text of the JSON string after `"key":` starting the search at `from`, and where it ended.
fn string_after(text: &str, key: &str, from: usize) -> Option<(String, usize)> {
    let needle = format!("\"{key}\"");
    let at = from + text.get(from..)?.find(&needle)? + needle.len();
    let rest = text.get(at..)?;
    let colon = rest.find(':')?;
    let value = rest.get(colon + 1..)?.trim_start();
    let start = at + colon + 1 + (rest.len() - colon - 1 - value.len());
    let mut chars = value.char_indices();
    if chars.next()?.1 != '"' {
        return Some((String::new(), start + 1)); // null or a number: no text
    }
    let mut out = String::new();
    let mut escaped = false;
    for (i, c) in chars {
        match (escaped, c) {
            (true, 'n') | (true, 't') | (true, 'r') => out.push(' '),
            (true, c) => out.push(c),
            (false, '\\') => {
                escaped = true;
                continue;
            }
            (false, '"') => return Some((out, start + i + 1)),
            (false, c) => out.push(c),
        }
        escaped = false;
    }
    None
}

struct Record {
    id: String,
    date: String,
    cwes: Vec<String>,
    what: String,
}

/// Every string of a key, at most `limit`.
fn all_after(text: &str, key: &str, limit: usize) -> Vec<String> {
    let (mut out, mut at) = (Vec::new(), 0);
    while out.len() < limit {
        let Some((value, end)) = string_after(text, key, at) else { break };
        if !value.is_empty() && !out.contains(&value) {
            out.push(value);
        }
        at = end;
    }
    out
}

fn read(path: &Path) -> Option<(Record, String)> {
    let text = fs::read_to_string(path).ok()?;
    if text.len() > 4 << 20 || text.contains("\"state\": \"REJECTED\"") || text.contains("\"state\":\"REJECTED\"") {
        return None;
    }
    let (id, _) = string_after(&text, "cveId", 0)?;
    let date = string_after(&text, "datePublished", 0).map(|d| d.0).unwrap_or_default();
    let descriptions = text.find("\"descriptions\"").unwrap_or(0);
    let what = string_after(&text, "value", descriptions).map(|d| d.0).unwrap_or_default();
    let products = all_after(&text, "product", 12).join(" ");
    let vendors = all_after(&text, "vendor", 6).join(" ");
    let haystack = format!(" {vendors} {products} {what} ").to_lowercase();
    let cwes = all_after(&text, "cweId", 4);
    Some((Record { id, date, cwes, what: format!("{products}: {what}") }, haystack))
}

fn walk(dir: &Path, files: &mut Vec<std::path::PathBuf>) {
    let Ok(entries) = fs::read_dir(dir) else { return };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            walk(&path, files);
        } else if path.extension().is_some_and(|e| e == "json")
            && path.file_name().is_some_and(|n| n.to_string_lossy().starts_with("CVE-"))
        {
            files.push(path);
        }
    }
}

pub fn run(args: &[String]) -> i32 {
    let (Some(folder), Some(out)) = (args.first(), args.get(1)) else {
        eprintln!("usage: derptool cvescan <cvelistV5 cves folder> <report.md> [topic ...]");
        return 2;
    };
    let wanted: Vec<&str> = args[2..].iter().map(String::as_str).collect();
    let mut files = Vec::new();
    walk(Path::new(folder), &mut files);
    println!("{} records", files.len());
    let mut found: Vec<Vec<Record>> = TOPICS.iter().map(|_| Vec::new()).collect();
    for path in &files {
        let Some((record, haystack)) = read(path) else { continue };
        let mut record = Some(record);
        for (n, (name, words)) in TOPICS.iter().enumerate() {
            if (wanted.is_empty() || wanted.contains(name)) && words.iter().any(|w| haystack.contains(w)) {
                if let Some(r) = record.take() {
                    found[n].push(r);
                    break; // one topic per record keeps the report short
                }
            }
        }
    }
    let mut report =
        String::from("# CVE records by topic\n\nGenerated by `derptool cvescan`; a reading aid, not a verdict.\n");
    for ((name, _), records) in TOPICS.iter().zip(found.iter_mut()) {
        records.sort_by(|a, b| b.date.cmp(&a.date));
        let mut classes: HashMap<&str, usize> = HashMap::new();
        for r in records.iter() {
            for c in &r.cwes {
                *classes.entry(c).or_default() += 1;
            }
        }
        let mut classes: Vec<_> = classes.into_iter().collect();
        classes.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(b.0)));
        report += &format!("\n## {name}: {} records\n\nWeakness classes: ", records.len());
        let top: Vec<String> = classes.iter().take(10).map(|(c, n)| format!("{c} x{n}")).collect();
        report += &top.join(", ");
        report += "\n\nNewest:\n\n";
        for r in records.iter().take(60) {
            let short: String = r.what.chars().take(220).collect();
            report += &format!("- {} ({}) {}: {short}\n", r.id, r.date.get(..10).unwrap_or(""), r.cwes.join(","));
        }
    }
    match fs::write(out, report) {
        Ok(()) => {
            println!("written {out}");
            0
        }
        Err(e) => {
            eprintln!("{out}: {e}");
            1
        }
    }
}
