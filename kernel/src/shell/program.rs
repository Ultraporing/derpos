//! `run` and the file requests of the programs it starts.

use crate::console;
use crate::files::Files;
use crate::{efi, input, println, process, script, shellcmd};
use alloc::string::String;
use alloc::vec::Vec;

/// Answers one file request of a program.
pub(super) fn serve_request(files: &mut Files, request: process::Request) -> process::Response {
    if let process::Request::Background = request {
        serve_one_background(files);
        return Ok(Vec::new());
    }
    files.for_program(|files| answer(files, request))
}

fn answer(files: &mut Files, request: process::Request) -> process::Response {
    match request {
        process::Request::Load(path) | process::Request::Exec(path) => match path.strip_prefix("/@windows/") {
            Some(name) => files.windows_file("System32", name),
            None => match path.strip_prefix("/@winsxs/") {
                Some(spec) => files.winsxs_file(spec),
                None => match path.strip_prefix("/@syswow64/") {
                    // the 32 bit DLLs of a 64 bit Windows
                    Some(name) => files.windows_file("SysWOW64", name),
                    None => files.read(&path),
                },
            },
        },
        process::Request::List(path) => files.list_dir(&path).map(|entries| process::encode_listing(&entries)),
        process::Request::Store(path, data) => files.write(&path, &data).map(|()| Vec::new()),
        process::Request::Remove(path) => files.remove_entry(&path).map(|()| Vec::new()),
        process::Request::Mkdir(path) => files.make_dir(&path).map(|()| Vec::new()),
        process::Request::Rename(from, to) => match files.same_volume(&from, &to)? {
            true => files.move_any(&from, &to).map(|()| Vec::new()),
            false => Err("cannot move between volumes"), // the program copies then, as on its own system
        },
        process::Request::Same(a, b) => Ok(alloc::vec![files.same_place(&a, &b)]),
        process::Request::Copy(from, to) => files.copy_file_new(&from, &to).map(|()| Vec::new()),
        process::Request::Stat(path) => files.stat(&path).map(|e| e.size.to_le_bytes().to_vec()),
        process::Request::ReadAt(path, offset, length) => {
            let mut buffer = crate::mem::file_buffer(length)?;
            files.read_at(&path, offset, &mut buffer).map(|n| {
                buffer.truncate(n);
                buffer
            })
        }
        process::Request::SetLen(path, length) => files.set_len(&path, length).map(|()| Vec::new()),
        process::Request::WriteAt(path, offset, data) => files.write_at(&path, offset, &data).map(|()| Vec::new()),
        process::Request::Link(path) => link_target(files, &path),
        process::Request::Space(path) => files.space(&path).map(|v| process::encode_space(&v)),
        // only `linux` has a tree of mounts of its own
        process::Request::Mounts(_) => Err("not found"),
        process::Request::Background => Ok(Vec::new()), // `serve_request` takes it
        process::Request::Installation => Ok(files.installation_text().into_bytes()),
        process::Request::MayWrite(_) => Ok(Vec::new()),
        process::Request::InOverlay(_) => Ok(alloc::vec![0]),
        process::Request::Guarded(program, request) => {
            // the write overlay of an installed Windows (files/overlay.rs) first
            if let Some(response) = files.overlaid(&program, &request) {
                return response;
            }
            for path in request.changes() {
                files.program_may_write(&program, path)?;
            }
            answer(files, *request)
        }
    }
}

/// Where the symbolic link at `path` points, as the volume says.
fn link_target(files: &mut Files, path: &str) -> process::Response {
    let (parent, name) = path.trim_end_matches('/').rsplit_once('/').unwrap_or((".", path));
    let entries = files.list_dir(if parent.is_empty() { "/" } else { parent })?;
    match entries.into_iter().find(|e| e.name == name).map(|e| e.kind) {
        Some(crate::fs::Kind::Symlink(target)) => Ok(target.into_bytes()),
        _ => Err("not found"),
    }
}

/// Serves the file requests of programs running in the background.
pub fn serve_background(files: &mut Files) {
    while serve_one_background(files) {}
}

/// Serves the next request, if one waits. A program in the foreground takes one at a time: its keys (Ctrl+C) must not
/// wait for a background program that keeps asking.
fn serve_one_background(files: &mut Files) -> bool {
    let Some((id, request)) = process::next_background_request() else { return false };
    let response = super::linuxjobs::serve(files, id, request).unwrap_or_else(|request| {
        // a program in the foreground may have its own
        let before = files.set_run_as(crate::files::installs::run_as_of(id));
        let response = serve_request(files, request);
        files.set_run_as(before);
        response
    });
    process::answer_background(id, response);
    true
}

