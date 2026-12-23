# DerpScript

A DerpScript is a text file ending in `.ds` with one shell command per line, like `.sh`, `.bat` or `.ps1`.
It is DerpOS's own dialect (blocks end with `end`, not `fi`/`done`). Scripts of other systems are not translated: a
`.bat` file runs in the DOS machine (docs/dos.md), and `run` starts any script whose first line is `#!/path/program`
(a `.sh` file for example) with that program of the mounted volume, as Linux does. A DerpScript starts all of them, and
the programs of the installed systems, with `run`.
It is small on purpose: it has the rights of the commands you type and nothing more.

## Running

    ds [-q] [-n steps] <file.ds> [arguments]
    ./name.ds [arguments]          (a command that ends in .ds)
    run name.ds [arguments]        (run picks by extension: .ds is a script, anything else a program)
    source <file> [arguments]      (the same engine, the lines are not shown)

The file is read from the mounted volume (`mount d0p1`, then `ds hello.ds`). `examples/` in the repository holds
examples (`hello.ds`, `count.ds`, `sysinfo.ds`, `checks.ds`, `math.ds`, `loops.ds`, `flow.ds`); `kernel\build.bat` copies them to the ESP folder `scripts`.
The extension is matched in any case (FAT shows `HELLO.DS`).

`-q` does not show the commands, `-n N` lowers the step limit for this run.

## Language

- One command per line. Empty lines and lines starting with `#` are ignored (no comments at the end of a line,
  since `#` may be part of an argument).
- Every line is a shell command: pipes, redirection, quotes and `$NAME` work as at the prompt.
- Variables: `set NAME=value`, then `$NAME` or `${NAME}`. Variables are global (a script can leave one for the
  next). `$1` .. `$9` are the arguments of the script, `$0` its name, `$#` the number of arguments, `$?` the status of
  the last command. The arguments are restored when a script ends, so a nested script does not change the caller's.
- `$@` is the list of all arguments (at most 64; `$10` and up work too), each one a word of its own even if it holds
  spaces: `for F in $@`, `NAME $@`. In quotes (`"$@"`) empty arguments stay, without quotes they are left out. `$*` is
  one text with spaces in between, and so is `$@` where one value is wanted (`set X=$@`, `[[ ]]`, here-documents).
  `shift [n]` drops the first `n` arguments (default 1); it fails if there are fewer.
- Shown commands: a script prints each command before it runs it (`> echo hi`) unless the line starts with `@`
  or `trace off` was given (`trace on` turns it back on). `source` does not show them.
- Failure: a command that fails (status not 0) stops the script with `file: line N failed (status S)`. A line that
  starts with `-` may fail; the script goes on and `$?` holds the status. `@` and `-` can be combined (`@-cmd`).
- `if <command>` ... `else` ... `end`: runs the command; status 0 is true. `then` after the command is allowed. The
  condition may fail without stopping the script. Blocks (if and loops) nest up to 16 deep.
- `elif <command>` (or `else if <command>`) between `if` and `else`: the first condition that succeeds runs its block.
- `case WORD in` ... `end`: each clause is a line `PATTERN)` or `PATTERN|PATTERN)`, its commands, and a line `;;`
  (optional before `end`). The first clause with a matching pattern runs. Patterns: `*`, `?`, `[abc]`, `[a-z]`,
  `[!abc]`, case matters, variables are expanded, quotes around a pattern are removed. No match: nothing runs, `$?` is 0.
- `repeat N [VAR]` ... `end`: the body N times (N up to 1,000,000); `VAR` gets 1, 2, 3, ...
- `while <command>` ... `end`: runs the body as long as the command succeeds (status 0); every round (the condition
  included) is a step, so a loop that never ends meets the step limit. `do` after the command is allowed.
- `for NAME in WORD...` ... `end`: the body once per word, `NAME` holds the word. Variables and `$(( ))` in the word
  list are expanded once when the loop starts; quotes keep a word with spaces together (`for f in a "b c"`).
- `break` and `continue` leave or restart the innermost `repeat`, `while` or `for`. Outside a loop (also at the top
  of a function) they are an error found before the script runs.
- `exit [code]`: ends the script with that status (default 0); `ds` leaves it in `$?`.
- Variable forms: `${#NAME}` (length), `${NAME:-word}` (word if unset or empty), `${NAME:=word}` (also sets it),
  `${NAME:+word}` (word if set and not empty), `${NAME:off:len}` and `${NAME:off}` (characters; a negative `off` counts
  from the end, write a space before it: `${NAME: -3}`), `${NAME/old/new}` and `${NAME//old/new}` (plain text, first or
  every one). Words may hold variables. A form that does not fit is `bad substitution` and the line does not run.
- Cutting: `${NAME#pattern}` and `${NAME##pattern}` remove the shortest or longest matching start, `${NAME%pattern}` and
  `${NAME%%pattern}` the end (the patterns of `case`: `*`, `?`, `[a-z]`). The value may be 4096 characters at most.
