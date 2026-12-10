# Syntax highlighting and colored output

DerpOS colors its output like a Linux console does: `ls` by kind of entry, `grep` matches, the command line while
it is typed, and files by their type in `cat`, `less`, `more`, `edit` and the desktop text editor. Screenshots:
[highlight.png](screenshots/highlight.png) (text mode), [terminal-colors.png](screenshots/terminal-colors.png) (a desktop
terminal window), [text-editor-highlight.png](screenshots/text-editor-highlight.png) (the desktop editor with Markdown).

## Where colors appear

| Where | What is colored |
|---|---|
| `ls` | folders blue, symbolic links cyan, programs and scripts (`.ds .sh .exe .com .bat .elf .efi`) green, archives and images of disks (`.zip .tar .gz .7z .iso .img` ...) red, pictures (`.png .jpg .gif .bmp` ...) magenta |
| `grep` | each match in red (not with `-v` or `-c`, which show no matches) |
| command line | a command the shell knows (green), one it does not know (red), strings, `$variables`, `-options` |
| `cat <file>` | by file type (below) |
| `less`, `more`, `edit` | by file type; `edit` keeps the colors while you type |
| desktop text editor | by file type, darker colors for the white background |
| desktop terminal windows | `ls`, `grep` and `cat` colors (the command line itself stays plain there: a terminal window has no cursor addressing) |

The file type comes from the name: `.ds` (DerpScript), `.sh`, `.ini .conf .cfg .inf .toml` and `derpos.conf`
(INI style), `.json`, `.rs` (Rust), `.c .h .cpp .hpp .cc` (C and C++), `.md` (Markdown). Other files are plain.
`ls` decides by the name only: it does not open files to look for an ELF or MZ header (that would read every file
of a folder, from a disk that may be hostile).

## Only on the screen

Colors are a state of the console, never bytes in the text. What goes into a pipe or a file is exactly the plain
text: `ls | cat`, `ls > list.txt` and `grep x f | sort` carry no escape codes. The serial port gets plain text too.
In a desktop terminal window a color change travels from the kernel to the window as one character of the private
use area (U+E200 + color); the same characters coming from a file or a program are shown as U+FFFD, so a file can
neither forge a color nor send its text to another terminal window.

## Turning colors off

- `settings set Display.Colors no` (`colors` for short), `settings save` keeps it.
- The shell variable `NO_COLOR` (any value, as on https://no-color.org): `set NO_COLOR=1`; `unset NO_COLOR`
  brings the colors back.
- `settings set Display.ColorTheme high-contrast` uses only the bright colors and white text; `default` is the
  normal theme.

## How it works

`kernel/src/highlight/`: a tokenizer per language gives every character of a line a class (comment, keyword, type,
string, number, constant, function, variable, option, heading, key, section ...); `theme.rs` turns a class into one
of the sixteen colors of the text console. Lines are classified one at a time; a small state carries block comments,
strings that go on and Markdown code fences to the next line. At most 4096 characters of a line are looked at (the
rest stays plain), every step moves forward, and searches for a closing mark are remembered, so a hostile file costs
linear time per line. Control characters and bytes that are not UTF-8 are shown as U+FFFD as before; nothing of a
file reaches the screen as a control sequence. `edit` keeps the state at the start of each line and recomputes only
from a changed line to the end of the screen.

`selftest` checks every tokenizer, including unterminated strings and comments, lines three times the limit and
escape bytes; the regress group `highlight` counts colored pixels in screenshots (`ls` on the screen versus
`ls | cat`, `grep`, `less` of a `.ds` file, the command line, `NO_COLOR`, `Display.Colors no`).