/// The program and its option that the `#!` line at the start of a file names (nothing if it has none). As on Linux the
/// rest of the line after the program is one argument. The file is untrusted, but it can only name a program that
/// `run` could start anyway.
pub(super) fn interpreter(files: &mut Files, path: &str, on: &dyn Fn(&str) -> String) -> Result<Vec<String>, String> {
    let mut head = [0u8; 256];
    let read = files.read_at(&on(path), 0, &mut head).unwrap_or(0).min(head.len());
    let Some(line) = head[..read].strip_prefix(b"#!") else {
        let lower = path.to_ascii_lowercase();
        return if read > 0 && (lower.ends_with(".sh") || lower.ends_with(".ps1")) {
            Err(String::from("a script without a #! line; run its interpreter: run <program> <script>"))
        } else {
            Ok(Vec::new())
        };
    };
    let end = line.iter().position(|&b| b == b'\n').or((read < head.len()).then_some(line.len()));
    let line = end.and_then(|end| core::str::from_utf8(&line[..end]).ok()).map(str::trim);
    let Some(line) = line.filter(|l| l.starts_with('/') && !l.contains(char::is_control)) else {
        return Err(String::from("the #! line of the script does not name a program (/path/program)"));
    };
    let (program, option) = line.split_once(char::is_whitespace).unwrap_or((line, ""));
    // DerpOS's own /bin/sh is there on every volume
    if files.stat(&on(program)).is_err() && process::builtin_shell(program).is_none() {
        return Err(alloc::format!("{program}: the interpreter of this script is not on the volume"));
    }
    Ok([program, option.trim()].iter().filter(|w| !w.is_empty()).map(|w| String::from(*w)).collect())
}

/// The options in front of the program of `run` and `native`.
pub(super) struct Options<'a> {
    run_as: Option<String>,
    listen: bool,
    /// The program and its arguments (and `&`).
    pub words: Vec<&'a str>,
}

pub(super) fn options(all: &[String]) -> Options<'_> {
    // `run --as <user> <file>`: a Windows program gets that user folder of its installation (files/installs.rs)
    let (run_as, owned) = match all.first().map(String::as_str) {
        Some("--as") if all.len() >= 3 => (Some(all[1].clone()), &all[2..]),
        _ => (None, all),
    };
    // `--listen`: a Linux program may be reached from the network
    let (listen, owned) = match owned.first().map(String::as_str) {
        Some("--listen") => (true, &owned[1..]),
        _ => (false, owned),
    };
    Options { run_as, listen, words: owned.iter().map(String::as_str).collect() }
}

/// `run <file> [arguments]`: a program in user mode, with the keyboard as its
/// input (not inside the desktop, which needs the keyboard itself).
pub(super) fn run_program(args: &str, runtime: &efi::RuntimeServices, files: &mut Files) {
    let all = crate::pipe::words(args); // "double" and 'single' quotes group words
    let Options { run_as, listen, words } = options(&all);
    let Some(&path) = words.first() else {
        println!("usage: run [--as <user>] [--listen] <file> [arguments]");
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
        let arguments: Vec<String> = words[1..].iter().map(|w| String::from(*w)).collect();
        shellcmd::run_script_command(path, &arguments, runtime, files);
        return;
    }
    // a DOS program (.COM, MZ without PE) runs in the DOS machine; PE, ELF and 16 bit Windows (NE) programs run natively
    match shellcmd::classify_program(files, path) {
        shellcmd::Kind::Dos if words.last() == Some(&"&") => {
            println!("run: a DOS program runs in the foreground");
            script::fail();
            return;
        }
        shellcmd::Kind::Dos => {
            let quoted: Vec<String> = words.iter().map(|w| alloc::format!("\"{w}\"")).collect();
            shellcmd::run("dos", &quoted.join(" "), runtime, files);
            return;
        }
        shellcmd::Kind::Windows16 | shellcmd::Kind::Other => {}
    }
    // a script of another system: the interpreter its first line names runs, with the script as its argument
    let interpreted = match interpreter(files, path, &|p| String::from(p)) {
        Ok(front) => front,
        Err(e) => {
            println!("error: {e}");
            script::fail();
            return;
        }
    };
    let words: Vec<&str> = interpreted.iter().map(String::as_str).chain(words).collect();
    start(None, Options { run_as, listen, words }, files);
}

/// Starts a program that runs natively (PE, ELF, NE). `loaded` is the file of the first word, if it was read already.
pub(super) fn start(loaded: Option<Vec<u8>>, options: Options<'_>, files: &mut Files) {
    let Options { run_as, listen, words } = options;
    let path = words[0];
    let read = |files: &mut Files| {
        let file = loaded.map_or_else(|| files.read(path).map_err(String::from), Ok);
        file.or_else(|e| process::builtin_shell(path).map(<[u8]>::to_vec).ok_or(e))
    };
    // a desktop terminal collects its output too, but its keys reach the program (its own slot)
    let foreground = !console::capturing() || console::in_terminal();
    if words.last() == Some(&"&") {
        let arguments: Vec<String> = words[..words.len() - 1].iter().map(|w| String::from(*w)).collect();
        match read(files) {
            Ok(file) => match process::start_background(path, file, arguments, listen) {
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
    let result = read(files).and_then(|file| {
        let serve = |request| serve_request(files, request);
        let keys = foreground.then_some(input::console_target());
        process::run(&file, &words, serve, keys, listen)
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
