//! The interactive shell. Input comes from a keyboard or COM1.

use crate::console;
use crate::files::Files;
use crate::sync::Mutex;
use crate::{
    acpi, cache, clock, cpu, crypto, efi, gui, hda, input, keymap, mem, net, print, println, process, script, settings,
    shellcmd, task, usb, vars,
};
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicU64, Ordering};

mod candidates;
mod complete;
pub mod deskterm;
mod line;
mod mux;
mod vt;
pub use candidates::{COMMANDS, UNLISTED};
pub use line::{forget_history, prompt};
pub use mux::{end_mine as end_mux, hook as mux_hook, in_pane as in_mux_pane};
pub use vt::switch_console;

fn memtest() -> bool {
    let before = mem::stats().0;
    {
        let a: Vec<u8> = alloc::vec![1; 100];
        let b: Vec<u8> = alloc::vec![2; 5_000_000];
        if a[99] != 1 || b[4_999_999] != 2 || a.as_ptr() == b.as_ptr() {
            return false;
        }
    }
    mem::stats().0 == before
}

fn selftest() {
    let mut results = crypto::selftest::run();
    results.extend(crate::hw::selftest());
    results.extend(clock::check::selftest());
    results.extend(keymap::selftest());
    results.extend(settings::selftest());
    results.push(("login: store, rights, backoff", crate::session::selftest()));
    results.push(("usb: report descriptor of a tablet, hostile hub descriptors", crate::usb::selftest()));
    results.push(("display: the file of the resolution", crate::resolution::selftest()));
    #[cfg(feature = "linux-drivers")]
    results.push(("drivers: matching of device names", crate::lx::selftest()));
    results.push(("location: answer and settings", crate::location::selftest()));
    results.push(("web: redirects keep encryption", crate::web::selftest()));
    results.push(("ntfs: an unfinished log is noticed", crate::ntfs::logfile::selftest()));
    results.push(("xfs: an unfinished log is noticed", crate::xfs::log::selftest()));
    results.push(("aes and aes-xts", crypto::aes::selftest() && crypto::xts::selftest()));
    results
        .push(("blake2b and argon2 (rfc 7693, rfc 9106)", crypto::blake2b::selftest() && crypto::argon2::selftest()));
    results.push(("luks: hostile headers and luks2 json", crate::luks::selftest()));
    results.push((
        "bitlocker: aes-ccm, recovery keys, sector ciphers, hostile metadata, startup key files",
        crate::bitlocker::selftest(),
    ));
    results.push(("shell: tab completion table and words", complete::selftest()));
    results.push(("highlight: tokenizers and hostile lines", crate::highlight::selftest()));
    results.push(("volumes: names, hostile labels, boot file guard", crate::files::selftest()));
    results.push(("filesystems: sizes chosen by programs are bounded", crate::fs::selftest()));
    results.push(("windows programs: drive letters of an installation, environment", process::winapi_selftest()));
    results.push(("batch files: steps, variables, loops, calls, hostile lines", crate::batch::selftest()));
    results.push(("mux: pane layout, borders, arrow moves", mux::selftest()));
    results.push(("arithmetic: $(( )) operators, precedence, overflow and bad input", crate::arith::selftest()));
    results
        .push(("tcp: reassembly out of order, and the MSS option of an untrusted SYN-ACK", crate::net::tcp_selftest()));
    results
        .push(("interrupt storms: a vector is switched off after a window of unclaimed ones", crate::irq::selftest()));
    results.push(("sound: mixer, volumes, saturation, rate conversion, codec graph", crate::hda::selftest()));
    results.push(("i18n texts in en and de, desktop themes", crate::i18n::selftest() && crate::gui::theme::selftest()));
    for (name, _) in results.iter().filter(|(_, passed)| !passed) {
        println!("FAILED: {name}");
    }
    let passed = results.iter().filter(|(_, passed)| *passed).count();
    println!("selftest: {passed} of {} passed", results.len());
}

