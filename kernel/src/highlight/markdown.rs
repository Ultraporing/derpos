//! Markdown: headings, code fences (carried from line to line), quotes, list markers, `inline code`, emphasis
//! and links.

use super::clike::starts;
use super::{Class, FENCE, State};

/// The inline parts of a line from `at`: code spans, `**strong**`/`*emphasis*`/`_emphasis_`, `[links](url)`.
/// Where each closing mark was found last is kept (searches only go forward), so a line costs linear time.
fn inline(line: &[char], out: &mut [Class], mut at: usize) {
    const MARKS: [char; 5] = ['`', '*', '_', ']', ')'];
    let mut seen = [0usize; MARKS.len()]; // the next one at or after the last search start; len: none
    let mut searched = [0usize; MARKS.len()];
    while at < line.len() {
        let c = line[at];
        let mut close = |from: usize, mark: char| {
            let slot = MARKS.iter().position(|&m| m == mark).unwrap_or(0);
            if searched[slot] == 0 || seen[slot] < from {
                let start = from.max(searched[slot]);
                seen[slot] = (start..line.len()).find(|&k| line[k] == mark).unwrap_or(line.len());
                searched[slot] = seen[slot].max(from) + 1;
            }
            (seen[slot] < line.len()).then_some(seen[slot])
        };
        at = match c {
            '`' => match close(at + 1, '`') {
                Some(end) => {
                    out[at..=end].fill(Class::Code);
                    end + 1
                }
                None => at + 1,
            },
            '*' | '_' if line.get(at + 1).is_some_and(|n| !n.is_whitespace()) => {
                let double = line.get(at + 1) == Some(&c);
                let from = at + 1 + double as usize;
                match close(from, c).filter(|&end| end > from) {
                    Some(end) => {
                        let end = (end + double as usize).min(line.len() - 1);
                        out[at..=end].fill(Class::Emphasis);
                        end + 1
                    }
                    None => from,
                }
            }
            '[' => match close(at + 1, ']') {
                Some(end) if line.get(end + 1) == Some(&'(') => {
                    let url_end = close(end + 2, ')').unwrap_or(line.len() - 1);
                    out[at..=url_end].fill(Class::Link);
                    url_end + 1
                }
                _ => at + 1,
            },
            _ => at + 1,
        };
    }
}

/// One line of Markdown.
pub fn line(state: &mut State, line: &[char], out: &mut [Class]) {
    let first = line.iter().position(|c| *c != ' ').unwrap_or(line.len());
    let fence = starts(line, first, "```") || starts(line, first, "~~~");
    if state.kind == FENCE {
        out.fill(Class::Code);
        if fence {
            *state = State::default();
        }
        return;
    }
    *state = State::default();
    if fence {
        out.fill(Class::Code);
        *state = State { kind: FENCE, n: 0 };
        return;
    }
    let Some(&c) = line.get(first) else { return };
    let hashes = line[first..].iter().take_while(|&&h| h == '#').count();
    if hashes > 0 && hashes <= 6 && line.get(first + hashes).is_none_or(|n| *n == ' ') {
        out[first..].fill(Class::Heading);
    } else if c == '>' {
        out[first..].fill(Class::Comment);
    } else if first >= 4 {
        out[first..].fill(Class::Code); // an indented code block
    } else {
        let digits = line[first..].iter().take_while(|d| d.is_ascii_digit()).count();
        let marker = if matches!(c, '-' | '*' | '+') && line.get(first + 1) == Some(&' ') {
            1
        } else if digits > 0 && matches!(line.get(first + digits), Some('.' | ')')) {
            digits + 1
        } else {
            0
        };
        out[first..first + marker].fill(Class::Keyword);
        inline(line, out, first + marker);
    }
}
