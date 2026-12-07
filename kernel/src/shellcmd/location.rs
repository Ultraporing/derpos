//! `location update [zone,region,language,keyboard]`: auto localisation on demand.

use crate::files::Files;
use crate::location::{self, Items};
use crate::{println, script, settings};

const USAGE: &str = "usage: location update [zone,region,language,keyboard]";

fn fail(text: &str) {
    println!("{text}");
    script::fail();
}

pub fn location(args: &str, files: &mut Files) {
    let words: alloc::vec::Vec<&str> = args.split_whitespace().collect();
    let list = match words.as_slice() {
        ["update"] => "",
        ["update", list] => list,
        _ => return fail(&alloc::format!("{USAGE}\n{}", location::NOTICE)),
    };
    let Some(items) = Items::parse(list) else { return fail(USAGE) };
    println!("location: {}", location::NOTICE);
    let place = match location::lookup() {
        Ok(place) => place,
        Err(e) => return fail(&alloc::format!("location: {e}")),
    };
    for line in location::apply(items, &place) {
        println!("  {line}");
    }
    if files.mounted_name().is_some() {
        println!("location: applied, not saved (a volume is mounted: umount, then `settings save`)");
    } else if let Err(e) = settings::save_boot_volume() {
        println!("location: applied, not saved: {e}");
    } else {
        println!("location: applied and saved");
    }
}
