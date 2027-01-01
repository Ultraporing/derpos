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

const CASES: [Case; 21] = [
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
    ("subsurface of itself", |c| c.send(subsurface(NEW, SURFACE, SURFACE))),
    ("subsurface loop", |c| {
        c.send(Message::new(COMPOSITOR, 0).uint(NEW));
        c.send(subsurface(NEW + 1, NEW, SURFACE));
        c.send(subsurface(NEW + 2, SURFACE, NEW));
    }),
    ("subsurfaces too deep", |c| {
        let mut parent = SURFACE;
        for i in 0..12 {
            c.send(Message::new(COMPOSITOR, 0).uint(NEW + 2 * i));
            c.send(subsurface(NEW + 2 * i + 1, NEW + 2 * i, parent));
            parent = NEW + 2 * i;
        }
    }),
    ("subsurface twice", |c| {
        c.send(Message::new(COMPOSITOR, 0).uint(NEW));
        c.send(subsurface(NEW + 1, NEW, SURFACE));
        c.send(subsurface(NEW + 2, NEW, SURFACE));
    }),
    ("subsurfaces too deep from below", |c| {
        let mut child = SURFACE;
        for i in 0..12 {
            c.send(Message::new(COMPOSITOR, 0).uint(NEW + 2 * i));
            c.send(subsurface(NEW + 2 * i + 1, child, NEW + 2 * i));
            child = NEW + 2 * i;
        }
    }),
    ("empty positioner", |c| {
        c.send(Message::new(WM_BASE, 1).uint(NEW));
        popup(c, XDG_SURFACE, NEW);
    }),
    ("popup of nothing", |c| {
        positioner(c, NEW);
        popup(c, 0, NEW);
    }),
    ("second role", |c| {
        window_of(c);
        c.send(Message::new(SEAT, 0).uint(NEW));
        c.send(Message::new(NEW, 0).uint(0).uint(SURFACE).uint(0).uint(0));
    }),
    ("surface before its role object", |c| {
        window_of(c);
        c.send(Message::new(SURFACE, 0));
    }),
];

fn subsurface(new: u32, surface: u32, parent: u32) -> Message {
    Message::new(SUBCOMPOSITOR, 1).uint(new).uint(surface).uint(parent)
}

/// Makes the client's surface a window.
fn window_of(c: &mut Connection) {
    c.send(Message::new(WM_BASE, 2).uint(XDG_SURFACE).uint(SURFACE));
    c.send(Message::new(XDG_SURFACE, 1).uint(TOPLEVEL));
}

/// A positioner with a size and an anchor.
fn positioner(c: &mut Connection, id: u32) {
    c.send(Message::new(WM_BASE, 1).uint(id));
    c.send(Message::new(id, 1).uint(50).uint(50));
    c.send(Message::new(id, 2).uint(0).uint(0).uint(1).uint(1));
}

/// A popup on a surface of its own, over `parent` (an `xdg_surface`).
fn popup(c: &mut Connection, parent: u32, positioner: u32) {
    window_of(c);
    c.send(Message::new(COMPOSITOR, 0).uint(NEW + 10));
    c.send(Message::new(WM_BASE, 2).uint(NEW + 11).uint(NEW + 10));
    c.send(Message::new(NEW + 11, 2).uint(NEW + 12).uint(parent).uint(positioner));
}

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
    println!("wayland hostile: things far away {}", far_away());
    println!("wayland hostile: flood and a cut file {}", flood());
    println!("wayland hostile: keymaps never taken {}", keymaps());
    println!("wayland hostile: descriptors of one message {}", descriptors());
    println!("wayland hostile: others still pass descriptors {}", others_pass());
    println!("wayland hostile: one winner of a shared memory name {}", shm_race());
    println!("wayland hostile: windows of many connections {}", many_windows());
    println!("wayland hostile: reconnects {}", reconnects());
    println!("wayland hostile: client limit {}", client_limit());
}

