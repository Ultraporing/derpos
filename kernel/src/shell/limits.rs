//! `limits`: what this machine's RAM and devices make of the bounds (`crate::limits`), the grant of more memory per
//! program, and `limits check`, which takes large amounts of memory the way programs and drivers do.

use super::tmpfs::Tmp;
use crate::process::{self, Request};
use crate::{limits, mem, paging, pci, phys, println, script};
use alloc::alloc::{Layout, dealloc};

const USAGE: &str = "usage: limits [check | program <MiB>|all|default]";
const MIB: u64 = 1 << 20;

pub(super) fn command(args: &str) {
    let mut words = args.split_whitespace();
    let done = match (words.next(), words.next(), words.next()) {
        (None, ..) => {
            show();
            true
        }
        (Some("check"), None, _) => check(),
        (Some("program"), Some(amount), None) => grant(amount),
        _ => {
            println!("{USAGE}");
            false
        }
    };
    if !done {
        script::fail();
    }
}

fn grant(amount: &str) -> bool {
    match amount {
        "default" => limits::grant(None),
        "all" => limits::grant(Some(u64::MAX)),
        _ => match amount.parse::<u64>().ok().and_then(|n| n.checked_mul(MIB)).filter(|&n| n > 0) {
            Some(bytes) => limits::grant(Some(bytes)),
            None => {
                println!("{USAGE}");
                return false;
            }
        },
    }
    println!("one program may now have {} MiB", limits::program_memory() / MIB);
    true
}

fn show() {
    let (free, total) = mem::stats();
    println!(
        "memory: {} MiB, {} MiB free, {} MiB kept for the kernel",
        total >> 20,
        free >> 20,
        limits::reserve_of(total) >> 20
    );
    println!("memory of one program: {} MiB", limits::program_memory() / MIB);
    println!("threads of one program: {}", limits::threads());
    println!("open files of one program: {}", limits::open_files());
    println!("/tmp: {} MiB, {} files", limits::tmp_bytes() >> 20, limits::tmp_nodes());
    println!("a file read whole: {} MiB", mem::file_limit() / MIB);
    pci::for_each_memory_bar(|f, index, start, size| {
        let (bus, device, function) = f.location();
        // its first and last page: the whole BAR is mapped in one piece
        let mapped = paging::is_mapped(start) && paging::is_mapped(start + size - 1);
        println!(
            "bar {bus}:{device}.{function} {index}: {} KiB at {start:#x}{}",
            size >> 10,
            if mapped { "" } else { " NOT MAPPED" }
        );
    });
}

fn report(name: &str, result: Result<u64, &'static str>) -> bool {
    match result {
        Ok(bytes) => println!("limits: {name}: OK ({} MiB)", bytes / MIB),
        Err(e) => println!("limits: {name}: FAILED ({e})"),
    }
    result.is_ok()
}

/// A quarter of what is free, at most 2 GiB: more than every former fixed bound where the RAM allows it.
fn amount() -> u64 {
    (mem::spare() as u64 / 4).min(2 << 30) & !(MIB - 1)
}

fn check() -> bool {
    let program = report("program memory", process::memory_check(amount()));
    let contiguous = report("contiguous memory below 4 GiB", contiguous(amount().min(512 * MIB)));
    let tmp = report("a file in /tmp", tmp_file(amount().min(256 * MIB)));
    let bars = report("device memory", bars());
    program && contiguous && tmp && bars
}

/// What a device with 32 bit addresses gets as one block.
fn contiguous(bytes: u64) -> Result<u64, &'static str> {
    let layout = Layout::from_size_align(bytes.max(MIB) as usize, 4096).map_err(|_| "bad size")?;
    let memory = mem::alloc_below(layout, 1 << 32);
    if memory.is_null() {
        return Err("no free block of that size");
    }
    let inside = phys::of(memory) + layout.size() as u64 <= 1 << 32;
    // SAFETY: the block just allocated, its first and last byte
    let good = unsafe {
        memory.add(layout.size() - 1).write_volatile(0xA5);
        memory.read_volatile() == 0 && memory.add(layout.size() - 1).read_volatile() == 0xA5
    };
    // SAFETY: allocated with this layout
    unsafe { dealloc(memory, layout) };
    if inside && good { Ok(layout.size() as u64) } else { Err("wrong memory") }
}

fn tmp_file(bytes: u64) -> Result<u64, &'static str> {
    let mut tmp = Tmp::default();
    tmp.answer(Request::SetLen("/tmp/large".into(), bytes))?;
    let stat = tmp.answer(Request::Stat("/tmp/large".into()))?;
    let size = u64::from_le_bytes(stat.try_into().map_err(|_| "no size")?);
    let too_much = tmp.answer(Request::SetLen("/tmp/more".into(), limits::tmp_bytes() as u64));
    if size == bytes && too_much.is_err() { Ok(size) } else { Err("wrong size") }
}

/// Every memory BAR is mapped to its end; the shared memory device of QEMU (ivshmem, plain RAM) is written there too.
fn bars() -> Result<u64, &'static str> {
    let (mut largest, mut result) = (0, Ok(()));
    pci::for_each_memory_bar(|f, _, start, size| {
        largest = largest.max(size);
        let last = start + size - 8;
        if !paging::is_mapped(start) || !paging::is_mapped(last) {
            result = Err("a BAR is not mapped");
        } else if f.read(0) == 0x1110_1AF4 && size >= MIB {
            // SAFETY: the mapped end of a BAR that is memory
            unsafe {
                phys::ptr::<u64>(last).write_volatile(0x4465_7270_4241_5221);
                if phys::ptr::<u64>(last).read_volatile() != 0x4465_7270_4241_5221 {
                    result = Err("the end of the shared memory does not keep what is written");
                }
            }
        }
    });
    result.map(|()| largest)
}
