# Settings, clock and keyboard API (kernel)

For the Settings dialog and the taskbar. Everything is plain Rust inside the kernel crate; no function blocks or
needs the heap lock for long. Nothing here writes to the screen.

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
        show_weekday: bool, show_date: bool, show_seconds: bool,
        auto_time: bool,            // stored only: nothing runs ntp by itself yet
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
| `to_text(&Settings) -> String`, `parse(bytes, &mut Settings) -> Result<Report, &str>`, `load_text(bytes)` | the `derpos.conf` format (`key=value`; 4 KiB limit, unknown keys ignored) |
| `set_key(&mut Settings, key, value) -> bool` | one key by its file name (`clock.seconds`, `timezone`, `keyboard.layouts`, ...) |
| `load_boot_volume() -> Result<Option<Report>, &str>`, `save_boot_volume() -> Result<(), &str>` | `/derpos.conf` on the first FAT32 volume with an `/EFI` folder; saving needs it writable and nothing mounted by the shell. Loading runs at shell start. The regress ESP is read-only (and FAT16), so there saving says why it failed |

Persistence: the file on the ESP (when writable) or `settings save <file>` / `settings load <file>` on the mounted
volume. There is no UEFI variable storage; unsaved settings are lost at reboot.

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
| `clock::sntp::query(server) -> Result<i64, String>` | one SNTP request, the time as Unix seconds (no use of it by itself: `ntp sync` sets the clock) |
| `cpu::ticks()`, `cpu::TIMER_HZ` | the monotonic tick counter (100 Hz) |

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

The PS/2 keyboard (`keyboard.rs`) calls `translate` and submits the result as the `key` of the input layer's event; the switch shortcut is the hook `layout_switch` in `input/builtin.rs`. The tray (`gui/tray.rs`) shows `settings` time and `current_code()`, a click on the layout slot calls `next()`. The USB keyboard still has its own German table; wiring it
means `usage_to_scancode` then `translate`.

## The Settings app (`kernel/src/gui/settings/`)

The desktop's Settings window (start menu, a click on the tray clock opens Date & Time, a click on the layout slot opens Keyboard) only uses this API: `settings::get/update`, `keymap`, `clock`. Pages: Region & Language, Keyboard (languages and layouts, enabled layouts with order, shortcut, test field), Date & Time (Windows 10 style: large clock, automatic time, manual change, time zone picker with a map, synchronisation, clock display tab, hardware clock mode) and About. Every change is applied and written to `derpos.conf` at once; the status line shows "Saved to derpos.conf" or "Cannot save: <reason>; applies until restart" (a mounted volume, a running command or a read-only boot volume stop the write). Every page has "Reset to defaults". On the first start without a settings file on a writable boot volume the window opens by itself with a Done button (the shell variable `GUI_SETUP` forces it).

The time backend the page needs (time servers, last synchronisation, `auto_zone`, `dst_auto`) sits behind small functions in `gui/settings/timeapi.rs` (SNTP on its own task); replace their bodies when the settings API grows those keys. The widgets (`gui/widgets/`: label, button, checkbox, radio, toggle, segmented, dropdown, listbox, textfield, spin, tooltip) are reusable.

## Shell commands on top of it

`date`, `uptime`, `tz`, `timedatectl`, `locale`, `kbd`, `settings`, `ntp`: `kernel/src/shellcmd/`. They call only the
functions above, so the Settings dialog can do the same.
