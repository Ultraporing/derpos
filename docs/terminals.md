# Desktop terminal windows

Every terminal window of the desktop (`gui`) is a screen of its own with its own shell, like a text console
([consoles.md](consoles.md)) or a pane of the multiplexer ([mux.md](mux.md)). Issue #24.

## What a terminal window has of its own

- a shell thread that edits the line (history with Up/Down, Tab completion) and runs the commands
- a key queue, so the keys typed into the window go to that shell or to the program it runs
- variables, `$?`, the script state and its own Ctrl+C request
- a command history
- its own `Files`: current folder and mounted volumes, and with them its own mount claims
- its foreground program and its background programs (`run x &`, `ps`, `kill`)

So built-in commands (`bench`, `sleep`, a script loop) run side by side in several terminal windows; the desktop
and the other windows stay usable meanwhile. The file explorer is never blocked by a terminal.

Up to six terminal windows can be open (start menu "Terminal" and "New terminal"). Their screens come from the same
twelve slots after the six consoles as the panes of `mux` (`console::SLOTS`): when all are in use, "New terminal"
says so in a message box ("No terminal can open: every screen is in use by terminal windows and mux panes"); with
six windows open it says "All 6 terminal windows are open".

## Output and keys

A terminal's screen has no picture. What its shell and its programs print is collected as text (with the colour marks
of `ls`, `grep` and the prompt) and the desktop takes it into that window only, so the output of two terminals never
mixes. On console 1 it also goes to the serial port, as the desktop's own output does. `cols`, `rows` and a Linux
program's `TIOCGWINSZ` give the window's size in characters; resizing the window tells the screen.

At the prompt the desktop hands the typed characters to the terminal's shell. While a program of the shell runs in
the foreground, the keys (and the serial port's) go straight to the terminal's screen, so the program sees every key
event. Ctrl+C goes to the terminal it was typed in only: it interrupts its foreground program, else stops its running
script, else gives up the line.

## Files: which volume a terminal and the explorer use

- The **explorer** and the desktop's own work (Restart, Shut down, `gui.ds`, scripts started with Run in the explorer)
  use the `Files` of the console the desktop was started on. A program opened in the explorer runs in the terminal
  window on top, on a thread of its own; its file requests are answered with the explorer's files.
- A **terminal** has its own `Files` with its own current folder. When it opens it shares the volume the explorer
  has mounted now as its current volume: the same driver and cache, and the same mount mode
  (`kernel/src/files/shared.rs`). So `mount d0p1 -w` in text mode, then `gui`, and every terminal can read and
  write d0p1 (`run winstd.exe gui`, `write`, `cp`); what one terminal writes, the others and the explorer see at
  once. There is still one driver and one claim for the volume, held by the desktop's console. Each file system call
  takes that volume's own lock, so terminals and the explorer take turns on it; other volumes are not held up.
  The desktop's mount points and the volumes that sit there are shared the same way (`docs/volumes.md`), as they are
  when the terminal opens.
- `umount` (or closing the window) in a terminal only lets go of its share: it writes back what is cached and the
  volume stays mounted for the explorer and the other terminals. When the explorer unmounts, ejects or remounts the
  volume, or opens another place (which unmounts the current volume), it is gone from the terminals too: their next
  file access says `d0p1: unmounted by the desktop`, and they can mount it (or another volume) themselves.
- A volume a terminal mounts itself (`mount` in the terminal) is its own, with its own claim. The mount claims
  (`kernel/src/files/claims.rs`) hold between terminals as between consoles: a volume mounted read-write in one
  terminal cannot be mounted in another, and one mounted anywhere cannot be mounted read-write in another.
  Read-only in several is fine.
- When the explorer mounts a volume read-write (Remount read-write, or the read-write tick box) and terminals have
  mounted it read-only themselves, the terminals at their prompt let it go (`[d0p1 was let go here: the explorer
  mounts it read-write]`) and the explorer tries once more. A terminal that runs a command keeps it, and the
  explorer reports the refusal.

## Closing, logout, leaving

- Closing a window (its X, or `exit` in it) ends its programs, writes back and unmounts its volumes (its claims go)
  and ends its shell. The slot is given out again once the shell has ended.
- A logout (`logout` in a terminal) ends every terminal's shell and locks the desktop's volume; after the next login
  the open terminal windows get new shells.
- Ctrl+Alt+Q and the start menu's Shell wait until every terminal's shell has ended.
- `reboot` and `shutdown` typed in a terminal, and Restart and Shut down in the start menu, first end every
  terminal (each writes back its volumes), then the desktop writes back its own and calls the firmware on the boot
  CPU.

## Autostart

`gui.ds` runs once when the desktop starts, with the explorer's files; `terminal.ds` runs in every terminal that
opens, after `gui.ds` has finished (docs/autostart.md).

## Code

- `kernel/src/console/term.rs`: the screens (collected output, size)
- `kernel/src/shell/deskterm.rs`: the shells, power commands, letting go of a volume for the explorer
- `kernel/src/files/shared.rs`: the volume the desktop shares with its terminals (owner, borrowers, its lock)
- `kernel/src/gui/slots.rs`: opening, closing and ending terminals; `kernel/src/gui/termio.rs`: keys and output
- regress group `gui-terminals`