/// Runs threads that share the heap and a counter, and reports where they ran.
fn threadtest() {
    const THREADS: usize = 16;
    const ROUNDS: usize = 2000;
    let counter = Arc::new(Mutex::new(0usize));
    let cpus_used = Arc::new(AtomicU64::new(0));
    let broken = Arc::new(AtomicU64::new(0));
    let started = cpu::ticks();
    let handles: Vec<task::Handle> = (0..THREADS)
        .map(|n| {
            let (counter, cpus_used, broken) = (counter.clone(), cpus_used.clone(), broken.clone());
            task::spawn(move || {
                for round in 0..ROUNDS {
                    let data = alloc::vec![(n + round) as u8; 512 + round % 3000];
                    if crypto::sha256::sha256(&data) != crypto::sha256::sha256(&data.clone()) {
                        broken.fetch_add(1, Ordering::Relaxed);
                    }
                    *counter.lock() += 1;
                    cpus_used.fetch_or(1 << task::current_cpu(), Ordering::Relaxed);
                    if round % 500 == 0 {
                        task::sleep(1);
                    }
                }
            })
        })
        .collect();
    handles.iter().for_each(task::Handle::join);
    let total = *counter.lock();
    let ok = total == THREADS * ROUNDS && broken.load(Ordering::Relaxed) == 0;
    println!(
        "threadtest: {} ({total} steps, {} CPU(s) used, {} ticks)",
        if ok { "OK" } else { "FAILED" },
        cpus_used.load(Ordering::Relaxed).count_ones(),
        cpu::ticks() - started
    );
}

use crate::web::Link;

/// `http` and `https <[name@]host[:port]> [path]`: one request, the answer printed.
/// With `name@address` the connection goes to the address and the certificate must be for the name.
fn http(args: &str, secure: bool) {
    let command = if secure { "https" } else { "http" };
    let mut words = args.split_whitespace();
    let Some(target) = words.next() else {
        println!("usage: {command} <[name@]host[:port]> [path]");
        script::fail();
        return;
    };
    let path = words.next().unwrap_or("/");
    let (name, target) = match target.split_once('@') {
        Some((n, t)) => (Some(n), t),
        None => (None, target),
    };
    let (host, port) = match target.rsplit_once(':') {
        Some((h, p)) => (h, p.parse().unwrap_or(0)),
        None => (target, if secure { 443 } else { 80 }),
    };
    if port == 0 || !path.starts_with('/') || path.bytes().any(|b| b <= b' ' || b == 0x7F) {
        println!("{command}: bad port or path");
        script::fail();
        return;
    }
    let name = name.unwrap_or(host);
    let result = net::parse_ip(host).map_or_else(|| net::resolve(host).map_err(String::from), Ok).and_then(|ip| {
        let mut link = Link::open(secure, name, ip, port)?;
        let request =
            alloc::format!("GET {path} HTTP/1.0\r\nHost: {name}\r\nUser-Agent: DerpOS\r\nConnection: close\r\n\r\n");
        let mut outcome = link.send(request.as_bytes());
        let mut answer = Vec::new();
        while outcome.is_ok() && answer.len() < 256 * 1024 {
            match link.receive() {
                Ok(Some(data)) => answer.extend_from_slice(&data),
                Ok(None) => break,
                Err(e) => outcome = if answer.is_empty() { Err(e) } else { Ok(()) },
            }
            if outcome.is_ok() && answer.is_empty() {
                continue;
            }
        }
        link.close();
        outcome.map(|()| answer)
    });
    match result {
        Ok(answer) => {
            let text = String::from_utf8_lossy(&answer);
            let shown: String = text.chars().take(8000).collect();
            print!("{}", shown.replace('\r', ""));
            if !shown.ends_with('\n') {
                println!("");
            }
            if shown.len() < text.len() {
                println!("[{} bytes in all, the rest is not shown]", answer.len());
            }
        }
        Err(e) => {
            println!("{command}: {e}");
            script::fail();
        }
    }
}

