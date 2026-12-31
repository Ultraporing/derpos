//! `firmware`: device firmware on request (docs/linux-drivers.md, `crate::firmware`).

use super::{pager, textui};
use crate::files::Files;
use crate::firmware::{self, Group, get, manifest, store};
use crate::{console, println, script, shell};
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

fn fail(message: &str) {
    println!("firmware: {message}");
    script::fail();
}

/// Sizes in the lists.
fn size(bytes: u64) -> String {
    match bytes {
        0..1024 => format!("{bytes} bytes"),
        1024..1_048_576 => format!("{} KiB", bytes.div_ceil(1024)),
        _ => format!("{} MiB", bytes.div_ceil(1 << 20)),
    }
}

fn list(groups: &[Group]) {
    let state = store::state(groups);
    for (i, g) in groups.iter().enumerate() {
        // only names and sizes are looked at here; a hash is checked when a file is loaded or used
        let installed = match state.as_ref().map(|s| s[i]) {
            None => String::from("state unknown (no volume to look at)"),
            Some((0, _)) => String::from("not installed"),
            Some((n, false)) => format!("{n} files there, licence not accepted"),
            Some((n, true)) if n == g.files.len() => String::from("present, not verified"),
            Some((n, true)) => format!("{n} of {} files present, not verified", g.files.len()),
        };
        println!("{:8} {}: {} files, {}, {installed}", g.name, g.title, g.files.len(), size(g.size()));
    }
}

fn wanted() {
    let groups = firmware::wanted();
    if groups.is_empty() {
        println!("no device here wants firmware that is known (`firmware list` shows all)");
        return;
    }
    list(&groups);
    println!("`firmware get <name>` shows the licence and, once you accept it, loads the files");
}

/// The licence text of a group: the lines of WHENCE and the licence files, as data that cannot act on the screen.
fn licence_text(group: &Group, files: &[Vec<u8>]) -> String {
    let mut text = format!("Licence of the firmware '{}' ({})\n\n", group.name, group.title);
    for note in &group.notes {
        text += note;
        text.push('\n');
    }
    for (item, data) in group.licences.iter().zip(files) {
        text += &format!("\n----- {} -----\n", item.path);
        let lines = String::from_utf8_lossy(data);
        text.extend(lines.chars().map(|c| if c == '\n' || c == '\t' { c } else { textui::safe(c) }));
    }
    text
}

fn show(text: &str) {
    if text.lines().count() + 4 < console::rows() {
        println!("{text}");
    } else {
        pager::show("less", "licence", text, "read the licence; q goes on to the question");
    }
}

/// Is this a place where a question can be asked and read? No script, pipe, pane or window.
fn at_the_console() -> bool {
    let pane = crate::task::console() as usize >= console::CONSOLES;
    !(pane || script::running() || console::capturing() || console::redirected())
}

/// Shows the licence and asks. Only an answer typed at the keyboard counts.
fn agreed(group: &Group, licences: &[Vec<u8>]) -> bool {
    show(&licence_text(group, licences));
    println!(
        "{} files, {}, from {} (release {})",
        group.files.len(),
        size(group.size()),
        group.folder.map_or_else(get::source, |_| String::from("the folder you named")),
        group.release
    );
    shell::ask("Type yes to accept these terms and load the files: ").is_some_and(|a| a.trim() == "yes")
}

fn install(files: &mut Files, group: &Group, folder: Option<&str>) -> Result<(), String> {
    if !at_the_console() {
        return Err(String::from(
            "the licence has to be accepted at a text console, not in a script, pipe, mux pane or desktop terminal",
        ));
    }
    if let (Some(command), None) = (group.folder, folder) {
        return Err(format!(
            "these files come only from a folder: make it with `{command}` on the build computer, then `firmware get \
             {} <folder>`",
            group.name
        ));
    }
    store::writable().map_err(String::from)?;
    // before anything is fetched or asked: half a set of firmware on a full boot volume helps nobody
    if let Some((need, free)) = store::missing_room(group) {
        return Err(format!("not enough room: {} needed, {} free", size(need), size(free)));
    }
    let licences = {
        let _watch = script::watch();
        group
            .licences
            .iter()
            .map(|l| get::fetch(files, folder, l, group.release, group.folder.is_none()))
            .collect::<Result<Vec<_>, _>>()?
    };
    if !agreed(group, &licences) {
        return Err(String::from("not accepted, nothing installed"));
    }
    for (item, data) in group.licences.iter().zip(&licences) {
        store::write(&store::path(item.path), data)?;
    }
    store::accept(group)?;
    let _watch = script::watch();
    for (n, item) in group.files.iter().enumerate() {
        if script::interrupted() {
            return Err(String::from("stopped; what was loaded stays, `firmware get` goes on from there"));
        }
        if store::installed(item).is_none() {
            let data = get::fetch(files, folder, item, group.release, group.folder.is_none()).map_err(|e| {
                match e.as_str() {
                    "stopped" => String::from("stopped; what was loaded stays, `firmware get` goes on from there"),
                    _ => e,
                }
            })?;
            store::write(&store::path(item.path), &data)?;
        }
        if (n + 1) % 25 == 0 {
            println!("{} of {} files", n + 1, group.files.len());
        }
    }
    Ok(())
}

pub fn firmware(args: &str, files: &mut Files) {
    let words = crate::pipe::words(args);
    let words: Vec<&str> = words.iter().map(String::as_str).collect();
    let (action, name, folder) = match words.as_slice() {
        [] | ["wanted"] => return wanted(),
        ["list"] => return list(&manifest::groups()),
        [action @ ("get" | "licence" | "remove"), name] => (*action, *name, None),
        ["get", name, folder] => ("get", *name, Some(*folder)),
        _ => return fail("usage: firmware [wanted | list | get <name> [folder] | licence <name> | remove <name>]"),
    };
    let Some(group) = manifest::group(name) else {
        return fail(&format!("no firmware '{name}' is known (`firmware list`)"));
    };
    match action {
        "get" => match install(files, &group, folder) {
            Ok(()) => println!(
                "firmware: {} installed: {} files, each checked against its hash; drivers find them from their next start",
                group.name,
                group.files.len()
            ),
            Err(e) => fail(&e),
        },
        "remove" => match store::remove(&group) {
            Ok(count) => println!("firmware: {} removed ({count} files)", group.name),
            Err(e) => fail(e),
        },
        _ => {
            let licences: Option<Vec<_>> = group.licences.iter().map(store::installed).collect();
            match licences {
                Some(l) => show(&licence_text(&group, &l)),
                None => fail("not installed; `firmware get` shows the licence before anything is loaded"),
            }
        }
    }
}
