//! Runs a batch file, `.BAT` of DOS or `.CMD` of Windows (the interpreter is `batch.rs`). Each program it names starts
//! by its kind: a `.COM` or a DOS `.EXE` in the DOS machine (with the options of the `dos` command: `-a`, `-d`, `-p`),
//! a Windows (PE) or DerpOS (ELF) program like `run` does it. Their exit code is the error level; `CD` changes the
//! shell's folder. Nested batch files (`CALL`) are bounded.

use crate::batch::{Batch, Step};
use crate::files::Files;
use crate::{console, efi, input, println, script, task};
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

const MAX_DEPTH: usize = 6;

/// A DOS name as a path of the mounted volume: `\` as `/`, no drive letter.
fn unix_path(name: &str) -> String {
    let name = name.replace('\\', "/");
    let name = match name.as_bytes() {
        [d, b':', ..] if d.is_ascii_alphabetic() => &name[2..],
        _ => &name[..],
    };
    String::from(name)
}

fn quoted(word: &str) -> String {
    format!("\"{word}\"")
}

/// The file a command name means: as written if it has an extension, else `.COM`, `.EXE`, `.BAT`.
fn resolve(files: &mut Files, name: &str) -> Option<String> {
    let path = unix_path(name);
    let leaf = path.rsplit('/').next().unwrap_or("");
    let exists = |files: &mut Files, p: &str| files.stat(p).is_ok();
    if leaf.contains('.') {
        return exists(files, &path).then_some(path);
    }
    ["com", "exe", "bat"].iter().map(|ext| format!("{path}.{ext}")).find(|p| exists(files, p))
}

pub(super) fn is_batch(path: &str) -> bool {
    let lower = path.to_ascii_lowercase();
    lower.ends_with(".bat") || lower.ends_with(".cmd")
}

/// What a file is, as far as the choice of machine goes.
#[derive(PartialEq, Eq, Debug)]
pub enum Kind {
    /// A `.COM` file, or an MZ `.EXE` of DOS (also DOS extender programs): runs in the DOS machine.
    Dos,
    /// An MZ file with an NE header: a 16-bit Windows program.
    Windows16,
    /// Anything else (PE programs, Linux programs, scripts).
    Other,
}

/// Tells DOS programs, 16-bit Windows programs (NE) and the rest apart by name and headers.
pub fn classify(path: &str, file: &[u8]) -> Kind {
    if path.to_ascii_lowercase().ends_with(".com") {
        return Kind::Dos;
    }
    if !file.starts_with(b"MZ") {
        return Kind::Other;
    }
    let at = file.get(0x3c..0x40).map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]) as usize);
    match at.and_then(|at| file.get(at..at.checked_add(4)?)) {
        Some(b"PE\0\0") => Kind::Other,
        Some([b'N', b'E', ..]) => Kind::Windows16,
        _ => Kind::Dos,
    }
}

/// Like `classify`, but reads only the headers of the file (a game executable is not read whole to look at them).
pub fn classify_file(files: &mut Files, path: &str) -> Kind {
    if path.to_ascii_lowercase().ends_with(".com") {
        return Kind::Dos;
    }
    let mut head = [0u8; 0x40];
    if !matches!(files.read_at(path, 0, &mut head), Ok(n) if n == head.len()) || !head.starts_with(b"MZ") {
        return Kind::Other;
    }
    let at = u64::from(u32::from_le_bytes([head[0x3c], head[0x3d], head[0x3e], head[0x3f]]));
    let mut signature = [0u8; 4];
    match files.read_at(path, at, &mut signature) {
        Ok(4) if &signature == b"PE\0\0" => Kind::Other,
        Ok(4) if signature.starts_with(b"NE") => Kind::Windows16,
        _ => Kind::Dos,
    }
}

fn is_dos_program(files: &mut Files, path: &str) -> bool {
    let lower = path.to_ascii_lowercase();
    if lower.ends_with(".com") {
        return true;
    }
    classify_file(files, path) == Kind::Dos
}

fn pause() {
    println!("Press any key to continue . . .");
    loop {
        if input::script::next().is_some() || input::next_char(input::console_target()).is_some() {
            break;
        }
        task::sleep(20);
    }
}

/// Runs the batch file `file` with `args` (the parameters). `flags` are the options of `dos` for every program.
/// Returns the error level the batch ended with.
pub fn run_batch(
    file: &str,
    args: &[String],
    flags: &[String],
    runtime: &efi::RuntimeServices,
    files: &mut Files,
    depth: usize,
) -> i32 {
    if depth > MAX_DEPTH {
        println!("batch file: nested too deep");
        script::fail();
        return 1;
    }
    let text = match files.read(&unix_path(file)) {
        Ok(data) if data.len() <= 256 * 1024 => String::from_utf8_lossy(&data).into_owned(),
        Ok(_) => {
            println!("batch file: {file}: too big");
            script::fail();
            return 1;
        }
        Err(e) => {
            println!("batch file: {file}: {e}");
            script::fail();
            return 1;
        }
    };
    let mut all = alloc::vec![String::from(file)];
    all.extend(args.iter().cloned());
    let mut batch = Batch::new(&text, all);
    let mut level = script::status();
    loop {
        let step = batch.next(level, &mut |f| files.stat(&unix_path(f)).is_ok());
        let called = matches!(step, Step::Call(_));
        match step {
            Step::Nothing => {}
            Step::Done => break,
            Step::Print(text) => println!("{text}"),
            Step::Pause => pause(),
            Step::Cls => console::clear(),
            Step::Cd(path) => files.execute("cd", &quoted(&unix_path(&path))),
            Step::Exit(code) => {
                script::set_status(code);
                return code;
            }
            Step::Error(message) => {
                println!("batch file: {message}");
                script::fail();
                return 1;
            }
            Step::Call(line) | Step::Run(line) => {
                let words = crate::pipe::words(&line);
                let Some(name) = words.first() else { continue };
                let Some(path) = resolve(files, name) else {
                    println!("Bad command or file name: {name}");
                    level = 1;
                    continue;
                };
                let params: Vec<String> = words[1..].to_vec();
                if is_batch(&path) {
                    level = run_batch(&path, &params, flags, runtime, files, depth + 1);
                    if called {
                        continue;
                    }
                    // a batch file started without CALL never gives control back
                    script::set_status(level);
                    return level;
                }
                let mut command: Vec<String> = Vec::new();
                let dos = is_dos_program(files, &path);
                if dos {
                    command.extend(flags.iter().map(|f| quoted(f)));
                }
                command.push(quoted(&path));
                command.extend(params.iter().map(|p| quoted(p)));
                script::set_status(0);
                if dos {
                    super::dos::dos(&command.join(" "), files, runtime);
                } else {
                    crate::shell::execute(&format!("run {}", command.join(" ")), runtime, files);
                }
                level = script::status();
            }
        }
    }
    level
}
