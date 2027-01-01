//! `hello-std wayland`: a window made with the Wayland protocol itself (no library): a picture in a `memfd`, its size
//! following the user, the keys and the pointer printed as they come, and the clipboard through a pipe to itself.
//! `hello-std wayland hostile`: what a broken or hostile client sends, each answered by an error.

mod hostile;
mod popup;
mod wire;

use wire::{Connection, Message};

// object ids of this client
const REGISTRY: u32 = 2;
const COMPOSITOR: u32 = 3;
const SHM: u32 = 4;
const SEAT: u32 = 5;
const WM_BASE: u32 = 6;
const DATA_MANAGER: u32 = 7;
const SYNC: u32 = 8;
const SURFACE: u32 = 9;
const XDG_SURFACE: u32 = 10;
const TOPLEVEL: u32 = 11;
const POINTER: u32 = 12;
const KEYBOARD: u32 = 13;
const DEVICE: u32 = 14;
const SOURCE: u32 = 15;
const POOL: u32 = 16;
const FIRST_BUFFER: u32 = 17;
const SUBCOMPOSITOR: u32 = 30;
const TEXT: &str = "text/plain;charset=utf-8";

pub fn run(argument: Option<&str>) {
    match argument {
        Some("hostile") => hostile::run(),
        _ => {
            if let Err(e) = window() {
                println!("wayland: failed: {e}");
            }
        }
    }
}

/// Binds the globals; true if all that is used is there.
fn globals(c: &mut Connection) -> Result<bool, String> {
    c.send(Message::new(1, 1).uint(REGISTRY));
    c.send(Message::new(1, 0).uint(SYNC));
    let wanted = [
        ("wl_compositor", 4, COMPOSITOR),
        ("wl_subcompositor", 1, SUBCOMPOSITOR),
        ("wl_shm", 1, SHM),
        ("wl_seat", 5, SEAT),
        ("xdg_wm_base", 3, WM_BASE),
        ("wl_data_device_manager", 3, DATA_MANAGER),
    ];
    let mut bound = 0;
    loop {
        let event = c.receive()?;
        if event.object == SYNC {
            return Ok(bound == wanted.len());
        }
        if event.object == REGISTRY && event.opcode == 0 {
            let mut args = event.args();
            let (name, interface) = (args.uint(), args.string());
            if let Some(&(_, version, id)) = wanted.iter().find(|w| w.0 == interface) {
                c.send(Message::new(REGISTRY, 0).uint(name).string(&interface).uint(version).uint(id));
                bound += 1;
            }
        }
    }
}

struct Window {
    size: (i32, i32),
    buffer: u32,
    pool: wire::Memory,
    keys: u32,
    locked: u32,
}

impl Window {
    /// Draws a picture of the size (a blue upper half, a red lower one with a white square) and commits it.
    fn draw(&mut self, c: &mut Connection) {
        let (width, height) = self.size;
        let pixels = self.pool.pixels((width * height) as usize);
        for (at, pixel) in pixels.iter_mut().enumerate() {
            let (x, y) = (at as i32 % width, at as i32 / width);
            *pixel = match () {
                _ if x < 40 && y < 40 => 0x00FF_FFFF,
                _ if y < height / 2 => 0x0000_40C0,
                _ => 0x00C0_2000,
            };
        }
        if self.buffer != 0 {
            c.send(Message::new(self.buffer, 0));
        }
        self.buffer = if self.buffer == 0 { FIRST_BUFFER } else { self.buffer + 1 };
        let buffer = Message::new(POOL, 0).uint(self.buffer).uint(0);
        c.send(buffer.uint(width as u32).uint(height as u32).uint(width as u32 * 4).uint(1));
        c.send(Message::new(SURFACE, 1).uint(self.buffer).uint(0).uint(0));
        c.send(Message::new(SURFACE, 6));
    }
}

