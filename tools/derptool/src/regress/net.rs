//! net

use super::*;

/// The network tests with the e1000 card in one boot, `-cpu max`, on a stick of their own (the musl test program, and
/// the CA certificate when openssl is there): web server, fetch, the AVX check (the only part that needs the CPU
/// features) and https. Every part that uses the disk starts with its own `mount`.
pub fn g_net(r: &mut R) {
    let web_port = r.web_port;
    let tls = tls_setup(r);
    let tdisk = r.work.join("net.img");
    let _ = fs::remove_file(&tdisk);
    let musl = project_root().join("userland/linux/std/target/x86_64-unknown-linux-musl/release/hello-std");
    let winstd = project_root().join("userland/windows/winstd/target/release/hello-winstd.exe");
    let mut files =
        vec![s_(&tdisk), format!("MUSL.ELF={}", musl.display()), format!("WINSTD.EXE={}", winstd.display())];
    if let Some(t) = &tls {
        files.push(format!("CA.DER={}", t.ca.display()));
    }
    r.tool_ok("mkdisk", &files);

    let mut p = Plan::default();
    p.add(steps!["ntp auto off"]); // no real time servers during the tests
    let web = p.add(steps![
        "net",
        "ping 10.0.2.2",
        format!("http 10.0.2.2:{web_port} /index.html"),
        format!("http 10.0.2.2:{web_port} /big.txt"),
        format!("http 10.0.2.2:{web_port} /slow")
    ]);
    let two = p.add(steps!["dhcp", format!("twoconn 10.0.2.2:{web_port} /big.txt")]);
    let fetch = p.add(steps![
        "mount d0p1 -w",
        "dhcp",
        format!("fetch http://10.0.2.2:{web_port}/big.txt got.bin"),
        "ls",
        format!("fetch http://10.0.2.2:{web_port}/sub redir.txt"),
        "cat redir.txt",
        format!("fetch http://10.0.2.2:{web_port}/nothing.txt"),
        "fetch ftp://x/y"
    ]);
    let avx = p.add(steps!["mount d0p1", "run musl.elf avx"]);
    let https = tls.as_ref().map(|t| {
        let tport = t.port;
        p.add(steps![
            "mount d0p1",
            "dhcp",
            format!("https test.derpos@10.0.2.2:{tport} /index.html"),
            "trust CA.DER",
            format!("https test.derpos@10.0.2.2:{tport} /index.html"),
            format!("https other.derpos@10.0.2.2:{tport} /index.html"),
            format!("set LOCATION_URL=test.derpos@10.0.2.2:{tport}/loc.json"),
            "location update zone,keyboard",
            "tz",
            format!("set LOCATION_URL=other.derpos@10.0.2.2:{tport}/loc.json"),
            "location update"
        ])
    });
    let echo = udp_echo();
    let (sink, sunk) = slow_sink();
    let (lazy, _lazy_read) = slow_sink(); // only for its silence
    let sockets =
        p.add(steps!["mount d0p1", "dhcp", format!("run --listen musl.elf sockets {web_port} {echo} {lazy}")]);
    let inbound = free_port();
    // on the port that the network is forwarded to: nothing from outside may arrive at a loopback listener
    let local = p.add(steps!["mount d0p1", "dhcp", "run musl.elf loopback", "run musl.elf ping"]);
    let serve = p.add(steps!["mount d0p1", "run --listen musl.elf serve 8080"]);
    let closed = p.add(steps!["mount d0p1", "run musl.elf serve 8081"]);
    let windows = p.add(steps!["mount d0p1", "dhcp", format!("run --listen winstd.exe net {web_port} {echo} {sink}")]);
    let window_serve = p.add(steps!["mount d0p1", "run --listen winstd.exe netserve 8082"]);
    let window_closed = p.add(steps!["mount d0p1", "run winstd.exe netserve 8083"]);
    // last, as it starts the desktop: notices by window messages need a window
    let notices = p.add(steps!["mount d0p1", "gui", "run winstd.exe netnotices"]);
    let asked = ask_server(inbound);
    let window_inbound = free_port();
    let window_asked = ask_server(window_inbound);
    let mut extra = sv!["-cpu", "max"];
    extra.extend(r.ide("net.img", false));
    extra.extend(sv![
        "-netdev",
        format!("user,id=n0,hostfwd=tcp:127.0.0.1:{inbound}-:8080,hostfwd=tcp:127.0.0.1:{window_inbound}-:8082"),
        "-device",
        "e1000,netdev=n0"
    ]);
    let all = r.boot(extra, p.steps);
    let answered = asked.recv_timeout(std::time::Duration::from_secs(5)).is_ok();
    let all_sunk = sunk.recv_timeout(std::time::Duration::from_secs(90)) == Ok(true);
    let window_answered = window_asked.recv_timeout(std::time::Duration::from_secs(5)).is_ok();

    let o = all.seg(web);
    r.check("network card found", o[0].contains("e1000") && o[0].contains("link up"));
    r.check("address by DHCP", o[0].contains("(DHCP)") && o[0].contains("10.0.2.15"));
    r.check("ping gets answers", o[1].contains("4 of 4 answered"));
    r.check("web page over TCP", o[2].contains("200 OK") && o[2].contains("DerpOS TCP test OK"));
    let size: Option<u64> = o[3].match_indices('[').find_map(|(i, _)| {
        let rest = &o[3][i + 1..];
        let digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
        if !digits.is_empty() && rest[digits.len()..].starts_with(" bytes in all") { digits.parse().ok() } else { None }
    });
    r.check("large answer over TCP", size.map(|s| s >= 60000).unwrap_or(false));
    r.check("a server that trickles is given up", o[4].contains("the server is too slow"));

    let ot2 = all.seg(two);
    let two_ok = match ot2[1].split("two connections:").nth(1) {
        Some(rest) if ot2[1].contains("two connections:") => {
            let sizes: BTreeSet<&str> = rest.split(" bytes").next().unwrap_or("").trim().split(" and ").collect();
            sizes.len() == 1 && !ot2[1].contains("twoconn:")
        }
        _ => false,
    };
    if !two_ok {
        let t = format!("twoconn output: {:?}", ot2[1]);
        r.say(t);
    }
    r.check("two TCP connections at once", two_ok);

    let of = all.seg(fetch);
    r.check("fetch: downloads a file", of[2].contains("60750 bytes saved to got.bin") && of[3].contains("got.bin"));
    r.check("fetch: follows a redirect", of[5].contains("redirect target OK"));
    r.check("fetch: errors are reported", of[6].contains("answered 404") && of[7].contains("must start with http"));

    avx_check(r, &all.seg(avx));
    let s = &all.seg(sockets)[2];
    r.check("sockets of a Linux program: TCP to a web server", s.contains("tcp ok"));
    r.check("sockets of a Linux program: an edge triggered writer is told of room", s.contains("writer ok"));
    r.check("sockets of a Linux program: UDP datagrams", s.contains("udp ok"));
    r.check(
        "sockets of a Linux program: low ports and foreign addresses are not bound, bad arguments refused",
        ["refused ok", "listen ok", "hostile ok"].iter().all(|w| s.contains(w)),
    );
    let served = &all.seg(serve)[1];
    let here = &all.seg(local)[2];
    let said = |words: &[&str]| words.iter().all(|w| here.contains(w));
    r.check(
        "loopback: TCP over 127.0.0.1 and ::1 without --listen, ports freed, nothing beyond reached",
        said(&["loop tcp4 ok", "loop tcp6 ok", "loop refused ok"]),
    );
    r.check("loopback: UDP over 127.0.0.1 and ::1, a bounded queue", said(&["loop udp4 ok", "loop udp6 ok"]));
    r.check(
        "loopback: receive timeouts, peek and wait-all, copied descriptors, the sender's address",
        said(&["loop sized ok", "loop copies ok", "loop sender ok"]),
    );
    r.check("loopback: a listener there gets nothing from the network", said(&["loop outside ok"]));
    r.check("netlink: getifaddrs names lo and eth0 with their addresses", said(&["loop netlink ok"]));
    r.check("netlink: the default route and the card's network are told", said(&["loop routes ok"]));
    r.check("loopback and netlink: bad addresses and requests are refused", said(&["loop hostile ok"]));
    let ping = &all.seg(local)[3];
    let said = |words: &[&str]| words.iter().all(|w| ping.contains(w));
    r.check("alarm and setitimer ring, also a program that only computes", said(&["ping timers ok"]));
    r.check("ping sockets: this machine answers, IPv4 and IPv6", said(&["ping loopback ok"]));
    r.check("ping sockets: the network's answers reach a datagram and a raw socket", said(&["ping network ok"]));
    r.check("ping sockets: only echo requests to one machine leave", said(&["ping hostile ok"]));
    r.check("setuid to root and capget answer, as ping programs need them", said(&["ping privileges ok"]));
    r.check("signals, a waiting recv and nanosleep; poll and FIONREAD of a ping socket", said(&["ping signals ok"]));
    r.check("sockets of a Linux program: a server on :: is reached by IPv4 and IPv6", served.contains("dual ok"));
    r.check("sockets of a Linux program: a listening port is reached from the network", answered);
    r.check("sockets of a Linux program: accept names the peer and the port", served.contains("serve ok"));
    let refused = &all.seg(closed)[1];
    r.check(
        "sockets of a Linux program: without --listen nothing is reached from the network, said once",
        served.contains("inbound udp ok")
            && ["inbound udp wrong", "serve failed"].iter().all(|w| refused.contains(w))
            && refused.matches("refused: this program").count() == 1,
    );

    windows_sockets(r, &all.seg(windows)[2]);
    r.check("Winsock: what is sent and closed arrives, whole and without a gap", all_sunk);
    r.check(
        "Winsock: WSAAsyncSelect and WSAAsyncGetHostByName tell by window messages",
        all.seg(notices)[2].contains("net messages ok"),
    );
    let (served, refused) = (&all.seg(window_serve)[1], &all.seg(window_closed)[1]);
    r.check(
        "Winsock: a listening port is reached from the network only with --listen",
        window_answered
            && served.contains("net served 10.0.2.2")
            && refused.contains("net serve failed: Some(10013)")
            && refused.contains("refused: this program"),
    );

    match https {
        None => r.say("SKIP https (no openssl)".to_string()),
        Some(h) => {
            let ot = all.seg(h);
            r.check("https: unknown CA is refused", ot[2].contains("not signed by a trusted authority"));
            r.check("https: TLS 1.3 page with a trusted CA", ot[4].contains("hello over TLS"));
            r.check(
                "https: wrong host name is refused",
                ot[5].contains("not for this host") && !ot[5].contains("hello over TLS"),
            );
            r.check(
                "location: HTTPS answer applies only the chosen items and names the third party",
                ot[7].contains("public IP")
                    && ot[7].contains("zone: Asia/Tokyo")
                    && ot[7].contains("keyboard: fr")
                    && !ot[7].contains("region:")
                    && ot[8].contains("Asia/Tokyo"),
            );
            r.check(
                "location: a certificate for another name is refused",
                ot[10].contains("not for this host") && !ot[10].contains("zone:"),
            );
        }
    }
}

