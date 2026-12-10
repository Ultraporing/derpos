# edit, less and more

Full-screen text programs for the text console (issue #60). The console has no cursor addressing for programs, so
every key press draws the whole screen again (body, an inverse status line, a line for messages and questions) and
puts the cursor in place with `console::goto`. The shared drawing code is `kernel/src/shellcmd/textui.rs`.

All three highlight a file by its type (DerpScript, INI, JSON, Rust, C/C++, Markdown, shell); `edit` keeps the
colors while you type. `Display.Colors no` or `NO_COLOR` turns this off, see [highlight.md](highlight.md).

## edit \<file\>

A small editor in the style of nano. A file that does not exist is created by the first save ("new file").

| Key | Action |
|---|---|
| arrows, Home, End, PgUp, PgDn (Ctrl+A, Ctrl+E) | move |
| typing, Tab, Enter, Backspace, Delete | change the text (Enter splits the line) |
| Ctrl+S | save |
| Ctrl+O | Save As (type the name, Ctrl+U clears it; asks before replacing a file) |
| Ctrl+W | search forward, wrapping around; Enter on an empty line repeats the last search |
| Ctrl+G | the list of keys |
| Ctrl+X | exit; with unsaved changes: `y` saves, `n` discards, Esc cancels |

The status line shows the file name, `[modified]`, `[view only]`, the line and column and the number of lines.

- Limit: 1 MiB (bigger files are refused, and typing stops at the limit).
- A file that is not plain UTF-8 text (or holds control characters) opens `[view only]`; nothing changes it.
- CRLF files keep their line ends; a final newline is kept as it was (new files get one).
- A read-only volume is never written: Ctrl+S says `not saved: <volume> is mounted read-only (mount <volume> -w)`.
- The file is written whole by Ctrl+S (like `write`), so a crash in between is the file system's business.
- Needs the file right of a session (like every file command, `kernel/src/session/policy.rs`).

## less \<file\>, more \<file\>

Pagers. Space or PgDn: next page, `b` or PgUp: page back, arrows, `j`, `k` and Enter: one line, `g`/`G` (Home/End):
start and end, `/text` searches (also `n` for the next match), `q` or Ctrl+C ends. Long lines wrap. At the end of a
pipeline they show what came in: `ls | less`. `more` ends by itself when a key asks for more after the end was shown.
Files over 8 MiB are cut there (with a note). Control characters and bytes that are not UTF-8 show as U+FFFD, so a file
cannot write escape codes to the screen.

## Desktop terminals

A terminal window of the desktop has no cursor addressing (its output is a plain text stream), so `edit` refuses there
("needs the text console"); `less` and `more` print the whole text instead. Leave the desktop (Ctrl+Alt+Q) to use them.

## Tests

Regress group `text-edit`: keys are sent over the serial line (Ctrl+S is 0x13, cursor keys are ESC sequences), the
written files are checked with `sum`.
