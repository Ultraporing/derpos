//! Asking for a password at the text console: nothing is echoed, nothing goes into the history, the text is kept
//! only in a `Secret`. The desktop's terminal windows cannot do this (their keys do not reach a running command);
//! there the login screen is used.

use super::secret::Secret;
use crate::files::Files;
use crate::input;
use crate::{console, print, process, shell, task, text};
use alloc::boxed::Box;

/// `Some` with the password after Enter; `None` if the user gave up with Ctrl+C or Esc.
pub fn read(prompt: &str, files: &mut Files) -> Option<Box<Secret>> {
    print!("{prompt}");
    let mut secret = Secret::new();
    let result = loop {
        let Some(c) = input::next_char(input::console_target()) else {
            shell::serve_background(files);
            task::wait(process::background_key(), 1);
            continue;
        };
        match c {
            '\r' | '\n' => break Some(()),
            '\x03' | '\x1b' => break None,
            '\x08' | '\x7F' => secret.pop(),
            c if c.is_control() || ('\u{E000}'..='\u{F8FF}').contains(&c) || c == text::MENU => {}
            c => {
                secret.push(c);
            }
        }
    };
    console::put('\n');
    result.map(|()| secret)
}

/// True if prompts cannot work here (a terminal window of the desktop).
pub fn unavailable() -> bool {
    crate::gui::active()
}