/// The output of `winstd.exe net` (`userland/windows/winstd/src/net.rs`).
fn windows_sockets(r: &mut R, out: &str) {
    let said = |words: &[&str]| words.iter().all(|w| out.contains(&format!("net {w} ok")));
    r.check("Winsock: TCP and UDP to the network", said(&["tcp", "udp"]));
    r.check(
        "Winsock: connect that does not wait, over loopback and the network: select, SO_ERROR",
        said(&["connecting"]),
    );
    r.check("Winsock: a selected event ends WaitForSingleObject", said(&["waits"]));
    r.check("Winsock: overlapped I/O with events, ReadFile, CancelIoEx, datagrams", said(&["overlapped"]));
    r.check("Winsock: completion routines in alertable waits", said(&["routines"]));
    r.check("Winsock: I/O completion ports, also with a thread that waits", said(&["ports"]));
    r.check("Winsock: AcceptEx, ConnectEx, DisconnectEx, over loopback and the network", said(&["extensions"]));
    r.check("Winsock: hostile overlapped requests, freed buffers, the number of operations", said(&["hostile-io"]));
    r.check("Winsock: AcceptEx reserves its socket, a silent client holds no other up", said(&["reserved"]));
    r.check("Winsock: moved handles, routines on plain sockets, failed calls, cut datagrams", said(&["moved", "cut"]));
    r.check("Winsock: the send buffer: nothing waits for the peer, a silent peer is waited for", said(&["buffered"]));
    r.check("Winsock: servers and clients over 127.0.0.1 and ::1, threads, copied sockets", said(&["loop4", "loop6"]));
    r.check("Winsock: non-blocking mode, timeouts, refused and cut datagrams; names", said(&["modes", "names"]));
    r.check("Winsock: select, WSAPoll and event objects", said(&["select", "events"]));
    r.check("Winsock: bad pointers, lengths and sockets are refused, sockets per program limited", said(&["hostile"]));
    r.check(
        "Winsock: closesocket ends waiting calls, a blocking send sends all, the last WSACleanup closes",
        said(&["details", "wakes", "bulk", "cleanup"]),
    );
}

