//! Ports of the disk image makers (mkdisk, mkext4, mkderpfs, mk4k, make-roots, mkunifont).
//! Output is byte-identical to the Python originals; the only randomness is the GUIDs (see common::uuid4).

mod bootstick;
mod common;
mod mk4k;
mod mkderpfs;
pub(crate) mod mkdisk;
mod mkext4;
mod roots;
mod system;
mod unicat;
mod unifont;

pub fn run(tool: &str, args: &[String]) -> i32 {
    let r = match tool {
        "mkdisk" => mkdisk::run(args),
        "bootstick" => bootstick::run(args),
        "sysdisk" => system::run(args),
        "mkext4" => mkext4::run(args),
        "mkderpfs" => mkderpfs::run(args),
        "mk4k" => mk4k::run(args),
        "make-roots" => roots::run(args),
        "mkunifont" => unifont::run(args),
        _ => Err(format!("{tool}: unknown tool")),
    };
    match r {
        Ok(code) => code,
        Err(e) => {
            eprintln!("{e}");
            1
        }
    }
}

/// For tests that edit partition tables: the checksum of GPT and the DerpFS type as an entry stores it.
pub(crate) use common::crc32;

pub(crate) fn gpt_guid_derpfs() -> [u8; 16] {
    common::Uuid::parse(common::GPT_DERPFS).bytes_le()
}
