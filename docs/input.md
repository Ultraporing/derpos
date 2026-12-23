# Input: events, hooks, Ctrl+C and raw mode

Keys and the pointer reach DerpOS through one layer, `kernel/src/input/`. Drivers do not keep their own character
queues; they submit events. Everything that wants input (the shell, a program, the desktop) reads from a queue of
this layer, and the kernel itself can look at every event first (hooks).

## The path of an event

```
PS/2 controller ─┐  keyboard.rs, gui/mouse.rs   (scancode set 1, packets; the mouse wheel through the IntelliMouse handshake)
USB HID, tablet  ├─> input::submit(Event) ─> hooks (may consume) ─> queue of the target ─> consumer
COM1 terminal    ┘  usb/, serial.rs                                  (keys: focused target, pointer: desktop)
```

- `Event::Key(KeyEvent)`: `source` (Ps2, Usb, Serial), `code` (the physical key: PS/2 set 1 make code, plus 0x100
  for the 0xE0 keys; the HID usage for USB), `key` (what it means with layout and modifiers: a character, a control
  code such as 0x03 for Ctrl+C or 0x1B for Esc, or a `text::` constant for cursor and function keys), `pressed`
  (releases are events too), `repeat` (auto repeat) and `mods` (shift, ctrl, alt, altgr).
- `Event::Mouse(MouseEvent)`: movement (or, from a tablet, the absolute position) and the left button. Pointer reports are only kept while the desktop runs
  (`wanted_mouse`), and a report that follows another with the same button is added to it.
- Queues are bounded (256 events). When one is full the oldest event is dropped and counted, so a program that never
  reads or a hostile device cannot use up memory. There are at most 16 queues. The shell command `input` shows the
  focus, the length and dropped count of each queue and the number of hooks.
- The input thread reads the devices: it is parked until a device interrupt (PS/2, COM1, xHCI) wakes it. When every
  device that is there has its interrupt it looks by itself only when something is due (a held USB key's next repeat,
  the hot plug look 4 times a second) and at the latest every 250 ms, in case an interrupt gets lost; a device without
  interrupt (no IOAPIC, an xHCI without MSI) brings back the look at every tick. `next_event(target)` still reads the
  hardware itself when its queue is empty. Hooks run in whichever of the two reads. Keys for the console wake the idle
  shell at once (`process::wake_background`).
- Key repeat (`input/repeat.rs`): one delay and rate for every keyboard (`Keyboard.RepeatDelay`, `Keyboard.RepeatRate`);
  the PS/2 keyboard repeats in hardware and gets them with command 0xF3, the USB driver repeats by itself, timed by
  the TSC. A repeat is a press event with `repeat` set (docs/usb.md).

## Program windows

The top program window gets all three buttons and the wheel as window messages. A program that registers the mouse
with `RegisterRawInputDevices` also gets `WM_INPUT` with the movement itself, which does not stop at the window or
screen edge for a mouse (a tablet only reports places, so there it does). `ClipCursor` holds the pointer in the
window. Nothing is delivered while the start menu, a message box or the login screen is up (`gui/native_mouse.rs`).

## Hooks (like `WH_KEYBOARD_LL`)

`input::hook::register(fn(&Event) -> Action)` adds a function that sees every event before it reaches any queue and
returns `Pass` or `Consume`. Hooks run in the context of whoever polls the hardware: they must be short, must not
wait and must not poll input themselves. They are copied out of the table before they run, so one may register
another. Windows' `SetWindowsHookEx(WH_KEYBOARD_LL)` is the same idea (a low level hook that sees the event before
the thread queue and can swallow it); the difference is that these hooks are kernel code only, and there are no hooks
for programs.

Hooks in the kernel today:

| Hook | Where | Does |
|---|---|---|
| Ctrl+C | `input/builtin.rs` | interrupts the program that reads the focused target (`process::interrupt`); passes the key on when there is none or the program turned the signal keys off |
| Ctrl+Alt+Del | `input/builtin.rs` | the emergency stop: ends the program that reads the focused target with exit code 130, also one that handles, ignores or blocks SIGINT or has turned the signal keys off (`process::kill`); passes the key on when there is no such program |
| Ctrl+C for scripts | `input/builtin.rs` | while a DerpScript runs and no program took the key: `script::request_interrupt()`; the engine polls input every 64 steps and while it sleeps |
| Layout switch | `input/builtin.rs` | Alt+Shift (on release) or Super+Space: `keymap::next()`; the modifier events pass on, only the space is consumed; PS/2 only (USB reports no modifier-only events) |
| Ctrl+Alt+Q | `gui/focus.rs`, registered while the desktop runs | asks the desktop to leave; compares the physical key, so it is the same on every layout |

