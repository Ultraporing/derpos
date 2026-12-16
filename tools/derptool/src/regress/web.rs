//! web

use super::*;

pub fn serve(www: PathBuf) -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap_or_else(|_| fatal("cannot start the web server"));
    let port = listener.local_addr().map(|a| a.port()).unwrap_or(0);
    std::thread::spawn(move || {
        for conn in listener.incoming().flatten() {
            let www = www.clone();
            std::thread::spawn(move || handle(conn, &www));
        }
    });
    port
}

pub fn handle(mut s: TcpStream, www: &Path) {
    let _ = s.set_read_timeout(Some(Duration::from_secs(10)));
    let mut req = Vec::new();
    let mut buf = [0u8; 4096];
    // the end of the header: an empty line, with CRLF or (as `twoconn` sends it) a bare LF
    while !req.windows(4).any(|w| w == b"\r\n\r\n") && !req.windows(2).any(|w| w == b"\n\n") && req.len() < 16384 {
        match s.read(&mut buf) {
            Ok(0) | Err(_) => break,
            Ok(n) => req.extend_from_slice(&buf[..n]),
        }
    }
    let text = String::from_utf8_lossy(&req).into_owned();
    let line = text.lines().next().unwrap_or("");
    let target = line.split_whitespace().nth(1).unwrap_or("/");
    let target = target.split('?').next().unwrap_or("/");
    let rel = target.trim_start_matches('/');
    if rel == "slow" {
        // a server that keeps the connection open and delivers next to nothing; it ends by itself after a minute, so a
        // kernel that waits for ever fails the check without hanging the run
        let mut sent = s.write_all(b"HTTP/1.0 200 OK\r\nConnection: close\r\n\r\n");
        for _ in 0..20 {
            if sent.is_err() {
                break;
            }
            std::thread::sleep(Duration::from_secs(3));
            sent = s.write_all(b"x");
        }
        return;
    }
    let reply = |status: &str, ctype: &str, extra: &str, body: &[u8]| {
        let head = format!(
            "HTTP/1.0 {status}\r\nServer: derp-regress\r\nContent-Type: {ctype}\r\nContent-Length: {}\r\n{extra}Connection: close\r\n\r\n",
            body.len()
        );
        let mut out = head.into_bytes();
        out.extend_from_slice(body);
        out
    };
    let out = if rel.split('/').any(|c| c == "..") {
        reply("404 Not Found", "text/plain", "", b"not found\n")
    } else {
        let mut path = www.join(rel);
        let mut moved = None;
        if path.is_dir() {
            if !target.ends_with('/') {
                moved = Some(format!("{target}/"));
            } else {
                path = path.join("index.html");
            }
        }
        match moved {
            Some(loc) => reply("301 Moved Permanently", "text/html", &format!("Location: {loc}\r\n"), b""),
            None => match fs::read(&path) {
                Ok(body) => {
                    let ctype =
                        if path.extension().map(|e| e == "html").unwrap_or(false) { "text/html" } else { "text/plain" };
                    reply("200 OK", ctype, "", &body)
                }
                Err(_) => reply("404 Not Found", "text/plain", "", b"not found\n"),
            },
        }
    };
    // headers and body in two sends, like http.server does
    let split = out.windows(4).position(|w| w == b"\r\n\r\n").map(|i| i + 4).unwrap_or(out.len());
    let _ = s.write_all(&out[..split]);
    let _ = s.flush();
    let _ = s.write_all(&out[split..]);
    let _ = s.flush();
}
