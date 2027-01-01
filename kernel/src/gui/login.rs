//! The login screen: while the DerpOS login is on and nobody is logged in, it covers the whole desktop (a `logout`
//! in a terminal window, or an account made while the desktop runs, brings it up). A user name field and a
//! password field; the password is held in a `Secret` and shown as stars. It does not depend on other widgets.

use super::draw::{BLACK, Canvas, Rect, WHITE};
use super::{Desktop, trace};
use crate::session::{self, secret::Secret};
use crate::text;
use alloc::boxed::Box;
use alloc::string::String;

const WIDTH: i32 = 380;
const HEIGHT: i32 = 200;
const COLUMNS: i32 = 30;

pub struct LoginScreen {
    name: String,
    password: Box<Secret>,
    /// 0: user name, 1: password
    field: usize,
    message: String,
}

impl LoginScreen {
    pub fn new() -> LoginScreen {
        LoginScreen { name: String::new(), password: Secret::new(), field: 0, message: String::new() }
    }

    fn frame(screen: (i32, i32)) -> Rect {
        Rect::new((screen.0 - WIDTH) / 2, (screen.1 - HEIGHT) / 3, WIDTH, HEIGHT)
    }

    /// A key. True when the login worked.
    pub fn key(&mut self, c: char) -> bool {
        match c {
            '\t' | text::DOWN | text::UP => self.field ^= 1,
            '\r' | '\n' if self.field == 0 => self.field = 1,
            '\r' | '\n' => return self.submit(),
            '\x1b' => {
                self.name.clear();
                self.password = Secret::new();
                self.field = 0;
            }
            '\x08' | '\x7F' => {
                if self.field == 0 {
                    self.name.pop();
                } else {
                    self.password.pop();
                }
            }
            c if c.is_control() || ('\u{E000}'..='\u{F8FF}').contains(&c) => {}
            c if self.field == 0 => {
                if self.name.chars().count() < session::store::MAX_NAME {
                    self.name.push(c);
                }
            }
            c => {
                self.password.push(c);
            }
        }
        false
    }

    fn submit(&mut self) -> bool {
        let result = session::login(&self.name, &self.password);
        self.password = Secret::new(); // the old one is wiped as it is dropped
        match result {
            Ok(()) => true,
            Err(e) => {
                trace::line(&alloc::format!("gui: login refused: {e}"));
                self.message = alloc::format!("{e}");
                self.field = 1;
                false
            }
        }
    }

    pub fn draw(&self, canvas: &mut Canvas) {
        let (width, height) = (canvas.width, canvas.height);
        canvas.fill(Rect::new(0, 0, width, height), 0x1A3A52);
        let f = Self::frame((width, height));
        canvas.fill(Rect::new(f.x + 4, f.y + 4, f.w, f.h), 0x101820);
        canvas.fill(f, 0xC0C0C0);
        canvas.frame(f, 0x202020);
        canvas.fill(Rect::new(f.x + 2, f.y + 2, f.w - 4, 22), 0x1C3F94);
        canvas.label(f.x + 8, f.y + 5, "DerpOS login", COLUMNS, WHITE);
        let stars: String = (0..self.password.char_count()).map(|_| '*').collect();
        for (n, (label, value)) in [("User name", self.name.as_str()), ("Password", stars.as_str())].iter().enumerate()
        {
            let y = f.y + 40 + n as i32 * 44;
            canvas.label(f.x + 16, y, label, COLUMNS, BLACK);
            let field = Rect::new(f.x + 16, y + 18, f.w - 32, 20);
            canvas.fill(field, WHITE);
            canvas.frame(field, if self.field == n { 0x2060C0 } else { 0x808080 });
            canvas.label(field.x + 4, field.y + 2, value, COLUMNS, BLACK);
            if self.field == n {
                let caret = field.x + 4 + value.chars().count().min(COLUMNS as usize - 1) as i32 * 8;
                canvas.fill(Rect::new(caret, field.y + 3, 1, 14), BLACK);
            }
        }
        if self.message.is_empty() {
            canvas.label(f.x + 16, f.y + f.h - 36, "Enter: next field / log in   Tab: switch", COLUMNS + 6, 0x404040);
        } else {
            canvas.label(f.x + 16, f.y + f.h - 36, &self.message, COLUMNS + 6, 0xA02020);
        }
    }
}

impl Desktop<'_> {
    /// Shows or removes the login screen according to the session. Called every round of the desktop loop.
    pub(super) fn sync_login(&mut self) {
        let needed = session::needs_login();
        if needed && self.login.is_none() {
            self.login = Some(LoginScreen::new());
            // nothing of the closed session stays on the screen
            self.viewer = None;
            self.browser.cancel_unlock(); // a half-typed passphrase is wiped, not left for the next user
            self.windows.retain(|w| w.app != super::App::Viewer);
            self.start.open = false;
            self.pasting = None;
            // the terminals' shells of the closed session end (programs, volumes); the windows get new ones after
            // the next login. The desktop's own volume is locked as a logout in a text console does.
            self.end_terminals();
            if !self.running {
                // SAFETY: no command of the desktop runs, so nothing else uses `files`
                if let Err(e) = unsafe { &mut *self.files }.lock() {
                    trace::line(&alloc::format!("gui: logout: could not write back the volume: {e}"));
                }
            }
            trace::line("gui: login screen shown");
        } else if !needed && self.login.is_some() {
            self.login = None;
            self.refresh_browser();
            trace::line("gui: login screen closed");
        }
    }

    /// A key for the login screen.
    pub(super) fn login_key(&mut self, c: char) {
        if self.login.as_mut().is_some_and(|l| l.key(c)) {
            trace::line("gui: login ok");
            if !self.running {
                // SAFETY: no command is running, so nothing else uses `files`
                let files = unsafe { &mut *self.files };
                files.mount_at_start();
            }
            self.sync_login();
        }
    }
}