Planned users: global shortcuts. Ctrl+Alt+Del does not reboot: the way out of a stuck program is the emergency stop, and `reboot` is a shell command.

## Targets and focus

A `Target` is a consumer with its own queue: `CONSOLE` (the shell and the program it runs in the foreground),
`DESKTOP`, and `Target::job(id)` for a program in a terminal window. Keys go to the focused target. The shell
and the text mode run with the console focused; the desktop takes the focus and gives it to the program of the
terminal window on top (`gui/focus.rs`), so that program reads its keys directly. A target that ends is closed
(`input::close`) and its queued events are dropped.

## Desktop windows with widgets

The desktop receives translated characters plus the `text::UP/DOWN/LEFT/RIGHT/HOME/END/PAGE_UP/PAGE_DOWN/DELETE` constants; a window of native widgets (the Settings app) gets them through `native::key_input`. Tab (`'\t'`) moves the focus, Space and Enter activate, an open drop-down list captures the keys until Esc or a choice.

## Press and release events for programs

A program can read the events of its keys itself instead of (or besides) the characters of its terminal. The events
come from the program's own target (`process/run.rs`), so it sees only what was typed while it had the focus, never
the keys of another program, the shell or a login; every queue is bounded (512 records, the oldest is dropped).

- **Linux: event devices** (`process/evdev.rs`). `/dev/input/event0` is the keyboard, `event1` the mouse (listed in
  `/dev/input`). `read` gives whole `struct input_event` records (24 bytes: timeval, type, code, value): `EV_KEY` with
  the Linux `KEY_*` code and value 0 release, 1 press, 2 repeat, then `EV_SYN`/`SYN_REPORT`; the mouse gives
  `BTN_LEFT/RIGHT/MIDDLE`, `EV_REL` (`REL_X`, `REL_Y`, `REL_WHEEL`) and, from a tablet, `EV_ABS` (`ABS_X`, `ABS_Y`,
  0 to 0xFFFF). A read waits for one record unless the descriptor is `O_NONBLOCK` (then EAGAIN; `fcntl F_SETFL` sets
  it too); `poll` says `POLLIN` when a record waits and now also waits up to its timeout. ioctls: `EVIOCGVERSION`,
  `EVIOCGID`, `EVIOCGNAME`, `EVIOCGPHYS`, `EVIOCGBIT`, `EVIOCGPROP`, `EVIOCGKEY` (all up), `EVIOCGABS` and
  `EVIOCGRAB`: a grabbed keyboard's keys reach only the device, not the terminal, until the last descriptor is
  closed. Records only collect while the device is open. Writing events (injecting input) is refused. The queue is
  per program, not per descriptor: two descriptors of the same device share it.
- **Windows: console input records** (`process/winapi/coninput.rs`). `ReadConsoleInputW/A` (waits for one record),
  `PeekConsoleInputW/A`, `GetNumberOfConsoleInputEvents` and `FlushConsoleInputBuffer` (also drops what was typed for
  `ReadFile`) on the standard input. `KEY_EVENT_RECORD` has the virtual key code, the scan code (set 1 make code),
  the character (also in the key up record) and `dwControlKeyState` (Shift, left Ctrl, left Alt, AltGr as right Alt
  with left Ctrl, `ENHANCED_KEY` for the 0xE0 keys). `SetConsoleMode` with `ENABLE_MOUSE_INPUT` (0x10) adds
  `MOUSE_EVENT_RECORD`s (position in 80 by 25 cells, buttons, `MOUSE_MOVED`, `MOUSE_WHEELED`);
  `ENABLE_WINDOW_INPUT` is accepted (the size never changes). The records do not take the characters away from
  `ReadFile`: a program that reads both gets a key twice.