fn window() -> Result<(), String> {
    let mut c = Connection::open()?;
    if !globals(&mut c)? {
        return Err("globals missing".into());
    }
    c.send(Message::new(COMPOSITOR, 0).uint(SURFACE));
    c.send(Message::new(WM_BASE, 2).uint(XDG_SURFACE).uint(SURFACE));
    c.send(Message::new(XDG_SURFACE, 1).uint(TOPLEVEL));
    c.send(Message::new(TOPLEVEL, 2).string("Wayland test"));
    c.send(Message::new(SEAT, 0).uint(POINTER));
    c.send(Message::new(SEAT, 1).uint(KEYBOARD));
    c.send(Message::new(DATA_MANAGER, 1).uint(DEVICE).uint(SEAT));
    c.send(Message::new(SURFACE, 6));
    let pool = wire::Memory::new(8 << 20).ok_or("no shared memory")?;
    c.send_with(Message::new(SHM, 0).uint(POOL).uint(8 << 20), pool.file);
    let mut window = Window { size: (320, 200), buffer: 0, pool, keys: 0, locked: 0 };
    let (mut offer, mut gone) = (0, false);
    let mut popups = popup::Popups::default();
    loop {
        let event = c.receive()?;
        if popups.event(&mut c, &event) {
            continue;
        }
        let mut args = event.args();
        match (event.object, event.opcode) {
            (TOPLEVEL, 0) => {
                let (width, height) = (args.uint() as i32, args.uint() as i32);
                if width > 0 && height > 0 && (width, height) != window.size {
                    window.size = (width.min(1600), height.min(1200));
                    println!("wayland: resized");
                }
            }
            (TOPLEVEL, 1) => break,
            (XDG_SURFACE, 0) => {
                c.send(Message::new(XDG_SURFACE, 4).uint(args.uint()));
                window.draw(&mut c);
            }
            (KEYBOARD, 0) => keymap(&mut c),
            (KEYBOARD, 1) => println!("wayland: keyboard entered"),
            (KEYBOARD, 2) => println!("wayland: keyboard left"),
            (KEYBOARD, 3) => {
                let (serial, _, key, down) = (args.uint(), args.uint(), args.uint(), args.uint());
                println!("wayland: key {key} {}", if down != 0 { "down" } else { "up" });
                window.keys += 1;
                // P: a popup that gets a subsurface; G: a popup whose grab no input is behind
                if down != 0 && (key == 25 || key == 34) {
                    popups.open(&mut c, key == 34);
                }
                // C copies: this client offers text, is offered it back and reads it through a pipe
                if key == 46 && down != 0 {
                    c.send(Message::new(DATA_MANAGER, 0).uint(SOURCE));
                    c.send(Message::new(SOURCE, 0).string(TEXT));
                    c.send(Message::new(DEVICE, 1).uint(SOURCE).uint(serial));
                }
            }
            (KEYBOARD, 4) => {
                let (_, _, _, locked) = (args.uint(), args.uint(), args.uint(), args.uint());
                if locked != window.locked {
                    window.locked = locked;
                    println!("wayland: locked {locked}");
                }
            }
            (POINTER, 0) => {
                println!("wayland: pointer entered");
                popups.far_cursor(&mut c, args.uint());
            }
            (POINTER, 3) => {
                let (_, _, button, down) = (args.uint(), args.uint(), args.uint(), args.uint());
                println!("wayland: button {button} {}", if down != 0 { "down" } else { "up" });
            }
            (DEVICE, 0) => offer = args.uint(),
            (DEVICE, 5) => match args.uint() {
                0 => {}
                // the source is gone: the clipboard keeps its text, which the server offers now
                _ if gone => kept(&mut c, offer)?,
                _ => {
                    paste(&mut c, offer)?;
                    gone = true;
                }
            },
            (SOURCE, 1) => {
                let mime = args.string();
                let into = c.file().ok_or("no pipe to send into")?;
                wire::write_all(into, format!("copied as {mime}").as_bytes());
            }
            _ => {}
        }
    }
    println!("wayland: closed after {} keys", window.keys);
    Ok(())
}

fn keymap(c: &mut Connection) {
    let Some(file) = c.file() else { return println!("wayland: no keymap") };
    let text = wire::read_start(file, 64 << 10);
    let whole = text.starts_with(b"xkb_keymap") && text.contains(&0);
    println!("wayland: keymap {}", if whole { "ok" } else { "BAD" });
}

/// Asks the offer for its text and waits for it.
fn paste(c: &mut Connection, offer: u32) -> Result<(), String> {
    let (read, write) = wire::pipe().ok_or("no pipe")?;
    c.send_with(Message::new(offer, 1).string(TEXT), write);
    wire::close(write);
    // the source is this client: its `send` comes first
    loop {
        let event = c.receive()?;
        if (event.object, event.opcode) == (SOURCE, 1) {
            let into = c.file().ok_or("no pipe to send into")?;
            wire::write_all(into, b"copied text");
            break;
        }
    }
    let text = wire::read_all(read);
    println!("wayland: pasted '{}'", String::from_utf8_lossy(&text));
    burst(c, offer)?;
    // the source goes: this client, which has the keyboard, is told that there is nothing to paste
    c.send(Message::new(SOURCE, 1));
    Ok(())
}

/// Reads what the server offers once the source of the selection is gone.
fn kept(c: &mut Connection, offer: u32) -> Result<(), String> {
    let (read, write) = wire::pipe().ok_or("no pipe")?;
    c.send_with(Message::new(offer, 1).string(TEXT), write);
    wire::close(write);
    println!("wayland: kept '{}'", String::from_utf8_lossy(&wire::read_all(read)));
    Ok(())
}

/// Many pastes at once: the source is asked for as many as may wait, and stays connected.
fn burst(c: &mut Connection, offer: u32) -> Result<(), String> {
    const ASKED: u32 = 60;
    for _ in 0..ASKED {
        let (read, write) = wire::pipe().ok_or("no pipe")?;
        c.send_with(Message::new(offer, 1).string(TEXT), write);
        wire::close(write);
        wire::close(read);
    }
    let mut sends = 0;
    // the answer to `sync` may come before the last of the sends: a second one is behind them all
    for id in [SYNC + 100, SYNC + 101] {
        std::thread::sleep(std::time::Duration::from_millis(300));
        c.send(Message::new(1, 0).uint(id));
        loop {
            let event = c.receive()?;
            if event.object == id {
                break;
            }
            if (event.object, event.opcode) == (SOURCE, 1) {
                c.file().into_iter().for_each(wire::close);
                sends += 1;
            }
        }
    }
    println!("wayland: burst {}", if sends >= 16 { "served" } else { "LOST" });
    Ok(())
}
