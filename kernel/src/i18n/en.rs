//! English: the default, and the fallback for every language without a table.

use super::{COUNT, Table};

pub(super) static TABLE: Table = Table {
    weekdays: ["Sunday", "Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday"],
    weekdays_short: ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"],
    months: [
        "January",
        "February",
        "March",
        "April",
        "May",
        "June",
        "July",
        "August",
        "September",
        "October",
        "November",
        "December",
    ],
    months_short: ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"],
    texts: TEXTS,
};

/// In the order of `T`.
const TEXTS: [&str; COUNT] = [
    "Task Manager",
    "Terminal",
    "New terminal",
    "File Explorer",
    "Settings",
    "Text editor",
    "Shell",
    "Restart",
    "Shut down",
    "Start",
    "Power",
    "Files",
    "Viewer",
    "Editor",
    "Editor *",
    "working...",
    "Region & Language",
    "Keyboard",
    "Date & Time",
    "Display",
    "About",
    "Auto Localisation",
    "Reset to defaults",
    "Done",
    "the clock does not work",
    "Desktop theme",
    "Classic",
    "Rat",
];
