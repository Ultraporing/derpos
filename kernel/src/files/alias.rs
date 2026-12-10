//! `alias`: names of the user's choice for volumes (docs/volumes.md). `alias` lists them, `alias <volume> <name>`
//! sets one (an alias is shown instead of the volume's label, which stays on the disk untouched), `alias -d
//! <name|volume>` removes one. They live in the settings and so in `derpos.conf` (`settings save`), stored under
//! the volume's GPT partition GUID or file system serial. The explorer's "Set alias..." comes here too.

use super::names::{self, Ident};
use super::{Files, word};
use crate::block::Result;
use crate::settings::{self, volumes};
use crate::{println, script};
use alloc::string::String;
use alloc::vec::Vec;

const USAGE: &str = "usage: alias [<volume> <name> | -d <name|volume>]  (volume: id, alias or label from lsblk)";

impl Files {
    pub(super) fn alias_command(&mut self, mut args: &str) -> Result<()> {
        self.sync_volumes();
        match word(&mut args) {
            "" => self.list_aliases(),
            "-d" => {
                let what = args.trim().trim_matches('"');
                if what.is_empty() {
                    println!("{USAGE}");
                    script::fail();
                    return Ok(());
                }
                let gone = self.remove_alias(what)?;
                println!("alias: {gone} removed (`settings save` keeps that)");
            }
            volume => {
                let name = args.trim().trim_matches('"');
                if name.is_empty() {
                    println!("{USAGE}");
                    script::fail();
                    return Ok(());
                }
                let id = self.set_alias(volume, name)?;
                println!("alias: {id} is now called {name} (`settings save` writes it to derpos.conf)");
            }
        }
        Ok(())
    }

    fn list_aliases(&mut self) {
        let aliases = names::aliases();
        if aliases.is_empty() {
            println!("no aliases (alias <volume> <name> sets one)");
            return;
        }
        let idents = self.idents().to_vec();
        for (key, name) in &aliases {
            match idents.iter().find(|i| i.key.as_deref() == Some(key.as_str())) {
                Some(i) => println!("{name}  {}  label {}  ({key})", i.id, i.label.as_deref().unwrap_or("none")),
                None => println!("{name}  not connected  ({key})"),
            }
        }
    }

    /// Gives the volume `volume` (id, alias or label) the alias `name`, replacing its old one. Returns its id.
    pub fn set_alias(&mut self, volume: &str, name: &str) -> Result<String> {
        let at = self.find_volume(volume)?;
        let idents: Vec<Ident> = self.idents().to_vec();
        let this = &idents[at];
        let key = this
            .key
            .clone()
            .ok_or("this volume has no GPT GUID or file system serial: an alias could not find it again")?;
        let name = name.trim();
        volumes::check_name(name)?;
        let aliases = names::aliases();
        if aliases.iter().any(|(k, n)| *k != key && n.eq_ignore_ascii_case(name)) {
            return Err("another volume has this alias");
        }
        if idents.iter().enumerate().any(|(n, i)| n != at && i.base_name().eq_ignore_ascii_case(name)) {
            return Err("another volume is called that (its label)");
        }
        if aliases.len() >= volumes::MAX_ALIASES && !aliases.iter().any(|(k, _)| *k == key) {
            return Err("too many aliases (32): remove one first");
        }
        settings::update(|s| {
            s.aliases.retain(|(k, _)| *k != key);
            s.aliases.push((key.clone(), String::from(name)));
        });
        Ok(this.id.clone())
    }

    /// Removes an alias, named by itself or by its volume. Returns the alias.
    pub fn remove_alias(&mut self, what: &str) -> Result<String> {
        let aliases = names::aliases();
        let key = match aliases.iter().find(|(_, n)| n.eq_ignore_ascii_case(what)) {
            Some((key, _)) => key.clone(),
            None => {
                let at = self.find_volume(what)?;
                self.idents()[at].key.clone().ok_or("this volume has no alias")?
            }
        };
        let name = aliases.iter().find(|(k, _)| *k == key).map(|(_, n)| n.clone()).ok_or("this volume has no alias")?;
        settings::update(|s| s.aliases.retain(|(k, _)| *k != key));
        Ok(name)
    }
}