- `$(command)` in a script line is replaced by the command's output (also from a function, a pipe such as
  `$(ls | sort)` works; line breaks become spaces, 4096 characters at most). Not inside
  'single quotes' (a `'` inside "double quotes" is a plain character). It works at the prompt, too. As the text
  lands in a command line, output with `|`, `>` or a quote is refused. Up to 4 levels, and a
  command inside `$( )` cannot use `$( )` again; `exit` or a failed script step inside it ends the line.
- `local NAME[=value]...` in a function: the variable has its old value (or none) again when the function returns.
  Functions called from it still see the new value (as in the shell). At most 16 per call; outside a function an error.
- Arithmetic: `$(( expression ))` is replaced by its value, in scripts and at the prompt (not inside 'single
  quotes'). Whole 64-bit numbers (decimal or `0x` hex), `+ - * / %`, comparisons `< <= > >= == !=` and `&& || !`
  (1 or 0), unary `-`, parentheses. Variables are named with or without `$` (`$(( X + 1 ))`, `$(( $X + 1 ))`); an
  unset or empty one is 0. Overflow, division by zero, a variable that is not a number or a bad expression is an
  error: the line does not run and `$?` is 1. Up to 1000 characters, 32 levels of parentheses.
  Assignment: `$(( X = expr ))`, `+= -= *= /= %=`, `X++`, `X--`, `++X`, `--X` set the variable (the value is the new one,
  for `X++` and `X--` the old one); one assignment per expression, on the left.
  A line that is only `$(( ... ))` is a statement (`$(( X++ ))`): nothing is run, and only an error fails. As the
  condition of `if` or `while` it is true when the value is not 0 (`while $(( X < 5 ))`).
- Functions: `function NAME` ... `end` at the top level of a script defines NAME for the whole script (also above
  the definition). `NAME args` runs the body with its own `$0` (the function's name), `$1`..`$9` and `$#`; the caller's
  come back afterwards. `return [code]` leaves the function (default: the status of the last command); that code
  is the call's status, so a failing call stops the script unless the line starts with `-`, and `if NAME` tests it.
  Functions may call each other and themselves, at most 32 deep. Names: letters, digits, `_`, `-`, not a keyword.
  They are local to the script (a script run with `source` has its own).
- Here-documents and here-strings: `cat <<EOF` takes the lines up to a line that is only `EOF` as its input;
  `<<-EOF` drops tabs in front of them, `<<'EOF'` (quoted) does not replace variables and `$(command)`. `cmd <<< word`
  gives one line. The command reads like after a pipe, so it is a filter (`cat`, `grep`, `sort`, `uniq`, `wc`, `head`,
  `tail`, `rev`, `tee`); `cat <<EOF > file` writes a file. Only on a plain command line (not in an `if` or `while`
  condition); a missing end line is found before the script runs. At most 64 KiB.
- Arrays: `set A=(one "two words" three)`, `set A[4]=five` (the elements in between are empty), `${A[1]}`, `${A[i+1]}`
  (an expression), `${A[@]}` (all; like `$@` every element stays one word, so `for X in ${A[@]}` and
  `set B=(${A[@]} more)` keep "two words" together), `${A[*]}` (one text, separated by spaces), `${#A[@]}` (the number), `${#A[1]}` (length of an element),
  `unset A`. At most 64 elements; an array is a row of ordinary variables (`A[0]`, ...), so the limit of 128 variables
  is shared.
- `trap 'command' EXIT` runs the command when the script ends (also after an error or `exit`; its own `exit N` sets the
  status), `trap 'command' ERR` after every command that fails (also with `set +e`, not for a `-` line; its `exit N` ends the script), `trap - EXIT` removes one, `trap` lists them. One
  line each; there are no signals, and a trap does not start another one.
- Options: a failing command ends the script (`set -e`, the default); `set +e` lets the script go on, `$?` holds the
  status. `set -u` makes `$NAME` and `${NAME}` of a variable that is not set an error (`${NAME:-x}` still works); a
  script's `set -u` ends with the script.
- `[[ A == pattern ]]`, `[[ A != pattern ]]`: pattern match (`*`, `?`, `[...]`); a quoted character stands for itself,
  also inside a class (`[a"*"]`). Everything else as `test`. Tests are combined with `&&` (binds tighter), `||`, `!`
  and parentheses, with spaces around each: `[[ ( $X == a* || $X == b* ) && -n $Y ]]`. The right side is not looked at
  when the left one decides. A quoted word is never an operator.
- `test`, `[ ... ]`, `true`, `false` (also usable at the prompt):
  `test -z|-n TEXT`, `test A = B`, `test A != B`, `test A -eq|-ne|-lt|-le|-gt|-ge B` (whole numbers),
  `test -e|-f|-d PATH`, and `!` in front negates. Quote or use variables carefully: an empty `$X` disappears.
  `test` with one word is true if the word is not empty.
- `sleep 2`, `sleep 0.5`, `sleep 250ms` (also `wait 2`): up to an hour; Ctrl+C ends it.
- Background programs: `run program &` starts one, `ps` lists them, `kill N` ends one, `wait` waits until all have
  ended and `wait %N` until number N has (its exit code is the status).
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

    # math.ds (part of it)
    function fact
      if test $1 -le 1
        set F=1
        return 0
      end
      fact $(( $1 - 1 ))
      set F=$(( F * $1 ))
    end
    fact 6
    echo 6! = $F
