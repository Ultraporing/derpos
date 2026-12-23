//! What a Linux program expects under /dev and /proc/self: the pseudo devices (null, zero, full, random, urandom,
//! stdin, stdout, stderr) and the files about the process itself. They are made by the kernel, whatever lies on the
//! volume at these paths.

use super::*;
use alloc::format;

const ENOSPC: i64 = -28;
const DEVICES: [&str; 8] = ["null", "zero", "full", "random", "urandom", "stdin", "stdout", "stderr"];

/// Is `path` one of the pseudo devices (for stat and access)?
pub(super) fn is_device(path: &str) -> bool {
    path.strip_prefix("/dev/").is_some_and(|name| DEVICES.contains(&name))
}

/// Is `path` a name of the terminal (opened while that standard descriptor was not redirected)?
pub(super) fn is_terminal(path: &str) -> bool {
    matches!(path, "/dev/stdin" | "/dev/stdout" | "/dev/stderr")
}

/// A descriptor that means the terminal, for standard input, output or error that was not redirected.
pub(super) fn terminal(standard: usize) -> OpenFile {
    OpenFile {
        pipe: None,
        device: None,
        path: ["/dev/stdin", "/dev/stdout", "/dev/stderr"][standard.min(2)].into(),
        data: Vec::new(),
        at: Arc::default(),
        writing: false,
        dir: false,
        ranged: None,
        special: None,
    }
}

/// The entries of /dev.
pub(super) fn listing(path: &str) -> Option<Vec<(String, u8, u64)>> {
    (path.trim_end_matches('/') == "/dev")
        .then(|| DEVICES.iter().chain(&["input"]).map(|n| (String::from(*n), b'f', 0)).collect())
}

impl Process {
    /// open of a pseudo device: None if the path is none.
    pub(super) fn open_pseudo(&mut self, path: &str, free: usize) -> Option<i64> {
        if let Some(number) = path.strip_prefix("/dev/fd/").or_else(|| path.strip_prefix("/proc/self/fd/")) {
            let Ok(number) = number.parse() else { return Some(ENOENT) };
            return Some(self.duplicate_from(number, None, 3));
        }
        if !is_device(path) {
            return None;
        }
        // /dev/stdin and friends are the descriptors themselves
        if let Some(standard) = ["/dev/stdin", "/dev/stdout", "/dev/stderr"].iter().position(|p| *p == path) {
            if self.stdio[standard].is_some() {
                return Some(self.duplicate(standard as u64, None));
            }
        }
        let file = OpenFile {
            pipe: None,
            device: None,
            path: path.into(),
            data: Vec::new(),
            at: Arc::default(),
            writing: false,
            dir: false,
            ranged: None,
            special: None,
        };
        Some(self.add_file(Some(file), free))
    }

    /// read of /dev/zero, random and urandom: None for every other file (null has no content of its own).
    pub(super) fn read_pseudo(&mut self, descriptor: u64, address: u64, length: u64) -> Option<i64> {
        let random = match self.file(descriptor)?.path.as_str() {
            "/dev/zero" | "/dev/full" => false,
            "/dev/random" | "/dev/urandom" => true,
            _ => return None,
        };
        let length = length.min(1 << 16);
        if !self.accessible(address, length, true) {
            return Some(EFAULT);
        }
        let mut done = 0;
        while done < length {
            let chunk = if random { super::syscalls::random_bytes::<64>() } else { [0; 64] };
            let n = (length - done).min(64);
            // SAFETY: the range was checked to be writable
            unsafe { core::ptr::copy_nonoverlapping(chunk.as_ptr(), (address + done) as *mut u8, n as usize) }
            done += n;
        }
        Some(length as i64)
    }

    /// write to a pseudo device: None for every other file.
    pub(super) fn write_pseudo(&mut self, descriptor: u64, length: u64) -> Option<i64> {
        match self.file(descriptor)?.path.as_str() {
            "/dev/full" => Some(ENOSPC),
            "/dev/null" | "/dev/zero" | "/dev/random" | "/dev/urandom" => Some(length.min(1 << 20) as i64),
            _ => None,
        }
    }

    /// The part after /proc/self/ (or /proc/<own number>/) of `path`.
    fn own_proc<'a>(&self, path: &'a str) -> Option<&'a str> {
        let rest = path.strip_prefix("/proc/")?;
        let (process, name) = rest.split_once('/')?;
        (process == "self" || process.parse() == Ok(self.id)).then_some(name)
    }

    /// The content of a file under /proc.
    pub(super) fn proc_file(&self, path: &str) -> Option<Vec<u8>> {
        let Some(name) = self.own_proc(path) else { return procfs::file(path) };
        let program = self.exe.rsplit('/').next().unwrap_or("");
        let program: String = program.chars().filter(|c| !c.is_control()).take(15).collect();
        let id = self.id;
        Some(match name {
            "cmdline" => self.command.clone(),
            "comm" => format!("{program}\n").into_bytes(),
            "status" => format!(
                "Name:\t{program}\nState:\tR (running)\nTgid:\t{id}\nPid:\t{id}\nPPid:\t1\nUid:\t0\t0\t0\t0\n\
                 Gid:\t0\t0\t0\t0\nVmSize:\t{kib} kB\nVmRSS:\t{kib} kB\nThreads:\t1\n",
                kib = self.pages.len() * 4
            )
            .into_bytes(),
            "mounts" => return procfs::file("/proc/mounts"),
            "stat" => format!("{id} ({program}) R 1 {id} {id} 0 -1 0 0 0 0 0 0 0 0 0 20 0 1 0\n").into_bytes(),
            _ => return None,
        })
    }

    /// readlink: /proc/self/exe and the symbolic links of the volume; what else exists is "not a link".
    pub(super) fn readlink(&mut self, path: u64, address: u64, length: u64) -> i64 {
        let Some(path) = self.path(path) else { return EFAULT };
        let target = if self.own_proc(&path) == Some("exe") {
            self.exe.clone().into_bytes()
        } else {
            match self.lookup(&path) {
                Ok((b'l', _)) => match self.ask(Request::Link(path)) {
                    Ok(target) => target,
                    Err(e) => return Self::errno(e),
                },
                Ok(_) => return EINVAL,
                Err(e) => return e,
            }
        };
        let n = target.len().min(length.min(4096) as usize);
        if n == 0 {
            return EINVAL;
        }
        match self.put(address, &target[..n]) {
            0 => n as i64,
            e => e,
        }
    }
}
