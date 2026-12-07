//! The places sidebar's clicks: mount read-only (read-write only with the tick box), open, eject, message boxes.

use super::Browser;
use super::places::Hit;
use crate::files::Files;
use crate::gui::draw::Rect;
use crate::gui::trace;
use alloc::format;
use alloc::string::String;

impl Browser {
    pub(super) fn say(&mut self, title: &str, text: String) {
        trace::line(&format!("gui: message {title}: {text}"));
        self.notice = Some((String::from(title), text));
    }

    /// Mounted and not writable: the message that says how to get write access.
    pub(super) fn read_only_notice(&mut self) {
        self.say(
            "Read-only",
            String::from("This volume is mounted read-only. Eject it, tick \"Mount read-write\" and mount it again."),
        );
    }

    /// Eject: writes back what is cached and unmounts.
    pub(super) fn eject(&mut self, files: &mut Files) {
        if let Err(e) = files.unmount() {
            self.say("Eject failed", format!("could not write back the changes: {e}"));
        } else {
            trace::line("gui: explorer unmounted");
        }
        self.scroll = 0;
        self.refresh(files);
    }

    pub(super) fn click_side(&mut self, files: &mut Files, side: Rect, x: i32, y: i32) {
        match self.places.hit(side, self.mounted_name.as_deref(), x, y) {
            Some(Hit::Scroll(down)) => self.places.scroll(side, down),
            Some(Hit::ReadWrite) => self.places.read_write = !self.places.read_write,
            Some(Hit::Eject(_)) => self.eject(files),
            Some(Hit::Place(n)) => {
                let Some(place) = self.places.list.get(n) else { return };
                let (name, fs, refusal) = (place.name.clone(), place.fs, place.refusal);
                if self.mounted_name.as_deref() == Some(name.as_str()) {
                    self.path = String::from("/");
                    self.scroll = 0;
                    self.refresh(files);
                } else if let Some(reason) = refusal {
                    let text = if reason.starts_with(fs) { String::from(reason) } else { format!("{fs}: {reason}") };
                    self.say(&format!("Cannot open {name}"), text);
                } else if crate::session::require(crate::session::Right::Mount).is_err() {
                    self.say("Login required", String::from("Log in before mounting a volume."));
                } else {
                    // the tick box counts for one mount only: the next foreign disk is read-only again
                    let writable = core::mem::take(&mut self.places.read_write);
                    match files.mount_volume(&name, writable) {
                        Ok(fs) => {
                            trace::line(&format!(
                                "gui: explorer mounted {name} {fs} {}",
                                if writable { "rw" } else { "ro" }
                            ));
                            self.path = String::from("/");
                            self.scroll = 0;
                            self.refresh(files);
                        }
                        Err(e) => {
                            self.refresh(files);
                            self.say(&format!("Cannot mount {name}"), e.message());
                        }
                    }
                }
            }
            None => {}
        }
    }
}
