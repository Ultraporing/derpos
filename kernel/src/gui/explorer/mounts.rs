//! The places sidebar's clicks: mount read-only (read-write only with the tick box), open, eject, message boxes.

use super::Browser;
use super::places::Hit;
use crate::files::Files;
use crate::gui::draw::Rect;
use crate::gui::trace;
use crate::i18n::{Phrase, T};
use alloc::format;
use alloc::string::String;

impl Browser {
    /// A message box in the current language; the trace line is English.
    pub(super) fn say(&mut self, title: Phrase, text: Phrase) {
        trace::line(&format!("gui: message {}: {}", title.english, text.english));
        self.notice = Some((title.shown, text.shown));
    }

    /// Mounted and not writable: the message that says how to get write access.
    pub(super) fn read_only_notice(&mut self) {
        let parts = [Phrase::new(T::Eject), Phrase::new(T::MountReadWrite)];
        self.say(Phrase::new(T::ReadOnlyTitle), Phrase::of(T::ReadOnlyText, &parts));
    }

    /// Eject: writes back what is cached and unmounts the volume shown; another mounted one takes its place.
    pub(super) fn eject(&mut self, files: &mut Files) {
        let shown = files.mounted_volume().map(|(id, _)| String::from(id));
        let result = match shown {
            Some(id) => files.unmount_volume(&id),
            None => Ok(()),
        };
        if let Err(e) = result {
            let text = Phrase::with(T::WriteBackFailed, &[&format!("{e}")]);
            self.say(Phrase::new(T::EjectFailed), text);
        } else {
            trace::line("gui: explorer unmounted");
        }
        self.scroll = 0;
        self.refresh(files);
    }

    pub(super) fn click_side(&mut self, files: &mut Files, side: Rect, x: i32, y: i32) {
        match self.places.hit(side, self.mounted_name.as_deref(), x, y) {
            Some(Hit::ReadWrite) => self.places.read_write = !self.places.read_write,
            Some(Hit::Eject(_)) => self.eject(files),
            Some(Hit::Os(n)) => {
                let Some(system) = self.places.systems.get(n) else { return };
                let (drives, name) = (system.drives.clone(), system.name.clone());
                crate::files::installs::pick_system(&name);
                self.mount_system(files, &drives);
            }
            Some(Hit::Place(n)) => {
                let Some(place) = self.places.list.get(n) else { return };
                let (name, fs, refusal, encrypted) = (place.name.clone(), place.fs, place.refusal, place.encrypted);
                if self.mounted_name.as_deref() == Some(name.as_str()) {
                    self.path = String::from("/");
                    self.scroll = 0;
                    self.refresh(files);
                } else if encrypted == Some(false) {
                    self.ask_unlock(&name);
                } else if let Some(reason) = refusal {
                    let text = if reason.starts_with(fs) { String::from(reason) } else { format!("{fs}: {reason}") };
                    self.say(Phrase::with(T::CannotOpen, &[&name]), Phrase::plain(text));
                } else {
                    self.mount_place(files, &name);
                }
            }
            None => {}
        }
    }

    /// Mounts every drive of a system that is not mounted yet (the first one ends up shown, the others stay mounted in
    /// the background). A drive that is mounted already is left as it is.
    fn mount_system(&mut self, files: &mut Files, drives: &[String]) {
        let mounted: alloc::vec::Vec<String> = files.mounted_list().into_iter().map(|m| m.0).collect();
        for id in drives.iter().rev().filter(|d| !mounted.contains(d)) {
            files.keep_current();
            self.mount_place(files, id);
        }
    }

    /// Mounts a place: read-only unless the tick box is set (it counts for this one mount only).
    pub(super) fn mount_place(&mut self, files: &mut Files, name: &str) {
        if crate::session::require(crate::session::Right::Mount).is_err() {
            return self.say(Phrase::new(T::LoginRequired), Phrase::new(T::LoginToMount));
        }
        // the tick box counts for one mount only: the next foreign disk is read-only again
        let writable = core::mem::take(&mut self.places.read_write);
        // a volume mounted read-write in the background is shown as it is, not mounted again read-only
        if !writable && let Some(fs) = files.show_held_writable(name) {
            return self.show_mounted(files, name, fs, true);
        }
        let (mounted, gone) = files.keeping_points(name, |files| match writable {
            true => mount_writable(files, name),
            false => files.mount_volume(name, false).map_err(|e| e.message()),
        });
        match mounted.map_err(|e| with_gone(e, &gone)) {
            Ok(fs) => self.show_mounted(files, name, fs, writable),
            Err(e) => {
                self.refresh(files);
                self.say(Phrase::with(T::CannotMount, &[name]), Phrase::plain(e));
            }
        }
    }
}

impl Browser {
    /// The volume just mounted or switched to is listed from its root.
    fn show_mounted(&mut self, files: &mut Files, name: &str, fs: &str, writable: bool) {
        trace::line(&format!("gui: explorer mounted {name} {fs} {}", if writable { "rw" } else { "ro" }));
        self.path = String::from("/");
        self.scroll = 0;
        self.refresh(files);
    }
}

/// The message of a failed mount with the mount points that went with the volume.
fn with_gone(message: String, gone: &[String]) -> String {
    if gone.is_empty() { message } else { format!("{message}. No mount points any more: {}", gone.join(", ")) }
}

/// Mounts `name` read-write. The desktop's terminals get the desktop's volume read-only when they open, which
/// stands in the way: once refused, the terminals at their prompt are asked to let it go, and it is tried again.
fn mount_writable(files: &mut Files, name: &str) -> Result<&'static str, String> {
    match files.mount_volume(name, true) {
        Ok(fs) => Ok(fs),
        Err(e) if e.reason.contains("another console") && crate::shell::deskterm::let_go(name) => {
            files.mount_volume(name, true).map_err(|e| e.message())
        }
        Err(e) => Err(e.message()),
    }
}

/// The user asked for it: writes back the mounted volume, mounts it again read-write and returns its name. Only
/// a volume that is mounted read-only qualifies. If the new mount fails the volume is mounted read-only again.
/// `path` is what the user wants to change: it may be on another volume than the current one (a mount point).
pub(in crate::gui) fn remount_writable(files: &mut Files, path: &str) -> Result<String, String> {
    if let Some((id, _)) = files.volume_at(path).filter(|(id, _)| files.mounted_volume().is_none_or(|(m, _)| m != id)) {
        return Err(format!("This folder is on {id}, attached with mount. umount {id}, then mount {id} <path> -w."));
    }
    let Some((name, false)) = files.mounted_volume().map(|(name, writable)| (String::from(name), writable)) else {
        return Err(String::from("The volume is not mounted read-only."));
    };
    if crate::session::require(crate::session::Right::Mount).is_err() {
        return Err(String::from("Log in before mounting a volume."));
    }
    // mount_volume writes back and replaces the current volume; others mounted in the background stay
    let (mounted, gone) = files.keeping_points(&name, |files| {
        mount_writable(files, &name).inspect_err(|_| {
            let _ = files.mount_volume(&name, false);
        })
    });
    mounted.map(|_| name.clone()).map_err(|e| with_gone(e, &gone))
}