pub fn g_net_virtio(r: &mut R) {
    let web_port = r.web_port;
    let ov2 = r.boot(
        sv!["-netdev", "user,id=n0", "-device", "virtio-net-pci,netdev=n0"],
        steps!["ntp auto off", "net", "ping 10.0.2.2", format!("http 10.0.2.2:{web_port} /big.txt"), "irq"],
    );
    r.check("virtio-net: received frames raise the interrupt", named_count(&ov2[4], "virtio-net") > 0);
    r.check(
        "virtio-net: found, address by DHCP",
        ov2[1].contains("virtio-net") && ov2[1].contains("link up") && ov2[1].contains("10.0.2.15"),
    );
    r.check(
        "virtio-net: ping and a 60 KB page over TCP",
        ov2[2].contains("4 of 4 answered") && ov2[3].contains("bytes in all"),
    );
}

/// The 82574L (QEMU's e1000e, legacy descriptors) and the 82576 (igb, advanced receive descriptors), driven by the
/// e1000 driver, received frames by MSI; the Realtek RTL8139 (polled; 60 KB go round its 8 KiB ring several times).
pub fn g_net_cards(r: &mut R) {
    let web_port = r.web_port;
    for model in ["e1000e", "igb", "rtl8139"] {
        let o = r.boot(
            sv!["-netdev", "user,id=n0", "-device", format!("{model},netdev=n0")],
            steps!["ntp auto off", "net", "ping 10.0.2.2", format!("http 10.0.2.2:{web_port} /big.txt"), "irq"],
        );
        r.check(
            &format!("{model}: found, address by DHCP"),
            o[1].contains(&format!("{model} ")) && o[1].contains("link up") && o[1].contains("10.0.2.15"),
        );
        r.check(
            &format!("{model}: ping and a 60 KB page over TCP"),
            o[2].contains("4 of 4 answered") && o[3].contains("bytes in all"),
        );
        if model != "rtl8139" {
            r.check(&format!("{model}: received frames raise its MSI message"), named_count(&o[4], model) > 0);
        }
    }
    // a USB network adapter (CDC ECM in its second configuration; RNDIS comes first): found by the xHCI driver,
    // polled, DHCP, ping and 60 KB over TCP
    let o = r.boot(
        sv!["-device", "qemu-xhci,id=usbnet", "-netdev", "user,id=n0", "-device", "usb-net,netdev=n0,bus=usbnet.0"],
        steps!["ntp auto off", "net", "ping 10.0.2.2", format!("http 10.0.2.2:{web_port} /big.txt")],
    );
    r.check(
        "usb-net: found as a USB Ethernet adapter, address by DHCP",
        o[1].contains("USB Ethernet") && o[1].contains("link up") && o[1].contains("10.0.2.15"),
    );
    r.check(
        "usb-net: ping and a 60 KB page over TCP",
        o[2].contains("4 of 4 answered") && o[3].contains("bytes in all"),
    );
}

