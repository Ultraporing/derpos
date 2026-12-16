//! The network commands of the shell: http, https, twoconn, fetch, ping.

use crate::files::Files;
use crate::web::{Link, Pace};
use crate::{net, print, println, script, task};
use alloc::string::String;
use alloc::vec::Vec;

/// `http` and `https <[name@]host[:port]> [path]`: one request, the answer printed.
/// With `name@address` the connection goes to the address and the certificate must be for the name.
pub(super) fn http(args: &str, secure: bool) {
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
        let mut cut = None;
        let mut pace = Pace::new();
        while outcome.is_ok() {
            if answer.len() >= 256 * 1024 {
                cut = Some(String::from("only the first 256 KiB are read"));
                break;
            }
            if let Err(e) = pace.check(answer.len()) {
                cut = Some(e.into());
                break;
            }
            match link.receive() {
                Ok(Some(data)) => answer.extend_from_slice(&data),
                Ok(None) => break,
                // an error ends the answer: a server that went quiet must not be asked again and again
                Err(e) => {
                    if answer.is_empty() {
                        outcome = Err(e);
                    } else {
                        cut = Some(e);
                    }
                    break;
                }
            }
        }
        link.close();
        outcome.map(|()| (answer, cut))
    });
    match result {
        Ok((answer, cut)) => {
            let text = String::from_utf8_lossy(&answer);
            let shown: String = text.chars().take(8000).collect();
            print!("{}", shown.replace('\r', ""));
            if !shown.ends_with('\n') {
                println!("");
            }
            if shown.len() < text.len() {
                println!("[{} bytes in all, the rest is not shown]", answer.len());
            }
            if let Some(e) = cut {
                println!("[incomplete: {e}]");
            }
        }
        Err(e) => {
            println!("{command}: {e}");
            script::fail();
        }
    }
}

/// `twoconn <host[:port]> [path]`: two connections open at once, both answered; a test of the TCP stack.
pub(super) fn two_connections(args: &str) {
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
    let request = alloc::format!("GET {path} HTTP/1.0\r\nHost: {host}\r\nConnection: close\r\n\r\n");
    // both sockets are closed on every way out; only the bytes are counted, up to a limit
    let mut sockets = Vec::new();
    let result: Result<(usize, usize), String> =
        net::parse_ip(host).map_or_else(|| net::resolve(host).map_err(String::from), Ok).and_then(|ip| {
            for _ in 0..2 {
                sockets.push(net::tcp_connect(ip, port)?);
            }
            for &socket in &sockets {
                net::tcp_send(socket, request.as_bytes())?;
            }
            let mut totals = [0usize; 2];
            for (i, total) in totals.iter_mut().enumerate().rev() {
                let mut pace = Pace::new();
                while let Some(data) = net::tcp_receive(sockets[i], 5000)? {
                    pace.check(*total)?;
                    *total += data.len();
                    if *total > 16 << 20 {
                        return Err(String::from("answer larger than 16 MiB"));
                    }
                }
            }
            Ok((totals[0], totals[1]))
        });
    sockets.into_iter().for_each(net::tcp_close);
    match result {
        Ok((a, b)) => println!("two connections: {a} and {b} bytes"),
        Err(e) => {
            println!("twoconn: {e}");
            script::fail();
        }
    }
}

/// `fetch <url> [file]`: downloads a file over http or https into a file.
pub(super) fn fetch(args: &str, files: &mut Files) {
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
pub(super) fn ping(args: &str) {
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
