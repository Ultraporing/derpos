//! About: version, uptime, processors, vector units and memory.

use super::super::draw::{BLACK, Canvas, Rect};
use super::super::theme;
use super::super::widgets::{Ev, Ui, Widget};
use super::{Env, Page};
use crate::{cpu, mem, task};
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

pub struct About {
    area: Rect,
    lines: Vec<(&'static str, String)>,
    last_second: u64,
}

impl About {
    pub fn new() -> About {
        About { area: Rect::new(0, 0, 0, 0), lines: Vec::new(), last_second: u64::MAX }
    }

    fn collect(second: u64) -> Vec<(&'static str, String)> {
        let (free, total) = mem::stats();
        let cpus = task::cpus().len();
        alloc::vec![
            ("System", format!("DerpOS {}", env!("CARGO_PKG_VERSION"))),
            ("Uptime", format!("{}:{:02}:{:02}", second / 3600, second / 60 % 60, second % 60)),
            ("Processors", format!("{cpus}")),
            ("Vector units", String::from(cpu::vector_text())),
            ("Memory", format!("{} MiB free of {} MiB", free >> 20, total >> 20)),
            ("Settings file", String::from(crate::settings::store::FILE_NAME)),
        ]
    }
}

impl Page for About {
    fn layout(&mut self, area: Rect) {
        self.area = area;
    }

    fn widgets(&mut self) -> Vec<&mut dyn Widget> {
        Vec::new()
    }

    fn event(&mut self, _index: usize, _ev: Ev, _env: &mut Env) {}

    fn resettable(&self) -> bool {
        false
    }

    fn sync(&mut self) {
        self.last_second = u64::MAX;
    }

    fn tick(&mut self, env: &mut Env) {
        let second = env.ticks / cpu::TIMER_HZ;
        if second != self.last_second {
            self.last_second = second;
            self.lines = Self::collect(second);
        }
    }

    fn paint(&self, c: &mut Canvas, _ui: &Ui) {
        let a = self.area;
        c.label(a.x, a.y + 2, "About this computer", 24, theme::palette().title_active);
        for (n, (name, value)) in self.lines.iter().enumerate() {
            let y = a.y + 34 + n as i32 * 24;
            c.label(a.x + 8, y, name, 16, 0x404040);
            c.label(a.x + 8 + 17 * 8, y, value, ((a.w - 17 * 8 - 16) / 8).max(0), BLACK);
        }
    }
}
