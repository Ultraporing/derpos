//! `settings`: show, change by key, save and load.

use crate::files::Files;
use crate::settings;
use crate::{print, println, script};
use alloc::string::String;
use alloc::vec::Vec;

fn fail(message: &str) {
    println!("{message}");
    script::fail();
}

fn report(result: Result<settings::store::Report, &'static str>, from: &str) {
    match result {
        Ok(r) => println!("settings: {from}: {} lines used, {} ignored", r.applied, r.ignored),
        Err(e) => fail(&alloc::format!("settings: {from}: {e}")),
    }
}

/// `settings`, `settings set <key> <value>`, `settings save [file]`, `settings load [file]`.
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
        ["set", key, value] => {
            let mut s = settings::get();
            if settings::set_key(&mut s, key, value) {
                settings::set(s);
            } else {
                fail("settings: unknown key or invalid value (the keys are the ones `settings` prints)");
            }
        }
        ["save"] if boot_ok(files) => match settings::save_boot_volume() {
            Ok(()) => println!("settings: saved to /{} on the boot volume", settings::store::FILE_NAME),
            Err(e) => fail(&alloc::format!(
                "settings: not saved: {e} (they stay in memory; `settings save <file>` uses the mounted volume)"
            )),
        },
        ["save", file] => match files.write(file, settings::to_text(&settings::get()).as_bytes()) {
            Ok(()) => println!("settings: saved to {file}"),
            Err(e) => fail(&alloc::format!("settings: {file}: {e}")),
        },
        ["load"] if boot_ok(files) => match settings::load_boot_volume() {
            Ok(Some(r)) => report(Ok(r), "boot volume"),
            Ok(None) => println!("settings: there is no {} on the boot volume", settings::store::FILE_NAME),
            Err(e) => fail(&alloc::format!("settings: {e}")),
        },
        ["load", file] => match files.read(file) {
            Ok(data) => report(settings::load_text(&data), file),
            Err(e) => fail(&alloc::format!("settings: {file}: {e}")),
        },
        ["save"] | ["load"] => {}
        _ => fail("usage: settings [set <key> <value> | save [file] | load [file]]"),
    }
}
