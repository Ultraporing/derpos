//! `linux <program> [args]`: a program of an installed Linux, run through the system call layer with that system as its
//! root (#28). The system is found on the volumes (files/osdetect.rs), the program in its usual program folders, and
//! the libraries are the distribution's own: every path the program asks for is looked up on the system's volume (and
//! the volumes its fstab mounts below it). The volume is mounted read-only unless it already is mounted otherwise.
//! What lies on it is untrusted: a path is normalized before the volume is put in front, so none can leave it, and a
//! symbolic link never leads to another volume (files/route.rs).

use super::program::{interpreter, serve_request};
use super::tmpfs::{self, Tmp};
use crate::files::mounttab::normalize;
use crate::files::route::volume_path;
use crate::files::{Files, System};
use crate::process::{Request, Response};
use crate::{console, input, println, process, script};
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

const PATH: [&str; 6] = ["/usr/local/sbin", "/usr/local/bin", "/usr/sbin", "/usr/bin", "/sbin", "/bin"];
/// The most names `linux -l` prints.
const LIST_MAX: usize = 400;

/// The file tree a program of one system sees.
struct Root {
    /// The volume of the system, then the mounts of its fstab, the longest mount point first.
    mounts: Vec<(String, String)>,
}

impl Root {
    fn new(system: &System) -> Root {
        let mut mounts: Vec<(String, String)> = system
            .mounts
            .iter()
            .map(|(point, id)| (normalize(point), id.clone()))
            .filter(|(point, _)| point != "/")
            .collect();
        mounts.sort_by_key(|(point, _)| core::cmp::Reverse(point.len()));
        mounts.push((String::from("/"), system.drives[0].clone()));
        Root { mounts }
    }

    /// Where the program's path lies, as a `/@volume/` path.
    fn path(&self, path: &str) -> String {
        let clean = normalize(&format!("/{path}"));
        for (point, id) in &self.mounts {
            let rest = clean.strip_prefix(point.trim_end_matches('/'));
            if let Some(rest) = rest.filter(|r| r.is_empty() || r.starts_with('/')) {
                return volume_path(id, rest);
            }
        }
        clean // not reached: "/" matches every path
    }

    /// As `answer`; a Windows or DOS program is not started here: what it writes would not be held to this tree.
    fn serve(&self, files: &mut Files, tmp: &mut Tmp, request: Request) -> Response {
        let runs = matches!(request, Request::Exec(_));
        let data = self.answer(files, tmp, request)?;
        if runs && data.starts_with(b"MZ") {
            return Err(process::NOT_OF_SYSTEM);
        }
        Ok(data)
    }

    /// Answers a program's request: the temporary folders from memory, all else from the system's volumes. A rename or
    /// copy from the one to the other is what it is between two volumes.
    fn answer(&self, files: &mut Files, tmp: &mut Tmp, mut request: Request) -> Response {
        let clean: Vec<String> = request.paths_mut().into_iter().map(|p| normalize(&format!("/{p}"))).collect();
        let inside = clean.iter().filter(|p| tmpfs::covers(p)).count();
        if inside == 0 {
            return serve_request(files, self.request(request));
        }
        if inside != clean.len() {
            return Err("cannot move between volumes");
        }
        request.paths_mut().into_iter().zip(clean).for_each(|(path, clean)| *path = clean);
        tmp.answer(request)
    }

    /// The same request on the system's volumes.
    fn request(&self, mut request: Request) -> Request {
        request.paths_mut().into_iter().for_each(|p| *p = self.path(p));
        request
    }

    /// The program's path of `name`: itself if it has a slash, else the first program folder that has it.
    fn find(&self, files: &mut Files, name: &str) -> Option<String> {
        let exists = |files: &mut Files, path: &str| {
            let at = self.path(path);
            files.for_program(|f| f.stat(&at)).is_ok_and(|e| !matches!(e.kind, crate::fs::Kind::Directory))
        };
        if name.contains('/') {
            let path = normalize(&format!("/{name}"));
            return exists(files, &path).then_some(path);
        }
        PATH.iter().map(|dir| format!("{dir}/{name}")).find(|path| exists(files, path))
    }

