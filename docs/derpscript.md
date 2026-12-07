# DerpScript

A DerpScript is a text file ending in `.ds` with one shell command per line, like `.sh`, `.bat` or `.ps1`.
It is small on purpose: it has the rights of the commands you type and nothing more.

## Running

    ds [-q] [-n steps] <file.ds> [arguments]
    ./name.ds [arguments]          (a command that ends in .ds)
    run name.ds [arguments]        (run picks by extension: .ds is a script, anything else a program)
    source <file> [arguments]      (the same engine, the lines are not shown)

The file is read from the mounted volume (`mount d0p1`, then `ds hello.ds`). `scripts/` in the repository holds
examples (`hello.ds`, `count.ds`, `sysinfo.ds`, `checks.ds`); `kernel\build.bat` copies them to the ESP folder `scripts`.
The extension is matched in any case (FAT shows `HELLO.DS`).

`-q` does not show the commands, `-n N` lowers the step limit for this run.

## Language

- One command per line. Empty lines and lines starting with `#` are ignored (no comments at the end of a line,
  since `#` may be part of an argument).
- Every line is a shell command: pipes, redirection, quotes and `$NAME` work as at the prompt.
- Variables: `set NAME=value`, then `$NAME` or `${NAME}`. Variables are global (a script can leave one for the
  next). `$1` .. `$9` are the arguments of the script, `$0` its name, `$#` the number of arguments, `$?` the status of
  the last command. The arguments are restored when a script ends, so a nested script does not change the caller's.
- Shown commands: a script prints each command before it runs it (`> echo hi`) unless the line starts with `@`
  or `trace off` was given (`trace on` turns it back on). `source` does not show them.
- Failure: a command that fails (status not 0) stops the script with `file: line N failed (status S)`. A line that
  starts with `-` may fail; the script goes on and `$?` holds the status. `@` and `-` can be combined (`@-cmd`).
- `if <command>` ... `else` ... `end`: runs the command; status 0 is true. `then` after the command is allowed. The
  condition may fail without stopping the script. Blocks nest up to 16 deep.
- `repeat N [VAR]` ... `end`: the body N times (N up to 1,000,000); `VAR` gets 1, 2, 3, ...
- `exit [code]`: ends the script with that status (default 0); `ds` leaves it in `$?`.
- `test`, `[ ... ]`, `true`, `false` (also usable at the prompt):
  `test -z|-n TEXT`, `test A = B`, `test A != B`, `test A -eq|-ne|-lt|-le|-gt|-ge B` (whole numbers),
  `test -e|-f|-d PATH`, and `!` in front negates. Quote or use variables carefully: an empty `$X` disappears.
  `test` with one word is true if the word is not empty.
- `sleep 2`, `sleep 0.5`, `sleep 250ms` (also `wait`): up to an hour.
- `source file [args]`: runs another script. Total nesting of scripts: 8.

The whole file is parsed before anything runs: a missing `end`, a stray `else` or a line over 1000 characters is
reported with its line number and nothing has happened yet. A file may have 10,000 lines and 256 KiB.

## Limits and safety

- At most 1,000,000 steps per run (a command, a condition and every round of a `repeat` is one step), shared by
  nested scripts. The step limit message is `file: stopped after N steps (limit)`.
- Ctrl+C: a hook in `input/builtin.rs` calls `script::request_interrupt()` while a script runs; the engine checks `script::interrupted()` before every step and while it sleeps (that call also polls the keyboard every 64th time). A script then ends with status 130.
- Scripts run through `shell::execute_expanded`, the one dispatcher of the shell. A login gate or permission check
  put there covers typed lines and scripts alike.
- Status: the commands that print an error mark themselves failed (`script::fail()`): everything that goes through
  the file commands (`error:`), unknown commands, `run`, `http`, `fetch`, `ping`, `dns`, `trust`, `play`, `beep`,
  `kill`, and the new commands. A few older built-ins that only print a message may still report success.

## Example

    # hello.ds
    @trace off
    set WHO=world
    if test $# -gt 0
      set WHO=$1
    end
    echo Hello, $WHO!
    date
