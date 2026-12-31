# Settings, clock and keyboard API (kernel)

For the Settings dialog and the taskbar. Everything is plain Rust inside the kernel crate; no function blocks or
needs the heap lock for long. Nothing here writes to the screen.

The keyboard layout list is a set (bit mask): add and remove work (`kbd enable|disable`, `Settings::layouts`);
there is no user-defined order, `next` follows the table order.

Principle: nobody has to edit a file by hand. Every setting can be changed with a command (`settings set/get/
list/reset`, `tz`, `kbd`, `locale`, `ntp`) and, later, in the Settings dialog; the Settings dialog calls the same
functions. Editing `derpos.conf` by hand stays allowed (as on Linux). Without a file, or with a damaged or too
large one, the system starts with sensible defaults; bad lines are reported and ignored.

## `settings` (`kernel/src/settings/`)

One value holds it all:

    pub struct Settings {
        language: usize,            // index into LANGUAGES (en, de, fr, ...)
        region: usize,              // index into REGIONS (en_US, de_DE, ...)
        formats: [Option<usize>; 6],// per Category: region whose formats apply; None = follow `region`
        layout: usize, layouts: u32,// active keyboard layout; bit mask of layouts to switch between
        shortcut: keymap::Shortcut, // None | AltShift | SuperSpace | Both
        zone: usize, rtc_local: bool,
        hour24: Option<bool>,       // Some(true) 24 h, Some(false) AM/PM, None = by the time format's region
        show_weekday: bool, show_date: bool, show_seconds: bool, show_week: bool,
        auto_time: bool,            // `clock::sync` sets the clock from the time servers (default on)
        time_servers: Vec<String>,  // at most 4, `name` or `name:port`, asked in this order
        auto_zone: bool,            // stored only (no location service): show the switch greyed
        dst_auto: bool,             // "Adjust for daylight saving time automatically" (default on)
    }

| Function | Meaning |
|---|---|
| `settings::get() -> Settings` | all settings as they are now (keyboard and clock state included) |
| `settings::set(Settings)` | applies a changed value (clamps invalid numbers), raises `generation()` |
| `settings::update(\|s\| ...)` | `get`, change, `set` |
| `settings::generation() -> u32` | changes with every `set`; poll it (with `keymap::generation()`) to know when to redraw |
| `Settings::region_for(Category) -> &Region` | the region that rules a category (Numbers, Dates, Time, Currency, Units, FirstWeekday) |
| `Settings::is_hour24()` | effective 24 h flag |
| `LANGUAGES: [(code, name); 15]`, `REGIONS: [Region; 18]` | lists for the dialog; `Region` has id (`de_DE`), name, decimal and group characters, currency symbol and code, date order and separator, hour24, metric, first weekday (0 Sunday), default keyboard and zone |
| `find_region("de_DE")`, `find_language("de")` | lookup |
| `settings::clock_text() -> String` | the taskbar clock for now by the display flags, e.g. `Mon 07.12.2026 14:05`; empty if no clock |
| `settings::clock_text_at(&Settings, utc) -> String` | the same for an instant |
| `time_text(&Settings, &Civil)`, `date_text(&Settings, &Civil)` | `14:05[:09]` or `2:05 PM`; `07.12.2026`, `12/07/2026`, `2026-12-07` |
| `format_number(&Settings, scaled, decimals)`, `format_currency(&Settings, cents)` | `12.345,67`, `1.234,50 €` |
| `to_text(&Settings) -> String`, `parse(bytes, &mut Settings) -> Result<Report, &str>`, `load_text(bytes)` | the file format below; `Report` has `applied`, `ignored`, `problems` (line number and reason), `keys` |
| `try_set(&mut Settings, key, value) -> Result<(), &str>`, `set_key(..) -> bool` | one key; `Err("unknown key")` or the allowed values |
| `settings::table() -> Vec<Row>` | every key with `value` and `source` (`file`, `default`, `changed-not-saved`) |
| `settings::keys::{KEYS, CATEGORY_NAMES, find, value_of}` | names, categories, help texts |
| `settings::reset()` | back to the defaults (not saved) |
| `settings::auto_time()`, `time_servers()` | cheap reads |
| `settings::location() -> String` | where the file lives |
| `load_boot_volume() -> Result<Option<Report>, &str>`, `save_boot_volume() -> Result<&str, &str>` | `/derpos.conf` on the partition the kernel was started from; saving needs it writable and nothing mounted by the shell. Loading runs at shell start |

