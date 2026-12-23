//! The PE32 reader of the kernel (`process/win32/image.rs`) against its test programs and damaged copies of them.

#[path = "../../../../kernel/src/process/win32/image.rs"]
mod image;

use image::{is_pe32, load};

const WINDOW: std::ops::Range<u64> = 0x40_0000..0x3000_0000;

#[test]
fn the_test_program_is_moved_and_its_imports_are_read() {
    let file = crate::pe32::program();
    assert!(is_pe32(&file));
    let image = load(&file, WINDOW, 0x40_0000).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!((image.base, image.entry), (0x40_0000, 0x40_1000));
    assert_eq!(image.headers, 0x200);
    assert!(image.sections.iter().any(|s| s.execute && !s.write) && image.sections.iter().any(|s| s.write));
    assert!(image.imports.iter().any(|i| i.name == "WriteFile" && i.dll == "KERNEL32.dll"));
    assert!(load(&crate::pe32::broken(), WINDOW, 0x40_0000).is_err());
}

#[test]
fn damaged_copies_are_refused_or_read_and_never_panic() {
    let good = crate::pe32::program();
    for at in 0..good.len() {
        for value in [0, 1, 0x7F, 0x80, 0xFF] {
            let mut bad = good.clone();
            bad[at] = value;
            if let Ok(image) = load(&bad, WINDOW, 0x40_0000) {
                assert!(image.imports.iter().all(|i| i.slot as usize + 4 <= image.data.len()));
                assert!(image.sections.iter().all(|s| s.rva + s.length <= image.data.len() as u64));
            }
        }
        let _ = load(&good[..at], WINDOW, 0x40_0000);
    }
}
