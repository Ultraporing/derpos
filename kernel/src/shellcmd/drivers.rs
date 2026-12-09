//! `drivers update <https-address>`: fetches the signed driver set for this machine (see `lx::disk`).

use crate::files::Files;
use crate::println;
use crate::script;
use alloc::vec::Vec;

/// `drivers update <https-address>`.
pub fn drivers(args: &str, files: &mut Files) {
    let words = crate::pipe::words(args);
    let words: Vec<&str> = words.iter().map(alloc::string::String::as_str).collect();
    let fail = |message: &str| {
        println!("{message}");
        script::fail();
    };
    match words.as_slice() {
        ["update", address] => {
            if files.mounted_name().is_some() {
                return fail("drivers: a volume is mounted; umount it first (the set is written to the boot volume)");
            }
            println!("drivers: fetching from {address} ...");
            match crate::lx::update_drivers(address) {
                Ok(text) => println!("drivers: {text}; used at the next start"),
                Err(e) => fail(&alloc::format!("drivers: {e}")),
            }
        }
        _ => fail("usage: drivers update <https://address of the folder with manifest.txt>"),
    }
}