/// `twoconn <host[:port]> [path]`: two connections open at once, both answered; a test of the TCP stack.
fn two_connections(args: &str) {
    let mut words = args.split_whitespace();
    let Some(target) = words.next() else {
        println!("usage: twoconn <host[:port]> [path]");
        script::fail();
        return;
    };
    let path = words.next().unwrap_or("/");
    let (host, port) = match target.rsplit_once(':') {
        Some((h, p)) => (h, p.parse().unwrap_or(80)),
        None => (target, 80),
    };
    let result: Result<(usize, usize), String> =
        net::parse_ip(host).map_or_else(|| net::resolve(host).map_err(String::from), Ok).and_then(|ip| {
            let a = net::tcp_connect(ip, port)?;
            let b = net::tcp_connect(ip, port)?;
            let request = alloc::format!(
                "GET {path} HTTP/1.0
Host: {host}
Connection: close

"
            );
            net::tcp_send(a, request.as_bytes())?;
            net::tcp_send(b, request.as_bytes())?;
            let (mut na, mut nb) = (0, 0);
            for (socket, total) in [(b, &mut nb), (a, &mut na)] {
                while let Some(data) = net::tcp_receive(socket, 5000)? {
                    *total += data.len();
                }
                net::tcp_close(socket);
            }
            Ok((na, nb))
        });
    match result {
        Ok((a, b)) => println!("two connections: {a} and {b} bytes"),
        Err(e) => {
            println!("twoconn: {e}");
            script::fail();
        }
    }
}

/// `fetch <url> [file]`: downloads a file over http or https into a file.
fn fetch(args: &str, files: &mut Files) {
    let mut words = args.split_whitespace();
    let Some(address) = words.next() else {
        println!("usage: fetch <http(s)://host/path> [file]");
        script::fail();
        return;
    };
    let name = match words.next() {
        Some(n) => String::from(n),
        None => {
            let last = address
                .split('#')
                .next()
                .unwrap_or("")
                .split('?')
                .next()
                .unwrap_or("")
                .rsplit('/')
                .next()
                .unwrap_or("");
            if last.is_empty() || last.contains(':') { String::from("index.html") } else { String::from(last) }
        }
    };
    println!("fetching {address} ...");
    match crate::web::fetch(address, 64 << 20) {
        Ok(data) => match files.write(&name, &data) {
            Ok(()) => println!("{} bytes saved to {name}", data.len()),
            Err(e) => println!("fetch: got {} bytes but cannot save them: {e}", data.len()),
        },
        Err(e) => {
            println!("fetch: {e}");
            script::fail();
        }
    }
}

/// `ping <a.b.c.d>`: four echo requests.
fn ping(args: &str) {
    let name = args.trim();
    if name.is_empty() {
        println!("usage: ping <address or name>");
        script::fail();
        return;
    }
    let ip = match net::resolve(name) {
        Ok(ip) => ip,
        Err(e) => {
            println!("ping: {e}");
            script::fail();
            return;
        }
    };
    let mut answered = 0;
    for sequence in 1..=4 {
        match net::ping(ip, sequence) {
            Ok(us) => {
                answered += 1;
                println!("reply from {}: seq={sequence} time={}.{:03} ms", net::ip_text(ip), us / 1000, us % 1000);
            }
            Err(e) => println!("seq={sequence}: {e}"),
        }
        task::sleep(50);
    }
    println!("{answered} of 4 answered");
}

