//! Unlocking a LUKS or BitLocker volume from the explorer: a click on a locked volume (or "Unlock..." in its menu) asks for the
//! passphrase in a small box. The passphrase lives only in a `Secret`, is shown as stars, never goes to the trace
//! and is wiped right after the try. The check is `Files::unlock_volume`, the same as the shell's `unlock`
//! (duress check after a refused passphrase). Then the decrypted view is mounted like any volume: read-only unless
//! "Mount read-write" is ticked. "Lock" in the volume's menu unmounts it and forgets the key. For a BitLocker
//! startup key, the path of the `.BEK` file on a mounted volume is typed into the same box.

use super::Browser;
use crate::files::Files;
use crate::gui::caption::{self, Glyph};
use crate::gui::draw::{BLACK, Canvas, Rect, WHITE, button_row, button_width};
use crate::gui::theme;
use crate::gui::trace;
use crate::i18n::{Phrase, T, tr};
use crate::session::secret::Secret;
use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;

const WIDTH: i32 = 330;
const HEIGHT: i32 = 130;
const COLUMNS: i32 = 38;

pub(super) struct Dialog {
    volume: String,
    password: Box<Secret>,
    message: String,
}

fn frame(area: Rect) -> Rect {
    Rect::new(area.x + (area.w - WIDTH) / 2, area.y + (area.h - HEIGHT) / 3, WIDTH, HEIGHT)
}

/// The title bar's cross.
fn close(f: Rect) -> Rect {
    Rect::new(f.x + f.w - 21, f.y + 3, caption::SIZE, caption::SIZE)
}

/// Unlock and Cancel.
fn buttons(f: Rect) -> [Rect; 2] {
    let y = f.y + f.h - 28;
    let cancel = button_width(76, &[tr(T::Cancel)]);
    let ok = button_width(80, &[tr(T::Unlock)]);
    button_row(f.x + f.w - 14 - cancel - ok, y, [ok, cancel])
}

impl Browser {
    pub fn is_unlocking(&self) -> bool {
        self.unlock.is_some()
    }

    /// Closes the passphrase box (its `Secret` is wiped as it is dropped).
    pub fn cancel_unlock(&mut self) {
        self.unlock = None;
    }

    /// Asks for the passphrase of `volume`.
    pub(super) fn ask_unlock(&mut self, volume: &str) {
        if crate::session::require(crate::session::Right::Mount).is_err() {
            return self.say(Phrase::new(T::LoginRequired), Phrase::new(T::LoginToUnlock));
        }
        trace::line(&format!("gui: unlock {volume}: passphrase asked"));
        self.unlock = Some(Dialog { volume: String::from(volume), password: Secret::new(), message: String::new() });
    }

    /// A key while the box is open: Enter tries the passphrase, Esc closes the box.
    pub(super) fn unlock_key(&mut self, files: &mut Files, c: char) {
        let Some(d) = &mut self.unlock else { return };
        match c {
            '\r' | '\n' => self.try_unlock(files),
            '\x1b' => {
                trace::line("gui: unlock cancelled");
                self.unlock = None;
            }
            '\x08' | '\x7F' => d.password.pop(),
            c if c.is_control() || ('\u{E000}'..='\u{F8FF}').contains(&c) => {}
            c => {
                d.password.push(c);
            }
        }
    }

    /// A click while the box is open: its buttons, anything else is ignored.
    pub(super) fn unlock_click(&mut self, files: &mut Files, area: Rect, x: i32, y: i32) {
        let [ok, cancel] = buttons(frame(area));
        if ok.contains(x, y) {
            self.try_unlock(files);
        } else if cancel.contains(x, y) || close(frame(area)).contains(x, y) {
            trace::line("gui: unlock cancelled");
            self.unlock = None;
        }
    }

    fn try_unlock(&mut self, files: &mut Files) {
        let Some(d) = &mut self.unlock else { return };
        let volume = d.volume.clone();
        // the typed passphrase is wiped as soon as it was tried, whatever the outcome
        let password = core::mem::replace(&mut d.password, Secret::new());
        let result = files.unlock_volume(&volume, &password);
        drop(password);
        match result {
            Ok(_) => {
                self.unlock = None;
                trace::line(&format!("gui: explorer unlocked {volume}"));
                self.places.forget();
                self.places.probe(crate::files::volumes_generation(), || (files.places(), files.systems()));
                self.mount_place(files, &volume);
            }
            Err(e) => {
                trace::line(&format!("gui: unlock refused: {e}"));
                d.message = String::from(e);
            }
        }
    }

    /// Unmounts the volume if it is mounted and forgets its key.
    pub(super) fn lock_place(&mut self, files: &mut Files, volume: &str) {
        match files.lock_volume(volume) {
            Ok(()) => trace::line(&format!("gui: explorer locked {volume}")),
            Err(e) => self.say(Phrase::new(T::CannotLock), Phrase::plain(format!("{volume}: {e}"))),
        }
        self.places.forget();
        self.scroll = 0;
        self.refresh(files);
    }

    pub(super) fn draw_unlock(&self, canvas: &mut Canvas, area: Rect) {
        let Some(d) = &self.unlock else { return };
        let f = frame(area);
        canvas.fill(Rect::new(f.x + 4, f.y + 4, f.w, f.h), 0x303030);
        canvas.fill(f, theme::palette().window);
        canvas.frame(f, 0x202020);
        canvas.fill(Rect::new(f.x + 2, f.y + 2, f.w - 4, 20), theme::palette().title_active);
        canvas.label(f.x + 8, f.y + 4, &Phrase::with(T::UnlockTitle, &[&d.volume]).shown, COLUMNS, WHITE);
        caption::button(canvas, close(f), Glyph::Close, crate::gui::theme::palette().close);
        canvas.label(f.x + 12, f.y + 28, tr(T::Passphrase), COLUMNS, BLACK);
        let field = Rect::new(f.x + 12, f.y + 46, f.w - 24, 20);
        canvas.fill(field, WHITE);
        canvas.frame(field, 0x2060C0);
        let shown = d.password.char_count().min(COLUMNS as usize - 2);
        let stars: String = (0..shown).map(|_| '*').collect();
        canvas.label(field.x + 4, field.y + 2, &stars, COLUMNS, BLACK);
        canvas.fill(Rect::new(field.x + 4 + shown as i32 * 8, field.y + 3, 1, 14), BLACK);
        if !d.message.is_empty() {
            canvas.label(f.x + 12, f.y + 72, &d.message, COLUMNS, 0xA02020);
        }
        let [ok, cancel] = buttons(f);
        canvas.button(ok, tr(T::Unlock), theme::palette().button);
        canvas.button(cancel, tr(T::Cancel), theme::palette().button);
    }
}
