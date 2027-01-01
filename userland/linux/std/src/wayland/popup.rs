//! The popups of the test client: one that gets a subsurface after its first picture, one that asks for a grab with a
//! serial of nothing, and a cursor with its hot spot as far off as numbers go.

use super::*;
use wire::Event;

const POSITIONER: u32 = 100;
const SURFACE_P: u32 = 101;
const XDG: u32 = 102;
const POPUP: u32 = 103;
const FRAME: u32 = 104;
const POOL_P: u32 = 105;
const BUFFER: u32 = 106;
const PART_BUFFER: u32 = 107;
const PART: u32 = 108;
const SUB: u32 = 109;
const CURSOR: u32 = 110;
const CURSOR_POOL: u32 = 111;
const CURSOR_BUFFER: u32 = 112;
const SIDE: u32 = 60;

#[derive(Default)]
pub struct Popups {
    pool: Option<wire::Memory>,
    drawn: bool,
    cursor: bool,
}

impl Popups {
    /// A new popup over the window, with a magenta picture to come.
    pub fn open(&mut self, c: &mut Connection, grab: bool) {
        if self.pool.is_some() {
            return;
        }
        let bytes = SIDE * SIDE * 4 * 2;
        let Some(mut pool) = wire::Memory::new(bytes as usize) else { return };
        let pixels = pool.pixels((SIDE * SIDE * 2) as usize);
        let half = pixels.len() / 2;
        pixels[..half].fill(0x00FF_00FF);
        pixels[half..].fill(0x00FF_FF00);
        c.send_with(Message::new(SHM, 0).uint(POOL_P).uint(bytes), pool.file);
        for (id, offset, side) in [(BUFFER, 0, SIDE), (PART_BUFFER, bytes / 2, 20)] {
            let buffer = Message::new(POOL_P, 0).uint(id).uint(offset);
            c.send(buffer.uint(side).uint(side).uint(side * 4).uint(1));
        }
        c.send(Message::new(WM_BASE, 1).uint(POSITIONER));
        c.send(Message::new(POSITIONER, 1).uint(SIDE).uint(SIDE));
        c.send(Message::new(POSITIONER, 2).uint(100).uint(100).uint(1).uint(1));
        c.send(Message::new(COMPOSITOR, 0).uint(SURFACE_P));
        c.send(Message::new(WM_BASE, 2).uint(XDG).uint(SURFACE_P));
        c.send(Message::new(XDG, 2).uint(POPUP).uint(XDG_SURFACE).uint(POSITIONER));
        if grab {
            c.send(Message::new(POPUP, 1).uint(SEAT).uint(0x7FFF_FFF0));
        }
        c.send(Message::new(SURFACE_P, 6));
        (self.pool, self.drawn) = (Some(pool), false);
    }

    /// True if the event was a popup's.
    pub fn event(&mut self, c: &mut Connection, event: &Event) -> bool {
        match (event.object, event.opcode) {
            // of a popup that is destroyed already
            (XDG, 0) if self.pool.is_none() => {}
            (XDG, 0) => {
                c.send(Message::new(XDG, 4).uint(event.args().uint()));
                c.send(Message::new(SURFACE_P, 3).uint(FRAME));
                c.send(Message::new(SURFACE_P, 1).uint(BUFFER).uint(0).uint(0));
                c.send(Message::new(SURFACE_P, 6));
            }
            // the popup's own picture is shown: now it gets a subsurface
            (FRAME, 0) if !self.drawn => {
                self.drawn = true;
                c.send(Message::new(COMPOSITOR, 0).uint(PART));
                c.send(Message::new(SUBCOMPOSITOR, 1).uint(SUB).uint(PART).uint(SURFACE_P));
                c.send(Message::new(PART, 1).uint(PART_BUFFER).uint(0).uint(0));
                c.send(Message::new(PART, 6));
                c.send(Message::new(SURFACE_P, 6));
                println!("wayland: popup composed");
            }
            (POPUP, 1) => {
                println!("wayland: popup done");
                for object in [POPUP, XDG, SURFACE_P, POSITIONER, BUFFER, PART_BUFFER] {
                    c.send(Message::new(object, 0));
                }
                c.send(Message::new(POOL_P, 1));
                self.pool = None;
            }
            (XDG | POPUP | FRAME, _) => {}
            _ => return false,
        }
        true
    }
}

impl Popups {
    /// Once: a cursor whose hot spot lies as far from its picture as can be said.
    pub fn far_cursor(&mut self, c: &mut Connection, serial: u32) {
        if std::mem::replace(&mut self.cursor, true) {
            return;
        }
        let Some(memory) = wire::Memory::new(1024) else { return };
        c.send_with(Message::new(SHM, 0).uint(CURSOR_POOL).uint(1024), memory.file);
        c.send(Message::new(CURSOR_POOL, 0).uint(CURSOR_BUFFER).uint(0).uint(16).uint(16).uint(64).uint(1));
        c.send(Message::new(COMPOSITOR, 0).uint(CURSOR));
        let far = i32::MIN as u32;
        c.send(Message::new(POINTER, 0).uint(serial).uint(CURSOR).uint(far).uint(far));
        c.send(Message::new(CURSOR, 1).uint(CURSOR_BUFFER).uint(0).uint(0));
        c.send(Message::new(CURSOR, 6));
        // done with them: the ids serve the next time the pointer comes
        c.send(Message::new(CURSOR_BUFFER, 0));
        c.send(Message::new(CURSOR_POOL, 1));
    }
}