/// https: a local OpenSSL TLS 1.3 server with its own CA, which the kernel is told to trust.
pub(super) struct Tls {
    pub(super) port: u16,
    pub(super) ca: PathBuf,
    _srv: Qemu, // killed when the group ends, also on an abort
}

pub(super) fn tls_setup(r: &R) -> Option<Tls> {
    let have = Command::new("openssl")
        .arg("version")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map(|s| s.success())
        .unwrap_or(false);
    if !have {
        return None;
    }
    let tls = r.work.join("tls");
    rmtree(&tls);
    let _ = fs::create_dir_all(&tls);
    let ossl = |a: &[&str]| {
        let out = Command::new("openssl")
            .args(a)
            .current_dir(&tls)
            .env("MSYS_NO_PATHCONV", "1")
            .env("TEMP", &r.tmp)
            .env("TMP", &r.tmp)
            .output()
            .unwrap_or_else(|e| fatal(&format!("openssl: {e}")));
        if !out.status.success() {
            fatal(&format!("openssl {a:?} failed: {}", String::from_utf8_lossy(&out.stderr)));
        }
    };
    let _ = fs::write(tls.join("ca.ext"), "basicConstraints=critical,CA:true\nkeyUsage=critical,keyCertSign\n");
    let _ = fs::write(tls.join("leaf.ext"), "subjectAltName=DNS:test.derpos\nbasicConstraints=critical,CA:false\n");
    ossl(&["ecparam", "-name", "prime256v1", "-genkey", "-noout", "-out", "ca.key"]);
    ossl(&[
        "req",
        "-new",
        "-x509",
        "-key",
        "ca.key",
        "-subj",
        "/CN=DerpOS test CA",
        "-days",
        "2",
        "-extensions",
        "v3_ca",
        "-addext",
        "basicConstraints=critical,CA:true",
        "-addext",
        "keyUsage=critical,keyCertSign",
        "-outform",
        "DER",
        "-out",
        "ca.der",
    ]);
    ossl(&["x509", "-inform", "DER", "-in", "ca.der", "-out", "ca.pem"]);
    ossl(&["ecparam", "-name", "prime256v1", "-genkey", "-noout", "-out", "leaf.key"]);
    ossl(&["req", "-new", "-key", "leaf.key", "-subj", "/CN=test.derpos", "-out", "leaf.csr"]);
    ossl(&[
        "x509",
        "-req",
        "-in",
        "leaf.csr",
        "-CA",
        "ca.pem",
        "-CAkey",
        "ca.key",
        "-CAcreateserial",
        "-days",
        "2",
        "-sha256",
        "-extfile",
        "leaf.ext",
        "-out",
        "leaf.pem",
    ]);
    // `-HTTP` sends the files as whole answers: with a length, the client can tell a complete page from a cut one
    let page = |body: &str| format!("HTTP/1.0 200 OK\r\nContent-Length: {}\r\n\r\n{body}", body.len());
    let _ = fs::write(tls.join("index.html"), page("hello over TLS\r\n"));
    let answer = r#"{"country_code":"FR","region":null,"city":null,"timezone":"Asia/Tokyo"}"#;
    let _ = fs::write(tls.join("loc.json"), page(answer));
    let tport = free_port();
    let srv = Command::new("openssl")
        .args([
            "s_server",
            "-accept",
            &tport.to_string(),
            "-cert",
            "leaf.pem",
            "-key",
            "leaf.key",
            "-tls1_3",
            "-ciphersuites",
            "TLS_CHACHA20_POLY1305_SHA256",
            "-HTTP",
            "-quiet",
        ])
        .current_dir(&tls)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap_or_else(|e| fatal(&format!("openssl s_server: {e}")));
    let srv = Qemu(srv);
    // wait until the server accepts connections
    let give_up = Instant::now() + Duration::from_secs(10);
    while Instant::now() < give_up && TcpStream::connect(("127.0.0.1", tport)).is_err() {
        sleep(Duration::from_millis(50));
    }
    Some(Tls { port: tport, ca: tls.join("ca.der"), _srv: srv })
}

