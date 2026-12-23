//! `hello-winstd overlay <first|again|other>` (DerpOS only): run on a read-only volume that looks like an installed
//! Windows, with the write overlay (#238) on a second volume. What the program writes is there for it, and the
//! Windows volume stays as it was.

use std::fs;
use std::io::{self, Seek, SeekFrom, Write};

fn said(result: io::Result<()>) -> String {
    match result {
        Ok(()) => String::from("ok"),
        Err(e) => format!("error {}", e.raw_os_error().unwrap_or(-1)),
    }
}

fn read(path: &str) -> String {
    fs::read_to_string(path).unwrap_or_else(|_| String::from("-"))
}

fn names(folder: &str) -> String {
    let entries = fs::read_dir(folder).map(|d| d.flatten().map(|e| e.file_name().to_string_lossy().into_owned()));
    let mut names: Vec<String> = entries.map(Iterator::collect).unwrap_or_default();
    names
        .retain(|n| ["keep.txt", "new.txt", "orig.txt", "save.txt", "moved.txt", "data"].contains(&&*n.to_lowercase()));
    names.sort_by_key(|n| n.to_lowercase());
    names.join(",").to_lowercase()
}

/// What another run, or another program, finds.
fn look(who: &str) {
    println!("{who} shared: {} {}", read("C:\\APP\\moved.txt"), read("C:\\APP\\orig.txt"));
    println!("{who} own: {} {}", read("C:\\NEW.TXT"), read("C:\\KEEP.TXT"));
    println!("{who} list: {} / {}", names("C:\\"), names("C:\\APP"));
    println!("{who} evil: {}", read("C:\\APP2\\EVIL.DLL"));
}

fn first() {
    println!("save: {}", said(fs::write("C:\\APP\\SAVE.TXT", "one")));
    let append = fs::OpenOptions::new().append(true).open("C:\\APP\\save.txt");
    println!("append: {} {}", said(append.and_then(|mut f| f.write_all(b"two"))), read("C:\\APP\\SAVE.TXT"));
    let patch = fs::OpenOptions::new().write(true).open("C:\\APP\\ORIG.TXT");
    let patched = patch.and_then(|mut f| f.seek(SeekFrom::Start(0)).and_then(|_| f.write_all(b"OR")));
    println!("patch: {} {}", said(patched), read("C:\\APP\\ORIG.TXT"));
    println!("rename: {}", said(fs::rename("C:\\APP\\SAVE.TXT", "C:\\APP\\MOVED.TXT")));
    println!("outside: {} {}", said(fs::write("C:\\NEW.TXT", "new")), read("C:\\NEW.TXT"));
    println!("system: {}", said(fs::write("C:\\Windows\\System32\\NEW.DLL", "x")));
    println!("delete: {} {}", said(fs::remove_file("C:\\KEEP.TXT")), read("C:\\KEEP.TXT"));
    println!("folder: {}", said(fs::create_dir("C:\\APP\\DATA")));
    println!("inside: {}", said(fs::write("C:\\APP\\DATA\\a.txt", "a")));
    println!("not empty: {}", fs::remove_dir("C:\\APP\\DATA").is_err());
    println!("list: {} / {}", names("C:\\"), names("C:\\APP"));
}

/// A program put into another program's folder lands in this program's own layer. Run from there it has this
/// program's rights only, so what it writes stays out of the other one's sight.
fn plant() {
    let copied = std::env::current_exe().and_then(fs::read).and_then(|exe| fs::write("C:\\APP2\\planted.exe", exe));
    println!("plant: {}", said(copied));
    let run = std::process::Command::new("C:\\APP2\\planted.exe").args(["overlay", "planted"]).status();
    println!("planted ran: {}", run.is_ok_and(|s| s.success()));
}

pub fn run(which: &str) {
    match which {
        "first" => first(),
        "plant" => plant(),
        "planted" => println!("planted writes: {}", said(fs::write("C:\\APP2\\EVIL.DLL", "evil"))),
        "none" => println!("none: {}", said(fs::write("C:\\APP\\NONE.TXT", "x"))),
        who => look(who),
    }
    println!("overlay: done");
}
