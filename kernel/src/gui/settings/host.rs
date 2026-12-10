//! The desktop's side of the Settings window: opening it (from the start menu, the clock, the keyboard indicator
//! or, once, as the first setup), keys and saving. Kept out of `gui/mod.rs`.
//!
//! Every change is written to `derpos.conf` at once. That needs the boot volume to be free: no command running and
//! nothing mounted by the shell. When it is not, the status line says why and the setting applies until restart.

use super::{Pg, SettingsApp};
use crate::gui::{App, Desktop, trace};
use crate::settings;
use alloc::format;
use alloc::string::String;

impl Desktop<'_> {
    /// Opens the Settings window on `page`, or shows that page in the open one.
    pub(in crate::gui) fn open_settings(&mut self, page: Pg) {
        match self.settings.as_mut() {
            Some(app) => app.show(page),
            None => self.settings = Some(alloc::boxed::Box::new(SettingsApp::new(page, false))),
        }
        self.open(App::Settings);
    }

    /// The first setup: the window opens by itself on the Region page, with a Done button.
    pub(in crate::gui) fn open_setup(&mut self) {
        if self.settings.is_none() {
            self.settings = Some(alloc::boxed::Box::new(SettingsApp::new(Pg::Region, true)));
            self.open(App::Settings);
        }
    }

    /// Closes the window; a change that could not be saved is tried once more.
    pub(in crate::gui) fn close_settings(&mut self) {
        if let Some(app) = self.settings.as_mut() {
            app.env.save_now |= app.env.dirty;
        }
        let can = self.can_save();
        if let Some(app) = self.settings.as_mut() {
            app.service(can);
        }
        self.settings = None;
        self.windows.retain(|w| w.app != App::Settings);
    }

    /// Saving writes the boot volume: only when no command runs and the shell has nothing mounted.
    fn can_save(&mut self) -> bool {
        if self.running || !self.settings.as_ref().is_some_and(|s| s.env.save_now || s.env.resolution.is_some()) {
            return false;
        }
        self.refresh_browser(); // what is mounted now
        !self.browser.is_mounted()
    }

    /// Once per frame: writes the settings after a change, closes the window when the setup is done.
    pub(in crate::gui) fn settings_service(&mut self) {
        let can = self.can_save();
        let Some(app) = self.settings.as_mut() else { return };
        app.service(can);
        if app.finished {
            self.close_settings();
        }
    }

    pub(in crate::gui) fn settings_key(&mut self, c: char) {
        if let Some(app) = self.settings.as_mut() {
            app.key(c);
        }
    }
}

impl SettingsApp {
    /// Writes `derpos.conf` if a change asked for it. `can_save` says whether the boot volume is free.
    pub fn service(&mut self, can_save: bool) {
        if let Some(choice) = self.env.resolution.take() {
            let written = if can_save {
                settings::boot::write_firmware_file(crate::resolution::FILE_NAME, &choice.text())
            } else {
                Err("a volume is mounted or a command runs")
            };
            self.env.status = match written {
                Ok(()) => {
                    if choice.state == crate::resolution::State::Keep {
                        crate::resolution::trial_over();
                    }
                    String::from("Resolution saved")
                }
                Err(e) => format!("Resolution not saved: {e}"),
            };
            trace::line(&format!("gui: {}", self.env.status));
        }
        if !self.env.save_now {
            return;
        }
        self.env.save_now = false;
        if !can_save {
            self.env.status = String::from("Cannot save: a volume is mounted or a command runs; applies until restart");
            trace::line("gui: settings not saved: busy");
            return;
        }
        match settings::save_boot_volume() {
            Ok(_) => {
                self.env.dirty = false;
                self.env.status = format!("Saved to {}", settings::store::FILE_NAME);
                trace::line("gui: settings saved");
            }
            Err(e) => {
                self.env.status = format!("Cannot save: {e}; applies until restart");
                trace::line(&format!("gui: settings not saved: {e}"));
            }
        }
    }
}

/// Should the first setup open? Only on a boot volume that we can write, without a settings file (so the choice
/// can be kept) and with nothing mounted. The shell variable `GUI_SETUP` forces it (for the tests).
pub fn setup_wanted(files: &crate::files::Files) -> bool {
    crate::vars::variable_get("GUI_SETUP").is_some()
        || (files.mounted_name().is_none() && settings::needs_first_setup())
}
