//! A command line split into arguments the way the Microsoft C runtime does it.

use alloc::string::String;
use alloc::vec::Vec;

/// The first argument is the program: a quoted or a bare word, backslashes are ordinary there.
pub(super) fn split(line: &str) -> Vec<String> {
    let line = line.trim_start_matches([' ', '\t']);
    let (program, rest) = match line.strip_prefix('"') {
        Some(quoted) => quoted.split_once('"').unwrap_or((quoted, "")),
        None => line.split_at(line.find([' ', '\t']).unwrap_or(line.len())),
    };
    let mut arguments = alloc::vec![String::from(program)];
    let mut chars = rest.chars().peekable();
    let (mut current, mut quoted, mut any) = (String::new(), false, false);
    while let Some(c) = chars.next() {
        match c {
            '\\' => {
                let mut count = 1;
                while chars.next_if_eq(&'\\').is_some() {
                    count += 1;
                }
                // backslashes count only before a quote: two for one, and an odd one makes the quote text
                let quote = chars.peek() == Some(&'"');
                current.extend(core::iter::repeat_n('\\', if quote { count / 2 } else { count }));
                if quote && count % 2 == 1 {
                    chars.next();
                    current.push('"');
                }
                any = true;
            }
            '"' => {
                if quoted && chars.next_if_eq(&'"').is_some() {
                    current.push('"');
                } else {
                    quoted = !quoted;
                }
                any = true;
            }
            ' ' | '\t' if !quoted => {
                if any {
                    arguments.push(core::mem::take(&mut current));
                    any = false;
                }
            }
            c => {
                current.push(c);
                any = true;
            }
        }
    }
    if any {
        arguments.push(current);
    }
    arguments
}

pub(super) fn selftest() -> bool {
    split(r#""C:\a b\x.exe" one "two three" fo\"ur "" five\"#)
        == [r"C:\a b\x.exe", "one", "two three", "fo\"ur", "", r"five\"]
        && split(r#"x.exe a\\"b c" d""e "f""g""#) == ["x.exe", r"a\b c", "de", "f\"g"]
}
