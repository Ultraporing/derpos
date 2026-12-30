//! The PE32 reader of the kernel (`process/win32/image.rs`) against its test programs and damaged copies of them.

#[path = "../../../../kernel/src/process/win32/image.rs"]
mod image;

use image::{Budget, is_pe32, load, size_of};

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

#[test]
fn the_test_dll_has_its_exports_and_thread_data() {
    use image::{Target, load_dll};
    let image =
        load_dll(&crate::pe32::library(), 0x3000_0000, &mut Budget::default()).unwrap_or_else(|e| panic!("{e}"));
    let names: Vec<&str> = image.exports.iter().map(|e| e.name.as_str()).collect();
    assert_eq!(names, ["#1", "#2", "#3", "#4", "answer", "callbacks", "last_error", "thread_value"]);
    assert!(image.exports.iter().filter(|e| matches!(e.target, Target::Rva(at) if at >= 0x1000)).count() >= 6);
    assert!(image.exports.iter().any(|e| matches!(&e.target, Target::Forward(to) if to == "KERNEL32.SetLastError")));
    let tls = image.tls.unwrap_or_else(|| panic!("no thread local storage"));
    assert_eq!((tls.data, tls.zero, tls.callbacks.len()), (vec![5, 0, 0, 0], 4, 1));
    assert!(load(&crate::pe32::library(), WINDOW, 0x40_0000).is_err());
    // what places a DLL before it is read
    assert_eq!(size_of(&crate::pe32::library()), Some(0x4000));
    assert_eq!(size_of(b"MZ"), None);
    assert!(load_dll(&crate::pe32::program(), 0x3000_0000, &mut Budget::default()).is_err());
}

#[test]
fn damaged_dlls_are_refused_or_read_and_never_panic() {
    let good = crate::pe32::library();
    for at in 0..good.len() {
        for value in [0, 1, 0x7F, 0x80, 0xFF] {
            let mut bad = good.clone();
            bad[at] = value;
            if let Ok(image) = image::load_dll(&bad, 0x3000_0000, &mut Budget::default()) {
                assert!(image.tls.is_none_or(|t| t.index_at as usize + 4 <= image.data.len()));
            }
        }
        let _ = image::load_dll(&good[..at], 0x3000_0000, &mut Budget::default());
    }
}

#[test]
fn all_dlls_of_a_program_share_one_budget() {
    let dll = crate::pe32::library();
    let load = |budget: &mut Budget| image::load_dll(&dll, 0x3000_0000, budget);
    let mut budget = Budget::default();
    let (exports, names) = (budget.exports, budget.names);
    assert!(load(&mut budget).is_ok());
    let (exports, names) = (exports - budget.exports, names - budget.names);
    assert!(exports > 0 && names > 0);
    for mut budget in [Budget { exports, ..Budget::default() }, Budget { names, ..Budget::default() }] {
        assert!(load(&mut budget).is_ok());
        assert!(load(&mut budget).is_err());
    }
}
