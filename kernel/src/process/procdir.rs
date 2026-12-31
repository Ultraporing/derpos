//! `/proc` of a Linux program: the files about the system (procfs.rs) and a folder for every process of its run (the
//! program and what it forked). Other programs and the kernel's threads do not appear.

use super::*;
use alloc::borrow::Cow;
use alloc::format;

/// What `ps` shows of a process; kept in its `Own` since the others cannot look into its `Process`.
#[derive(Default)]
pub(super) struct About {
    parent: u32,
    program: String,
    command: Vec<u8>,
    exe: String,
    auxv: Vec<u8>, // what the program was started with, in its own words (gdb asks for it)
}

impl About {
    pub(super) fn parent_id(&self) -> u32 {
        self.parent
    }
}

/// The files of a process folder.
const FILES: [&str; 8] = ["auxv", "cmdline", "comm", "maps", "mem", "mounts", "stat", "status"];

impl Process {
    /// Notes what the program is now (at its start, after fork and execve).
    pub(super) fn publish(&self, parent: u32) {
        let program = self.exe.rsplit('/').next().unwrap_or("");
        let program = program.chars().filter(|c| !c.is_control()).take(15).collect();
        let [headers, size, count, entry, base] = self.aux;
        // AT_PHDR, AT_PHENT, AT_PHNUM, AT_ENTRY, the four ids, AT_BASE, AT_PAGESZ, AT_HWCAP, AT_NULL
        let hwcap = u64::from(crate::cpu::flags::hwcap());
        let ids = [11, 0, 12, 0, 13, 0, 14, 0];
        let words = [[3, headers, 4, size, 5, count, 9, entry], ids, [7, base, 6, PAGE, 16, hwcap, 0, 0]];
        let width = if self.compat_root != 0 { 4 } else { 8 };
        let words = words.iter().flatten();
        let auxv = words.flat_map(|w| w.to_le_bytes().into_iter().take(width)).collect();
        *self.own.about.lock() = About { parent, program, command: self.command.clone(), exe: self.exe.clone(), auxv };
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

    /// `/proc/<pid>/task/<tid>/name` names the same as `/proc/<pid>/name`, for a thread of that program.
    pub(super) fn of_thread<'a>(&self, path: &'a str) -> Cow<'a, str> {
        let split = || {
            let (process, rest) = path.strip_prefix("/proc/")?.split_once("/task/")?;
            let (thread, name) = rest.split_once('/')?;
            let (_, own) = self.process_named(process)?;
            own.targets.send(thread.parse().ok()?, 0).then(|| format!("/proc/{process}/{name}"))
        };
        split().map_or(Cow::Borrowed(path), Cow::Owned)
    }

    /// What `/proc/<pid>/exe` of another program of the run points to.
    pub(super) fn exe_of(&self, path: &str) -> Option<String> {
        let process = self.of_thread(path).strip_prefix("/proc/")?.strip_suffix("/exe").map(String::from)?;
        let (_, own) = self.process_named(&process)?;
        let exe = own.about.lock().exe.clone();
        Some(exe)
    }

    /// `/proc/<pid>/task` and the folder of one of its threads.
    fn task_folder(&self, path: &str) -> Option<Vec<(String, u8, u64)>> {
        let (process, rest) = path.strip_prefix("/proc/")?.split_once("/task")?;
        let (_, own) = self.process_named(process)?;
        let threads = own.targets.threads();
        if rest.is_empty() {
            return Some(threads.iter().map(|t| (format!("{t}"), b'd', 0)).collect());
        }
        let tid: u32 = rest.strip_prefix('/')?.parse().ok()?;
        threads.contains(&tid).then(|| FILES.iter().map(|n| (String::from(*n), b'f', 0)).collect())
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
        if let Some(entries) = self.task_folder(path) {
            return Some(entries);
        }
        self.process_named(path.strip_prefix("/proc/")?)?;
        let mut entries: Vec<_> = FILES.iter().map(|n| file(n)).collect();
        entries.push((String::from("task"), b'd', 0));
        Some(entries)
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
        let path = self.of_thread(path);
        let rest = path.strip_prefix("/proc/")?;
        let Some((process, name)) = rest.split_once('/') else { return procfs::file(&path) };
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
        let records = self.shared.trace.lock();
        let tracer = records.iter().find(|t| t.pid == id).map_or(0, |t| t.state.lock().tracer);
        drop(records);
        let kib = own.pages.load(Ordering::Relaxed) as u64 * 4;
        let threads = own.live.load(Ordering::Relaxed);
        Some(match name {
            "cmdline" => about.command.clone(),
            "auxv" => about.auxv.clone(),
            "maps" | "mem" => Vec::new(), // procmem.rs makes what is in them
            "comm" => format!("{program}\n").into_bytes(),
            "status" => format!(
                "Name:\t{program}\nState:\t{state}\nTgid:\t{id}\nPid:\t{id}\nPPid:\t{parent}\nTracerPid:\t{tracer}\nUid:\t0\t0\t0\t0\n\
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
