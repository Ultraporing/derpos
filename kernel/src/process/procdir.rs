//! `/proc` of a Linux program: the files about the system (procfs.rs) and a folder for every process of its run (the
//! program and what it forked). Other programs and the kernel's threads do not appear.

use super::*;
use alloc::format;

/// What `ps` shows of a process; kept in its `Own` since the others cannot look into its `Process`.
#[derive(Default)]
pub(super) struct About {
    parent: u32,
    program: String,
    command: Vec<u8>,
}

impl About {
    pub(super) fn parent_id(&self) -> u32 {
        self.parent
    }
}

/// The files of a process folder.
const FILES: [&str; 7] = ["cmdline", "comm", "maps", "mem", "mounts", "stat", "status"];

impl Process {
    /// Notes what the program is now (at its start, after fork and execve).
    pub(super) fn publish(&self, parent: u32) {
        let program = self.exe.rsplit('/').next().unwrap_or("");
        let program = program.chars().filter(|c| !c.is_control()).take(15).collect();
        *self.own.about.lock() = About { parent, program, command: self.command.clone() };
        self.own.windows.store(self.windows, Ordering::Release);
        self.own.compat.store(self.compat_root != 0, Ordering::Release);
    }

    pub(super) fn parent_id(&self) -> u32 {
        self.own.about.lock().parent
    }

    /// The part after /proc/self/ (or /proc/<own number>/) of `path`.
    pub(super) fn own_proc<'a>(&self, path: &'a str) -> Option<&'a str> {
        let rest = path.strip_prefix("/proc/")?;
        let (process, name) = rest.split_once('/')?;
        (process == "self" || process.parse() == Ok(self.id)).then_some(name)
    }

    /// The processes of the run that have not been waited for.
    fn run_processes(&self) -> Vec<(u32, Arc<Own>)> {
        let reaped: Vec<u32> = self.shared.family.lock().iter().filter(|c| c.reaped).map(|c| c.id).collect();
        let table = self.shared.table.lock();
        table.iter().filter(|(id, _)| !reaped.contains(id)).map(|(id, own)| (*id, own.clone())).collect()
    }

    fn process_named(&self, name: &str) -> Option<(u32, Arc<Own>)> {
        let id = if name == "self" { self.id } else { name.parse().ok()? };
        self.run_processes().into_iter().find(|p| p.0 == id)
    }

    /// The entries of /proc, of one process folder or of a virtual folder of /sys; None for everything else.
    pub(super) fn proc_folder(&self, path: &str) -> Option<Vec<(String, u8, u64)>> {
        if let Some(node) = sysfs::lookup(path, true) {
            return match node {
                sysfs::Node::Folder(entries) => Some(entries),
                _ => None,
            };
        }
        let path = path.trim_end_matches('/');
        let file = |name: &str| (String::from(name), b'f', 0);
        if path == "/proc" {
            let mut entries: Vec<_> = procfs::FILES.iter().map(|n| file(n)).collect();
            entries.push((String::from("self"), b'd', 0));
            entries.extend(self.run_processes().iter().map(|p| (format!("{}", p.0), b'd', 0)));
            return Some(entries);
        }
        self.process_named(path.strip_prefix("/proc/")?)?;
        Some(FILES.iter().map(|n| file(n)).collect())
    }

    /// The content of a file under /proc or of the virtual part of /sys.
    pub(super) fn proc_file(&self, path: &str) -> Option<Vec<u8>> {
        if path == "/proc/sys/kernel/perf_event_paranoid" {
            return Some(format!("{}\n", crate::settings::perf_paranoid()).into_bytes());
        }
        if let Some(node) = sysfs::lookup(path, true) {
            return match node {
                sysfs::Node::File(data) => Some(data),
                _ => None,
            };
        }
        let rest = path.strip_prefix("/proc/")?;
        let Some((process, name)) = rest.split_once('/') else { return procfs::file(path) };
        let (id, own) = self.process_named(process)?;
        let about = own.about.lock();
        let program = &about.program;
        let parent = about.parent;
        let state = if own.ended.load(Ordering::Acquire) {
            'Z'
        } else if id == self.id {
            'R'
        } else {
            'S'
        };
        let kib = own.pages.load(Ordering::Relaxed) as u64 * 4;
        let threads = own.live.load(Ordering::Relaxed);
        Some(match name {
            "cmdline" => about.command.clone(),
            "maps" | "mem" => Vec::new(), // procmem.rs makes what is in them
            "comm" => format!("{program}\n").into_bytes(),
            "status" => format!(
                "Name:\t{program}\nState:\t{state}\nTgid:\t{id}\nPid:\t{id}\nPPid:\t{parent}\nUid:\t0\t0\t0\t0\n\
                 Gid:\t0\t0\t0\t0\nVmSize:\t{kib} kB\nVmRSS:\t{kib} kB\nThreads:\t{threads}\n"
            )
            .into_bytes(),
            "mounts" => return procfs::file("/proc/mounts"),
            "mountinfo" if id == self.id => Vec::new(),
            // fields 4 to 24: parent, group, session, no terminal, ..., threads, start, size and resident pages
            "stat" => format!(
                "{id} ({program}) {state} {parent} {id} {id} 0 -1 0 0 0 0 0 0 0 0 0 20 0 {threads} 0 0 {} {} \
                 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0\n",
                kib * 1024,
                kib / 4
            )
            .into_bytes(),
            _ => return None,
        })
    }
}