- Key codes (`input/codes.rs`): the physical key becomes a set 1 code (PS/2 as it is, USB HID usages by a table, a
  serial terminal's character by the US layout, with a press and a release), and from that the Linux code and the
  Windows virtual key.
- The pointer: while a program reads it (an open `event1`, `ENABLE_MOUSE_INPUT`) and has the focus, pointer reports
  go to its target (`input::want_pointer`) instead of being thrown away; the desktop keeps them while it runs. It
  is the only reader of its queue: a DOS program in text mode in the terminal window on top gets a copy of each report
  in its own queue (`input::send_mouse`) once it has used INT 33h.

## Ctrl+C, Esc, Ctrl+D

- **Esc kills nothing.** It is an ordinary key (0x1B).
- **Ctrl+C** is turned into an interrupt by the hook above, if the program has not asked for it differently.
  Every process of the program gets SIGINT (`process/tty.rs`): a Linux program with a handler runs it (a blocked
  `read` returns EINTR, there is no restart), without one the program ends with exit status 130; a Windows program
  ends with 130 (a console control handler function is not called yet; `SetConsoleCtrlHandler(NULL, TRUE)`
  ignores the key). What was typed ahead is thrown away and `^C` is echoed. At the prompt of the shell or a terminal
  window, Ctrl+C gives up the line. Ctrl+Z is not implemented.
- **Ctrl+D** on the program's input ends it (EOF), as before; in raw mode it is the byte 4.

## Cooked and raw mode

The line discipline sits between the focused target and the program's standard input (`process/tty.rs`).

- **Cooked** (the default): the kernel edits the line (Backspace, echo) and hands it over at Enter. Esc becomes a byte
  of the line without echo.
- **Raw**: a Linux program that clears `ICANON` in `c_lflag` with ioctl `TCSETS`/`TCSETSW`/`TCSETSF` (after reading
  the old state with `TCGETS`, which gives back what it set) gets every key at once. `ECHO` off stops the echo,
  `ISIG` off turns Ctrl+C into the byte 3 instead of SIGINT, `VMIN` 0 makes a read return at once (a timeout in
  `VTIME` is not honored), `FIONREAD` tells how much waits. A Windows program does the same with `SetConsoleMode` on
  its standard input: `ENABLE_PROCESSED_INPUT` (1), `ENABLE_LINE_INPUT` (2), `ENABLE_ECHO_INPUT` (4).
- The bytes in raw mode are what an xterm sends (`input/encode.rs`): UTF-8 for characters, 0x1B for Esc, 0x7F for
  Backspace, CR for Enter, `ESC [ A/B/C/D` for the arrows, `ESC [ H`/`F` for Home and End, `ESC [ 2~ 3~ 5~ 6~` for
  Insert, Delete and Page Up/Down, `ESC O P` to `S` and `ESC [ 15~` ... `24~` for F1 to F12. A serial terminal's
  sequences are decoded the other way round.
- Only the standard input of a program that has not redirected it is a terminal (`isatty(0)`); standard output and
  error are not (programs print the same as before). Window size ioctls (`TIOCGWINSZ`) answer ENOTTY.

## Comparison with other systems

| | Windows | Linux | DerpOS |
|---|---|---|---|
| Source of events | raw input, then the window manager | evdev (`/dev/input/event*`): `struct input_event` with type, code, value (0 release, 1 press, 2 repeat) | one `Event` per press or release with `repeat`; programs get evdev records or console input records made from it |
| Looking at all input | hooks: `WH_KEYBOARD_LL` / `WH_MOUSE_LL` | evdev grabs; the kernel's input handlers | kernel hooks (`input::hook`) |
| Text keys | `WM_CHAR` after translation, console input records | the keymap makes characters; the tty reads them | `KeyEvent::key` is already translated; `code` is the physical key |
| Terminal | console: `SetConsoleMode`, `ReadConsoleInput`, `SetConsoleCtrlHandler` | tty line discipline: termios (ICANON, ECHO, ISIG, VMIN), SIGINT | the same flags, emulated for programs of both kinds |
| Ctrl+C | CTRL_C_EVENT to the console's processes | SIGINT to the foreground process group | SIGINT to the foreground program (all its processes) |

Gaps: `ReadConsoleW` with `GetConsoleMode` on the input handle (GetConsoleMode still says no handle is a console),
`ConsoleCtrlHandler` functions are not called, Ctrl+Z and job control are missing, `TIOCGWINSZ` is not answered, a
USB keyboard reports no events for the modifier keys alone, and the pointer does not reach event devices or console
records of a program in a desktop terminal window (the desktop keeps it).
