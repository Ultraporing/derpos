//! Deutsch. Short names as German calendars write them: two letters for days, three for months (`Mär`).

use super::{COUNT, Table};

pub(super) static TABLE: Table = Table {
    weekdays: ["Sonntag", "Montag", "Dienstag", "Mittwoch", "Donnerstag", "Freitag", "Samstag"],
    weekdays_short: ["So", "Mo", "Di", "Mi", "Do", "Fr", "Sa"],
    months: [
        "Januar",
        "Februar",
        "März",
        "April",
        "Mai",
        "Juni",
        "Juli",
        "August",
        "September",
        "Oktober",
        "November",
        "Dezember",
    ],
    months_short: ["Jan", "Feb", "Mär", "Apr", "Mai", "Jun", "Jul", "Aug", "Sep", "Okt", "Nov", "Dez"],
    texts: TEXTS,
};

/// In the order of `T`.
const TEXTS: [&str; COUNT] = [
    "Task-Manager",
    "Terminal",
    "Neues Terminal",
    "Datei-Explorer",
    "Einstellungen",
    "Texteditor",
    "Textmodus",
    "Neu starten",
    "Herunterfahren",
    "Start",
    "Ein/Aus",
    "Dateien",
    "Betrachter",
    "Editor",
    "Editor *",
    "arbeitet...",
    "Region & Sprache",
    "Tastatur",
    "Datum & Uhrzeit",
    "Anzeige",
    "Info",
    "Auto-Lokalisierung",
    "Standardwerte",
    "Fertig",
    "die Uhr geht nicht",
    "Desktop-Design",
    "Klassisch",
    "Ratte",
];
