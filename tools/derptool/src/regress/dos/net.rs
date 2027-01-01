//! The network of DOS programs: `dos -n` gives them a packet driver on a network of their own (docs/dos.md).

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use super::*;

use super::net_programs::*;

pub fn g_dos_net(r: &mut R) {
    let image = r.work.join("dos-net.img");
    let _ = fs::remove_file(&image);
    let mut files = vec![s_(&image)];
    let batch: &[u8] = b"@ECHO OFF\r\nSET MYVAR=Z\r\nT51.COM\r\n";
    // a value with the words of an option in it
    let injected: &[u8] = b"@ECHO OFF\r\nSET X=q -e MYVAR=w\r\nT51.COM\r\n";
    let programs = [("T49.COM", T49), ("T50.COM", T50), ("T51.COM", T51), ("T52.COM", T52)];
    let batches = [("ENV.BAT", batch), ("INJ.BAT", injected)];
    for (name, data) in programs.into_iter().chain(batches) {
        let path = r.work.join(name.to_lowercase());
        let _ = fs::write(&path, data);
        files.push(format!("{name}={}", path.display()));
    }
    r.tool_ok("mkdisk", &files);
    let mut disk = r.ide("dos-net.img", false);
    let port = free_port();
    let netdev = format!("user,id=n0,hostfwd=tcp:127.0.0.1:{port}-:8090");
    disk.extend(sv!["-cpu", "max", "-netdev", netdev, "-device", "e1000,netdev=n0"]);
    let over = Arc::new(AtomicBool::new(false));
    let client = send_to(port, over.clone());
    let o = r.boot(
        disk,
        steps![
            "virt",
            "dhcp",
            "mount d0p1",
            "dos -n T49.COM",
            "dos T49.COM",
            "dos -n -p T50.COM",
            "dos -n T49.COM",
            "dos -e MYVAR=Q T51.COM",
            "run ENV.BAT",
            "dos -e MYVAR=Q ENV.BAT",
            "run INJ.BAT",
            "dos --listen T51.COM",
            "dos -n --listen T52.COM"
        ],
    );
    over.store(true, Ordering::Relaxed);
    let _ = client.join();
    // without AMD-V or VT-x (the host's QEMU does not offer it) there is nothing to run
    let skip = no_vm(&o[0]);
    let said = |at: usize, words: &str| skip || o[at].contains(words);
    r.check("DOS: `dos -n` gives real mode programs a packet driver that sends and receives", said(3, "exit code 49"));
    r.check("DOS: without -n a program finds no packet driver", said(4, "exit code 1"));
    r.check("DOS: a DPMI program uses the packet driver through a real mode callback", said(5, "exit code 50"));
    r.check("DOS: the network is free again for the next program", said(6, "exit code 49"));
    r.check("DOS: `dos -e` sets an environment variable", said(7, "exit code 81"));
    r.check("DOS: SET in a batch file reaches the environment of its programs", said(8, "exit code 90"));
    r.check("DOS: SET in a batch file wins over `dos -e`", said(9, "exit code 90"));
    r.check("DOS: a value SET in a batch file never becomes an option of `dos`", said(10, "exit code 1\n"));
    r.check("DOS: `--listen` only with -n", said(11, "--listen needs -n"));
    r.check("DOS: `dos -n --listen` lets another machine connect to a program", said(12, "exit code 52"));
    let _ = fs::remove_file(&image);
}

/// Another machine that keeps connecting to the DOS program and sends it a `Z`, until `over`.
fn send_to(port: u16, over: Arc<AtomicBool>) -> std::thread::JoinHandle<()> {
    use std::io::{Read, Write};
    std::thread::spawn(move || {
        let end = std::time::Instant::now() + std::time::Duration::from_secs(240);
        while !over.load(Ordering::Relaxed) && std::time::Instant::now() < end {
            std::thread::sleep(std::time::Duration::from_millis(500));
            let Ok(mut stream) = std::net::TcpStream::connect(("127.0.0.1", port)) else { continue };
            let _ = stream.set_read_timeout(Some(std::time::Duration::from_secs(3)));
            if stream.write_all(b"Z").is_ok() {
                let _ = stream.read(&mut [0]);
            }
        }
    })
}
