//! The network of DOS programs: `dos -n` gives them a packet driver on a network of their own (docs/dos.md).

use super::*;

use super::net_programs::*;

pub fn g_dos_net(r: &mut R) {
    let image = r.work.join("dos-net.img");
    let _ = fs::remove_file(&image);
    let mut files = vec![s_(&image)];
    let batch: &[u8] = b"@ECHO OFF\r\nSET MYVAR=Z\r\nT51.COM\r\n";
    for (name, data) in [("T49.COM", T49), ("T50.COM", T50), ("T51.COM", T51), ("ENV.BAT", batch)] {
        let path = r.work.join(name.to_lowercase());
        let _ = fs::write(&path, data);
        files.push(format!("{name}={}", path.display()));
    }
    r.tool_ok("mkdisk", &files);
    let mut disk = r.ide("dos-net.img", false);
    disk.extend(sv!["-cpu", "max", "-netdev", "user,id=n0", "-device", "e1000,netdev=n0"]);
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
            "run ENV.BAT"
        ],
    );
    // without AMD-V or VT-x (the host's QEMU does not offer it) there is nothing to run
    let skip = no_vm(&o[0]);
    let said = |at: usize, words: &str| skip || o[at].contains(words);
    r.check("DOS: `dos -n` gives real mode programs a packet driver that sends and receives", said(3, "exit code 49"));
    r.check("DOS: without -n a program finds no packet driver", said(4, "exit code 1"));
    r.check("DOS: a DPMI program uses the packet driver through a real mode callback", said(5, "exit code 50"));
    r.check("DOS: the network is free again for the next program", said(6, "exit code 49"));
    r.check("DOS: `dos -e` sets an environment variable", said(7, "exit code 81"));
    r.check("DOS: SET in a batch file reaches the environment of its programs", said(8, "exit code 90"));
    let _ = fs::remove_file(&image);
}