/// `run <file> [arguments]`: a program in user mode, with the keyboard as its
/// input (not inside the desktop, which needs the keyboard itself).
/// Answers one file request of a program.
fn serve_request(files: &mut Files, request: process::Request) -> process::Response {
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

fn run_program(args: &str, runtime: &efi::RuntimeServices, files: &mut Files) {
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

const HELP: &str = "help      this text (keys: Up/Down history, Tab completes commands, files, volumes, settings; Tab twice lists)
gui       graphical desktop (Ctrl+Alt+Q returns)
clear     clear the screen
echo ..   print text
mem       memory usage
memtest   test the kernel heap
cpus      running CPU cores
memmap    the firmware's memory map
threadtest  run threads on all cores
schedbench  context switches and wake-ups per second
top       live CPU load, memory, threads and programs (q ends, s sorts; top -n 1: one frame)
date      local date and time; date -u, date +FORMAT, date -s \"YYYY-MM-DD HH:MM[:SS]\"
uptime    time since boot
cal       a month as a calendar in the language of the settings: cal [month [year]]
backdoor  BACKDOOR: Boot Address, Core Kernel Data: Origin, Operating-system, Release (prints the version; a joke name)
callccp   CCP: Core Count and Parallelism (prints the core count; a joke name)
callyahu  YAHU: Yield And Halt Until (yields, sleeps to the next interrupt; a joke name)
tz        time zone: tz list [filter], tz set <zone>, tz rtc utc|local; also timedatectl
locale    language, region, formats: locale list|set <region>|format <category> <region>|hours 24|12
kbd       keyboard layouts: kbd list|set <name>|next|enable|disable|shortcut
settings  all settings; settings set <key> <value>, save [file], load [file]
ntp       ntp sync [server]: set the clock over the network (SNTP); ntp on|off
ds <file.ds> [args]  run a DerpScript (also ./name.ds); test, true, false, sleep, exit, if/repeat blocks: docs/derpscript.md
int3      test the breakpoint handler
crash     trigger an invalid opcode (halts)
reboot    restart the machine
shutdown  power off
secureboot  UEFI Secure Boot state
acpi      ACPI tables, processors, IOAPIC
irq       device interrupts per vector and source (not claimed: the device had nothing)
security  which CPU protections are on
bench     bench [-n N] <command>: time a command; bench list | bench algos [filter]: micro benchmarks
peek      peek <file> <offset> [length]: hex dump of a range
poke      poke <file> <offset> <text>: write text inside a file
truncate  truncate <file> <length>: cut or extend a file
poweroff-acpi  power off through ACPI, bypassing UEFI
lspci     PCI devices
display   screen driver and size; display modes, display mode <W>x<H> (virtio-gpu: at once)
lsusb     USB devices
input     the input layer: focus, queues, dropped events, hooks
chvt <1-6>  switch to another text console (also Alt+F1..F6; Shift+PgUp scrolls back); tty lists them, who shows logins
mux [attach|ls]  terminal multiplexer: panes and windows; Ctrl+B then % or \" split, arrows, x, z, c, n, p, d detach (docs/mux.md)
lsblk     disks and partitions
lsos      installed operating systems (Windows, Linux) and the volume each is on
mount <v> [-w]  mount a volume (read-only unless -w; v: id, alias or name from lsblk), umount
alias [<v> <name> | -d <name>]  names of your choice for volumes, kept by `settings save` (docs/volumes.md)
eject <d>  unmount and eject the medium of a CD/DVD or floppy drive (d1 from lsblk)
unlock <v> [-w]  open a LUKS1, LUKS2 or BitLocker volume (password or 48-digit recovery password; -w: mount it read-write), lock [<v>] forgets the keys
unlock <v> --key <file.BEK> [-w]  open a BitLocker volume with its startup key file (on a mounted volume)
mkfs <v> [--force]  format a partition as DerpFS (native, crash-safe); fsck <v> checks a whole DerpFS volume
scrub <v>  erase the free space of a DerpFS volume (old copies of rewritten or removed files)
net       network card and address
ping <name|a.b.c.d>  send echo requests
http <host[:port]> [path]  fetch a web page
https <[name@]host[:port]> [path]  the same over TLS 1.3, the certificate is checked
fetch <url> [file]  download over http or https into a file (follows redirects)
set [NAME=value], unset NAME  shell variables, used as $NAME or ${NAME}
source <file> [args]  run the lines of a file as commands (# comments)
cmd | cmd, cmd > file, cmd >> file  pipes and redirection; after a pipe: grep [-i -v -c] pat [file], sort [-r], uniq, rev, wc, head/tail [-n], cat, tee file
twoconn <host[:port]> [path]  open two connections at once (test)
trust [file]  add a root certificate (DER or PEM); without a file: count the roots
sound     the sound card and its codec; beep [hz] [ms], streamtone [hz[,hz]] [ms], play <file.wav>
volume [0-100|mute|unmute|system|dos|programs 0-100]  the mixer's volumes; record <file.wav> [seconds]  from the microphone
dns <name>  look up an address
dhcp      ask for an address again
run <file> [args]  start a program (Ctrl+C stops it, Ctrl+Alt+Del stops it for sure, Ctrl+D ends input); with & at the end it runs in the background
ps, kill <number>  programs in the background (their files are served at the prompt)
edit <file>  text editor (Ctrl+S save, Ctrl+O save as, Ctrl+W search, Ctrl+G help, Ctrl+X exit); less <file>, more <file>  page through a text (also after a pipe)
ls cd pwd cat sum mkdir touch wc head tail [-n] <file>
write [-a] [-x] [-o <offset> [-i]] <file> <data>  no newline is added; -a appends, -x data is hex digits, -o overwrites from a byte offset, -o -i inserts there; text escapes \\n \\r \\t \\\\ \\xHH
cut <file> <offset> <length>  remove a range and close the gap (insert and cut are not atomic)
cp [-r] <from> <to>, mv <from> <to>, rm [-r] <path>  (to a folder: into it)
crc32 sha256 sha512 <file>
find [folder] <part of a name>, du [folder], stat <path>, hexdump <file> [bytes], cmp <a> <b>, reg <hive> [key]
selftest  check checksum, compression and TLS crypto code
user add|list|del <name>, passwd, login <name>, logout, whoami  the DerpOS login (off until the first account; docs/security.md)
duress [set|off]  opt-in duress PIN and password: typed at any credential prompt they wipe the accounts, settings and keys";

pub fn execute(line: &str, runtime: &efi::RuntimeServices, files: &mut Files) {
    let expanded;
    let line = if line.contains('$') {
        match vars::expand_checked(line) {
            Ok(text) => expanded = text,
            Err(error) => {
                // a bad $(( )) : the line does not run, `$?` says it failed
                println!("{error}");
                crate::script::set_status(1);
                return;
            }
        }
        expanded.as_str()
    } else {
        line
    };
    execute_expanded(line, runtime, files);
    // a wipe started inside the line (the desktop's login screen) is finished before the next prompt
    crate::session::duress::finish(files);
}

/// The dispatcher for a line whose `$` variables are already replaced (scripts expand a line themselves).
/// Every command, typed or from a script, goes through here.
pub fn execute_expanded(line: &str, runtime: &efi::RuntimeServices, files: &mut Files) {
    // a duress wipe that is not finished yet comes first, and the line (of a script) does not run
    if crate::session::duress::finish(files) {
        return;
    }
    let segments = crate::pipe::split_pipeline(line);
    if !crate::session::policy::allow_line(&segments) {
        return; // the DerpOS login: nothing of the line runs without the right (docs/security.md)
    }
    let last_has_redirect = crate::pipe::split_redirect(segments[segments.len() - 1]).1.is_some();
    let first = segments[0].trim_start().split(' ').next().unwrap_or("");
    if segments.len() == 1 && !last_has_redirect && !matches!(first, "grep" | "sort" | "uniq" | "rev") {
        return execute_one(line, runtime, files);
    }
    let mut input = String::new();
    for (n, segment) in segments.iter().enumerate() {
        let (command_line, redirect) =
            if n + 1 == segments.len() { crate::pipe::split_redirect(segment) } else { (*segment, None) };
        let command_line = command_line.trim();
        let (command, args) = command_line.split_once(' ').unwrap_or((command_line, ""));
        let (collect, mut tee) = (n + 1 < segments.len() || redirect.is_some() || command == "tee", None);
        // `less` and `more` at the end of a pipeline show what came in (a screen of their own: no redirect after them)
        let pager = n > 0 && n + 1 == segments.len() && redirect.is_none() && matches!(command, "less" | "more");
        if n > 0 && !pager && !crate::pipe::is_filter(command) {
            println!(
                "{command}: cannot read from a pipe (use grep, sort, uniq, wc, head, tail, cat, rev, tee, less, more)"
            );
            return;
        }
        if collect && !pager && matches!(command, "edit" | "less" | "more") {
            println!("{command}: needs the screen, its output cannot go into a pipe or a file");
            return;
        }
        if pager {
            if !crate::pipe::words(args).is_empty() {
                println!("{command}: after a pipe it takes no file name");
                return;
            }
            shellcmd::page_text(command, "(input)", &input, "");
            return;
        }
        if collect {
            console::redirect_start();
        }
        let mut output = String::new();
        if n == 0 && !matches!(command, "grep" | "sort" | "uniq" | "rev") {
            execute_one(command_line, runtime, files);
        } else {
            let mut read = |name: &str| files.read(name).map(|d| console::text_from_bytes(&d));
            match crate::pipe::filter(command, args, &input, &mut read, &mut tee) {
                Ok(text) => crate::highlight::out::print_filtered(command, args, &text, collect),
                Err(e) => println!("{command}: {e}"),
            }
        }
        if collect {
            output = console::redirect_end();
        }
        if let Some(name) = tee {
            if let Err(e) = files.write(&name, &console::text_to_bytes(&output)) {
                println!("tee: {e}");
            }
        }
        match redirect {
            Some((append, file)) if !file.is_empty() => {
                let mut data = if append { files.read(file).unwrap_or_default() } else { Vec::new() };
                data.extend_from_slice(&console::text_to_bytes(&output));
                match files.write(file, &data) {
                    Ok(()) => {}
                    Err(e) => println!("redirect: {e}"),
                }
            }
            Some(_) => println!("redirect: a file name is missing"),
            None => {}
        }
        input = output;
    }
}

fn execute_one(line: &str, runtime: &efi::RuntimeServices, files: &mut Files) {
    let (command, args) = line.trim_start().split_once(' ').unwrap_or((line.trim(), ""));
    script::set_status(0); // a command that fails marks itself with script::fail()
    if shellcmd::run(command, args, runtime, files) {
        return;
    }
    if vt::command(command, args) {
        return;
    }
    match command {
        "" => {}
        "gui" if !vt::may_start_desktop() => {}
        "gui" => {
            gui::set_trace(args.trim() == "trace");
            gui::run(runtime, files)
        }
        "selftest" => selftest(),
        "set" => vars::set_variable(args),
        "ps" | "jobs" => {
            let list = process::job_list();
            if list.is_empty() {
                println!("no programs in the background (run <file> &)");
            }
            list.iter().for_each(|l| println!("{l}"));
        }
        "kill" => match args.trim().trim_start_matches('%').parse::<u32>() {
            Ok(id) => match process::kill_job(id) {
                Ok(()) => println!("[{id}] asked to end"),
                Err(e) => {
                    println!("kill: {e}");
                    script::fail();
                }
            },
            Err(_) => {
                println!("usage: kill <number from ps>");
                script::fail();
            }
        },
        "unset" => {
            let name = args.trim();
            vars::variable_unset(name);
        }
        "lsusb" => usb::list(),
        "input" => input::report(),
        "help" => println!("{HELP}"),
        "clear" => console::clear(),
        "echo" => println!("{}", crate::pipe::words(args).join(" ")),
        "mem" => {
            let (free, total) = mem::stats();
            println!("{} MiB free of {} MiB", free >> 20, total >> 20);
            let (hits, misses) = (cache::HITS.load(Ordering::Relaxed), cache::MISSES.load(Ordering::Relaxed));
            println!("disk cache: {hits} hits, {misses} misses");
        }
        "memtest" => println!("memtest: {}", if memtest() { "OK" } else { "FAILED" }),
        "memmap" => {
            for line in mem::map_lines() {
                println!("{line}");
            }
            match mem::low_end() {
                0 => println!(
                    "programs that are not position independent: not possible (the firmware uses memory from 2 MiB up)"
                ),
                end => {
                    println!("programs that are not position independent: possible, 0x200000 to {end:#x} is kept free")
                }
            }
        }
        "bench" => crate::bench::run(args, runtime, files),
        "security" => {
            let (wp, nx, smep, umip, smap) = cpu::hardening();
            let word = |on: bool| if on { "on" } else { "OFF" };
            println!("kernel write protect (CR0.WP): {}", word(wp));
            println!("no-execute pages (EFER.NXE):   {}", word(nx));
            println!("SMEP (no kernel code from user pages): {}", if smep { "on" } else { "not offered by this CPU" });
            println!(
                "UMIP: {}",
                if umip { "on" } else { "off (kept off: guest programs may read the descriptor tables)" }
            );
            println!(
                "SMAP: {}",
                if smap {
                    "offered by the CPU, not used yet (the kernel reads user memory directly)"
                } else {
                    "not offered by this CPU"
                }
            );
            println!(
                "random numbers from hardware: {}",
                if crate::rng::hardware() { "yes" } else { "NO (timing jitter, not secure)" }
            );
            println!("{}", crate::session::status_line());
        }
        "threads" => task::thread_list().iter().for_each(|l| println!("{l}")),
        "cpus" => {
            let steals = task::steals();
            for (n, (id, switches)) in task::cpus().iter().enumerate() {
                println!("CPU {n}: APIC id {id}, {switches} context switches, {} stolen threads", steals[n]);
            }
        }
        "net" => match net::status() {
            Some(line) => println!("{line}"),
            None => println!("no network card (QEMU: -netdev user,id=n0 -device e1000,netdev=n0)"),
        },
        "ping" => ping(args),
        "dns" => match net::resolve(args.trim()) {
            Ok(ip) => println!("{} = {}", args.trim(), net::ip_text(ip)),
            Err(e) => {
                println!("dns: {e}");
                script::fail();
            }
        },
        "http" => http(args, false),
        "https" => http(args, true),
        "fetch" => fetch(args, files),
        "twoconn" => two_connections(args),
        "trust" => match args.trim() {
            "" => println!("{} trusted root certificates (built in and added)", crate::tls::root_count()),
            path => {
                match files.read(path.trim_matches('"')).map_err(String::from).and_then(|data| crate::tls::trust(&data))
                {
                    Ok(()) => println!("trusted: {} roots now", crate::tls::root_count()),
                    Err(e) => {
                        println!("trust: {e}");
                        script::fail();
                    }
                }
            }
        },
        "sound" => match hda::status() {
            Some(line) => println!("{line}"),
            None => println!("no sound card (QEMU: -device intel-hda -device hda-duplex)"),
        },
        "beep" => {
            let mut numbers = args.split_whitespace().map(|w| w.parse::<u32>());
            let (hz, ms) = (numbers.next().unwrap_or(Ok(440)), numbers.next().unwrap_or(Ok(300)));
            match (hz, ms) {
                (Ok(hz), Ok(ms)) if (20..=20_000).contains(&hz) && (1..=5000).contains(&ms) => {
                    if let Err(e) = hda::play(&hda::tone(hz, ms, 9000), 48000) {
                        println!("beep: {e}");
                    }
                }
                _ => {
                    println!("usage: beep [hertz 20-20000] [milliseconds 1-5000]");
                    script::fail();
                }
            }
        }
        "play" => match files.read(args.trim().trim_matches('"')).and_then(|data| hda::parse_wav(&data)) {
            Ok((samples, rate)) => {
                if let Err(e) = hda::play(&samples, rate) {
                    println!("play: {e}");
                }
            }
            Err(e) => {
                println!("play: {e}");
                script::fail();
            }
        },
        "dhcp" => println!("{}", if net::renew() { "address received" } else { "no answer from a DHCP server" }),
        "threadtest" => threadtest(),
        "sleeptest" => crate::sleepcheck::run(),
        "schedbench" => crate::schedbench::run(),
        "run" => run_program(args, runtime, files),
        "int3" => {
            unsafe { core::arch::asm!("int3") }
            println!("returned from breakpoint");
        }
        "crash" => unsafe { core::arch::asm!("ud2") },
        // The ACPI calls are only reached if the firmware returns.
        "reboot" => {
            (runtime.reset_system)(efi::RESET_COLD, 0, 0, core::ptr::null());
            println!("reboot failed: {}", acpi::reset());
        }
        "shutdown" => {
            (runtime.reset_system)(efi::RESET_SHUTDOWN, 0, 0, core::ptr::null());
            println!("shutdown failed: {}", acpi::power_off());
        }
        "secureboot" => println!("Secure Boot: {}", crate::secureboot::state()),
        "acpi" => acpi::print_info(),
        "virt" => crate::shellcmd::virt(),
        "display" => crate::shellcmd::display(args),
        "vmtest" => crate::vm::vmtest(),
        #[cfg(feature = "linux-drivers")]
        "lxmod" => crate::lx::test(),
        #[cfg(feature = "linux-drivers")]
        "drivers" => crate::shellcmd::drivers(args, files),
        "irq" => {
            for line in crate::irq::report() {
                println!("{line}");
            }
        }
        "poweroff-acpi" => println!("poweroff-acpi failed: {}", acpi::power_off()),
        _ => files.execute(command, args),
    }
}

pub fn run(runtime: &'static efi::RuntimeServices) -> ! {
    deskterm::set_runtime(runtime); // `boot.ds` may start the desktop, whose terminals need it
    let mut files = Files::new();
    shellcmd::load_boot_settings();
    crate::autostart::load();
    files.mount_at_start();
    crate::autostart::run(crate::autostart::Which::Boot, runtime, &mut files);
    crate::autostart::run(crate::autostart::Which::Terminal, runtime, &mut files);
    crate::testlog::start();
    if let Some(text) = crate::settings::read_boot_file("autorun.txt") {
        input::script::load(&text);
    }
    vt::interact(runtime, &mut files)
}
