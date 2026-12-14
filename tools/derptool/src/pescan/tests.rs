use super::classify::{Kind, Module, classify};
use super::pecheck::parse;
use super::testpe::Pe;
use super::{image, report, scan};

#[test]
fn a_small_program_is_accepted() {
    let header = parse(&Pe::new().build()).unwrap();
    assert_eq!(header.entry, 0x1000);
    assert_eq!(header.sections.len(), 1);
    assert_eq!(header.sections[0].copy, 16);
}

#[test]
fn every_rejection_names_its_reason() {
    let reason = |change: &dyn Fn(&mut Pe)| {
        let mut pe = Pe::new();
        change(&mut pe);
        parse(&pe.build()).err().unwrap()
    };
    assert!(reason(&|pe| pe.machine = 0x14C).contains("32-bit"));
    assert!(reason(&|pe| pe.size_of_image = 0x500_0000).contains("64 MiB"));
    assert!(reason(&|pe| pe.virtual_size = 0x20000).contains("outside the image"));
    assert!(reason(&|pe| pe.raw_size = Some(0x1000)).contains("cut off"));
    assert!(parse(b"MZ\0\0 a dos program").err().unwrap().contains("damaged"));
}

#[test]
fn a_virtual_size_of_zero_means_the_size_of_the_data() {
    let mut pe = Pe::new();
    pe.virtual_size = 0;
    let header = parse(&pe.build()).unwrap();
    assert_eq!((header.sections[0].length, header.sections[0].copy), (16, 16));
}

#[test]
fn imports_and_exports_are_read_from_the_file() {
    let mut pe = Pe::new();
    pe.imports(&[("KERNEL32.dll", &["ExitProcess", "#7"]), ("helper.dll", &["help"])]);
    pe.exports(&["alpha", "beta"]);
    let file = pe.build();
    let header = parse(&file).unwrap();
    let imports = image::imports(&file, &header).unwrap();
    assert_eq!(imports[0].0, "KERNEL32.dll");
    assert_eq!(imports[0].1, ["ExitProcess", "#7"]);
    assert_eq!(imports[1].1, ["help"]);
    assert_eq!(image::exports(&file, &header), ["alpha", "beta"]);
}

#[test]
fn a_broken_relocation_block_is_rejected() {
    let mut pe = Pe::new();
    let at = pe.put(&[0, 0x10, 0, 0, 4, 0, 0, 0]); // a block of 4 bytes is too short
    pe.relocations = (at, 8);
    let file = pe.build();
    let header = parse(&file).unwrap();
    assert!(image::relocations(&file, &header).err().unwrap().contains("relocation"));
}

#[test]
fn an_import_is_sorted_by_who_would_have_to_provide_it() {
    let local = Module { name: String::from("helper.dll"), exports: vec![String::from("help")] };
    let kind = |dll: &str, function: &str| classify(dll, function, std::slice::from_ref(&local), &|d| d == "d3d11");
    assert_eq!(kind("KERNEL32.dll", "ExitProcess"), Kind::Present);
    assert_eq!(kind("KERNEL32.dll", "CreateProcessW"), Kind::Core);
    assert_eq!(kind("api-ms-win-core-file-l1-1-0.dll", "FindFirstFileExW"), Kind::Core);
    assert_eq!(kind("api-ms-win-crt-heap-l1-1-0.dll", "malloc"), Kind::Runtime);
    assert_eq!(kind("VCRUNTIME140.dll", "_CxxThrowException"), Kind::Runtime);
    assert_eq!(kind("helper.dll", "help"), Kind::Present);
    assert_eq!(kind("helper.dll", "#3"), Kind::Ordinal);
    assert_eq!(kind("d3d11.dll", "D3D11CreateDevice"), Kind::System);
    assert_eq!(kind("steam_api64.dll", "SteamAPI_Init"), Kind::Absent);
}

