//! `drivers update <https-address>`: fetches the signed driver set for this machine (see `lx::disk`).
//! `drivers wanted`: the PCI IDs to give `derptool lxbuild` if a card has no Linux driver in the set.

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
        ["wanted"] => {
            let mut any = false;
            crate::pci::for_each(|f| {
                // network cards only: the compatibility layer has no other class yet
                if f.class() >> 16 == 2 {
                    any = true;
                    let id = f.read(0);
                    println!("{:04x}:{:04x}  {}", id & 0xFFFF, id >> 16, f.modalias());
                }
            });
            if any {
                println!("for a driver that is missing: `derptool lxbuild <vendor:device>` on a development machine");
            } else {
                println!("no network card found");
            }
        }
        _ => fail("usage: drivers update <https://folder with manifest.txt> | drivers wanted"),
    }
}
