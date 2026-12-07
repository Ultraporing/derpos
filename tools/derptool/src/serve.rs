//! derptool serve <dir> <port>: a tiny HTTP/1.0 file server on 127.0.0.1 for the DerpOS `http`/`fetch` tests
//! (replaces `python -m http.server`). GET and HEAD of files below <dir>, 404 otherwise; one thread per connection.

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Component, Path, PathBuf};
use std::time::Duration;

pub fn run(args: &[String]) -> i32 {
    if args.len() != 2 {
        eprintln!("usage: derptool serve <dir> <port>");
        return 2;
    }
    let root = PathBuf::from(&args[0]);
    let Ok(port) = args[1].parse::<u16>() else {
        eprintln!("serve: bad port");
        return 2;
    };
    let listener = match TcpListener::bind(("127.0.0.1", port)) {
        Ok(l) => l,
        Err(e) => {
            eprintln!("serve: cannot listen on 127.0.0.1:{port}: {e}");
            return 1;
        }
    };
    for stream in listener.incoming().flatten() {
        let root = root.clone();
        std::thread::spawn(move || {
            let _ = handle(stream, &root);
        });
    }
    0
}

fn percent_decode(s: &str) -> Vec<u8> {
    let b = s.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() {
            if let Ok(v) = u8::from_str_radix(&s[i + 1..i + 3], 16) {
                out.push(v);
                i += 3;
                continue;
            }
        }
        out.push(b[i]);
        i += 1;
    }
    out
}

fn handle(mut s: TcpStream, root: &Path) -> std::io::Result<()> {
    s.set_read_timeout(Some(Duration::from_secs(10)))?;
    let mut buf = Vec::new();
    let mut tmp = [0u8; 1024];
    while !buf.windows(4).any(|w| w == b"\r\n\r\n") && !buf.windows(2).any(|w| w == b"\n\n") && buf.len() < 16384 {
        let n = s.read(&mut tmp)?;
        if n == 0 {
            break;
        }
        buf.extend_from_slice(&tmp[..n]);
    }
    let text = String::from_utf8_lossy(&buf).to_string();
    let line = text.lines().next().unwrap_or("");
    let mut parts = line.split_whitespace();
    let (method, target) = (parts.next().unwrap_or(""), parts.next().unwrap_or(""));
    let head = method == "HEAD";
    if method != "GET" && !head {
        return reply(
            &mut s,
            501,
            "Not Implemented",
            b"unsupported method\n",
            false,
            "text/plain",
        );
    }
    let path_part = target.split(['?', '#']).next().unwrap_or("");
    let decoded = String::from_utf8_lossy(&percent_decode(path_part)).to_string();
    let mut file = root.to_path_buf();
    for c in Path::new(decoded.trim_start_matches('/')).components() {
        match c {
            Component::Normal(n) => file.push(n),
            Component::CurDir => {}
            _ => return reply(&mut s, 404, "Not Found", b"not found\n", head, "text/plain"),
        }
    }
    if file.is_dir() {
        file.push("index.html");
    }
    let kind = if file.extension().is_some_and(|e| e == "html" || e == "htm") {
        "text/html"
    } else {
        "application/octet-stream"
    };
    match std::fs::read(&file) {
        Ok(data) => reply(&mut s, 200, "OK", &data, head, kind),
        Err(_) => reply(&mut s, 404, "Not Found", b"not found\n", head, "text/plain"),
    }
}

fn reply(s: &mut TcpStream, code: u16, reason: &str, body: &[u8], head: bool, kind: &str) -> std::io::Result<()> {
    let h = format!(
        "HTTP/1.0 {code} {reason}\r\nServer: derptool\r\nContent-Type: {kind}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    s.write_all(h.as_bytes())?;
    if !head {
        s.write_all(body)?;
    }
    s.flush()
}