/// Subsurfaces, a window geometry and a popup as far off as numbers go: nothing of them is shown, and nothing breaks.
fn far_away() -> bool {
    let Ok((mut c, _memory)) = client(4096) else { return false };
    window_of(&mut c);
    buffer(&mut c, [0, 16, 16, 64, 1]);
    let (part, sub) = (NEW + 1, NEW + 2);
    c.send(Message::new(COMPOSITOR, 0).uint(part));
    c.send(subsurface(sub, part, SURFACE));
    c.send(Message::new(sub, 5)); // desynchronized
    c.send(Message::new(SURFACE, 1).uint(NEW).uint(0).uint(0));
    c.send(Message::new(SURFACE, 6));
    c.send(Message::new(part, 1).uint(NEW).uint(0).uint(0));
    let (low, high) = (i32::MIN as u32, i32::MAX as u32);
    for (x, y) in [(high, low), (low, high), (1000, 0), (0, 1000), (low, 0)] {
        c.send(Message::new(sub, 1).uint(x).uint(y));
        c.send(Message::new(part, 6));
        c.send(Message::new(SURFACE, 6));
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    for geometry in [[high, high, 5, 5], [low, low, high, high]] {
        let set = geometry.iter().fold(Message::new(XDG_SURFACE, 3), |m, &v| m.uint(v));
        c.send(set);
        c.send(Message::new(SURFACE, 6));
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    answered(&mut c, 500)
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

/// Sends a `wl_display.sync` and waits for its answer; false if the connection ends first.
fn answered(c: &mut Connection, id: u32) -> bool {
    c.send(Message::new(1, 0).uint(id));
    loop {
        match c.receive() {
            Ok(event) if event.object == id => return true,
            Ok(event) if (event.object, event.opcode) == (1, 0) => return false,
            Ok(event) => {
                if event.opcode == 0 && (NEW..NEW + 100).contains(&event.object) {
                    c.file().into_iter().for_each(wire::close); // a keymap
                }
            }
            Err(_) => return false,
        }
    }
}

fn keyboards(count: u32) -> Option<(Connection, wire::Memory)> {
    let (mut c, memory) = client(4096).ok()?;
    for id in 0..count {
        c.send(Message::new(SEAT, 1).uint(NEW + id));
    }
    Some((c, memory))
}

/// A burst of keyboards is served; one without end, none of whose keymaps are taken, ends the connection.
fn keymaps() -> bool {
    let burst = keyboards(12).is_some_and(|(mut c, _memory)| answered(&mut c, 500));
    let Some((mut c, _memory)) = keyboards(200) else { return false };
    std::thread::sleep(std::time::Duration::from_millis(500));
    // the server ended the connection: at most the events before that still come
    burst && (0..600).any(|_| c.receive().is_err())
}

/// As many descriptors in one message as libwayland sends are taken; ones that no request uses, without end, not.
fn descriptors() -> bool {
    let Ok((mut c, memory)) = client(4096) else { return false };
    let pools: Vec<u8> = (0..28).flat_map(|i| Message::new(SHM, 0).uint(NEW + i).uint(4096).finish()).collect();
    let whole = c.send_files(&pools, &[memory.file; 28]) && answered(&mut c, 500);
    for id in 0..3 {
        c.send_files(&Message::new(1, 0).uint(600 + id).finish(), &[memory.file; 28]);
    }
    whole && c.refused()
}

/// Clients that read nothing leave descriptor passing to everybody else.
fn others_pass() -> bool {
    let idle: Vec<_> = (0..12).filter_map(|_| keyboards(40)).collect();
    std::thread::sleep(std::time::Duration::from_millis(500));
    let Some((mut a, _b)) = Connection::pair() else { return false };
    idle.len() == 12 && (0..100).all(|_| a.send_files(b"x", &[1]))
}

fn shm_race() -> bool {
    use std::sync::Barrier;
    use std::sync::atomic::{AtomicU32, Ordering};
    const THREADS: usize = 4;
    const ROUNDS: usize = 20;
    let (barrier, won) = (Barrier::new(THREADS), [const { AtomicU32::new(0) }; ROUNDS]);
    let name = |round| std::ffi::CString::new(format!("/dev/shm/race{round}")).unwrap();
    std::thread::scope(|scope| {
        for _ in 0..THREADS {
            scope.spawn(|| {
                for round in 0..ROUNDS {
                    barrier.wait();
                    won[round].fetch_add(u32::from(wire::create_new(&name(round))), Ordering::Relaxed);
                }
            });
        }
    });
    (0..ROUNDS).for_each(|round| wire::unlink(&name(round)));
    won.iter().all(|w| w.load(Ordering::Relaxed) == 1)
}

/// Five connections of one program make 14 windows each: more than one program may have, and the server says so.
fn many_windows() -> bool {
    let mut all = Vec::new();
    for _ in 0..5 {
        let Ok((mut c, memory)) = client(4096) else { return false };
        buffer(&mut c, [0, 16, 16, 64, 1]);
        for i in 0..14 {
            let (surface, xdg) = (100 + 3 * i, 101 + 3 * i);
            c.send(Message::new(COMPOSITOR, 0).uint(surface));
            c.send(Message::new(WM_BASE, 2).uint(xdg).uint(surface));
            c.send(Message::new(xdg, 1).uint(102 + 3 * i));
            c.send(Message::new(surface, 6));
            c.send(Message::new(surface, 1).uint(NEW).uint(0).uint(0));
            c.send(Message::new(surface, 6));
        }
        if !answered(&mut c, 500) {
            return false;
        }
        all.push((c, memory));
    }
    std::thread::sleep(std::time::Duration::from_secs(1));
    true
}

/// Connections come and go while one stays: its numbers are never another's.
fn reconnects() -> bool {
    let Ok((mut stays, _memory)) = client(4096) else { return false };
    let came = (0..300).all(|_| Connection::open().is_ok_and(|mut c| answered(&mut c, 500)));
    came && answered(&mut stays, 500)
}

/// Connecting as fast as it goes ends at the limit, which holds also while the server takes connections up.
fn client_limit() -> bool {
    std::thread::sleep(std::time::Duration::from_millis(500));
    let held: Vec<_> = (0..400).map_while(|_| Connection::open().ok()).collect();
    let (count, refused) = (held.len(), held.len() < 400);
    drop(held);
    std::thread::sleep(std::time::Duration::from_millis(500));
    let again = Connection::open().is_ok_and(|mut c| answered(&mut c, 500));
    println!("wayland hostile: {count} connections at a time");
    refused && count <= 128 && again
}
