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
pub(super) struct Root {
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
    /// The mount list and the name server are those of this run, not the files on the volume.
    pub(super) fn serve(&self, files: &mut Files, tmp: &mut Tmp, request: Request) -> Response {
        if let Request::Background = request {
            return serve_request(files, request); // not of this tree
        }
        if let Request::Mounts(info) = request {
            return Ok(self.mount_list(files, info).into_bytes());
        }
        if let Some(answer) = name_server(&request) {
            return answer;
        }
        let runs = matches!(request, Request::Exec(_));
        let data = self.answer(files, tmp, request)?;
        if runs && data.starts_with(b"MZ") {
            return Err(process::NOT_OF_SYSTEM);
        }
        Ok(data)
    }

    /// /proc/mounts, or /proc/self/mountinfo with `info`.
    fn mount_list(&self, files: &mut Files, info: bool) -> String {
        let mut out = String::new();
        let mounts = self.mounts.iter().rev().map(|(point, id)| (point.as_str(), Some(id)));
        for (n, (point, id)) in mounts.chain([("/tmp", None)]).enumerate() {
            let (kind, source, writable) = match id {
                Some(id) => {
                    let at = volume_path(id, "");
                    match files.for_program(|f| f.space(&at)) {
                        Ok(v) => {
                            (v.kind.to_ascii_lowercase().replace("fat32", "vfat"), format!("/dev/{id}"), v.writable)
                        }
                        Err(_) => continue,
                    }
                }
                None => (String::from("tmpfs"), String::from("tmpfs"), true),
            };
            // the list is split at spaces, so a mount point writes its own as Linux does
            let point = point.replace('\\', "\\134").replace(' ', "\\040").replace('\n', "\\012");
            let how = if writable { "rw" } else { "ro" };
            out += &if info {
                format!("{} 1 0:{n} / {point} {how} - {kind} {source} {how}\n", n + 2)
            } else {
                format!("{source} {point} {kind} {how} 0 0\n")
            };
        }
        out
    }

    /// Answers a program's request: the temporary folders from memory, all else from the system's volumes. A rename or
    /// copy from the one to the other is what it is between two volumes.
    fn answer(&self, files: &mut Files, tmp: &mut Tmp, mut request: Request) -> Response {
        let clean: Vec<String> = request.paths_mut().into_iter().map(|p| normalize(&format!("/{p}"))).collect();
        let inside = clean.iter().filter(|p| tmpfs::covers(p)).count();
        if inside == 0 {
            // a volume without a tmp folder still has the temporary one of the run in its root
            let top = matches!(&request, Request::List(_) if matches!(clean[0].as_str(), "/" | "/var"));
            let answer = serve_request(files, self.request(request));
            return if top { answer.map(|listing| with_folder(listing, "tmp")) } else { answer };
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

/// The listing with the folder `name` added if it has no entry of that name (process/request.rs `encode_listing`).
fn with_folder(mut listing: Vec<u8>, name: &str) -> Vec<u8> {
    let mut at = 0;
    while at + 11 <= listing.len() {
        let length = u16::from_le_bytes([listing[at + 9], listing[at + 10]]) as usize;
        if listing.get(at + 11..at + 11 + length) == Some(name.as_bytes()) {
            return listing;
        }
        at += 11 + length;
    }
    let entry = crate::fs::DirEntry { name: name.into(), kind: crate::fs::Kind::Directory, size: 0 };
    listing.extend(process::encode_listing(&[entry]));
    listing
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

/// `linux [-s <volume>] [--listen] <program> [args]`, `linux [-s <volume>] -l [part]`.
pub(super) fn run_linux(args: &str, files: &mut Files) {
    let all = crate::pipe::words(args);
    let (mut volume, mut listen, mut words) = (None, false, &all[..]);
    loop {
        match words.first().map(String::as_str) {
            Some("-s") if words.len() >= 2 => {
                volume = Some(words[1].clone());
                words = &words[2..];
            }
            Some("--listen") => {
                listen = true;
                words = &words[1..];
            }
            _ => break,
        }
    }
    let Some(name) = words.first() else {
        fail("usage: linux [-s <volume>] [--listen] <program> [args], linux [-s <volume>] -l [part of a name]");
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
    let background = words.len() > 1 && words.last().is_some_and(|w| w == "&");
    let words = &words[..words.len() - background as usize];
    let found = systems.iter().find_map(|s| {
        let root = Root::new(s);
        root.find(files, name).map(|path| (root, path))
    });
    let Some((root, path)) = found else {
        fail(&format!("error: {name}: not a program of the installed Linux"));
        return;
    };
    run_in(files, root, &path, &words[1..], background, listen);
}

/// Starts the program on a thread of its own; its requests are answered at the prompt (shell/linuxjobs.rs).
fn start(files: &mut Files, root: Root, at: &str, words: &[&str], listen: bool) {
    let file = match files.for_program(|f| f.read(at)) {
        Ok(file) if file.starts_with(b"MZ") => {
            return fail(&format!("error: {}: {}", words[0], process::NOT_OF_SYSTEM));
        }
        Ok(file) => file,
        Err(e) => return fail(&format!("error: {e}")),
    };
    let arguments = words.iter().map(|w| String::from(*w)).collect();
    match process::start_background(words[0], file, arguments, listen) {
        Ok(id) => {
            super::linuxjobs::add(id, root);
            println!("[{id}] started {}", words[0]);
        }
        Err(e) => fail(&format!("error: {e}")),
    }
}

fn run_in(files: &mut Files, root: Root, path: &str, rest: &[String], background: bool, listen: bool) {
    // a script: the interpreter its first line names runs, with the script as its argument
    let front = match files.for_program(|f| interpreter(f, path, &|p| root.path(p))) {
        Ok(front) => front,
        Err(e) => return fail(&format!("error: {e}")),
    };
    let words: Vec<&str> = front.iter().map(String::as_str).chain([path]).chain(rest.iter().map(|w| &**w)).collect();
    let at = root.path(words[0]);
    if background {
        return start(files, root, &at, &words, listen);
    }
    let foreground = !console::capturing() || console::in_terminal();
    let result = files.for_program(|f| f.read(&at)).map_err(String::from).and_then(|file| {
        if file.starts_with(b"MZ") {
            return Err(format!("{}: {}", words[0], process::NOT_OF_SYSTEM));
        }
        let mut tmp = Tmp::default();
        let serve = |request| root.serve(files, &mut tmp, request);
        process::run(&file, &words, serve, foreground.then_some(input::console_target()), listen)
    });
    match result {
        Ok(0) => {}
        Ok(code) => println!("exit code {code}"),
        Err(error) => fail(&format!("error: {error}")),
    }
}

/// `/etc/resolv.conf` names the name server the kernel uses: the file on the volume belongs to that system's own
/// network set-up (often a local resolver, which does not run here).
fn name_server(request: &Request) -> Option<Response> {
    let path = match request {
        Request::Load(p) | Request::Stat(p) => p,
        _ => return None,
    };
    if normalize(&format!("/{path}")) != "/etc/resolv.conf" {
        return None;
    }
    let ip = crate::net::dns_server()?;
    let text = format!("nameserver {}\n", crate::net::ip_text(ip)).into_bytes();
    Some(Ok(match request {
        Request::Stat(_) => (text.len() as u64).to_le_bytes().to_vec(),
        _ => text,
    }))
}
