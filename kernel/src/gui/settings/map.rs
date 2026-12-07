//! The world map of the time zone picker: an equirectangular map drawn from a 180 x 90 bit land bitmap (two degrees
//! to a cell, `land.bin`, made by `derptool mapgen`), shown at one pixel to the degree. A pin marks the chosen
//! zone; the pointer picks the zone whose longitude is nearest (a click chooses it, Left and Right step through
//! the zones from west to east).

use super::super::draw::{BLACK, Canvas, Rect};
use super::super::widgets::{Ev, Ui, Widget, focus_ring};
use super::zonedata::place;
use crate::clock::zones::ZONES;
use crate::text;

const LAND: &[u8] = include_bytes!("land.bin");
const CELLS_X: i32 = 180;
const CELLS_Y: i32 = 90;
const ROW_BYTES: usize = 23;
/// Pixels of the map: one per degree.
pub const WIDTH: i32 = 360;
pub const HEIGHT: i32 = 180;

const OCEAN: u32 = 0x7FA8D8;
const GROUND: u32 = 0x78A860;
const GRID: u32 = 0x93B8E0;

pub struct MapView {
    pub rect: Rect,
    /// The chosen zone (index into `ZONES`).
    pub zone: usize,
    /// Set by a click: the zone to switch to.
    pub clicked: Option<usize>,
}

fn is_land(cx: i32, cy: i32) -> bool {
    if !(0..CELLS_X).contains(&cx) || !(0..CELLS_Y).contains(&cy) {
        return false;
    }
    LAND.get(cy as usize * ROW_BYTES + cx as usize / 8).is_some_and(|b| b & (0x80 >> (cx % 8)) != 0)
}

/// The pixel of a place on the map, relative to its top left corner.
fn project(lon: i16, lat: i16) -> (i32, i32) {
    ((lon as i32 + 180).clamp(0, WIDTH - 1), (90 - lat as i32).clamp(0, HEIGHT - 1))
}

impl MapView {
    pub fn new() -> MapView {
        MapView { rect: Rect::new(0, 0, WIDTH, HEIGHT), zone: 0, clicked: None }
    }

    fn area(&self) -> Rect {
        Rect::new(self.rect.x, self.rect.y, WIDTH, HEIGHT)
    }

    /// The zone nearest to a point of the map: by longitude first, the latitude only breaks ties.
    pub fn nearest(&self, x: i32, y: i32) -> usize {
        let (lon, lat) = (x - self.rect.x - 180, 90 - (y - self.rect.y));
        (0..ZONES.len())
            .min_by_key(|&i| {
                let p = place(i);
                (p.lon as i32 - lon).abs() * 16 + (p.lat as i32 - lat).abs()
            })
            .unwrap_or(0)
    }

    /// The zone under the pointer, if it is on the map.
    pub fn hovered(&self, ui: &Ui) -> Option<usize> {
        self.area().contains(ui.pointer.0, ui.pointer.1).then(|| self.nearest(ui.pointer.0, ui.pointer.1))
    }

    fn pin(&self, c: &mut Canvas, zone: usize, color: u32) {
        let p = place(zone);
        let (x, y) = project(p.lon, p.lat);
        let (x, y) = (self.rect.x + x, self.rect.y + y);
        c.fill(Rect::new(x - 1, y - 9, 3, 9), BLACK);
        c.fill(Rect::new(x - 4, y - 16, 9, 9), BLACK);
        c.fill(Rect::new(x - 3, y - 15, 7, 7), color);
    }

    /// Steps to the next zone to the east (or west), by longitude.
    fn step(&mut self, east: bool) -> Ev {
        let here = (place(self.zone).lon, self.zone);
        let better = (0..ZONES.len()).map(|i| (place(i).lon, i)).filter(|&k| if east { k > here } else { k < here });
        let next = if east { better.min() } else { better.max() };
        match next {
            Some((_, i)) => {
                self.clicked = Some(i);
                Ev::Changed
            }
            None => Ev::None,
        }
    }
}

impl Widget for MapView {
    fn rect(&self) -> Rect {
        self.rect
    }

    fn set_rect(&mut self, r: Rect) {
        self.rect = r;
    }

    fn draw(&self, c: &mut Canvas, ui: &Ui, focused: bool) {
        let a = self.area();
        c.fill(a, OCEAN);
        for lon in (-150..180).step_by(30) {
            c.fill(Rect::new(a.x + lon + 180, a.y, 1, HEIGHT), GRID);
        }
        for lat in [-60, -30, 0, 30, 60] {
            c.fill(Rect::new(a.x, a.y + 90 - lat, WIDTH, 1), GRID);
        }
        for cy in 0..CELLS_Y {
            let mut cx = 0;
            while cx < CELLS_X {
                if !is_land(cx, cy) {
                    cx += 1;
                    continue;
                }
                let start = cx;
                while is_land(cx, cy) {
                    cx += 1;
                }
                c.fill(Rect::new(a.x + start * 2, a.y + cy * 2, (cx - start) * 2, 2), GROUND);
            }
        }
        if let Some(h) = self.hovered(ui) {
            // a vertical line at the longitude that would be chosen
            c.fill(Rect::new(a.x + project(place(h).lon, 0).0, a.y, 1, HEIGHT), 0xFFFFFF);
        }
        self.pin(c, self.zone, 0xE02020);
        c.frame(a, 0x404040);
        if focused {
            focus_ring(c, a);
        }
    }

    fn hit(&self, x: i32, y: i32) -> bool {
        self.area().contains(x, y)
    }

    fn press(&mut self, x: i32, y: i32) -> Ev {
        self.clicked = Some(self.nearest(x, y));
        Ev::Changed
    }

    fn key(&mut self, c: char) -> Ev {
        match c {
            text::LEFT => self.step(false),
            text::RIGHT => self.step(true),
            _ => Ev::None,
        }
    }
}
