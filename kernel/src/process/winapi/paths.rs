//! Windows paths and environment of a program, under the installation it belongs to (#74). The program asks the
//! shell once which installation that is (`Request::Installation`, `files/installs.rs`); `D:\x` then becomes the
//! path on the volume that carries D: in that installation (`/@d1p2/x`, `files/route.rs`), and `%SystemRoot%`,
//! `%APPDATA%` and `PATH` name folders of that Windows. Without an installation a drive letter is dropped as before.

use super::*;
use alloc::format;

/// What the shell told: the volume the program runs from, and the installation's letters, system volume and user.
#[derive(Clone, Default)]
pub(in crate::process) struct Install {
    volume: String,
    folder: String, // the shell's folder on that volume: relative names start there
    system: Option<String>,
    letters: Vec<(char, String)>,
    profile: Option<String>,
}

impl Install {
    pub(super) fn parse(text: &str) -> Install {
        let mut install = Install::default();
        for line in text.lines() {
            match line.split_once('=') {
                Some(("volume", v)) => install.volume = String::from(v),
                Some(("folder", v)) => install.folder = String::from(v),
                Some(("system", v)) => install.system = Some(String::from(v)),
                Some(("profile", v)) => install.profile = Some(String::from(v)),
                Some(("letter", v)) => {
                    if let Some((letter, id)) = v.split_once(' ')
                        && let Some(letter) = letter.chars().next()
                        && install.letters.len() < 26
                    {
                        install.letters.push((letter.to_ascii_uppercase(), String::from(id)));
                    }
                }
                _ => {}
            }
        }
        install
    }

    /// The volume the program runs from and the shell's folder there.
    pub(super) fn volume(&self) -> &str {
        &self.volume
    }

    pub(super) fn folder(&self) -> &str {
        &self.folder
    }

    /// The letter of the volume `\Windows` lies on in this installation (`C` if the letters did not say).
    pub(super) fn system_letter(&self) -> char {
        let system = self.system.as_deref();
        self.letters.iter().find(|(_, id)| Some(id.as_str()) == system).map_or('C', |l| l.0)
    }

    /// The Windows path of a file the file server knows as `path`: `dos_path` leads back to it. A volume without a
    /// letter in this installation gives a path without one.
    pub(in crate::process) fn windows_name(&self, path: &str) -> String {
        let path = path.replace('\\', "/");
        if let Some(name) = path.strip_prefix("/@syswow64/") {
            return format!("{}:\\Windows\\SysWOW64\\{name}", self.system_letter());
        }
        if let Some(name) = path.strip_prefix("/@windows/") {
            return format!("{}:\\Windows\\System32\\{name}", self.system_letter());
        }
        if let Some([name, _, _, file]) =
            path.strip_prefix("/@winsxs/").map(|p| p.split('/').collect::<Vec<_>>()).as_deref()
        {
            return format!("{}:\\Windows\\WinSxS\\{name}\\{file}", self.system_letter());
        }
        if path.get(1..2) == Some(":") {
            return path.replace('/', "\\");
        }
        let other = crate::files::route::split_volume(&path).map(|(id, rest)| (String::from(id), rest));
        let (volume, rest) = match &other {
            Some((id, rest)) => (id, rest.clone()),
            None if path.starts_with('/') => (&self.volume, path),
            None => (&self.volume, format!("{}/{path}", self.folder)),
        };
        let rest = environ::normalize(rest.split('/').map(String::from)).join("\\");
        let own = *volume == self.volume;
        match self.letters.iter().find(|(_, id)| id == volume) {
            Some((letter, _)) => format!("{letter}:\\{rest}"),
            None if own && self.letters.is_empty() => format!("C:\\{rest}"),
            None if own => format!("\\{rest}"),
            None => format!("\\@{volume}\\{rest}"),
        }
    }

    /// All the variables this Windows has: the first environment of a program.
    pub(super) fn all(&self) -> Vec<(String, String)> {
        const NAMES: [&str; 15] = [
            "SystemRoot",
            "windir",
            "SystemDrive",
            "ProgramFiles",
            "ProgramW6432",
            "ProgramFiles(x86)",
            "ProgramData",
            "ALLUSERSPROFILE",
            "Path",
            "USERPROFILE",
            "APPDATA",
            "LOCALAPPDATA",
            "TEMP",
            "TMP",
            "USERNAME",
        ];
        NAMES.iter().filter_map(|n| Some((String::from(*n), self.variable(n)?))).collect()
    }

    /// The value of an environment variable of this Windows, if it has one.
    fn variable(&self, name: &str) -> Option<String> {
        self.system.as_ref()?;
        let drive = self.system_letter();
        let profile = self.profile.as_deref();
        let user = |rest: &str| profile.map(|p| format!("{drive}:\\Users\\{p}{rest}"));
        let lower = name.to_ascii_lowercase();
        match lower.as_str() {
            "systemroot" | "windir" => Some(format!("{drive}:\\Windows")),
            "systemdrive" => Some(format!("{drive}:")),
            "programfiles" | "programw6432" => Some(format!("{drive}:\\Program Files")),
            "programfiles(x86)" => Some(format!("{drive}:\\Program Files (x86)")),
            "programdata" | "allusersprofile" => Some(format!("{drive}:\\ProgramData")),
            "path" => Some(format!("{drive}:\\Windows\\system32;{drive}:\\Windows")),
            "userprofile" => user(""),
            "appdata" => user("\\AppData\\Roaming"),
            "localappdata" => user("\\AppData\\Local"),
            "temp" | "tmp" => user("\\AppData\\Local\\Temp"),
            "username" => profile.map(String::from),
            _ => None,
        }
    }
}

