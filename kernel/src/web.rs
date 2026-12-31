//! Web requests over plain TCP or TLS: the connection type shared by `http`,
//! `https` and `fetch`, and a downloader that follows redirects.

use crate::{cpu, net, tls};
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

/// A download has to bring this much in every `PACE_MS`, or it is given up (4 KiB a second).
const PACE_BYTES: usize = 120 * 1024;
const PACE_MS: u64 = 30_000;
/// The longest head of an answer that is read.
const MAX_HEAD: usize = 64 * 1024;

/// Ends a download that a server keeps open without delivering: each wait for data has its own limit, but a byte
/// every few seconds passes all of them.
pub struct Pace {
    window: cpu::Deadline,
    mark: usize,
}

impl Pace {
    pub fn new() -> Pace {
        Pace { window: cpu::Deadline::after_ms(PACE_MS), mark: 0 }
    }

    /// `received`: all bytes so far.
    pub fn check(&mut self, received: usize) -> Result<(), &'static str> {
        if self.window.expired() {
            if received - self.mark < PACE_BYTES {
                return Err("the server is too slow");
            }
            *self = Pace { window: cpu::Deadline::after_ms(PACE_MS), mark: received };
        }
        Ok(())
    }
}

/// The connection of one web request: plain or inside TLS.
pub enum Link {
    Plain(net::Socket),
    Tls(tls::Session),
}

impl Link {
    pub fn open(secure: bool, name: &str, ip: net::Ip, port: u16) -> Result<Link, String> {
        if secure {
            tls::connect(name, ip, port).map(Link::Tls)
        } else {
            net::tcp_connect(ip, port).map(Link::Plain).map_err(String::from)
        }
    }

    pub fn send(&mut self, data: &[u8]) -> Result<(), String> {
        match self {
            Link::Plain(socket) => net::tcp_send(*socket, data).map_err(String::from),
            Link::Tls(session) => session.send(data),
        }
    }

    pub fn receive(&mut self) -> Result<Option<Vec<u8>>, String> {
        match self {
            Link::Plain(socket) => net::tcp_receive(*socket, 5000).map_err(String::from),
            Link::Tls(session) => session.receive(5000),
        }
    }

    pub fn close(self) {
        match self {
            Link::Plain(socket) => net::tcp_close(socket),
            Link::Tls(session) => session.close(),
        }
    }
}

/// A web address split into its parts.
pub struct Url {
    pub secure: bool,
    pub host: String,
    pub port: u16,
    pub path: String,
}

impl Url {
    pub fn parse(text: &str) -> Result<Url, String> {
        let (secure, rest) = if let Some(r) = text.strip_prefix("https://") {
            (true, r)
        } else if let Some(r) = text.strip_prefix("http://") {
            (false, r)
        } else {
            return Err("the address must start with http:// or https://".into());
        };
        let (authority, path) = match rest.find('/') {
            Some(i) => (&rest[..i], &rest[i..]),
            None => (rest, "/"),
        };
        let (host, port) = match authority.rsplit_once(':') {
            Some((h, p)) => (h, p.parse::<u16>().map_err(|_| String::from("bad port"))?),
            None => (authority, if secure { 443 } else { 80 }),
        };
        let path = path.split('#').next().unwrap_or("/");
        if host.is_empty()
            || port == 0
            || path.bytes().any(|b| b <= b' ' || b == 0x7F)
            || host.bytes().any(|b| b <= b' ' || b == b'@')
        {
            return Err("bad web address".into());
        }
        Ok(Url { secure, host: host.into(), port, path: path.into() })
    }

    /// `https://[name@]host[:port]/path`: the URL with `name` (what the certificate and `Host` must say) as its
    /// host, and the address to connect to. For the sources the user can replace (tests, mirrors).
    pub fn named(text: &str) -> Result<(Url, String), String> {
        let text = text.strip_prefix("https://").unwrap_or(text);
        let (name, rest) = text.split_once('@').map_or((None, text), |(n, r)| (Some(n), r));
        let url = Url::parse(&format!("https://{rest}"))?;
        let address = url.host.clone();
        let host = name.map_or_else(|| url.host.clone(), String::from);
        Ok((Url { host, ..url }, address))
    }
}

pub struct Response {
    pub status: u16,
    pub location: Option<String>,
    pub body: Vec<u8>,
}

/// Decodes a chunked body in place (the data only moves towards the start, so a large answer needs no second copy);
/// None if it is damaged or cut short.
fn dechunk(body: &mut Vec<u8>) -> Option<()> {
    let (mut from, mut to) = (0, 0);
    loop {
        let data = body.get(from..)?;
        let line_end = data.windows(2).position(|w| w == b"\r\n")?;
        let size =
            usize::from_str_radix(core::str::from_utf8(&data[..line_end]).ok()?.split(';').next()?.trim(), 16).ok()?;
        from += line_end + 2;
        if size == 0 {
            body.truncate(to);
            return Some(());
        }
        let end = from.checked_add(size).filter(|&end| end <= body.len())?;
        body.copy_within(from..end, to);
        to += size;
        from = end + 2;
    }
}

/// One GET request; the whole answer is read (at most `limit` bytes of body).
pub fn get(url: &Url, ip: net::Ip, limit: usize) -> Result<Response, String> {
    get_until(url, ip, limit, &|| false)
}

