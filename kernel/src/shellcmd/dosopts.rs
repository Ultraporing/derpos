//! The options of `dos`, read once: a batch file hands them on as values, never as words of a command line, so that
//! nothing it `SET`s can turn into an option.

use alloc::string::String;
use alloc::vec::Vec;

/// Environment variables at a time.
const VARIABLES: usize = 64;

pub const USAGE: &str =
    "usage: dos [-p] [-m] [-n [--listen]] [-e NAME=value] [-a <floppy>] [-d <cd>] <program|file.bat> [arguments]";

#[derive(Clone, Default)]
pub struct Options {
    /// `-p`: offer the DPMI host.
    pub dpmi: bool,
    /// `-m`: the program may record.
    pub microphone: bool,
    /// `-n`: a packet driver.
    pub network: bool,
    /// `--listen`: the program may be reached from the network.
    pub listen: bool,
    /// The environment, as (name, value); a name appears once.
    pub variables: Vec<(String, String)>,
    /// `-a` (false: drive A:) and `-d` (true: drive D:) with the volume.
    pub drives: Vec<(bool, String)>,
}

impl Options {
    /// Reads the options in front of `words`; answers with the place of the program.
    pub fn parse(words: &[String]) -> Result<(Options, usize), &'static str> {
        let mut options = Options::default();
        let mut at = 0;
        while let Some(word) = words.get(at) {
            let value = || words.get(at + 1).ok_or(USAGE);
            match word.as_str() {
                "-p" => options.dpmi = true,
                "-m" => options.microphone = true,
                "-n" => options.network = true,
                "--listen" => options.listen = true,
                "-e" => {
                    options.set(value()?)?;
                    at += 1;
                }
                "-a" | "-d" => {
                    options.drives.push((word == "-d", value()?.clone()));
                    at += 1;
                }
                _ => break,
            }
            at += 1;
        }
        if options.listen && !options.network {
            return Err("--listen needs -n");
        }
        Ok((options, at))
    }

    /// `NAME=value`: the later one of a name wins.
    fn set(&mut self, text: &str) -> Result<(), &'static str> {
        let (name, value) = text.split_once('=').filter(|(n, _)| !n.is_empty()).ok_or("-e needs NAME=value")?;
        self.variables.retain(|(n, _)| !n.eq_ignore_ascii_case(name));
        if self.variables.len() >= VARIABLES {
            return Err("too many environment variables (64 at most)");
        }
        self.variables.push((String::from(name), String::from(value)));
        Ok(())
    }
}
