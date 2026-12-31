//! "Set alias..." and "Properties" of a volume in the places (docs/volumes.md): a small box takes the alias, the
//! same rules as the shell's `alias` (`Files::set_alias`: letters, digits, space, `_ . -`, at most 32, unique). An
//! empty alias removes it. The label on the disk is not touched (that is why it is "alias", not "rename"). The
//! settings are saved right away when the boot volume is free, else they wait for the next save.

use super::Browser;
use crate::files::Files;
use crate::gui::draw::{BLACK, Canvas, Rect, WHITE, button_row, button_width};
use crate::gui::theme;
use crate::gui::trace;
use crate::i18n::{Phrase, T, tr};
use crate::settings::volumes::MAX_NAME;
use alloc::format;
use alloc::string::String;

const WIDTH: i32 = 330;
const HEIGHT: i32 = 130;
const COLUMNS: i32 = 38;

pub(super) struct Dialog {
    volume: String, // the id
    title: String,  // what the volume is called now
    name: String,
    message: String,
}

fn frame(area: Rect) -> Rect {
    Rect::new(area.x + (area.w - WIDTH) / 2, area.y + (area.h - HEIGHT) / 3, WIDTH, HEIGHT)
}

/// Set and Cancel.
fn buttons(f: Rect) -> [Rect; 2] {
    let y = f.y + f.h - 28;
    let cancel = button_width(76, &[tr(T::Cancel)]);
    let ok = button_width(80, &[tr(T::Set)]);
    button_row(f.x + f.w - 14 - cancel - ok, y, [ok, cancel])
}

impl Browser {
    /// Opens the box for the alias of the place `id`.
    pub(super) fn ask_alias(&mut self, id: &str) {
        let Some(place) = self.places.list.iter().find(|p| p.name == id) else { return };
        let aliases = crate::files::names::aliases();
        let name = String::from(place.ident.alias(&aliases).unwrap_or(""));
        trace::line(&format!("gui: alias {id}: asked"));
        self.alias =
            Some(Dialog { volume: String::from(id), title: place.title.clone(), name, message: String::new() });
    }

    /// A key while the box is open: Enter sets the alias, Esc closes the box. Only the allowed characters are taken.
    pub(super) fn alias_key(&mut self, files: &mut Files, c: char) {
        let Some(d) = &mut self.alias else { return };
        match c {
            '\r' | '\n' => self.apply_alias(files),
            '\x1b' => {
                trace::line("gui: alias cancelled");
                self.alias = None;
            }
            '\x08' | '\x7F' => {
                d.name.pop();
            }
            c if (c.is_ascii_alphanumeric() || matches!(c, ' ' | '_' | '.' | '-'))
                && d.name.chars().count() < MAX_NAME =>
            {
                d.name.push(c)
            }
            _ => {}
        }
    }

    /// A click while the box is open: its buttons, anything else is ignored.
    pub(super) fn alias_click(&mut self, files: &mut Files, area: Rect, x: i32, y: i32) {
        let [ok, cancel] = buttons(frame(area));
        if ok.contains(x, y) {
            self.apply_alias(files);
        } else if cancel.contains(x, y) {
            trace::line("gui: alias cancelled");
            self.alias = None;
        }
    }

    fn apply_alias(&mut self, files: &mut Files) {
        let Some(d) = &mut self.alias else { return };
        let (volume, name) = (d.volume.clone(), String::from(d.name.trim()));
        let result = if crate::session::require(crate::session::Right::Config).is_err() {
            Err("log in to change aliases")
        } else if name.is_empty() {
            files.remove_alias(&volume).map(|_| ())
        } else {
            files.set_alias(&volume, &name).map(|_| ())
        };
        if let Err(e) = result {
            trace::line(&format!("gui: alias refused: {e}"));
            d.message = String::from(e);
            return;
        }
        self.alias = None;
        trace::line(&format!("gui: explorer alias {volume} = {name}"));
        // saved at once when nothing else holds the boot volume (two mounts of one volume would corrupt it)
        let saved =
            files.mounted_name().is_none() || !files.is_boot_mounted() && crate::settings::boot_partition().is_some();
        self.status = match saved.then(crate::settings::save_boot_volume) {
            Some(Ok(_)) => Phrase::new(T::AliasSaved),
            _ => Phrase::new(T::AliasNotSaved),
        };
        self.places.forget();
        let status = core::mem::take(&mut self.status);
        self.refresh(files);
        self.status = status;
    }

    /// Properties of a volume: its names, id, GUID, file system and size.
    pub(super) fn place_properties(&mut self, id: &str) {
        let Some(place) = self.places.list.iter().find(|p| p.name == id) else { return };
        let aliases = crate::files::names::aliases();
        let i = &place.ident;
        let or_none = |name: Option<&str>| name.map_or_else(|| Phrase::new(T::NoneText), Phrase::plain);
        let note = if i.boot {
            Phrase::new(T::BootVolume)
        } else if i.system {
            Phrase::new(T::SystemVolume)
        } else {
            Phrase::default()
        };
        let parts = [
            Phrase::plain(place.title.clone()),
            or_none(i.alias(&aliases)),
            or_none(i.label.as_deref()),
            Phrase::plain(i.id.clone()),
            i.guid.as_deref().map_or_else(|| Phrase::new(T::NotGpt), Phrase::plain),
            Phrase::plain(place.fs),
            Phrase::plain(format!("{}", place.mib)),
            Phrase::plain(format!("{}", place.kind)),
            note,
        ];
        let title = Phrase::with(T::PropertiesOf, &[&place.title]);
        self.say(title, Phrase::of(T::VolumeText, &parts));
    }

    pub(super) fn draw_alias(&self, canvas: &mut Canvas, area: Rect) {
        let Some(d) = &self.alias else { return };
        let f = frame(area);
        canvas.fill(Rect::new(f.x + 4, f.y + 4, f.w, f.h), 0x303030);
        canvas.fill(f, theme::palette().window);
        canvas.frame(f, 0x202020);
        canvas.fill(Rect::new(f.x + 2, f.y + 2, f.w - 4, 20), theme::palette().title_active);
        canvas.label(f.x + 8, f.y + 4, &Phrase::with(T::AliasFor, &[&d.title, &d.volume]).shown, COLUMNS, WHITE);
        canvas.label(f.x + 12, f.y + 28, tr(T::AliasField), COLUMNS, BLACK);
        let field = Rect::new(f.x + 12, f.y + 46, f.w - 24, 20);
        canvas.fill(field, WHITE);
        canvas.frame(field, 0x2060C0);
        canvas.label(field.x + 4, field.y + 2, &d.name, COLUMNS, BLACK);
        let shown = d.name.chars().count().min(COLUMNS as usize - 2) as i32;
        canvas.fill(Rect::new(field.x + 4 + shown * 8, field.y + 3, 1, 14), BLACK);
        if !d.message.is_empty() {
            canvas.label(f.x + 12, f.y + 72, &d.message, COLUMNS, 0xA02020);
        }
        let [ok, cancel] = buttons(f);
        canvas.button(ok, tr(T::Set), theme::palette().button);
        canvas.button(cancel, tr(T::Cancel), theme::palette().button);
    }
}
