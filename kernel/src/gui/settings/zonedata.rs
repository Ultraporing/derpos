//! Where the zones of `clock::zones` are: a place name, a country and a position for the map. The zone table has
//! only names and offsets; this table is looked up by the zone's name, so the two do not have to be in the same order.

use crate::clock::zones::ZONES;
use alloc::format;
use alloc::string::String;

pub struct Place {
    pub zone: &'static str,
    pub city: &'static str,
    pub country: &'static str,
    /// Degrees east and north, whole degrees (the map has two degrees to the pixel).
    pub lon: i16,
    pub lat: i16,
}

const fn p(zone: &'static str, city: &'static str, country: &'static str, lon: i16, lat: i16) -> Place {
    Place { zone, city, country, lon, lat }
}

pub const PLACES: [Place; 80] = [
    p("UTC", "UTC", "Coordinated Universal Time", 0, 0),
    p("Europe/London", "London", "United Kingdom", 0, 51),
    p("Europe/Dublin", "Dublin", "Ireland", -6, 53),
    p("Europe/Lisbon", "Lisbon", "Portugal", -9, 39),
    p("Atlantic/Reykjavik", "Reykjavik", "Iceland", -22, 64),
    p("Atlantic/Azores", "Ponta Delgada", "Portugal", -26, 38),
    p("Europe/Berlin", "Berlin", "Germany", 13, 52),
    p("Europe/Paris", "Paris", "France", 2, 49),
    p("Europe/Madrid", "Madrid", "Spain", -4, 40),
    p("Europe/Rome", "Rome", "Italy", 12, 42),
    p("Europe/Amsterdam", "Amsterdam", "Netherlands", 5, 52),
    p("Europe/Brussels", "Brussels", "Belgium", 4, 51),
    p("Europe/Vienna", "Vienna", "Austria", 16, 48),
    p("Europe/Zurich", "Zurich", "Switzerland", 8, 47),
    p("Europe/Stockholm", "Stockholm", "Sweden", 18, 59),
    p("Europe/Oslo", "Oslo", "Norway", 11, 60),
    p("Europe/Copenhagen", "Copenhagen", "Denmark", 13, 56),
    p("Europe/Warsaw", "Warsaw", "Poland", 21, 52),
    p("Europe/Prague", "Prague", "Czechia", 14, 50),
    p("Europe/Budapest", "Budapest", "Hungary", 19, 47),
    p("Europe/Athens", "Athens", "Greece", 24, 38),
    p("Europe/Helsinki", "Helsinki", "Finland", 25, 60),
    p("Europe/Kyiv", "Kyiv", "Ukraine", 31, 50),
    p("Europe/Bucharest", "Bucharest", "Romania", 26, 44),
    p("Europe/Sofia", "Sofia", "Bulgaria", 23, 43),
    p("Europe/Istanbul", "Istanbul", "Turkey", 29, 41),
    p("Europe/Moscow", "Moscow", "Russia", 38, 56),
    p("Europe/Minsk", "Minsk", "Belarus", 28, 54),
    p("Africa/Lagos", "Lagos", "Nigeria", 3, 6),
    p("Africa/Johannesburg", "Johannesburg", "South Africa", 28, -26),
    p("Africa/Nairobi", "Nairobi", "Kenya", 37, -1),
    p("Asia/Riyadh", "Riyadh", "Saudi Arabia", 47, 25),
    p("Asia/Baghdad", "Baghdad", "Iraq", 44, 33),
    p("Asia/Tehran", "Tehran", "Iran", 51, 36),
    p("Asia/Dubai", "Dubai", "United Arab Emirates", 55, 25),
    p("Asia/Kabul", "Kabul", "Afghanistan", 69, 35),
    p("Asia/Karachi", "Karachi", "Pakistan", 67, 25),
    p("Asia/Tashkent", "Tashkent", "Uzbekistan", 69, 41),
    p("Asia/Kolkata", "Kolkata", "India", 88, 23),
    p("Asia/Colombo", "Colombo", "Sri Lanka", 80, 7),
    p("Asia/Kathmandu", "Kathmandu", "Nepal", 85, 28),
    p("Asia/Dhaka", "Dhaka", "Bangladesh", 90, 24),
    p("Asia/Yangon", "Yangon", "Myanmar", 96, 17),
    p("Asia/Bangkok", "Bangkok", "Thailand", 101, 14),
    p("Asia/Jakarta", "Jakarta", "Indonesia", 107, -6),
    p("Asia/Ho_Chi_Minh", "Ho Chi Minh City", "Vietnam", 107, 11),
    p("Asia/Shanghai", "Shanghai", "China", 121, 31),
    p("Asia/Hong_Kong", "Hong Kong", "China", 114, 22),
    p("Asia/Singapore", "Singapore", "Singapore", 104, 1),
    p("Asia/Manila", "Manila", "Philippines", 121, 15),
    p("Asia/Taipei", "Taipei", "Taiwan", 121, 25),
    p("Australia/Perth", "Perth", "Australia", 116, -32),
    p("Asia/Seoul", "Seoul", "South Korea", 127, 38),
    p("Asia/Tokyo", "Tokyo", "Japan", 140, 36),
    p("Australia/Adelaide", "Adelaide", "Australia", 139, -35),
    p("Australia/Darwin", "Darwin", "Australia", 131, -12),
    p("Australia/Brisbane", "Brisbane", "Australia", 153, -27),
    p("Australia/Sydney", "Sydney", "Australia", 151, -34),
    p("Australia/Melbourne", "Melbourne", "Australia", 145, -38),
    p("Australia/Hobart", "Hobart", "Australia", 147, -43),
    p("Pacific/Fiji", "Suva", "Fiji", 178, -18),
    p("Pacific/Auckland", "Auckland", "New Zealand", 175, -37),
    p("Pacific/Honolulu", "Honolulu", "United States", -158, 21),
    p("America/Anchorage", "Anchorage", "United States", -150, 61),
    p("America/Los_Angeles", "Los Angeles", "United States", -118, 34),
    p("America/Vancouver", "Vancouver", "Canada", -123, 49),
    p("America/Denver", "Denver", "United States", -105, 40),
    p("America/Phoenix", "Phoenix", "United States", -112, 33),
    p("America/Chicago", "Chicago", "United States", -88, 42),
    p("America/Mexico_City", "Mexico City", "Mexico", -99, 19),
    p("America/New_York", "New York", "United States", -74, 41),
    p("America/Toronto", "Toronto", "Canada", -79, 44),
    p("America/Bogota", "Bogota", "Colombia", -74, 5),
    p("America/Lima", "Lima", "Peru", -77, -12),
    p("America/Halifax", "Halifax", "Canada", -64, 45),
    p("America/Caracas", "Caracas", "Venezuela", -67, 11),
    p("America/St_Johns", "St. John's", "Canada", -53, 48),
    p("America/Sao_Paulo", "Sao Paulo", "Brazil", -47, -24),
    p("America/Argentina/Buenos_Aires", "Buenos Aires", "Argentina", -58, -35),
    p("America/Montevideo", "Montevideo", "Uruguay", -56, -35),
];

/// The place of zone number `index` of `ZONES`; a made-up one on the equator if the tables ever disagree.
pub fn place(index: usize) -> &'static Place {
    const NOWHERE: Place = p("", "?", "", 0, 0);
    let name = ZONES.get(index).map_or("", |z| z.name);
    PLACES.iter().find(|p| p.zone == name).unwrap_or(&NOWHERE)
}

/// One line for the trace: does every zone have a place?
pub fn report() -> String {
    let known = (0..ZONES.len()).filter(|&i| !place(i).zone.is_empty()).count();
    format!("gui: settings zones: {known} of {} have a place on the map", ZONES.len())
}
