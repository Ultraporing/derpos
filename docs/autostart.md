# Autostart scripts

Three DerpScript files in the root of the system volume DSystem, or of the boot partition on installs without one (next to `derpos.conf`, see install.md), run
by themselves (issue #53):

| File | Runs |
| --- | --- |
| `boot.ds` | once after the start, before the first prompt (after `Storage.Mount` has mounted its volume) |
| `terminal.ds` | whenever a terminal opens: the text console shell at the start, and each new terminal window on the desktop |
| `gui.ds` | when the desktop starts, in the first terminal window, before `terminal.ds` |

Order at the text console: `boot.ds`, `terminal.ds`, then `autorun.txt`, then the prompt.

## Where they come from

Only the boot partition is read, once at the start (`kernel/src/autostart.rs`). A file with the same name on a
mounted user volume is never used, so a foreign disk cannot run anything at boot. A file larger than 64 KiB is not
read at all (the start prints a line). Changing a file takes effect at the next start.

## Rights and safety

- Every line goes through the shell's one dispatcher like a typed line, so the rights of the current session
  apply: with a login configured and nobody logged in, only the commands that work without a session run, the
  others are refused and the script fails.
- A script error (a failing command, a syntax error) prints the usual message (`boot.ds: line 3 failed (status 1)`)
  and `autostart: boot.ds ended with status 1, the system starts anyway`. The start goes on.
- Step limit: `Autostart.Limit` (default 100000, at most 1000000) steps per script, then it stops with
  `stopped after N steps (limit)`. `sleep` counts as running; Ctrl+C stops a script as it stops any other.
- On the desktop the scripts run on the worker task, so the desktop stays alive; the prompt of that terminal comes
  when the script has ended.
- No recursion: while an autostart script runs, nothing it starts (for example `gui`, which would open a terminal)
  runs autostart again.
- Skipping: `Autostart.Enabled = no` in `derpos.conf` runs none of them (`settings set Autostart.Enabled no`, then
  `settings save`). If a script makes the start unusable, set it in `derpos.conf` from another system. A key held
  at the start to skip them is not implemented (the kernel has no modifier state before the first prompt).

## Settings

    [Autostart]
    Enabled = yes
    Limit = 100000

## Example

`boot.ds`:

    # greet and show the clock after every start
    echo Welcome back
    date

`terminal.ds`:

    set GREETING=hello
