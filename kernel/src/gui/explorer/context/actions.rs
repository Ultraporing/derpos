//! What the entries of the right-click menu do once chosen: open, properties, new file or folder, remount, the
//! confirmed change of a boot file.

use super::super::{Browser, numbered, type_name};
use super::Pending;
use crate::files::Files;
use crate::fs::{DirEntry, Kind};
use crate::gui::trace;
use crate::gui::viewer::{VIEW_LIMIT, Viewer};
use crate::i18n::{Phrase, T};
use alloc::format;
use alloc::string::String;

impl Browser {
    pub(super) fn open_file(&mut self, files: &mut Files, e: &DirEntry, path: &str, view_only: bool) -> Option<Viewer> {
        if e.size > VIEW_LIMIT {
            self.status = Phrase::new(T::TooLarge);
            return None;
        }
        match files.read(path) {
            Ok(data) => {
                let mut viewer = Viewer::new(e.name.clone(), String::from(path), &data);
                if view_only {
                    viewer.lock();
                }
                Some(viewer)
            }
            Err(error) => {
                self.status = Phrase::with(T::ErrorOf, &[error]);
                None
            }
        }
    }

    pub(super) fn properties(&mut self, files: &mut Files, e: &DirEntry, path: &str) {
        let size = match e.kind {
            Kind::Directory => match files.list_dir(path) {
                Ok(list) => {
                    let entries = list.iter().filter(|x| x.name != "." && x.name != "..").count();
                    Phrase::with(T::Entries, &[&format!("{entries}")])
                }
                Err(_) => Phrase::new(T::Unknown),
            },
            Kind::File => Phrase::with(T::Bytes, &[&format!("{}", e.size)]),
            Kind::Symlink(_) => Phrase::new(T::ALink),
        };
        let id = self.mounted_name.clone().unwrap_or_default();
        let shown = files.display_name(&id);
        let volume = if shown == id { id } else { format!("{shown} {id}") };
        let access = Phrase::new(if self.writable { T::ReadWrite } else { T::ReadOnly });
        let parts = [
            Phrase::plain(e.name.clone()),
            Phrase::new(type_name(e)),
            size,
            Phrase::plain(path),
            Phrase::plain(volume),
            access,
        ];
        self.say(Phrase::new(T::Properties), Phrase::of(T::PropertiesText, &parts));
    }

    fn unique(&self, files: &mut Files, name: &str, numbered_name: bool) -> String {
        let mut candidate = String::from(name);
        let mut n = 1;
        while files.exists(&self.entry_path(&candidate)) {
            n += 1;
            candidate = if numbered_name { numbered(name, n) } else { format!("{name}{n}") };
        }
        candidate
    }

    pub(super) fn new_folder(&mut self, files: &mut Files) {
        if !self.writable {
            return self.read_only_notice();
        }
        let name = self.unique(files, "NewDir", false);
        let result = files.make_dir(&self.entry_path(&name));
        self.refresh(files);
        self.status = match &result {
            Ok(()) => Phrase::with(T::Created, &[&name]),
            Err(e) => Phrase::with(T::ErrorOf, &[e]),
        };
        trace::line(&format!("gui: context new folder {name}: {}", self.status.english));
    }

    /// Creates an empty file and opens it in the editor.
    pub(super) fn new_file(&mut self, files: &mut Files) -> Option<Viewer> {
        if !self.writable {
            self.read_only_notice();
            return None;
        }
        let name = self.unique(files, "New.txt", true);
        let path = self.entry_path(&name);
        let result = files.write(&path, b"");
        self.refresh(files);
        match result {
            Ok(()) => {
                self.status = Phrase::with(T::Created, &[&name]);
                trace::line(&format!("gui: context new file {name}"));
                Some(Viewer::new(name, path, b""))
            }
            Err(e) => {
                self.status = Phrase::with(T::ErrorOf, &[e]);
                None
            }
        }
    }

    /// The user confirmed: unmount (writes back) and mount the same volume read-write.
    pub(super) fn remount(&mut self, files: &mut Files) {
        match super::super::mounts::remount_writable(files, &self.path) {
            Ok(name) => trace::line(&format!("gui: explorer remounted {name} rw")),
            Err(e) => self.say(Phrase::new(T::CannotRemount), Phrase::plain(e)),
        }
        self.refresh(files);
    }

    /// The user confirmed: the waiting change is done with the guard open.
    pub(super) fn change_boot_file(&mut self, files: &mut Files) {
        let Some(pending) = self.pending.take() else { return };
        let result = files.forced(|f| match &pending {
            Pending::Remove(path) => f.remove_all(path),
            Pending::Move(from, to) => f.move_any(from, to),
            Pending::Copy(from, to) => f.copy_spot(from, to),
        });
        self.refresh(files);
        self.status = match result {
            Ok(()) => Phrase::new(T::BootChanged),
            Err(e) => Phrase::with(T::ErrorOf, &[e]),
        };
        trace::line(&format!("gui: explorer boot file: {}", self.status.english));
    }
}