    /// The names in the program folders that contain `part`, sorted, each once.
    fn programs(&self, files: &mut Files, part: &str) -> Vec<String> {
        let mut names = Vec::new();
        for dir in PATH {
            let at = self.path(dir);
            let Ok(entries) = files.for_program(|f| f.list_dir(&at)) else { continue };
            let wanted = entries.into_iter().filter(|e| {
                !matches!(e.kind, crate::fs::Kind::Directory)
                    && e.name.contains(part)
                    && !e.name.contains(char::is_control)
            });
            names.extend(wanted.map(|e| e.name).take(8192));
        }
        names.sort();
        names.dedup();
        names
    }
}

/// The installed Linux systems, the one on the current volume first; only `volume` if that is given.
fn systems(files: &mut Files, volume: Option<&str>) -> Vec<System> {
    let mut systems = files.systems_cached();
    systems.retain(|s| s.family == crate::files::Family::Linux);
    if let Some(volume) = volume {
        let id = files.volume_id(volume).unwrap_or_default();
        systems.retain(|s| s.drives[0] == id);
    } else if let Some((current, _)) = files.volume_at("/") {
        systems.sort_by_key(|s| s.drives[0] != current);
    }
    systems
}

fn fail(text: &str) {
    println!("{text}");
    script::fail();
}

/// `linux [-s <volume>] <program> [args]`, `linux [-s <volume>] -l [part]`.
pub(super) fn run_linux(args: &str, files: &mut Files) {
    let words = crate::pipe::words(args);
    let (volume, words) = match words.first().map(String::as_str) {
        Some("-s") if words.len() >= 2 => (Some(words[1].clone()), &words[2..]),
        _ => (None, &words[..]),
    };
    let Some(name) = words.first() else {
        fail("usage: linux [-s <volume>] <program> [args], linux [-s <volume>] -l [part of a name]");
        return;
    };
    let systems = systems(files, volume.as_deref());
    if systems.is_empty() {
        fail("error: no installed Linux found (lsos lists the systems)");
        return;
    }
    if name == "-l" {
        let part = words.get(1).map_or("", String::as_str);
        let system = &systems[0];
        let names = Root::new(system).programs(files, part);
        println!("{} ({}): {} programs", system.name, system.drives[0], names.len());
        for line in names[..names.len().min(LIST_MAX)].chunks(6) {
            println!("{}", line.iter().map(|n| format!("{n:<13}")).collect::<Vec<_>>().join(" ").trim_end());
        }
        if names.len() > LIST_MAX {
            println!("... (give a part of the name to see the rest)");
        }
        return;
    }
    if words.last().is_some_and(|w| w == "&") {
        fail("linux: the program runs in the foreground");
        return;
    }
    let found = systems.iter().find_map(|s| {
        let root = Root::new(s);
        root.find(files, name).map(|path| (root, path))
    });
    let Some((root, path)) = found else {
        fail(&format!("error: {name}: not a program of the installed Linux"));
        return;
    };
    run_in(files, &root, &path, &words[1..]);
}

fn run_in(files: &mut Files, root: &Root, path: &str, rest: &[String]) {
    // a script: the interpreter its first line names runs, with the script as its argument
    let front = match files.for_program(|f| interpreter(f, path, &|p| root.path(p))) {
        Ok(front) => front,
        Err(e) => return fail(&format!("error: {e}")),
    };
    let words: Vec<&str> = front.iter().map(String::as_str).chain([path]).chain(rest.iter().map(|w| &**w)).collect();
    let at = root.path(words[0]);
    let foreground = !console::capturing() || console::in_terminal();
    let result = files.for_program(|f| f.read(&at)).map_err(String::from).and_then(|file| {
        if file.starts_with(b"MZ") {
            return Err(format!("{}: {}", words[0], process::NOT_OF_SYSTEM));
        }
        let mut tmp = Tmp::default();
        let serve = |request| root.serve(files, &mut tmp, request);
        process::run(&file, &words, serve, foreground.then_some(input::console_target()))
    });
    match result {
        Ok(0) => {}
        Ok(code) => println!("exit code {code}"),
        Err(error) => fail(&format!("error: {error}")),
    }
}
