//! Moves the kernel image into the higher half, first thing after the firmware is left. Its pages get a second mapping
//! (writable and executable until `paging::init` replaces it with one per section) at `WINDOW + physical address` (PML4 slot 510), its base relocations are applied for that address and execution
//! continues there; the identity map is kept only for the code that needs it (`paging::drop_identity`). Heap and stacks
//! follow once the physical map exists (`mem::rebase`).

use core::arch::asm;
use core::sync::atomic::{AtomicU64, Ordering};

/// Where the image window starts: the image at physical address `p` is found at `WINDOW + p`.
pub const WINDOW: u64 = 0xFFFF_FF00_0000_0000;
/// PML4 slot of the window.
pub const SLOT: usize = 510;

/// Where the image lies in physical memory.
static BASE: AtomicU64 = AtomicU64::new(0);

const PRESENT_WRITE: u64 = 3;
const HUGE: u64 = 0x80;
const LARGE: u64 = 2 << 20;
const DIR64: u16 = 10;

#[repr(C, align(4096))]
struct Table([u64; 512]);

// The window's tables are part of the image: they exist before there is a heap and are never freed.
static mut ROOT: Table = Table([0; 512]);
static mut POINTERS: Table = Table([0; 512]);
static mut DIRECTORIES: [Table; 2] = [const { Table([0; 512]) }; 2];

/// Where the headers of the loaded image say how big it is and where its relocations are.
struct Image {
    size: u64,
    relocations: u64,
    relocations_size: u64,
}

/// Reads the headers of the PE32+ image at `base`, which the firmware loaded and checked.
unsafe fn headers(base: u64) -> Image {
    // SAFETY: the caller's image
    unsafe {
        let read = |at: u64| (at as *const u32).read_unaligned() as u64;
        let optional = base + read(base + 0x3C) + 24;
        let directory = optional + 112 + 5 * 8; // data directory 5: base relocations
        Image { size: read(optional + 56), relocations: read(directory), relocations_size: read(directory + 4) }
    }
}

/// A part of the image and what may be done with it.
pub struct Part {
    pub physical: u64,
    pub length: u64,
    pub writable: bool,
    pub executable: bool,
}

/// The headers and the sections of the image, as its headers name them; nothing else of it is ever used.
pub fn parts(mut visit: impl FnMut(Part)) {
    let base = BASE.load(Ordering::Relaxed);
    // SAFETY: the headers of the running image, which the firmware loaded and checked, seen through the window
    unsafe {
        let at = WINDOW + base;
        let read = |offset: u64| ((at + offset) as *const u32).read_unaligned() as u64;
        let header = read(0x3C);
        let sections = read(header + 6) & 0xFFFF;
        let table = header + 24 + (read(header + 20) & 0xFFFF);
        visit(Part { physical: base, length: read(header + 24 + 60), writable: false, executable: false });
        for section in 0..sections {
            let entry = table + 40 * section;
            let (length, offset, kind) = (read(entry + 8), read(entry + 12), read(entry + 36));
            // IMAGE_SCN_MEM_WRITE and IMAGE_SCN_MEM_EXECUTE
            let (writable, executable) = (kind & 0x8000_0000 != 0, kind & 0x2000_0000 != 0);
            assert!(offset % 4096 == 0 && !(writable && executable), "a section the window cannot protect");
            visit(Part { physical: base + offset, length, writable, executable });
        }
    }
}

/// Builds tables that are the firmware's plus the window, and switches to them.
unsafe fn map_window(base: u64, size: u64) {
    // SAFETY: the firmware's identity map is active and holds the image; nothing else runs
    unsafe {
        let firmware: u64;
        asm!("mov {}, cr3", out(reg) firmware);
        let root = (&raw mut ROOT).cast::<u64>();
        core::ptr::copy_nonoverlapping((firmware & !0xFFF) as *const u64, root, 512);
        assert!(root.add(SLOT).read() == 0, "the firmware uses the kernel's address window");
        let pointers = (&raw mut POINTERS).cast::<u64>();
        let first = base & !(LARGE - 1);
        let (mut at, end) = (first, base + size);
        assert!(end <= 512 << 30 && (end - 1) >> 30 <= (first >> 30) + 1, "the kernel image is out of reach");
        while at < end {
            let directory = (&raw mut DIRECTORIES).cast::<u64>().add(((at >> 30) - (first >> 30)) as usize * 512);
            *pointers.add((at >> 30) as usize & 511) = directory as u64 | PRESENT_WRITE;
            *directory.add((at >> 21) as usize & 511) = at | PRESENT_WRITE | HUGE;
            at += LARGE;
        }
        *root.add(SLOT) = pointers as u64 | PRESENT_WRITE;
        asm!("mov cr3, {}", in(reg) root as u64);
    }
}

/// Adds `WINDOW` to every address in the image that points into it. A value that no longer does was changed since the
/// image was loaded and is left alone.
unsafe fn relocate(base: u64, image: &Image) {
    // SAFETY: the relocations of the loaded image, written through the window (the firmware may protect the sections
    // in its own mapping)
    unsafe {
        let mut block = base + image.relocations;
        let end = block + image.relocations_size;
        while block + 8 <= end {
            let page = (block as *const u32).read_unaligned() as u64;
            let length = (block as *const u32).add(1).read_unaligned() as u64;
            if length < 8 || block + length > end {
                break;
            }
            for i in 0..(length - 8) / 2 {
                let entry = ((block + 8 + i * 2) as *const u16).read_unaligned();
                let kind = entry >> 12;
                if kind == 0 {
                    continue; // padding
                }
                assert!(kind == DIR64, "a relocation that cannot reach the higher half");
                let at = (WINDOW + base + page + (entry & 0xFFF) as u64) as *mut u64;
                let value = at.read_unaligned();
                if (base..=base + image.size).contains(&value) {
                    at.write_unaligned(value + WINDOW);
                }
            }
            block += length;
        }
    }
}

/// Maps the image at `base` into the window, relocates it and goes on there in `then(argument)`, on the same stack.
///
/// # Safety
/// Once, with interrupts off, one CPU, the firmware's identity map active; `base` is where the running image starts.
pub unsafe fn enter(base: u64, then: extern "win64" fn(u64) -> !, argument: u64) -> ! {
    // taken before the relocations: the address the code has now
    let target = then as usize as u64 + WINDOW;
    // SAFETY: the caller's promise
    unsafe {
        BASE.store(base, Ordering::Relaxed);
        let image = headers(base);
        map_window(base, image.size);
        relocate(base, &image);
        asm!(
            "and rsp, -16",
            "sub rsp, 32",
            "call {target}",
            target = in(reg) target,
            in("rcx") argument,
            options(noreturn),
        )
    }
}