The partition is the one the firmware loaded the kernel from (device path of the loaded image: partition number,
start, signature); only if the firmware does not say, the first FAT32 volume with an `/EFI` folder is used. It must
be FAT32. There is no UEFI variable storage; unsaved settings are lost at reboot (show the user the error of
`save_boot_volume`).

## Editing derpos.conf by hand

One file with categories (not one file per area: FAT has no journal or atomic rename, and one small write cannot
leave the settings half saved). Names are not case sensitive; `#` or `;` starts a comment line. Saving keeps
comments and unknown lines. After editing run `settings load` (with nothing mounted): bad lines are listed with
their number and ignored, the rest applies. Limits: 8 KiB, 200 lines. Files of the older flat format
(`timezone=Europe/Berlin`) are still read and are rewritten in this format when saved (their `time.auto=no`,
which 0.14 wrote by default, is not taken over: automatic time is on).

    # DerpOS settings
    [Region]
    Language = en
    Region = de_DE
    Numbers = default
    [Keyboard]
    Layout = de
    Layouts = de,us
    SwitchShortcut = both
    [DateTime]
    Timezone = Europe/Berlin
    AutoTime = yes
    TimeServers = time.cloudflare.com,pool.ntp.org
    DstAuto = yes
    Hour24 = auto
    [Clock]
    ShowSeconds = no
    ShowWeek = no
    [Storage]
    Mount = none
    SecureDelete = none

