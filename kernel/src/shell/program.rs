//! `run` and the file requests of the programs it starts.

use crate::console;
use crate::files::Files;
use crate::{efi, input, println, process, script, shellcmd};
use alloc::string::String;
use alloc::vec::Vec;

/// Answers one file request of a program.
fn serve_request(files: &mut Files, request: process::Request) -> process::Response {
    files.for_program(|files| answer(files, request))
}

fn answer(files: &mut Files, request: process::Request) -> process::Response {
    match request {
        process::Request::Load(path) => match path.strip_prefix("/@windows/") {
            Some(name) => files.windows_file(name),
            None => routed(files, &path, |f, p| f.read(p)),
        },
        process::Request::List(path) => {
            routed(files, &path, |f, p| f.list(p).map(|entries| process::encode_listing(&entries)))
        }
        process::Request::Store(path, data) => routed(files, &path, |f, p| f.write(p, &data).map(|()| Vec::new())),
        process::Request::Remove(path) => routed(files, &path, |f, p| f.remove_entry(p).map(|()| Vec::new())),
        process::Request::Mkdir(path) => routed(files, &path, |f, p| f.make_dir(p).map(|()| Vec::new())),
        process::Request::Rename(from, to) => {
            match (crate::files::route::split_volume(&from), crate::files::route::split_volume(&to)) {
                (None, None) => files.move_any(&from, &to).map(|()| Vec::new()),
                (Some((a, from)), Some((b, to))) if a == b => files
                    .on_volume(a, |f| f.move_any(&from, &to).map(|()| Vec::new()))
                    .unwrap_or(Err("that volume is not mounted")),
                _ => Err("cannot move between volumes"),
            }
        }
        process::Request::Same(a, b) => Ok(alloc::vec![files.same_place(&a, &b)]),
        process::Request::Copy(from, to) => files.copy_routed(&from, &to).map(|()| Vec::new()),
        process::Request::Stat(path) => routed(files, &path, |f, p| f.stat(p).map(|e| e.size.to_le_bytes().to_vec())),
        process::Request::ReadAt(path, offset, length) => routed(files, &path, |f, p| {
            let mut buffer = alloc::vec![0u8; length];
            f.read_at(p, offset, &mut buffer).map(|n| {
                buffer.truncate(n);
                buffer
            })
        }),
        process::Request::SetLen(path, length) => {
            routed(files, &path, |f, p| f.set_len(p, length).map(|()| Vec::new()))
        }
        process::Request::WriteAt(path, offset, data) => {
            routed(files, &path, |f, p| f.write_at(p, offset, &data).map(|()| Vec::new()))
        }
        process::Request::Installation => Ok(files.installation_text().into_bytes()),
    }
}

/// Runs a request on the volume a path names (`/@d0p2/...`, see `files/route.rs`), else on the current one.
fn routed(files: &mut Files, path: &str, f: impl FnOnce(&mut Files, &str) -> process::Response) -> process::Response {
    match crate::files::route::split_volume(path) {
        None => f(files, path),
        Some((id, rest)) => files.on_volume(id, |files| f(files, &rest)).unwrap_or(Err("that volume is not mounted")),
    }
}

/// Serves the file requests of programs running in the background.
pub fn serve_background(files: &mut Files) {
    while let Some((id, request)) = process::next_background_request() {
        files.set_run_as(crate::files::installs::run_as_of(id));
        let response = serve_request(files, request);
        files.set_run_as(None);
        process::answer_background(id, response);
    }
}

/// `run <file> [arguments]`: a program in user mode, with the keyboard as its
/// input (not inside the desktop, which needs the keyboard itself).
pub(super) fn run_program(args: &str, runtime: &efi::RuntimeServices, files: &mut Files) {
    let all = crate::pipe::words(args); // "double" and 'single' quotes group words
    // `run --as <user> <file>`: a Windows program gets that user folder of its installation (files/installs.rs)
    let (run_as, owned) = match all.first().map(String::as_str) {
        Some("--as") if all.len() >= 3 => (Some(all[1].clone()), &all[2..]),
        _ => (None, &all[..]),
    };
    let words: Vec<&str> = owned.iter().map(String::as_str).collect();
    let Some(&path) = words.first() else {
        println!("usage: run [--as <user>] <file> [arguments]");
        script::fail();
        return;
    };
    if path.to_ascii_lowercase().ends_with(".bat") || path.to_ascii_lowercase().ends_with(".cmd") {
        // a batch file runs through the DOS machine (docs/dos.md)
        shellcmd::run("dos", args, runtime, files);
        return;
    }
    if script::is_script(path) {
        // by extension: a DerpScript runs in the shell, anything else is a program
        if words.last() == Some(&"&") {
            println!("run: a script runs in the foreground");
            script::fail();
            return;
        }
        shellcmd::run_script_command(path, &owned[1..], runtime, files);
        return;
    }
    // a DOS program (.COM, MZ without PE) runs in the DOS machine, a 16-bit Windows program (NE) is refused
    if let Ok(file) = files.read(path) {
        match shellcmd::classify_program(path, &file) {
            shellcmd::Kind::Dos if words.last() == Some(&"&") => {
                println!("run: a DOS program runs in the foreground");
                script::fail();
                return;
            }
            shellcmd::Kind::Dos => {
                let quoted: Vec<String> = owned.iter().map(|w| alloc::format!("\"{w}\"")).collect();
                shellcmd::run("dos", &quoted.join(" "), runtime, files);
                return;
            }
            shellcmd::Kind::Windows16 => {
                println!("error: a 16-bit Windows program (NE), which DerpOS cannot run");
                script::fail();
                return;
            }
            shellcmd::Kind::Other => {}
        }
    }
    // a desktop terminal collects its output too, but its keys reach the program (its own slot)
    let foreground = !console::capturing() || console::in_terminal();
    if words.last() == Some(&"&") {
        let arguments: Vec<String> = words[..words.len() - 1].iter().map(|w| String::from(*w)).collect();
        match files.read(path) {
            Ok(file) => match process::start_background(path, file, arguments) {
                Ok(id) => println!("[{id}] started {path}"),
                Err(e) => {
                    println!("error: {e}");
                    script::fail();
                }
            },
            Err(e) => {
                println!("error: {e}");
                script::fail();
            }
        }
        return;
    }
    files.set_run_as(run_as);
    let result = files.read(path).map_err(String::from).and_then(|file| {
        let serve = |request| serve_request(files, request);
        let keys = foreground.then_some(input::console_target());
        process::run(&file, &words, serve, keys)
    });
    files.set_run_as(None);
    match result {
        Ok(0) => {}
        Ok(code) => println!("exit code {code}"),
        Err(error) => {
            println!("error: {error}");
            script::fail();
        }
    }
}
