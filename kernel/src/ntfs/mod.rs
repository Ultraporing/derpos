//! NTFS. Writing can replace the content of an existing file or change a range of it (`write_at`, `set_len`), create a new
//! file or folder where its directory index has room, and delete files and empty folders. A file that grows gets free clusters
//! from $Bitmap; a shrinking file keeps its clusters, a deleted one gives them back. A size
//! change updates the file's MFT record and its directory index entries. Layouts follow the Linux-NTFS project documentation: boot
//! sector, MFT records with update sequence fixups, attributes and runlists,
//! $ATTRIBUTE_LIST and $I30 B+tree indexes. Every on-disk value is untrusted;
//! slicing goes through `get`, so damage yields an error instead of a panic.

use crate::block::Result;
use crate::clock;
use crate::fs::{DirEntry, FileSystem, Kind};
use crate::part::Volume;
use crate::println;
use alloc::boxed::Box;
use alloc::string::String;
use alloc::vec::Vec;

mod clusters;
mod commit;
mod create;
mod delete;
mod dir;
mod entries;
mod format;
mod fs_impl;
mod index;
pub mod logfile;
mod mft;
mod modify;
mod read;
mod rename;
mod resize;

use create::{BAD_NAME, valid_name};
use format::*;

const REC_VOLUME: u64 = 3;
const REC_BITMAP: u64 = 6;
const REC_UPCASE: u64 = 10;
const AT_STANDARD_INFO: u32 = 0x10;
const AT_FILE_NAME: u32 = 0x30;
const AT_SECURITY: u32 = 0x50;
const AT_VOLUME_NAME: u32 = 0x60;
const AT_BITMAP: u32 = 0xB0;
const AT_ATTRIBUTE_LIST: u32 = 0x20;
const AT_VOLUME_INFO: u32 = 0x70;
const AT_DATA: u32 = 0x80;
const AT_INDEX_ROOT: u32 = 0x90;
const AT_INDEX_ALLOC: u32 = 0xA0;
const AT_REPARSE: u32 = 0xC0;

const REC_IN_USE: u64 = 1;
const REC_IS_DIR: u64 = 2;
const COMPRESSED_OR_ENCRYPTED: u16 = 0x40FF;
const SPARSE_FLAG: u16 = 0x8000;

const REC_ROOT: u64 = 5;
const REF_MASK: u64 = 0x0000_FFFF_FFFF_FFFF;
const SPARSE: u64 = u64::MAX;
const MAX_RUNS: usize = 1 << 20;
fn max_file() -> u64 {
    crate::mem::file_limit()
}
const MAX_ATTR_LIST: u64 = 4 << 20;
const MAX_DEPTH: u32 = 16;

const DAMAGED: &str = "damaged NTFS structure";
const COMPRESSED: &str = "compressed/encrypted NTFS files are not supported";

#[derive(Clone, Copy)]
struct Run {
    vcn: u64,
    len: u64,
    lcn: u64,
}

/// One attribute with all its pieces merged.
#[derive(Default)]
struct Attr {
    resident: bool,
    value: Vec<u8>,
    runs: Vec<Run>,
    size: u64,
    init: u64,
    end_vcn: u64,
    flags: u16,
    compression_unit: u64,
}

struct Ntfs {
    writable: bool,
    volume: Volume,
    bytes: u64,
    clusters: u64,
    sector_bytes: usize,
    cluster: u64,
    record_size: usize,
    mft: Vec<Run>,
    mft_records: u64,
    last: Option<(String, Attr, u64)>, // path, data and `Volume::writes` of the file read last
}

/// A changed record or index block, ready to be written.
struct Update {
    runs: Vec<Run>,
    offset: u64,
    data: Vec<u8>,
    protect: bool, // a record or index block with an update sequence array
}

/// Where the data of a file goes, and what its change needs besides.
struct Plan {
    runs: Vec<Run>,
    alloc: u64,               // allocated size in bytes
    mapping: Option<Vec<u8>>, // the new mapping pairs array, if the runs changed
    bitmap: Option<Update>,
}

struct Index {
    alloc: Option<Attr>,
    block_size: u64,
    visits: u64,
    entries: Vec<(String, u64, u64)>,
}

