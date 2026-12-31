//! Translations (issue #22): names of days and months and the texts of the desktop, in English (the default) and
//! German. The language is the setting `Region.Language`; a language without a table of its own falls back to
//! English. A lookup is an index into a `[&'static str]` table: no allocation, no lock (the taskbar clock asks
//! once a second, the desktop for every frame).
//!
//! Texts the regression tests read (the `gui:` trace lines, the serial log of the shell) stay English.

mod de;
mod en;
mod phrase;

pub use phrase::Phrase;

use core::sync::atomic::{AtomicU8, Ordering};

/// The languages with a table of their own.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Lang {
    En = 0,
    De = 1,
}

static CURRENT: AtomicU8 = AtomicU8::new(Lang::En as u8);

/// Follows the language setting (`settings::LANGUAGES` code, `de`, `en`, ...).
pub fn set_language(code: &str) {
    let lang = if code.eq_ignore_ascii_case("de") { Lang::De } else { Lang::En };
    CURRENT.store(lang as u8, Ordering::Relaxed);
}

pub fn language() -> Lang {
    if CURRENT.load(Ordering::Relaxed) == Lang::De as u8 { Lang::De } else { Lang::En }
}

/// The table of a language.
struct Table {
    weekdays: [&'static str; 7],
    weekdays_short: [&'static str; 7],
    months: [&'static str; 12],
    months_short: [&'static str; 12],
    texts: [&'static str; COUNT],
}

fn table(lang: Lang) -> &'static Table {
    match lang {
        Lang::En => &en::TABLE,
        Lang::De => &de::TABLE,
    }
}

/// The name of a weekday (0 Sunday .. 6 Saturday), whole or short (`Mon`, `Mo`).
pub fn weekday(day: u32, short: bool) -> &'static str {
    weekday_in(language(), day, short)
}

pub fn weekday_in(lang: Lang, day: u32, short: bool) -> &'static str {
    let t = table(lang);
    let names = if short { &t.weekdays_short } else { &t.weekdays };
    names[day as usize % 7]
}

/// The name of a month (1 January .. 12 December), whole or short (`Dec`, `Dez`).
pub fn month(month: u32, short: bool) -> &'static str {
    month_in(language(), month, short)
}

pub fn month_in(lang: Lang, month: u32, short: bool) -> &'static str {
    let t = table(lang);
    let names = if short { &t.months_short } else { &t.months };
    names[(month as usize).clamp(1, 12) - 1]
}

/// A text of the desktop in the current language.
pub fn tr(text: T) -> &'static str {
    table(language()).texts[text as usize]
}

/// The same text in a given language (the tests, and the English name for the trace).
pub fn tr_in(lang: Lang, text: T) -> &'static str {
    table(lang).texts[text as usize]
}

macro_rules! texts {
    ($($name:ident),* $(,)?) => {
        /// The texts of the desktop. Every language's table has one entry per name, in this order.
        #[derive(Clone, Copy, PartialEq, Eq, Debug)]
        pub enum T { $($name),* }
        pub const COUNT: usize = [$(T::$name),*].len();
        pub const ALL: [T; COUNT] = [$(T::$name),*];
    };
}

texts!(
    TaskManager,
    Terminal,
    NewTerminal,
    FileExplorer,
    Settings,
    TextEditor,
    Shell,
    Restart,
    ShutDown,
    Start,
    Power,
    Files,
    Viewer,
    Editor,
    EditorChanged,
    Working,
    RegionLanguage,
    Keyboard,
    DateTime,
    Display,
    Sound,
    About,
    AutoLocalisation,
    ResetDefaults,
    Done,
    ClockBroken,
    Theme,
    ThemeClassic,
    ThemeRat,
    Places,
    Up,
    Unmount,
    PickPlace,
    Empty,
    NothingMounted,
    MountReadWrite,
    Rename,
    New,
    Delete,
    Sure,
    Copy,
    Paste,
    Eject,
    Save,
    SaveAs,
    Discard,
    Cancel,
    Remount,
    Unsaved,
    Set,
    Unlock,
    Open,
    Run,
    RunAs,
    Edit,
    Properties,
    PropertiesOf,
    ReadOnlyItem,
    NewFile,
    NewFolder,
    RemountWritable,
    LockName,
    Lock,
    UnlockItem,
    Mount,
    SetAlias,
    UseUser,
    NoUsers,
    YesDelete,
    YesRemount,
    YesBootFile,
    BootWarning,
    TypeFolder,
    TypeLink,
    TypeExe,
    TypeElf,
    TypeText,
    TypeImage,
    TypeAudio,
    TypeArchive,
    TypeFile,
    Deleted,
    Created,
    Pasted,
    Copied,
    ErrorOf,
    SelectFirst,
    NothingCopied,
    PressAgain,
    Moved,
    Renamed,
    BadName,
    NameTaken,
    Running,
    LinkNotFollowed,
    TooLarge,
    EntryGone,
    BootChanged,
    NewName,
    ReadOnlyTitle,
    ReadOnlyText,
    EjectFailed,
    WriteBackFailed,
    CannotOpen,
    CannotMount,
    CannotRemount,
    CannotRun,
    CannotLock,
    LoginRequired,
    LoginToMount,
    LoginToUnlock,
    ShellScript,
    PowerShellScript,
    ScriptUnsupported,
    PropertiesText,
    Entries,
    Unknown,
    Bytes,
    ALink,
    ReadWrite,
    ReadOnly,
    VolumeText,
    NoneText,
    NotGpt,
    BootVolume,
    SystemVolume,
    AliasSaved,
    AliasNotSaved,
    AliasFor,
    AliasField,
    UnlockTitle,
    Passphrase,
    NoVolumes,
    Drives,
    Locked,
    Unlocked,
    Unmounted,
    Via,
    RunControlName,
    RunError,
    RunQuote,
    RunBusy,
);

/// Checks the tables: every text and name is there and none is empty; a few known translations.
pub fn selftest() -> bool {
    let full = [Lang::En, Lang::De].iter().all(|&lang| {
        let t = table(lang);
        t.texts
            .iter()
            .chain(&t.weekdays)
            .chain(&t.weekdays_short)
            .chain(&t.months)
            .chain(&t.months_short)
            .all(|s| !s.is_empty())
    });
    full && weekday_in(Lang::De, 1, false) == "Montag"
        && weekday_in(Lang::De, 0, true) == "So"
        && month_in(Lang::De, 3, true) == "Mär"
        && month_in(Lang::En, 12, false) == "December"
        && weekday_in(Lang::En, 6, true) == "Sat"
        && tr_in(Lang::De, T::Settings) == "Einstellungen"
        && tr_in(Lang::En, T::Settings) == "Settings"
        && phrase::selftest()
}