#[test]
fn a_folder_is_scanned_with_the_dlls_beside_the_program() {
    let root = std::env::temp_dir().join(format!("derptool-pescan-{}", std::process::id()));
    let game = root.join("game");
    std::fs::create_dir_all(game.join("_CommonRedist")).unwrap();
    let mut exe = Pe::new();
    exe.imports(&[("helper.dll", &["help"]), ("KERNEL32.dll", &["ExitProcess"])]);
    std::fs::write(game.join("game.exe"), exe.build()).unwrap();
    let mut dll = Pe::new();
    dll.exports(&["help"]);
    dll.imports(&[("KERNEL32.dll", &["CreateProcessW"])]);
    std::fs::write(game.join("helper.dll"), dll.build()).unwrap();
    std::fs::write(game.join("_CommonRedist").join("setup.exe"), Pe::new().build()).unwrap();
    let mut old = Pe::new();
    old.machine = 0x14C;
    std::fs::write(game.join("old.exe"), old.build()).unwrap();

    let result = scan::scan(std::slice::from_ref(&root), &|_| false);
    std::fs::remove_dir_all(&root).unwrap();
    assert_eq!(result.programs.len(), 2, "the redistributable is left out");
    let game = result.programs.iter().find(|p| p.path.ends_with("game.exe")).unwrap();
    assert_eq!(game.rejected, None);
    assert_eq!(game.missing, [(Kind::Core, String::from("kernel32!CreateProcessW"))]);
    let old = result.programs.iter().find(|p| p.path.ends_with("old.exe")).unwrap();
    assert!(old.rejected.as_deref().unwrap().contains("32-bit"));
}

#[test]
fn the_report_counts_programs_per_reason_and_per_missing_function() {
    let program = |rejected: Option<&str>, missing: &[(Kind, &str)]| scan::Program {
        path: std::path::PathBuf::from("x.exe"),
        rejected: rejected.map(String::from),
        missing: missing.iter().map(|(k, w)| (*k, String::from(*w))).collect(),
    };
    let result = scan::Scan {
        programs: vec![
            program(Some("32-bit"), &[]),
            program(None, &[]),
            program(None, &[(Kind::Runtime, "msvcp140!a")]),
            program(None, &[(Kind::Core, "kernel32!B"), (Kind::Runtime, "msvcp140!a")]),
        ],
    };
    let text = report::summary(&result);
    assert!(text.contains("programs: 4"), "{text}");
    assert!(text.contains("1  32-bit"), "{text}");
    assert!(text.contains("1  nothing missing"), "{text}");
    assert!(text.contains("1  only the C/C++ runtime missing"), "{text}");
    assert!(text.contains("2  msvcp140!a"), "{text}");
    assert!(text.find("msvcp140!a") > text.find("kernel32!B"), "core before runtime: {text}");
}

#[test]
fn too_much_thread_local_storage_is_refused_like_in_the_kernel() {
    let mut pe = Pe::new();
    // IMAGE_TLS_DIRECTORY64: start, end, index, callbacks as addresses, then the zero fill
    let base = 0x1_4000_0000u64;
    let mut directory = Vec::new();
    for value in [base + 0x1000, base + 0x1010, 0, 0] {
        directory.extend_from_slice(&u64::to_le_bytes(value));
    }
    directory.extend_from_slice(&0x20_0000u32.to_le_bytes());
    directory.extend_from_slice(&[0; 4]);
    pe.tls = pe.put(&directory);
    let file = pe.build();
    let header = parse(&file).unwrap();
    assert!(image::thread_storage(&file, &header).err().unwrap().contains("thread local"));
}

#[test]
fn coverage_counts_programs_that_the_most_wanted_functions_would_complete() {
    let program = |missing: &[(Kind, &str)]| scan::Program {
        path: std::path::PathBuf::from("x.exe"),
        rejected: None,
        missing: missing.iter().map(|(k, w)| (*k, String::from(*w))).collect(),
    };
    let result = scan::Scan {
        programs: vec![
            program(&[(Kind::Core, "kernel32!A")]),
            program(&[(Kind::Core, "kernel32!A"), (Kind::Runtime, "msvcp140!x")]),
            program(&[(Kind::Core, "kernel32!A"), (Kind::Core, "kernel32!B")]),
            program(&[(Kind::System, "winmm!c")]),
        ],
    };
    assert_eq!(report::coverage(&result, 1), 2);
    assert_eq!(report::coverage(&result, 2), 3);
}
