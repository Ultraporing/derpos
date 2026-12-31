# Virtual consoles

DerpOS has up to six text consoles, like the virtual terminals of Linux (issue #54). Each one is a shell of its own
with its own screen. Only one console is on the screen at a time. The others keep running, and their output is
kept until you switch back.

![Console 2: its own prompt, a variable of its own and the `tty` list](screenshots/consoles.png)

## Switching

| Keys or command | What it does |
|---|---|
| Alt+F1 ... Alt+F6 | put console 1 ... 6 on the screen (text mode only) |
| Ctrl+Alt+F1 ... Ctrl+Alt+F6 | the same, for Linux muscle memory |
| `chvt <1-6>` | the same from the shell or a script |
| `tty` | this console's number, which console is on the screen, and for every started console: who is logged in, whether a program runs in the foreground, programs in the background; the length of the scrollback |
| `who` | who is logged in on which console (needs a login when the login is on) |
| Shift+PgUp, Shift+PgDn | scroll back through the lines that went off the top (500 lines per console); new output goes back to the live screen |

A console starts the first time it is shown. A new console has an empty screen and a fresh shell. Nothing is
mounted there, and it starts in `/`.

The desktop owns the screen while it runs. Alt+Fn and Ctrl+Alt+Fn keep their desktop meanings there (Alt+F4 closes
a window), and `chvt` refuses. `gui` starts the desktop only from the console on the screen. Ctrl+Alt+Q returns to
that console. Every terminal window of the desktop has a screen and shell of its own from the same slots as the mux
panes; see [terminals.md](terminals.md).

## What each console has of its own

- **Screen:** its own picture, cursor, colours and scrollback. While it is not on the screen its output is drawn into
  its own picture in memory and shown on the switch. Pipes and `>` collect only their own console's output.
- **Input:** its own queue of keys (`input` lists `console 2` and so on). Keys go only to the console on the screen.
  Ctrl+C and Ctrl+Alt+Del act on the foreground program of that console.
- **Shell:** its own command history, variables (`set`, `$NAME`), `$?`, script state (Ctrl+C stops only the
  script of the console you type on) and foreground program.
- **Files:** its own current folder and its own mounted volume. Two drivers writing one volume would destroy it, so
  a volume mounted read-write on one console cannot be mounted on another. A volume mounted anywhere cannot be
  mounted read-write on another console. Read-only mounts on several consoles at once are allowed. The drives of `dos -a`/`-d` hold a claim as a read-only mount does.
- **Login:** `login` and `logout` hold for their own console. A login on console 1 does not open console 2, and a
  logout or a locked console leaves the others as they are. `logout` ends only the programs started on that console.
  Removing an account logs it out everywhere. The backoff after wrong passwords is shared by all consoles, so
  switching consoles gives no extra tries.
- **Background programs** (`run file &`): `ps`, `kill` and `top` show and act on the programs of their own console
  only. A program's file requests are answered by the shell of the console that started it, with that console's
  files.

The duress wipe (docs/security.md) reaches every console. Every shell lets its volumes go and clears its screen and
scrollback. History and variables of all consoles are forgotten.

## The serial port

COM1 belongs to console 1. Output of consoles 2 to 6 is not mirrored there, and keys from the serial line always go
to console 1, whichever console is on the screen. The regress harness and serial terminals therefore always see
console 1. While the desktop runs, serial keys follow the desktop's focus as before. A crash (red screen) is printed
on the serial port from any console, and its console is put on the screen.

## Limits

- A program that draws into video memory itself (DOS graphics, `doom`) keeps doing so when you switch away. Switch
  only from the text prompt or after it ends.
- Scrollback lines are kept as text: their colours are not kept.
- Six consoles; each started one holds a copy of the screen in memory (about 4 MiB at 1280x800).

## Where the code is

| Part | File |
|---|---|
| A console per thread (`task::console`, inherited at spawn, read without a lock) | `kernel/src/task.rs`, `kernel/src/task/spawn.rs`, `kernel/src/task/switch.rs` |
| Screens, switching, scrollback | `kernel/src/console/mod.rs`, `kernel/src/console/vt.rs`, `kernel/src/console/api.rs` |
| Input targets of the consoles, serial routing, Alt+Fn and Shift+PgUp hooks | `kernel/src/input/target.rs`, `kernel/src/input/mod.rs`, `kernel/src/input/builtin.rs` |
| A shell per console, `chvt`, `tty`, `who` | `kernel/src/shell/vt.rs`, `kernel/src/shell/line.rs` |
| Mount claims between consoles | `kernel/src/files/claims.rs` |
| Login per console | `kernel/src/session/mod.rs` |
| Regress group `consoles` | `tools/derptool/src/regress/consoles.rs` |

A console can also be split into panes with shells of their own: see [docs/mux.md](mux.md).
