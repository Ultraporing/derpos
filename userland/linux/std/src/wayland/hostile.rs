//! What a hostile client sends: every case on a connection of its own, which the server ends with an error. At the end a
//! well behaved client still gets its answers.

use super::*;

const NEW: u32 = 40;

/// A connection with the globals bound, a surface and a pool over `pool` bytes of shared memory.
fn client(pool: u32) -> Result<(Connection, wire::Memory), String> {
    let mut c = Connection::open()?;
    globals(&mut c)?;
    c.send(Message::new(COMPOSITOR, 0).uint(SURFACE));
    let memory = wire::Memory::new(1 << 16).ok_or("no shared memory")?;
    c.send_with(Message::new(SHM, 0).uint(POOL).uint(pool), memory.file);
    Ok((c, memory))
}

fn buffer(c: &mut Connection, words: [u32; 5]) {
    let message = words.iter().fold(Message::new(POOL, 0).uint(NEW), |m, &w| m.uint(w));
    c.send(message);
}

type Case = (&'static str, fn(&mut Connection));

const CASES: [Case; 12] = [
    ("length 4", |c| c.send_bytes(&[3, 0, 0, 0, 0, 0, 4, 0], None)),
    ("length 65535", |c| c.send_bytes(&[3, 0, 0, 0, 0, 0, 0xFF, 0xFF], None)),
    ("unknown object", |c| c.send(Message::new(999, 0))),
    ("unknown request", |c| c.send(Message::new(COMPOSITOR, 77))),
    ("id in use", |c| c.send(Message::new(COMPOSITOR, 0).uint(COMPOSITOR))),
    ("server id", |c| c.send(Message::new(COMPOSITOR, 0).uint(0xFF00_0001))),
    ("string past the end", |c| c.send(Message::new(REGISTRY, 0).uint(1).uint(1000))),
    ("no descriptor", |c| c.send(Message::new(SHM, 0).uint(NEW).uint(4096))),
    ("buffer outside its pool", |c| buffer(c, [0, 4096, 4096, 16384, 1])),
    ("negative offset", |c| buffer(c, [u32::MAX - 3, 16, 16, 64, 1])),
    ("stride too small", |c| buffer(c, [0, 64, 64, 4, 1])),
    ("not a buffer", |c| c.send(Message::new(SURFACE, 1).uint(SHM).uint(0).uint(0))),
];

pub fn run() {
    let mut refused = 0;
    for (name, case) in CASES {
        let good = client(4096).is_ok_and(|(mut c, _memory)| {
            case(&mut c);
            c.refused()
        });
        if !good {
            println!("wayland hostile: '{name}' was not refused");
        }
        refused += good as usize;
    }
    println!("wayland hostile: {refused} of {} refused", CASES.len());
    println!("wayland hostile: pipe as pool {}", pipe_as_pool());
    println!("wayland hostile: flood and a cut file {}", flood());
    println!("wayland hostile: keymaps never taken {}", keymaps());
}

fn pipe_as_pool() -> bool {
    let Ok((mut c, _memory)) = client(4096) else { return false };
    let Some((read, write)) = wire::pipe() else { return false };
    c.send_with(Message::new(SHM, 0).uint(NEW).uint(4096), write);
    let refused = c.refused();
    wire::close(read);
    wire::close(write);
    refused
}

/// Many commits at once of a buffer whose file is then cut short: the server copies what is there and answers on.
fn flood() -> bool {
    let Ok((mut c, memory)) = client(1 << 16) else { return false };
    c.send(Message::new(WM_BASE, 2).uint(XDG_SURFACE).uint(SURFACE));
    c.send(Message::new(XDG_SURFACE, 1).uint(TOPLEVEL));
    buffer(&mut c, [0, 128, 128, 512, 1]);
    c.send(Message::new(SURFACE, 6));
    c.send(Message::new(1, 0).uint(NEW + 1));
    wire::truncate(memory.file, 100);
    let mut many = Vec::new();
    for _ in 0..200 {
        many.extend(Message::new(SURFACE, 1).uint(NEW).uint(0).uint(0).finish());
        many.extend(Message::new(SURFACE, 6).finish());
    }
    for _ in 0..20 {
        c.send_bytes(&many[..140 * 28], None); // whole messages
    }
    c.send(Message::new(1, 0).uint(NEW + 2));
    loop {
        match c.receive() {
            Ok(event) if event.object == NEW + 2 => return true,
            Ok(event) if (event.object, event.opcode) == (1, 0) => return false,
            Ok(_) => {}
            Err(_) => return false,
        }
    }
}

/// Keyboards without end and nothing read: each brings a descriptor, of which only a few may wait.
fn keymaps() -> bool {
    let Ok((mut c, _memory)) = client(4096) else { return false };
    for id in 0..32 {
        c.send(Message::new(SEAT, 1).uint(NEW + id));
    }
    std::thread::sleep(std::time::Duration::from_millis(500));
    // the server ended the connection: at most the events before that still come
    for _ in 0..200 {
        if c.receive().is_err() {
            return true;
        }
    }
    false
}
