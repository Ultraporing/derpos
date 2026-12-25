//! Auto Localisation: choose what to take over, then press the button. Nothing happens by itself. The request runs
//! on its own task; the answer is applied here, on the desktop's thread, and saved like every other change.

use super::super::draw::{BLACK, Canvas, Rect};
use super::super::theme;
use super::super::trace;
use super::super::widgets::{Button, Ev, Toggle, Ui, Widget};
use super::{Env, Page};
use crate::location::{self, Items, Place};
use crate::sync::Lock;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, Ordering};

const NAMES: [&str; 4] = ["Time zone", "Region and formats", "Language", "Keyboard layout"];
const FIRST: i32 = 64;
const ROW: i32 = 30;

static ANSWER: Lock<Option<Result<Place, String>>> = Lock::new(None);
static BUSY: AtomicBool = AtomicBool::new(false);

pub struct Location {
    area: Rect,
    toggles: [Toggle; 4],
    update: Button,
    said: Vec<String>,
}

impl Location {
    pub fn new() -> Location {
        let toggles = core::array::from_fn(|_| {
            let mut t = Toggle::new();
            t.on = true;
            t
        });
        Location { area: Rect::new(0, 0, 0, 0), toggles, update: Button::new("Update now"), said: Vec::new() }
    }

    fn items(&self) -> Items {
        let [zone, region, language, keyboard] = &self.toggles;
        Items { zone: zone.on, region: region.on, language: language.on, keyboard: keyboard.on }
    }

    fn start(&mut self) {
        if BUSY.swap(true, Ordering::AcqRel) {
            return;
        }
        *ANSWER.lock() = None;
        self.said = alloc::vec![String::from("Asking ...")];
        trace::line("gui: settings location update started");
        crate::task::spawn(|| {
            let answer = location::lookup();
            *ANSWER.lock() = Some(answer);
        });
    }
}

impl Page for Location {
    fn layout(&mut self, a: Rect) {
        self.area = a;
        for (n, t) in self.toggles.iter_mut().enumerate() {
            t.rect = Rect::new(a.x, a.y + FIRST + n as i32 * ROW, 40, 20);
        }
        self.update.rect = Rect::new(a.x, a.y + FIRST + 4 * ROW + 8, 120, 26);
    }

    fn widgets(&mut self) -> Vec<&mut dyn Widget> {
        let mut all: Vec<&mut dyn Widget> = self.toggles.iter_mut().map(|t| t as &mut dyn Widget).collect();
        all.push(&mut self.update);
        all
    }

    fn event(&mut self, index: usize, ev: Ev, _env: &mut Env) {
        if index == self.toggles.len() && ev == Ev::Activated {
            self.start();
        }
    }

    fn resettable(&self) -> bool {
        false
    }

    fn sync(&mut self) {}

    fn tick(&mut self, env: &mut Env) {
        self.update.enabled = !BUSY.load(Ordering::Acquire);
        let Some(answer) = ANSWER.lock().take() else { return };
        BUSY.store(false, Ordering::Release);
        match answer {
            Ok(place) => {
                self.said = location::apply(self.items(), &place);
                env.changed();
            }
            Err(e) => self.said = alloc::vec![format!("Failed: {e}")],
        }
        for line in &self.said {
            trace::line(&format!("gui: settings location: {line}"));
        }
    }

    fn paint(&self, c: &mut Canvas, _ui: &Ui) {
        let a = self.area;
        let width = (a.w / 8).max(0);
        c.label(a.x, a.y + 2, "Take over from your location", width, theme::palette().title_active);
        c.label(a.x, a.y + 28, location::NOTICE, width, 0x404040);
        for (n, name) in NAMES.iter().enumerate() {
            c.label(a.x + 50, a.y + FIRST + n as i32 * ROW + 2, name, width - 7, BLACK);
        }
        for (n, line) in self.said.iter().enumerate() {
            c.label(a.x, a.y + FIRST + 4 * ROW + 48 + n as i32 * 20, line, width, BLACK);
        }
    }
}
