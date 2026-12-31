//! A text of the desktop in two forms: as shown (the current language) and in English for the `gui:` trace lines,
//! which the regression tests read in every language.

use super::{Lang, T, tr, tr_in};
use alloc::string::String;

#[derive(Clone, Default, PartialEq)]
pub struct Phrase {
    pub shown: String,
    pub english: String,
}

impl Phrase {
    pub fn new(text: T) -> Phrase {
        Phrase { shown: String::from(tr(text)), english: String::from(tr_in(Lang::En, text)) }
    }

    /// Something that is the same in every language: a name, a number, a driver's message.
    pub fn plain(text: impl Into<String>) -> Phrase {
        let shown = text.into();
        Phrase { english: shown.clone(), shown }
    }

    /// The text with its `{}` replaced by the parts, in order.
    pub fn of(text: T, parts: &[Phrase]) -> Phrase {
        Phrase {
            shown: fill(tr(text), parts.iter().map(|p| p.shown.as_str())),
            english: fill(tr_in(Lang::En, text), parts.iter().map(|p| p.english.as_str())),
        }
    }

    /// `of` for parts that are the same in every language.
    pub fn with(text: T, parts: &[&str]) -> Phrase {
        Phrase {
            shown: fill(tr(text), parts.iter().copied()),
            english: fill(tr_in(Lang::En, text), parts.iter().copied()),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.shown.is_empty()
    }

    pub fn clear(&mut self) {
        *self = Phrase::default();
    }
}

/// Only the template's `{}` are replaced: a part that holds braces stays as it is.
fn fill<'a>(template: &str, mut parts: impl Iterator<Item = &'a str>) -> String {
    let mut pieces = template.split("{}");
    let mut out = String::from(pieces.next().unwrap_or(""));
    for piece in pieces {
        out.push_str(parts.next().unwrap_or(""));
        out.push_str(piece);
    }
    out
}

/// Checks: parts go in order, braces in a part stay, every German text has as many `{}` as the English one.
pub(super) fn selftest() -> bool {
    let holes = |lang, t| tr_in(lang, t).matches("{}").count();
    fill("{} to {}", ["a{}", "b"].into_iter()) == "a{} to b"
        && super::ALL.iter().all(|&t| holes(Lang::En, t) == holes(Lang::De, t))
}
