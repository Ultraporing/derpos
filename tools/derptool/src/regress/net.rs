//! net

use super::*;

pub fn g_net(r: &mut R) {
    let web_port = r.web_port;
    let o = r.boot(
        netargs(),
        steps![
            "net",
            "ping 10.0.2.2",
            format!("http 10.0.2.2:{web_port} /index.html"),
            format!("http 10.0.2.2:{web_port} /big.txt")
        ],
    );
    r.check("network card found", o[0].contains("e1000") && o[0].contains("link up"));
    r.check("address by DHCP", o[0].contains("(DHCP)") && o[0].contains("10.0.2.15"));
    r.check("ping gets answers", o[1].contains("4 of 4 answered"));
    r.check(
        "web page over TCP",
        o[2].contains("200 OK") && o[2].contains("DerpOS TCP test OK"),
    );
    let size: Option<u64> = o[3].match_indices('[').find_map(|(i, _)| {
        let rest = &o[3][i + 1..];
        let digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
        if !digits.is_empty() && rest[digits.len()..].starts_with(" bytes in all") {
            digits.parse().ok()
        } else {
            None
        }
    });
    r.check("large answer over TCP", size.map(|s| s >= 60000).unwrap_or(false));

    let ot2 = r.boot(
        netargs(),
        steps!["dhcp", format!("twoconn 10.0.2.2:{web_port} /big.txt")],
    );
    let two_ok = match ot2[1].split("two connections:").nth(1) {
        Some(rest) if ot2[1].contains("two connections:") => {
            let sizes: BTreeSet<&str> = rest
                .split(" bytes")
                .next()
                .unwrap_or("")
                .trim()
                .split(" and ")
                .collect();
            sizes.len() == 1 && !ot2[1].contains("twoconn:")
        }
        _ => false,
    };
    if !two_ok {
        let t = format!("twoconn output: {:?}", ot2[1]);
        r.say(t);
    }
    r.check("two TCP connections at once", two_ok);
}

pub fn g_net_fetch(r: &mut R) {
    let web_port = r.web_port;
    let mut extra = r.u();
    extra.extend(netargs());
    let of = r.boot(
        extra,
        steps![
            "mount d0p1 -w",
            "dhcp",
            format!("fetch http://10.0.2.2:{web_port}/big.txt got.bin"),
            "ls",
            format!("fetch http://10.0.2.2:{web_port}/sub redir.txt"),
            "cat redir.txt",
            format!("fetch http://10.0.2.2:{web_port}/nothing.txt"),
            "fetch ftp://x/y"
        ],
    );
    r.check(
        "fetch: downloads a file",
        of[2].contains("60750 bytes saved to got.bin") && of[3].contains("got.bin"),
    );
    r.check("fetch: follows a redirect", of[5].contains("redirect target OK"));
    r.check(
        "fetch: errors are reported",
        of[6].contains("answered 404") && of[7].contains("must start with http"),
    );
}

pub fn g_net_virtio(r: &mut R) {
    let web_port = r.web_port;
    let ov2 = r.boot(
        sv!["-netdev", "user,id=n0", "-device", "virtio-net-pci,netdev=n0"],
        steps!["net", "ping 10.0.2.2", format!("http 10.0.2.2:{web_port} /big.txt")],
    );
    r.check(
        "virtio-net: found, address by DHCP",
        ov2[0].contains("virtio-net") && ov2[0].contains("link up") && ov2[0].contains("10.0.2.15"),
    );
    r.check(
        "virtio-net: ping and a 60 KB page over TCP",
        ov2[1].contains("4 of 4 answered") && ov2[2].contains("bytes in all"),
    );
}

pub fn g_tls(r: &mut R) {
    // https: a local OpenSSL TLS 1.3 server with its own CA, which the kernel is told to trust
    let have = Command::new("openssl")
        .arg("version")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map(|s| s.success())
        .unwrap_or(false);
    if !have {
        r.say("SKIP https (no openssl)".to_string());
        return;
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
            fatal(&format!(
                "openssl {a:?} failed: {}",
                String::from_utf8_lossy(&out.stderr)
            ));
        }
    };
    let _ = fs::write(
        tls.join("ca.ext"),
        "basicConstraints=critical,CA:true\nkeyUsage=critical,keyCertSign\n",
    );
    let _ = fs::write(
        tls.join("leaf.ext"),
        "subjectAltName=DNS:test.derpos\nbasicConstraints=critical,CA:false\n",
    );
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
    ossl(&[
        "ecparam",
        "-name",
        "prime256v1",
        "-genkey",
        "-noout",
        "-out",
        "leaf.key",
    ]);
    ossl(&[
        "req",
        "-new",
        "-key",
        "leaf.key",
        "-subj",
        "/CN=test.derpos",
        "-out",
        "leaf.csr",
    ]);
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
    let _ = fs::write(tls.join("index.html"), "hello over TLS\r\n");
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
            "-WWW",
            "-quiet",
        ])
        .current_dir(&tls)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap_or_else(|e| fatal(&format!("openssl s_server: {e}")));
    let _srv = Qemu(srv); // killed when the group ends, also on an abort
    let tdisk = r.work.join("tls.img");
    let _ = fs::remove_file(&tdisk);
    r.tool_ok(
        "mkdisk",
        &[s_(&tdisk), format!("CA.DER={}", tls.join("ca.der").display())],
    );
    // wait until the server accepts connections
    let give_up = Instant::now() + Duration::from_secs(10);
    while Instant::now() < give_up && TcpStream::connect(("127.0.0.1", tport)).is_err() {
        sleep(Duration::from_millis(50));
    }
    let mut extra = sv!["-cpu", "max"];
    extra.extend(r.ide("tls.img", false));
    extra.extend(netargs());
    let ot = r.boot(
        extra,
        steps![
            "mount d0p1",
            "dhcp",
            format!("https test.derpos@10.0.2.2:{tport} /index.html"),
            "trust CA.DER",
            format!("https test.derpos@10.0.2.2:{tport} /index.html"),
            format!("https other.derpos@10.0.2.2:{tport} /index.html")
        ],
    );
    r.check(
        "https: unknown CA is refused",
        ot[2].contains("not signed by a trusted authority"),
    );
    r.check(
        "https: TLS 1.3 page with a trusted CA",
        ot[4].contains("hello over TLS"),
    );
    r.check(
        "https: wrong host name is refused",
        ot[5].contains("not for this host") && !ot[5].contains("hello over TLS"),
    );
}