impl Process {
    /// The installation, asked for the first time it is needed (never while the program's image is still loading).
    pub(in crate::process) fn installation(&mut self) -> &Install {
        if self.winx.install.is_none() {
            let text = self.ask(Request::Installation).map(|b| String::from_utf8_lossy(&b).into_owned());
            self.winx.install = Some(Install::parse(&text.unwrap_or_default()));
        }
        self.winx.install.as_ref().unwrap_or_else(|| unreachable!())
    }

    /// A Windows path as DerpOS knows it. With `asking`, a drive letter goes to the volume that carries it in the
    /// program's installation; without (the shell is not serving yet) or without an installation it is dropped.
    pub(in crate::process) fn dos_path(&mut self, path: &str, asking: bool) -> String {
        let path = path.replace('\\', "/");
        let path = path.strip_prefix("//?/").or_else(|| path.strip_prefix("//./")).unwrap_or(&path);
        let Some((letter, rest)) =
            path.split_once(':').filter(|(l, _)| l.len() == 1 && l.as_bytes()[0].is_ascii_alphabetic())
        else {
            return String::from(path);
        };
        let rooted = if rest.starts_with('/') { String::from(rest) } else { format!("/{rest}") };
        if !asking && self.winx.install.is_none() {
            return rooted;
        }
        let letter = letter.as_bytes()[0].to_ascii_uppercase() as char;
        let install = self.installation();
        if install.letters.is_empty() {
            return rooted;
        }
        match install.letters.iter().find(|l| l.0 == letter) {
            Some((_, id)) if *id == install.volume => rooted,
            Some((_, id)) => crate::files::route::volume_path(id, &rooted),
            // a letter this Windows does not have: a path that is not there
            None => crate::files::route::volume_path("none", &rooted),
        }
    }

    /// The drive letters as `GetLogicalDrives` reports them; only C: without an installation.
    pub(super) fn drive_mask(&mut self) -> u32 {
        let letters = &self.installation().letters;
        let mask =
            letters.iter().filter(|l| l.0.is_ascii_uppercase()).fold(0, |m, l| m | 1 << (l.0 as u32 - 'A' as u32));
        if mask == 0 { 1 << 2 } else { mask }
    }

    /// `GetEnvironmentVariableW`: the length written (without NUL), the length needed (with it) if the buffer is too
    /// small, 0 and error 203 if there is no such variable.
    pub(super) fn environment_variable(&mut self, name: u64, buffer: u64, size: u64) -> u64 {
        let value = self.wide(name, 260).and_then(|n| self.variable(&n));
        match value {
            Some(v) => self.put_wide(buffer, size, &v),
            None => {
                self.set_error(203);
                0
            }
        }
    }

    /// `ExpandEnvironmentStringsW`: `%NAME%` replaced where this Windows has the variable; the size needed with NUL.
    pub(super) fn expand_environment(&mut self, source: u64, buffer: u64, size: u64) -> u64 {
        let Some(text) = self.wide(source, 4096) else { return 0 };
        let mut out = String::new();
        let mut rest = text.as_str();
        while let Some(start) = rest.find('%') {
            out.push_str(&rest[..start]);
            let after = &rest[start + 1..];
            match after.find('%').and_then(|end| Some((end, self.variable(&after[..end])?))) {
                Some((end, value)) => {
                    out.push_str(&value);
                    rest = &after[end + 1..];
                }
                None => {
                    out.push('%');
                    rest = after;
                }
            }
        }
        out.push_str(rest);
        let needed = out.encode_utf16().count() as u64 + 1;
        self.put_wide(buffer, size, &out);
        needed
    }
}

pub(super) fn selftest() -> bool {
    let install = Install::parse(
        "volume=d0p2\nfolder=/Games\nname=Windows\nsystem=d0p2\nletter=c d0p2\nletter=D d1p1\nprofile=Anna\nletter=x\n",
    );
    let none = Install::parse("volume=d0p1\nfolder=/\n");
    install.letters.len() == 2
        && install.system_letter() == 'C'
        && install.variable("SystemRoot").as_deref() == Some("C:\\Windows")
        && install.variable("appdata").as_deref() == Some("C:\\Users\\Anna\\AppData\\Roaming")
        && install.variable("PATH").as_deref() == Some("C:\\Windows\\system32;C:\\Windows")
        && install.variable("nonsense").is_none()
        && none.variable("SystemRoot").is_none()
        && install.windows_name("a/./x.exe") == "C:\\Games\\a\\x.exe"
        && install.windows_name("/b/../x.exe") == "C:\\x.exe"
        && install.windows_name("/@d1p1/x/y.dll") == "D:\\x\\y.dll"
        && install.windows_name("/@d2p1/x.dll") == "\\@d2p1\\x.dll"
        && install.windows_name("/@windows/msvcrt.dll") == "C:\\Windows\\System32\\msvcrt.dll"
        && none.windows_name("x.exe") == "C:\\x.exe"
}
