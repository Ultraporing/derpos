//! The desktop's side of the Settings window: opening it (from the start menu, the clock or the keyboard indicator),
//! keys, clicks and saving. Kept out of `gui/mod.rs`.

use super::{Pg, SettingsApp};
use crate::gui::{App, Desktop, trace};
use crate::{cpu, settings};
use alloc::format;

/// Seconds after the last change at which `derpos.conf` is written.
const SAVE_DELAY: u64 = 2;

impl Desktop<'_> {
    /// Opens the Settings window on `page`, or shows that page in the open one.
    pub(in crate::gui) fn open_settings(&mut self, page: Pg) {
        match self.settings.as_mut() {
            Some(app) => app.show(page),
            None => self.settings = Some(alloc::boxed::Box::new(SettingsApp::new(page))),
        }
        self.open(App::Settings);
    }

    /// Closes the window; changes that were not saved yet are saved now if that is possible.
    pub(in crate::gui) fn close_settings(&mut self) {
        let can = self.can_save();
        if let Some(app) = self.settings.as_mut()
            && app.unsaved()
        {
            app.env.save_now = true;
            app.service(cpu::ticks(), can);
        }
        self.settings = None;
    }

    /// Saving writes the boot volume: only when no command runs and the shell has nothing mounted.
    fn can_save(&self) -> bool {
        // SAFETY: `files` is the desktop's own while no command runs; it is only read here.
        !self.running && unsafe { (*self.files).mounted_name().is_none() }
    }

    /// Once per frame: saves the settings a moment after the last change.
    pub(in crate::gui) fn settings_service(&mut self) {
        let can = self.can_save();
        if let Some(app) = self.settings.as_mut() {
            app.service(cpu::ticks(), can);
        }
    }

    pub(in crate::gui) fn settings_key(&mut self, c: char) {
        if let Some(app) = self.settings.as_mut() {
            app.key(c);
        }
    }
}

impl SettingsApp {
    /// Is there a change that was not written to `derpos.conf` yet?
    pub fn unsaved(&self) -> bool {
        self.env.changed_at.is_some() || self.env.save_now
    }

    /// Saves when the Save button was pressed or the quiet time after the last change is over. `can_save` says
    /// whether the boot volume is free.
    pub fn service(&mut self, ticks: u64, can_save: bool) {
        let due = self.env.changed_at.is_some_and(|t| ticks.saturating_sub(t) >= SAVE_DELAY * cpu::TIMER_HZ);
        if !(self.env.save_now || due) {
            return;
        }
        if !can_save {
            if self.env.save_now {
                self.env.save_now = false;
                self.env.status = alloc::string::String::from("Not saved: a volume is mounted or a command runs");
                trace::line("gui: settings not saved: busy");
            }
            return;
        }
        self.env.save_now = false;
        self.env.changed_at = None;
        match settings::save_boot_volume() {
            Ok(()) => {
                self.env.status = format!("Saved to {}", settings::store::FILE_NAME);
                trace::line("gui: settings saved");
            }
            Err(e) => {
                self.env.status = format!("Not saved: {e}");
                trace::line(&format!("gui: settings not saved: {e}"));
            }
        }
    }
}