/// `get` that the user can stop: `stop` is asked between the pieces of the answer.
pub fn get_until(url: &Url, ip: net::Ip, limit: usize, stop: &dyn Fn() -> bool) -> Result<Response, String> {
    let mut link = Link::open(url.secure, &url.host, ip, url.port)?;
    let request = format!(
        "GET {} HTTP/1.0\r\nHost: {}\r\nUser-Agent: DerpOS\r\nAccept-Encoding: identity\r\nConnection: close\r\n\r\n",
        url.path, url.host
    );
    let mut raw = Vec::new();
    let mut outcome = link.send(request.as_bytes());
    let mut pace = Pace::new();
    while outcome.is_ok() {
        if stop() {
            link.close();
            return Err(String::from("stopped"));
        }
        if raw.len() > limit + 16384 {
            outcome = Err(String::from("the file is too big"));
            break;
        }
        if let Err(e) = pace.check(raw.len()) {
            outcome = Err(e.into());
            break;
        }
        match link.receive() {
            // the server chooses the size: running out of memory is its error, not a reason to panic
            Ok(Some(data)) if raw.try_reserve(data.len()).is_err() => {
                outcome = Err(String::from("not enough memory for the answer"));
            }
            Ok(Some(data)) => raw.extend_from_slice(&data),
            Ok(None) => break,
            Err(e) => {
                outcome = Err(e);
            }
        }
    }
    link.close();
    // the end of the head: an empty line (servers that end lines with a bare LF are served too)
    let head_end = raw.windows(4).position(|w| w == b"\r\n\r\n").map(|at| (at, 4));
    let head_end = head_end.or_else(|| raw.windows(2).position(|w| w == b"\n\n").map(|at| (at, 2)));
    let Some((end, gap)) = head_end else {
        return Err(outcome.err().unwrap_or_else(|| "no answer".into()));
    };
    if end > MAX_HEAD {
        return Err("the head of the answer is too long".into());
    }
    let head = String::from_utf8_lossy(&raw[..end]).into_owned();
    let mut lines = head.lines();
    let status = lines
        .next()
        .and_then(|l| l.split_whitespace().nth(1))
        .and_then(|s| s.parse::<u16>().ok())
        .ok_or("not a web server answer")?;
    let (mut length, mut chunked, mut location) = (None, false, None);
    for line in lines {
        let Some((name, value)) = line.split_once(':') else { continue };
        let value = value.trim();
        match name.trim().to_ascii_lowercase().as_str() {
            "content-length" => length = value.parse::<usize>().ok(),
            "transfer-encoding" => chunked = value.to_ascii_lowercase().contains("chunked"),
            "location" => location = Some(String::from(value)),
            _ => {}
        }
    }
    let mut body = raw;
    body.drain(..end + gap);
    if chunked {
        dechunk(&mut body).ok_or("the chunked answer is damaged or incomplete")?;
    } else if let Some(length) = length {
        if body.len() < length {
            return Err(format!("the answer was cut off after {} of {length} bytes", body.len()));
        }
        body.truncate(length);
    } else if let Err(e) = outcome {
        return Err(e); // no length given and the connection broke: cannot tell if complete
    }
    Ok(Response { status, location, body })
}

/// The address a redirect leads to. An encrypted request is never continued without encryption.
fn redirect(from: Url, location: String) -> Result<Url, String> {
    if location.starts_with("http://") || location.starts_with("https://") {
        let to = Url::parse(&location)?;
        if from.secure && !to.secure {
            return Err(format!("refused: redirect from https to {location}"));
        }
        Ok(to)
    } else if location.starts_with('/') && !location.starts_with("//") {
        Ok(Url { path: location, ..from })
    } else {
        Err(format!("unsupported redirect to {location}"))
    }
}

pub fn selftest() -> bool {
    let follow = |from: &str, to: &str| Url::parse(from).and_then(|u| redirect(u, to.into()));
    let chunks = |data: &[u8]| {
        let mut body = data.to_vec();
        dechunk(&mut body).map(|()| body)
    };
    let slow = |received| Pace { window: cpu::Deadline::after_ms(0), mark: 100 }.check(received);
    let chunked = chunks(b"3\r\nabc\r\n2;x\r\nde\r\n0\r\n\r\n") == Some(b"abcde".to_vec())
        && chunks(b"0\r\n\r\n") == Some(Vec::new())
        && chunks(b"3\r\nab").is_none()
        && chunks(b"3\r\nabc").is_none()
        && chunks(b"ffffffffffffffff\r\nabc\r\n0\r\n").is_none()
        && chunks(b"3\r\nabc\r\n").is_none();
    let paced = Pace::new().check(0).is_ok() && slow(100 + PACE_BYTES - 1).is_err() && slow(100 + PACE_BYTES).is_ok();
    chunked
        && paced
        && follow("https://a/", "http://a/x").is_err()
        && follow("https://a/", "//b/x").is_err()
        && follow("https://a/", "https://b/x").is_ok_and(|u| u.secure && u.host == "b")
        && follow("http://a/", "https://a/x").is_ok_and(|u| u.secure)
        && follow("https://a/", "/x").is_ok_and(|u| u.secure && u.host == "a" && u.path == "/x")
}

/// Downloads `address`, following up to five redirects. Returns the final body.
pub fn fetch(address: &str, limit: usize) -> Result<Vec<u8>, String> {
    let mut url = Url::parse(address)?;
    for _ in 0..6 {
        let ip = net::parse_ip(&url.host).map_or_else(|| net::resolve(&url.host).map_err(String::from), Ok)?;
        let response = get(&url, ip, limit)?;
        match (response.status, response.location) {
            (301 | 302 | 303 | 307 | 308, Some(location)) => {
                url = redirect(url, location)?;
            }
            (200..=299, _) => {
                if response.body.len() > limit {
                    return Err("the file is too big".into());
                }
                return Ok(response.body);
            }
            (status, _) => return Err(format!("the server answered {status}")),
        }
    }
    Err("too many redirects".into())
}