| Category.Key | Values (default) |
|---|---|
| Region.Language | language code (en); `de` translates day and month names (`date`, `cal`, taskbar clock) and the desktop's main texts, other languages fall back to English (`kernel/src/i18n/`) |
| Region.Region | `de_DE` ... (de_DE) |
| Region.Numbers, Dates, Time, Currency, Units, FirstWeekday | a region or `default` (default) |
| Keyboard.Layout | layout code (de) |
| Keyboard.Layouts | comma list of layouts the shortcut switches between (de) |
| Keyboard.SwitchShortcut | altshift, supspace, both, none (both) |
| Keyboard.RepeatDelay | 250, 500, 750 or 1000: ms before a held key repeats, PS/2 and USB (500) |
| Keyboard.RepeatRate | 2 to 30: repeats per second of a held key (30) |
| DateTime.Timezone | zone name (Europe/Berlin) |
| DateTime.AutoZone | yes/no, stored only (no) |
| DateTime.DstAuto | yes/no (yes) |
| DateTime.RtcLocal | yes: RTC keeps local time, no: UTC (no) |
| DateTime.AutoTime | yes/no (yes) |
| DateTime.TimeServers | up to 4 `name[:port]`, or `default` (time.cloudflare.com, pool.ntp.org, time.windows.com, time.google.com) |
| DateTime.Hour24 | yes, no, auto (auto) |
| Clock.ShowWeekday, ShowDate, ShowSeconds, ShowWeek | yes/no (yes, yes, no, no) |
| Display.DesktopTheme | `classic` or `rat`: the colours of the desktop, window frames, taskbar, start menu and the widgets of the built-in programs; `rat` adds its wallpaper, start button and pointer (classic) |
| Security.PerfEventParanoid | -1 to 3, Linux's `perf_event_paranoid`: what `perf_event_open` of Linux programs may count (2) |
| Autostart.Enabled / Autostart.Limit | `yes`/`no`, and 1 to 1000000: run `boot.ds`, `terminal.ds`, `gui.ds` of the boot partition, and the step limit of each (`docs/autostart.md`) |
| Storage.Mount | `d1p1`, `Games -w` (in the shell in quotes), a list of up to 8 separated by commas (`"Games -w, Music"`; `Music /mnt/music` attaches one at a path; the first becomes current, the others stay mounted in the background, `docs/volumes.md`) or `none`: mounted when the shell starts, with a login after logging in. An alias is the stable choice: disk numbers can change when disks are added or removed (none) |
| Storage.SecureDelete | up to 8 absolute paths on DerpFS volumes, separated by commas (`/keys, /notes/diary.txt`; a folder covers everything below it), or `none`: what is rewritten or removed there has its old copy erased (`derpos.users` and `derpos.conf` always do; docs/derpfs.md#secure-delete) (none) |

## Time synchronisation (`clock::sync`, for the Date & time page)

| Function | Meaning |
|---|---|
| `clock::sync::status() -> Status` | `running`, `last_success_utc`, `server`, `offset_ms`, `stepped`, `last_error`, `last_attempt_utc`, `attempts`, `failures_in_a_row`, `next_in_s` |
| `clock::sync::sync_now() -> Result<(), &str>` | "Sync now": returns at once, the background thread does the work; poll `status().running` |
| `clock::sync::sync_blocking(Option<&str>)` | in the calling thread (the `ntp sync` command); do not call it from the GUI thread |
| "Set the time automatically" | `settings::update(\|s\| s.auto_time = on)` |
| "Change" (manual date and time) | `clock::set_time(utc)`, with `clock::local::local_to_utc` for wall clock input |
| Time zone list | `clock::zones::ZONES` with `zones::label(&zone)` (`(UTC+01:00) Berlin`); set `Settings::zone` |

Behaviour: with `auto_time` and a network link the clock is synchronised about 2 s after boot, then hourly; after a
failure after 64 s, doubling to 30 minutes; one server is asked at most once per 64 s (manual too); `DENY`/`RSTR`
drops a server until reboot. Answers are checked (mode, version, originate = our random nonce, stratum 1..15, leap,
date 2024..2099, round trip under 5 s). The RTC is written only when it is off by more than 0.5 s (it counts whole
seconds, so about 1 s). The synchronisation is unauthenticated (no NTS): an on-path attacker can set a wrong time
within the plausible range. DNS resolution of the names uses the DHCP DNS server. Nothing is printed.

## `clock` (`kernel/src/clock/`)

| Function | Meaning |
|---|---|
| `clock::now() -> Option<i64>` | seconds since 1970-01-01 UTC (RTC read under a lock, bounded waits; `None` if there is no working RTC) |
| `clock::unix_time() -> u64` | the same, 0 on failure (used by file systems and system calls) |
| `clock::set_time(utc: i64) -> Result<(), &str>` | writes the RTC (years 2000..2099); open to the terminal user, to be covered by the login gate later |
| `clock::local::local(utc) -> (Civil, Offset)` | wall clock in the chosen zone and the offset (`seconds`, `dst`, `abbreviation`) |
| `clock::local::local_time()` | the same for now |
| `local::zone_index()`, `set_zone(i)`, `rtc_is_local()`, `set_rtc_local(b)` | the chosen zone and the RTC mode (UTC like Linux by default) |
| `local::local_to_utc(&Zone, wall) -> i64`, `offset_at(&Zone, utc)`, `is_dst(&Zone, utc)` | zone arithmetic |
| `clock::zones::ZONES: [Zone; 80]`, `zones::find("Berlin")`, `zones::get(i)` | the compact zone table: name, standard offset in minutes, rule (None, Eu, Us, AuSouth, Nz), abbreviations. Not the full tz database: no history, irregular zones (Egypt, Morocco, Israel, Chile ...) are left out |
| `clock::civil::{Civil, to_unix, from_unix, days_from_civil, civil_from_days, weekday_of_days, is_leap, days_in_month}` | calendar arithmetic, checked, years 1970..9999 |
| `clock::format::format(pattern, &Civil, &Offset, utc) -> String` | `%Y %y %m %d %e %H %I %M %S %p %a %A %b %B %h %j %u %w %Z %z %s %F %T %R %D %c %n %t %%` (English names) |
| `clock::sntp::query(server, timeout_ms) -> Result<Sample, Refused>` | one checked SNTP request (use `clock::sync` instead) |
| `local::dst_auto()`, `set_dst_auto(b)`, `is_dst_with(&Zone, utc, flag)` | daylight saving switch (change it through `settings`) |
| `cpu::ticks()`, `cpu::TIMER_HZ` | the monotonic tick counter (100 Hz) |

For tests `derptool ntpd <mode> <unix-time>` is a fake time server (modes `good`, `badorigin`, `kiss`, `past`,
`future`, `unsync`, `stratum16`, `short`); the regress group `ntp` uses it through QEMU's user network.

## `keymap` (`kernel/src/keymap/`)

| Function | Meaning |
|---|---|
| `keymap::layouts() -> &[Layout]` | 19 layouts: `code` (`de`, `us-intl`, `pt-br`), `name`, `short` (EN, DE, FR, ...) |
| `keymap::current() -> usize`, `current_layout()`, `current_code() -> &str` | the active layout and its two letters for the taskbar |
| `keymap::set_current(i) -> bool`, `next() -> usize`, `find(code) -> Option<usize>` | change layout; `next` goes through the enabled ones |
| `keymap::enabled_mask()`, `set_enabled_mask(mask)` | layouts the shortcut switches between (the active one stays in) |
| `keymap::order() -> Vec<usize>`, `set_order(&[usize])` | the switching order of the enabled layouts (`Settings::layout_order`, stored in `keyboard.layouts` as the list order) |
| `keymap::shortcut()`, `set_shortcut(Shortcut)`; `Shortcut::parse/name` | Alt+Shift, Super+Space, both or none |
| `keymap::drawable(&Layout) -> bool` | can the kernel font draw all its characters? (`kbd` refuses layouts that fail) |
| `keymap::generation() -> u32` | changes with every layout change |
| `keymap::translate(&Layout, scancode_set1, Mods, &mut dead) -> Option<Typed>` | pure translation: `Mods { shift, altgr, caps_lock, num_lock }`; `dead` keeps a pending accent between calls; `Typed { first, second }` (two characters when an accent could not be combined) |
| `keymap::control(&Layout, scancode) -> Option<char>` | the control code of Ctrl plus a key (Ctrl+C is 0x03) |
| `keymap::compose(dead, base)`, `usage_to_scancode(hid_usage)`, `Switcher::feed(extended, code, down, shortcut)` | for the input layer: dead key table, USB usage to scancode, the switch shortcut logic |

The PS/2 keyboard (`keyboard.rs`) calls `translate` and submits the result as the `key` of the input layer's event; the switch shortcut is the hook `layout_switch` in `input/builtin.rs`. The tray (`gui/tray.rs`) shows `settings` time and `current_code()`, a click on the layout slot calls `next()`. The USB keyboard (`usb/keyboard.rs`) does the same: `usage_to_scancode` then `translate`, with its own dead key, Caps Lock and Num Lock state.

## The Settings app (`kernel/src/gui/settings/`)

The desktop's Settings window (start menu, a click on the tray clock opens Date & Time, a click on the layout slot opens Keyboard) only uses this API: `settings::get/update`, `keymap`, `clock`. Pages: Region & Language, Keyboard (languages and layouts, enabled layouts with order, shortcut, test field), Date & Time (Windows 10 style: large clock, automatic time, manual change, time zone picker with a map, synchronisation, clock display tab, hardware clock mode) and About. Every change is applied and written to `derpos.conf` at once; the status line shows "Saved to derpos.conf" or "Cannot save: <reason>; applies until restart" (a mounted volume, a running command or a read-only boot volume stop the write). Every page has "Reset to defaults". The window can be minimised, maximised and enlarged, but not made smaller than it opens (the pages have a fixed layout). The Display page also picks the resolution (`kernel/src/resolution.rs`). It is not a key of `derpos.conf`: the firmware only sets modes before it is left, so the choice lies in `/derpos.res` of the boot partition, exactly 16 bytes `WWWWWxHHHHH sss
` with `sss` = `try` (tried at the next start), `saw` (tried, not kept), `yes` (kept) or `off`. The boot code lists the firmware's graphics modes, reads the file through the firmware's file system protocol and, for `try`, overwrites it with `saw` and flushes before it sets the mode; so a mode that gives a black screen is not tried again at the next restart. The file is hostile input: only the exact form counts and only a size the firmware lists. The `readonly` build does not apply it. On a trial start the Settings window opens on Display with "Keep resolution". With a display device (virtio-gpu, or the standard VGA card of QEMU and `bochs-display` through its dispi registers, `kernel/src/display.rs`) the page lists the device's sizes and "Set now" changes the mode at once, on trial: "Keep this resolution? Going back in N s" counts down 15 s, and unless "Keep resolution" is clicked the size before comes back (`kernel/src/display/trial.rs`; also when the desktop was left meanwhile). Only a kept size is stored as `yes` for the firmware's next start. With several screens of the device (`virtio-gpu-pci,max_outputs=2`) the page and `display` list them; the ones the host has on show the same picture (mirrored). Arranging them side by side needs a desktop with one picture per screen and is open (#42). On the first start without a settings file on a writable boot volume the window opens by itself with a Done button (the shell variable `GUI_SETUP` forces it).

The page reaches the time backend (`clock::sync`, server list, `dst_auto`) through `gui/settings/timeapi.rs`. The server chosen there is asked first and the others stay as fallbacks. The widgets (`gui/widgets/`: label, button, checkbox, radio, toggle, segmented, dropdown, listbox, textfield, spin, tooltip) are reusable.

## Shell commands on top of it

`date`, `uptime`, `tz`, `timedatectl`, `locale`, `kbd`, `settings`, `ntp`: `kernel/src/shellcmd/`. They call only the
functions above, so the Settings dialog can do the same.
