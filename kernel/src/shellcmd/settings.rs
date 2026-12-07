//! `settings`: show, list, get and set by key, save, load, reset. Every setting can be changed here (and in the
//! Settings dialog); the file `derpos.conf` can also be edited by hand, then `settings load` reads it again.

use crate::files::Files;
use crate::settings::{self, keys};
use crate::{print, println, script};
use alloc::string::String;
use alloc::vec::Vec;

fn fail(message: &str) {
    println!("{message}");
    script::fail();
}

fn report(result: Result<settings::store::Report, &'static str>, from: &str) {
    match result {
        Ok(r) => {
            println!("settings: {from}: {} lines used, {} ignored", r.applied, r.ignored);
            for problem in &r.problems {
                println!("  {problem}");
            }
        }
        Err(e) => fail(&alloc::format!("settings: {from}: {e} (the settings stay as they are)")),
    }
}

const USAGE: &str = "usage: settings [list | get [Category] [Key] | set <Category.Key|Key> <value> | save [file] | load [file] | reset | path]";

/// The text cut into lines of at most `width` characters, preferably after a comma.
fn wrap(text: &str, width: usize) -> Vec<String> {
    let mut lines: Vec<String> = Vec::new();
    let mut line = String::new();
    for part in text.split_inclusive(',') {
        if !line.is_empty() && line.chars().count() + part.chars().count() > width {
            lines.push(core::mem::take(&mut line));
        }
        let mut rest: Vec<char> = part.chars().collect();
        while rest.len() > width {
            if !line.is_empty() {
                lines.push(core::mem::take(&mut line));
            }
            lines.push(rest.drain(..width).collect());
        }
        line.extend(rest);
    }
    if !line.is_empty() || lines.is_empty() {
        lines.push(line);
    }
    lines
}

/// `settings get [Category]`: Category | Key | Value | Source, in 80 columns.
fn table(only: Option<&str>) {
    let rows: Vec<settings::Row> =
        settings::table().into_iter().filter(|r| only.is_none_or(|c| r.key.category == c)).collect();
    let cat = rows.iter().map(|r| r.key.category.len()).max().unwrap_or(8).max(8);
    let key = rows.iter().map(|r| r.key.name.len()).max().unwrap_or(3).max(3);
    let source = rows.iter().map(|r| r.source.len()).max().unwrap_or(6).max(6);
    let width = 80usize.saturating_sub(cat + key + source + 6).max(16);
    println!("{:<cat$}  {:<key$}  {:<width$}  Source", "Category", "Key", "Value");
    println!("{:-<cat$}  {:-<key$}  {:-<width$}  {:-<source$}", "", "", "", "");
    for row in &rows {
        for (n, piece) in wrap(&row.value, width).iter().enumerate() {
            if n == 0 {
                println!("{:<cat$}  {:<key$}  {piece:<width$}  {}", row.key.category, row.key.name, row.source);
            } else {
                println!("{:<cat$}  {:<key$}  {piece}", "", "");
            }
        }
    }
}

/// `settings get <Key>` and `settings get <Category> <Key>`: just the value.
fn value(name: &str, section: Option<&str>) {
    match settings::keys::find(name, section) {
        Some(key) => println!("{}", keys::value_of(&settings::get(), key)),
        None => fail("settings: unknown key (`settings list` shows them)"),
    }
}

/// `settings [list | get | set | save | load | reset | path]`.
/// Without a file the boot volume's `derpos.conf` is used; that needs no volume mounted by the shell.
pub fn settings(args: &str, files: &mut Files) {
    let words = crate::pipe::words(args);
    let words: Vec<&str> = words.iter().map(String::as_str).collect();
    let boot_ok = |files: &Files| {
        let free = files.mounted_name().is_none();
        if !free {
            fail(
                "settings: a volume is mounted; umount it first, or give a file name (it is used on the mounted volume)",
            );
        }
        free
    };
    match words.as_slice() {
        [] => print!("{}", settings::to_text(&settings::get())),
        ["list"] => {
            let s = settings::get();
            for key in keys::KEYS {
                println!("{}", keys::list_line(&s, key));
            }
        }
        ["get"] => table(None),
        ["get", name] => match keys::category(name) {
            Some(category) => table(Some(category)),
            None => value(name, None),
        },
        ["get", category, key] => value(key, Some(category)),
        ["set", key, value] => {
            let mut s = settings::get();
            match settings::try_set(&mut s, key, value) {
                Ok(()) => settings::set(s),
                Err("unknown key") => fail(&alloc::format!(
                    "settings: unknown key \"{key}\" (`settings list` shows the keys; write Category.Key or the key alone)"
                )),
                Err(allowed) => fail(&alloc::format!("settings: invalid value for {key}; allowed: {allowed}")),
            }
        }
        ["reset"] => {
            settings::reset();
            println!("settings: back to the defaults (not saved yet: `settings save`)");
        }
        ["path"] => println!("settings: {}", settings::location()),
        ["save"] if boot_ok(files) => match settings::save_boot_volume() {
            Ok(how) => println!("settings: saved to /{} on {how}", settings::store::FILE_NAME),
            Err(e) => fail(&alloc::format!(
                "settings: not saved: {e}. They stay in memory and are lost at reboot (`settings save <file>` uses the mounted volume)"
            )),
        },
        ["save", file] => match files.write(file, settings::to_text(&settings::get()).as_bytes()) {
            Ok(()) => println!("settings: saved to {file}"),
            Err(e) => fail(&alloc::format!("settings: {file}: {e}")),
        },
        ["load"] if boot_ok(files) => match settings::load_boot_volume() {
            Ok(Some(r)) => report(Ok(r), "boot partition"),
            Ok(None) => {
                println!("settings: there is no {} yet (`settings save` writes it)", settings::store::FILE_NAME)
            }
            Err(e) => fail(&alloc::format!("settings: {e}")),
        },
        ["load", file] => match files.read(file) {
            Ok(data) => report(settings::load_text(&data), file),
            Err(e) => fail(&alloc::format!("settings: {file}: {e}")),
        },
        ["save"] | ["load"] => {}
        _ => fail(USAGE),
    }
}