/// Sends every datagram back to its sender (the guest reaches the host's loopback at 10.0.2.2); ends with derptool.
/// Asks the server in the test machine until it answers (it starts late in the boot); sends then.
fn ask_server(port: u16) -> std::sync::mpsc::Receiver<()> {
    use std::io::{Read, Write};
    let (answered, receiver) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let end = std::time::Instant::now() + std::time::Duration::from_secs(240);
        while std::time::Instant::now() < end {
            std::thread::sleep(std::time::Duration::from_millis(500));
            let Ok(mut stream) = std::net::TcpStream::connect(("127.0.0.1", port)) else { continue };
            let _ = stream.set_read_timeout(Some(std::time::Duration::from_secs(3)));
            let mut answer = [0u8; 5];
            if stream.write_all(b"ping\n").is_ok() && stream.read_exact(&mut answer).is_ok() && &answer == b"pong\n" {
                let _ = answered.send(());
                return;
            }
        }
    });
    receiver
}

/// A server that reads nothing for eight seconds, then everything: whether it got `a`s (3 MiB or more) and one `Z`.
fn slow_sink() -> (u16, std::sync::mpsc::Receiver<bool>) {
    use std::io::Read;
    let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap_or_else(|e| fatal(&format!("sink: {e}")));
    let port = listener.local_addr().map_or(0, |a| a.port());
    let (told, receiver) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let Ok((mut stream, _)) = listener.accept() else { return };
        std::thread::sleep(std::time::Duration::from_secs(8));
        let _ = stream.set_read_timeout(Some(std::time::Duration::from_secs(60)));
        let mut all = Vec::new();
        let whole = stream.read_to_end(&mut all).is_ok();
        let right = all.split_last().is_some_and(|(&last, rest)| last == b'Z' && rest.iter().all(|&b| b == b'a'));
        let _ = told.send(whole && right && all.len() > 3 << 20);
    });
    (port, receiver)
}

fn udp_echo() -> u16 {
    let socket = std::net::UdpSocket::bind(("127.0.0.1", 0)).unwrap_or_else(|e| fatal(&format!("udp echo: {e}")));
    let port = socket.local_addr().map_or(0, |a| a.port());
    std::thread::spawn(move || {
        let mut buffer = [0u8; 2048];
        while let Ok((n, from)) = socket.recv_from(&mut buffer) {
            let _ = socket.send_to(&buffer[..n], from);
        }
    });
    port
}