/// The volume's name (`$VOLUME_NAME` of the $Volume record), read without mounting anything for writing.
pub fn label(volume: &Volume) -> Option<String> {
    let fs = open(volume, false).ok()??;
    let name = fs.attr(REC_VOLUME, AT_VOLUME_NAME, "").ok()??;
    let units: Vec<u16> = name.value.chunks_exact(2).take(128).map(|b| u16::from_le_bytes([b[0], b[1]])).collect();
    (name.resident && !units.is_empty()).then(|| String::from_utf16_lossy(&units))
}

/// Reads the boot sector and the start of the MFT; Ok(None): this is not NTFS.
fn open(volume: &Volume, writable: bool) -> Result<Option<Ntfs>> {
    const BOOT: &str = "damaged NTFS boot sector";
    if volume.sectors < 16 {
        return Ok(None);
    }
    let mut bs = [0u8; 512];
    volume.read(0, &mut bs)?;
    if &bs[3..11] != b"NTFS    " {
        return Ok(None);
    }
    let sector_bytes = le(&bs, 0x0B, 2)?;
    let raw = bs[0x0D] as u32;
    let per_cluster = match raw {
        0..=0x80 => raw as u64,
        244..=255 => 1 << (256 - raw), // negative exponent
        _ => 0,
    };
    let (total, mft_lcn) = (le(&bs, 0x28, 8)?, le(&bs, 0x30, 8)?);
    if bs[510..] != [0x55, 0xAA]
        || ![512, 1024, 2048, 4096].contains(&sector_bytes)
        || !per_cluster.is_power_of_two()
        || sector_bytes * per_cluster > 2 << 20
        || total == 0
        || total >> 48 != 0
    {
        return Err(BOOT);
    }
    let cluster = sector_bytes * per_cluster;
    // Positive: clusters per record. Negative: 2^-n bytes.
    let record_size = match bs[0x40] as i8 {
        n @ 1..=64 => n as u64 * cluster,
        n @ -16..=-1 => 1 << -n,
        _ => 0,
    };
    let bytes = (volume.sectors * 512).min(total * sector_bytes);
    let clusters = bytes / cluster;
    if !(1024..=65536).contains(&record_size) || !record_size.is_power_of_two() || mft_lcn >= clusters {
        return Err(BOOT);
    }
    let first_len = record_size.div_ceil(cluster);
    if first_len > clusters - mft_lcn {
        return Err(DAMAGED);
    }
    let mut fs = Ntfs {
        writable,
        volume: volume.clone(),
        bytes,
        clusters,
        sector_bytes: sector_bytes as usize,
        cluster,
        record_size: record_size as usize,
        mft: alloc::vec![Run { vcn: 0, len: first_len, lcn: mft_lcn }],
        mft_records: 1,
        last: None,
    };

    // Record 0 lies at the start of the MFT. Its first $DATA piece maps the MFT
    // far enough to reach $MFT's extension records, if any.
    const MFT: &str = "damaged $MFT";
    let record = fs.record(0)?;
    let a = find_in_record(&record, AT_DATA, "", None).filter(|a| a[8] != 0).ok_or(MFT)?;
    let mut data = Attr::default();
    fs.add_piece(a, &mut data, true)?;
    for pass in 0..2 {
        let covered = data.end_vcn.saturating_mul(cluster);
        fs.mft = core::mem::take(&mut data.runs);
        fs.mft_records = data.size.min(covered) / record_size;
        if pass == 0 {
            data = fs.attr(0, AT_DATA, "")?.ok_or(MFT)?;
            if data.resident || data.flags & COMPRESSED_OR_ENCRYPTED != 0 {
                return Err(MFT);
            }
        }
    }
    if fs.mft_records < 16 {
        return Err(MFT);
    }
    let root = fs.entry_record(REC_ROOT)?;
    if le(&root, 0x16, 2)? & REC_IS_DIR == 0 {
        return Err("damaged NTFS: no root directory");
    }
    Ok(Some(fs))
}

/// Ok(None) means "this is not NTFS".
pub fn mount(volume: &Volume, writable: bool) -> Result<Option<Box<dyn FileSystem>>> {
    let Some(fs) = open(volume, writable)? else { return Ok(None) };
    let clean = fs.check_state();
    if writable {
        if !clean {
            return Err("NTFS: not writing to a dirty or hibernated volume, mount without -w");
        }
        println!("NTFS: files and folders can be created and deleted, files overwritten");
    }
    Ok(Some(Box::new(fs)))
}
