//! What the start menu and the explorer ask of the desktop: open programs, leave, restart, shut down, show a
//! message. Kept apart from the window code in `mod.rs`.

use super::startmenu::Action;
use super::{App, Desktop, MAX_TERMINALS, MessageBox, Term, trace};
use crate::files::Files;
use crate::text;
use alloc::string::String;

impl Desktop<'_> {
    /// Back to the text console. The one place that ends the desktop (menu entry "Shell", the leave key).
    pub(super) fn leave_desktop(&mut self) {
        self.quit = true;
    }

    /// Shows a message box (and reports it for the tests).
    pub(super) fn notify(&mut self, title: &str, text: &str) {
        trace::line(&alloc::format!("gui: message {title}: {text}"));
        self.notice = Some(MessageBox::new(title, text));
    }

    /// Takes over a message the file explorer wants to show.
    pub(super) fn take_notice(&mut self) {
        if let Some((title, text)) = self.browser.notice.take() {
            self.notice = Some(MessageBox::new(&title, &text));
        }
    }

    /// Keys for the message box and the start menu. True if the key is used up.
    pub(super) fn menu_key(&mut self, c: char) -> bool {
        if self.notice.is_some() {
            if matches!(c, '\r' | '\n' | '\x1b' | ' ') {
                self.notice = None;
            }
            return true;
        }
        if c == text::MENU && !self.start.open {
            self.start.open_menu();
            return true;
        }
        if self.start.open {
            if let Some(action) = self.start.key(c) {
                self.start_action(action);
            }
            return true;
        }
        false
    }

    pub(super) fn start_action(&mut self, action: Action) {
        let opens_window = matches!(action, Action::Terminal | Action::NewTerminal | Action::Explorer);
        if opens_window && crate::session::require(crate::session::Right::Desktop).is_err() {
            self.notify("Login required", "Log in first.");
            return;
        }
        match action {
            Action::Terminal => self.open(App::Terminal(0)),
            Action::NewTerminal => {
                if self.terms.len() < MAX_TERMINALS {
                    let mut term = Term::new();
                    let scripted = !self.running && crate::autostart::wanted(crate::autostart::Which::Terminal);
                    if !scripted {
                        for c in "derp> ".chars() {
                            term.terminal.feed(c);
                        }
                    }
                    self.terms.push(term);
                    let n = self.terms.len() - 1;
                    self.open(App::Terminal(n));
                    if scripted {
                        self.start_autostart(n, false);
                    }
                } else {
                    self.notify("Terminals", "All four terminal windows are open.");
                }
            }
            Action::Explorer => self.open(App::Files),
            Action::Settings => self.open_settings(super::settings::Pg::Region),
            Action::Shell => self.leave_desktop(),
            Action::Restart => self.power("reboot"),
            Action::Shutdown => self.power("shutdown"),
        }
    }

    /// Writes back the mounted file system, then runs `reboot` or `shutdown` as the shell would.
    fn power(&mut self, command: &str) {
        if self.running {
            self.notify("Busy", "A command is still running. Wait until it has finished.");
            return;
        }
        // SAFETY: no command runs (`running` is false), so the desktop is the only user of `files`.
        let files: &mut Files = unsafe { &mut *self.files };
        if let Err(e) = files.unmount() {
            self.notify("Cannot write back", &alloc::format!("The changes on the volume could not be saved: {e}"));
            return;
        }
        trace::line(&alloc::format!("gui: power {command}"));
        self.start_command(String::from(command));
    }
}
