//! What the start menu and the explorer ask of the desktop: open programs, leave, restart, shut down, show a
//! message. Kept apart from the window code in `mod.rs`.

use super::startmenu::Action;
use super::{App, Desktop, MAX_TERMINALS, MessageBox, Term, Viewer, trace};
use crate::console;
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

    /// What follows a click in the file explorer: its message, the output of a mount, a file for the editor, a
    /// program to run.
    pub(super) fn after_browser(&mut self, viewer: Option<Viewer>) {
        self.take_notice();
        // mounting from the browser prints: keep it off the prompt line
        // and show the prompt and the typed text again
        let output = console::take_capture();
        if !output.is_empty() {
            let n = self.out;
            self.terms[n].terminal.feed('\n');
            self.feed(&output);
            // not via the console: serial has had its prompt already
            let line = self.terms[n].line.clone();
            for c in "derp> ".chars().chain(line.chars()) {
                self.terms[n].terminal.feed(c);
            }
        }
        if let Some(viewer) = viewer {
            self.show_viewer(viewer);
        }
        self.launch_program();
    }

    /// Shows a file in the editor window. Unsaved changes in the editor are never replaced: it asks first.
    fn show_viewer(&mut self, viewer: Viewer) {
        if self.viewer.as_ref().is_some_and(|v| v.modified) {
            self.open(App::Viewer);
            if let Some(old) = self.viewer.as_mut() {
                old.request_close();
            }
            self.notify("Unsaved changes", "Save or discard the changes in the editor, then open the file again.");
            return;
        }
        self.viewer = Some(viewer);
        self.open(App::Viewer);
    }

    /// Start menu "Text editor": an empty text without a name. An editor that is open is only brought forward.
    fn open_editor(&mut self) {
        if self.viewer.is_none() {
            self.viewer = Some(Viewer::untitled(self.browser.folder()));
            trace::line("gui: editor new text");
        }
        self.open(App::Viewer);
    }

    /// After a click or key in the editor: it may have asked to close, or changed files.
    pub(super) fn after_viewer(&mut self) {
        let Some(v) = self.viewer.as_mut() else { return };
        let (done, touched) = (v.done(), v.take_touched());
        if done {
            trace::line("gui: editor closed");
            self.viewer = None;
            self.windows.retain(|w| w.app != App::Viewer);
        }
        if touched || done {
            self.refresh_browser();
        }
    }

    /// Keys for the message box and the start menu. True if the key is used up.
    pub(super) fn menu_key(&mut self, c: char) -> bool {
        if self.browser.menu_open() && c == '\x1b' {
            self.browser.close_menu();
            return true;
        }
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
        let opens_window =
            matches!(action, Action::Terminal | Action::NewTerminal | Action::Explorer | Action::TaskManager);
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
            Action::TaskManager => self.open_task_manager(),
            Action::Editor => self.open_editor(),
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
