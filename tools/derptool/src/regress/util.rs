//! helpers

use super::*;

pub fn fatal(msg: &str) -> ! {
    eprintln!("regress: {msg}");
    // in a group thread: unwind (the QEMU guards kill their children), the runner reports the group as aborted
    if std::thread::current().name().map(|n| n.starts_with("group-")).unwrap_or(false) {
        std::panic::resume_unwind(Box::new("regress fatal"));
    }
    std::process::exit(1);
}

pub fn clean(p: &Path) -> PathBuf {
    let p = std::path::absolute(p).unwrap_or_else(|_| p.to_path_buf());
    let mut out = PathBuf::new();
    for c in p.components() {
        match c {
            Component::ParentDir => {
                out.pop();
            }
            Component::CurDir => {}
            other => out.push(other.as_os_str()),
        }
    }
    out
}

pub fn project_root() -> PathBuf {
    clean(&Path::new(env!("CARGO_MANIFEST_DIR")).join("..").join(".."))
}

pub fn now_secs() -> f64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs_f64()).unwrap_or(0.0)
}

pub fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146097 + doe - 719468
}

pub fn timegm(y: i64, mo: i64, d: i64, h: i64, mi: i64, s: i64) -> f64 {
    (days_from_civil(y, mo, d) * 86400 + h * 3600 + mi * 60 + s) as f64
}

pub fn rmtree(p: &Path) {
    let _ = fs::remove_dir_all(p);
}

pub fn copy_dir(from: &Path, to: &Path) -> std::io::Result<()> {
    fs::create_dir_all(to)?;
    for e in fs::read_dir(from)? {
        let e = e?;
        let t = to.join(e.file_name());
        if e.file_type()?.is_dir() {
            copy_dir(&e.path(), &t)?;
        } else {
            fs::copy(e.path(), t)?;
        }
    }
    Ok(())
}

pub fn s_(p: &Path) -> String {
    p.to_string_lossy().into_owned()
}

pub fn base(p: &Path) -> String {
    p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()
}

pub static PORTS: Mutex<Vec<u16>> = Mutex::new(Vec::new());

/// A free port pair (p, p+1); handed out once per run, so concurrent boots never get the same one.
pub fn free_port() -> u16 {
    let mut used = PORTS.lock().unwrap_or_else(|e| e.into_inner());
    for _ in 0..500 {
        if let Ok(a) = TcpListener::bind("127.0.0.1:0") {
            if let Ok(addr) = a.local_addr() {
                let p = addr.port();
                if p < 65535
                    && !used.contains(&p)
                    && !used.contains(&(p + 1))
                    && TcpListener::bind(("127.0.0.1", p + 1)).is_ok()
                {
                    used.push(p);
                    used.push(p + 1);
                    return p;
                }
            }
        }
    }
    drop(used);
    fatal("no free port");
}

pub fn last_chars(s: &str, n: usize) -> &str {
    let count = s.chars().count();
    if count <= n {
        return s;
    }
    let skip = count - n;
    let at = s.char_indices().nth(skip).map(|(i, _)| i).unwrap_or(0);
    &s[at..]
}

macro_rules! sv {
    ($($x:expr),* $(,)?) => { vec![$($x.to_string()),*] };
}

/// One step of a boot: a command line, raw bytes (sent as they are) or a pause.
#[derive(Clone)]
pub enum Step {
    C(String),
    B(Vec<u8>),
    /// a fixed pause (only where the test is about time passing)
    W(f64),
    /// waits until the text shows up in the output (at most that many seconds)
    U(&'static str, f64),
    /// bytes sent as they are (no Enter), without waiting for anything: Ctrl+C is `N(vec![3])`
    N(Vec<u8>),
    /// waits for the text like `U`, but keeps only the output up to it, so that several of them add up
    A(&'static str, f64),
    /// a QEMU monitor command, e.g. `change c1 file.iso raw` or `eject -f c1`
    M(String),
}

impl From<&str> for Step {
    fn from(s: &str) -> Step {
        Step::C(s.to_string())
    }
}

impl From<String> for Step {
    fn from(s: String) -> Step {
        Step::C(s)
    }
}

impl<const N: usize> From<&[u8; N]> for Step {
    fn from(b: &[u8; N]) -> Step {
        Step::B(b.to_vec())
    }
}

macro_rules! steps {
    ($($x:expr),* $(,)?) => { vec![$(Step::from($x)),*] };
}

/// The outputs of the commands of a boot; indexes past the end give "".
pub struct Outs(pub Vec<String>);

pub static EMPTY: String = String::new();

impl Index<usize> for Outs {
    type Output = String;
    fn index(&self, i: usize) -> &String {
        self.0.get(i).unwrap_or(&EMPTY)
    }
}

impl Outs {
    pub fn all(&self) -> std::slice::Iter<'_, String> {
        self.0.iter()
    }

    /// The outputs of one part of a plan (indexes from 0 again; past its end "").
    pub fn seg(&self, s: Seg) -> Outs {
        let mut v: Vec<String> = self.0.get(s.0..s.1).map(|x| x.to_vec()).unwrap_or_default();
        v.extend(std::iter::repeat_n(String::new(), 64));
        Outs(v)
    }
}

/// A part of a plan: the range of its outputs in the outputs of the whole boot.
#[derive(Clone, Copy)]
pub struct Seg(pub usize, pub usize);

/// The steps of several tests that share one boot, one after the other. `add` returns where the outputs of the
/// part end up (`Outs::seg`).
#[derive(Default)]
pub struct Plan {
    pub steps: Vec<Step>,
    count: usize,
}

impl Plan {
    pub fn add(&mut self, steps: Vec<Step>) -> Seg {
        let start = self.count;
        self.count += steps.iter().filter(|s| matches!(s, Step::C(_) | Step::B(_))).count();
        self.steps.extend(steps);
        Seg(start, self.count)
    }
}

pub fn has_all(t: &str, parts: &[&str]) -> bool {
    parts.iter().all(|p| t.contains(p))
}

pub fn command(prog: impl AsRef<std::ffi::OsStr>, tmp: &Path) -> Command {
    let mut c = Command::new(prog);
    c.env("TEMP", tmp).env("TMP", tmp).env("TMPDIR", tmp);
    c
}

pub fn netargs() -> Vec<String> {
    sv!["-netdev", "user,id=n0", "-device", "e1000,netdev=n0"]
}
