//! Sound: what the sound driver found (controller, codecs, outputs, the audio devices on the PCI bus), the volumes
//! (master, mute and the three classes of sounds) and a test tone. A change applies at once, as the `volume` command.

use super::super::draw::{BLACK, Canvas, Rect};
use super::super::theme;
use super::super::widgets::{Button, Checkbox, Ev, SpinButton, Ui, Widget};
use super::{Env, Page};
use crate::hda::{self, mixer};
use crate::{pci, task};
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

const ROW: i32 = 18;

pub struct Sound {
    area: Rect,
    master: SpinButton,
    mute: Checkbox,
    classes: [SpinButton; 3],
    test: Button,
    /// What the driver reports, one line each, and the audio devices of the PCI bus.
    lines: Vec<String>,
    devices: Vec<String>,
}

impl Sound {
    pub fn new() -> Sound {
        let mut page = Sound {
            area: Rect::new(0, 0, 0, 0),
            master: SpinButton::new(0, 100, 1),
            mute: Checkbox::new("Mute"),
            classes: [SpinButton::new(0, 100, 1), SpinButton::new(0, 100, 1), SpinButton::new(0, 100, 1)],
            test: Button::new("Test tone"),
            lines: Vec::new(),
            devices: Vec::new(),
        };
        page.scan();
        page.sync();
        page
    }

    /// The report of the driver and the audio devices that are on the bus whether the driver uses them or not.
    fn scan(&mut self) {
        self.lines = match hda::status() {
            Some(text) => text.lines().map(String::from).collect(),
            None => {
                alloc::vec![String::from("No usable sound output: the driver found no High Definition Audio output.")]
            }
        };
        let mut devices = Vec::new();
        pci::for_each(|f| {
            let class = f.class();
            if class >> 16 == 0x04 {
                let id = f.read(0);
                let (bus, device, function) = f.location();
                let kind = match class >> 8 {
                    0x0401 => "multimedia audio",
                    0x0403 => "High Definition Audio",
                    _ => "audio",
                };
                devices.push(format!(
                    "{bus:02x}:{device:02x}.{function}  {:04x}:{:04x}  {kind}",
                    id & 0xFFFF,
                    id >> 16
                ));
            }
        });
        self.devices = devices;
    }
}

impl Page for Sound {
    fn layout(&mut self, area: Rect) {
        self.area = area;
        let top = area.y + 34 + (self.lines.len().min(8) as i32 + self.devices.len().min(6) as i32 + 3) * ROW;
        self.master.rect = Rect::new(area.x + 150, top, 80, 24);
        self.mute.rect = Rect::new(area.x + 250, top, 100, 24);
        for (n, spin) in self.classes.iter_mut().enumerate() {
            spin.rect = Rect::new(area.x + 150, top + 36 + n as i32 * 30, 80, 24);
        }
        self.test.rect = Rect::new(area.x + 8, top + 36 + 3 * 30 + 6, 110, 26);
    }

    fn widgets(&mut self) -> Vec<&mut dyn Widget> {
        let [system, dos, program] = &mut self.classes;
        alloc::vec![&mut self.master, &mut self.mute, system, dos, program, &mut self.test]
    }

    fn event(&mut self, index: usize, ev: Ev, env: &mut Env) {
        match index {
            0 if ev == Ev::Changed => mixer::set_master(self.master.current() as u32),
            1 if ev == Ev::Changed => mixer::set_muted(self.mute.checked),
            2..=4 if ev == Ev::Changed => {
                mixer::set_class_volume(index - 2, self.classes[index - 2].current() as u32);
            }
            5 if ev == Ev::Activated => {
                if hda::present() {
                    // the tone is played on a thread of its own: the window goes on meanwhile
                    let _ = task::spawn(|| {
                        let _ = hda::play(&hda::tone(440, 400, 9000), 48000);
                    });
                    env.status = String::from("Playing a test tone");
                } else {
                    env.status = String::from("There is no sound output to play on");
                }
            }
            _ => {}
        }
    }

    fn resettable(&self) -> bool {
        false
    }

    fn sync(&mut self) {
        if !self.master.is_editing() {
            self.master.set(mixer::master() as i64);
        }
        self.mute.checked = mixer::muted();
        for (n, spin) in self.classes.iter_mut().enumerate() {
            if !spin.is_editing() {
                spin.set(mixer::class_volume(n) as i64);
            }
        }
    }

    fn paint(&self, c: &mut Canvas, _ui: &Ui) {
        let a = self.area;
        c.label(a.x, a.y + 2, "Sound", 24, theme::palette().title_active);
        let width = ((a.w - 16) / 8).max(0);
        let mut y = a.y + 34;
        for line in self.lines.iter().take(8) {
            c.label(a.x + 8, y, line, width, BLACK);
            y += ROW;
        }
        y += ROW / 2;
        c.label(a.x + 8, y, "Audio devices on the PCI bus:", width, 0x404040);
        y += ROW;
        if self.devices.is_empty() {
            c.label(a.x + 16, y, "none found", width, BLACK);
        }
        for line in self.devices.iter().take(6) {
            c.label(a.x + 16, y, line, width, BLACK);
            y += ROW;
        }
        let top = self.master.rect.y;
        c.label(a.x + 8, top + 4, "Master volume", 16, 0x404040);
        for (n, name) in ["System sounds", "DOS programs", "Programs"].iter().enumerate() {
            c.label(a.x + 8, top + 40 + n as i32 * 30, name, 16, 0x404040);
        }
    }
}
