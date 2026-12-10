# mux: the terminal multiplexer

`mux` splits the screen of a text console into panes, like tmux (issue #55). Each pane runs a shell of its own.
Ctrl+B and one more key split, move, close or zoom panes and open or change windows. `d` detaches: the console shows
its own shell again and the panes keep running until `mux attach` shows them again.

![Three panes on console 1: ls on the left, cpus and tty on the right, the status line at the bottom](screenshots/mux.png)

## Commands

| Command | What it does |
|---|---|
| `mux` | shows this console's mux; starts one with one pane if there is none |
| `mux attach` | shows this console's mux again after a detach; fails if there is none |
| `mux ls` | the mux of every console: its windows and panes, their size, the focused pane (`*`), and whether a program runs |

A console has one mux. `mux` in a pane is refused. The shell that ran `mux` waits until the mux is detached or ends.

## Keys (Ctrl+B, then)

| Key | What it does |
|---|---|
| `%` or `\|` | split the focused pane side by side; the new pane on the right gets the focus |
| `"` or `-` | split the focused pane one above the other; the new pane below gets the focus |
| Left, Right, Up, Down | focus the neighbouring pane on that side |
| `o` | focus the next pane |
| `x` | close the focused pane: its programs end, its volume is unmounted |
| `z` | zoom: the focused pane gets the whole window; again to go back (a split or an arrow also goes back) |
| `c` | a new window with one pane |
| `n`, `p`, `0` to `9` | the next, the previous, or that window |
| `d` | detach |
| Ctrl+B | send Ctrl+B itself to the pane |
| any other key | the list of keys in the status line |

`exit` in a pane closes that pane. The window goes when its last pane is closed, and the mux ends with its last
window (`[mux ended]`). A pane is at least 10 columns and 2 rows: a split that would leave less is refused (the
status line says so). There are 12 panes at most on all consoles together.

## What a pane has of its own

A pane is a screen like a console (docs/consoles.md). It has its own picture, cursor, colours, 500-line scrollback,
keys, shell, history, variables, `$?`, script state, current folder, mounted volume, and foreground and background
programs. It shares the login of its console: `logout` on the console ends its mux (every pane's programs end, its volume and keys are let go); `logout` in a pane is refused. A volume mounted
read-write in one pane cannot be mounted in another pane or console.

- **Output stays inside the pane.** A pane draws only into its own picture, which has the size of its part of the
  screen. Long lines wrap and the pane scrolls within its rows. While the mux is on the screen, the rows a pane wrote
  are copied to its place, clipped to it. A program in a pane cannot reach another pane, the borders or the status
  line.
- **Size.** `console::rows()` and `cols()` give a pane's own size, so `edit`, `less`, `top` and Tab completion lay
  themselves out for the pane. Linux programs get the size with `ioctl(TIOCGWINSZ)` on standard input, output or
  error. It is the size at the time of the call, and no SIGWINCH is sent when it changes. Windows programs have no
  `GetConsoleScreenBufferInfo` in DerpOS yet.
- **Scrollback.** Shift+PgUp and Shift+PgDn scroll the focused pane, in its place. New output goes back to the live
  picture. Lines keep their text but not their colours.

## The screen

The borders between panes are lines; those around the focused pane are green. The status line at the bottom shows
the console (`[tty1]`), the windows (`0:shell*`, `*` is the current one and `Z` means zoomed), the focused pane
(`pane 2/3`) and the clock (local time).

When a pane changes size (a split, a close, a zoom, another display mode), its text is laid out again: the line of
the cursor stays, rows that no longer fit go into its scrollback. The mux notices a new screen size or orientation
on its own and lays its panes out again.

## Consoles, the desktop and the serial port

- Alt+F1 to Alt+F6 work as before. Back on a console with an attached mux, the keys go to its focused pane.
- The desktop starts only from a console itself, not from a pane. Back from the desktop, the mux is on the screen
  again.
- COM1 belongs to console 1. While console 1's mux is attached, the serial port types into its focused pane, and
  that pane's output is also sent to the serial port. This is how the regress harness drives it.
- A crash (red screen) in a pane is shown in that pane, on a console that is put on the screen. A detached pane shows
  it in the top left corner.

## Limits

- No copy mode, no renaming of windows, no resizing of single panes (a split always halves), and no sessions that
  move between consoles.
- A program that draws into video memory itself (DOS graphics, `doom`) draws over the whole screen.
- Every pane's shell runs while it is not shown. Its picture uses about 4 MiB at 1280x800 in the worst case.

## Where the code is

| Part | File |
|---|---|
| Pane pictures, clipping, the mux picture of a console, the status line and border painting | `kernel/src/console/pane.rs` |
| Panes as screens after the consoles (`SLOTS`), drawing a pane | `kernel/src/console/vt.rs`, `kernel/src/console/mod.rs` |
| The command, windows, attach and detach | `kernel/src/shell/mux/mod.rs` |
| The split tree, rectangles, arrow moves | `kernel/src/shell/mux/layout.rs` |
| Ctrl+B hook and the command queue | `kernel/src/shell/mux/keys.rs` |
| Pane shells and their slots | `kernel/src/shell/mux/panes.rs` |
| Borders and status line | `kernel/src/shell/mux/draw.rs` |
| TIOCGWINSZ | `kernel/src/process/tty.rs` |
| Regress group `mux` | `tools/derptool/src/regress/mux.rs` |
