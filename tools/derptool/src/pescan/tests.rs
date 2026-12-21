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
    assert!(reason(&|pe| pe.size_of_image = 0x1100_0000).contains("256 MiB"));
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
    assert_eq!(kind("KERNEL32.dll", "NoSuchFunctionW"), Kind::Core);
    assert_eq!(kind("api-ms-win-core-file-l1-1-0.dll", "NoSuchFunctionW"), Kind::Core);
    assert_eq!(kind("api-ms-win-crt-heap-l1-1-0.dll", "malloc"), Kind::Runtime);
    assert_eq!(kind("VCRUNTIME140.dll", "_CxxThrowException"), Kind::Runtime);
    assert_eq!(kind("helper.dll", "help"), Kind::Present);
    assert_eq!(kind("helper.dll", "#3"), Kind::Ordinal);
    assert_eq!(kind("d3d11.dll", "D3D11CreateDevice"), Kind::System);
    assert_eq!(kind("steam_api64.dll", "SteamAPI_Init"), Kind::Absent);
}

#[test]
fn a_folder_is_scanned_with_the_dlls_beside_the_program() {
    let root = folder("scan");
    let game = root.join("game");
    std::fs::create_dir_all(game.join("_CommonRedist")).unwrap();
    let mut exe = Pe::new();
    exe.imports(&[("helper.dll", &["help"]), ("KERNEL32.dll", &["ExitProcess"])]);
    std::fs::write(game.join("game.exe"), exe.build()).unwrap();
    let mut dll = Pe::new();
    dll.exports(&["help"]);
    dll.imports(&[("KERNEL32.dll", &["CreateProcessWithTokenW"])]);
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
    assert_eq!(game.missing, [(Kind::Core, String::from("kernel32!CreateProcessWithTokenW"))]);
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
    directory.extend_from_slice(&0x200_0000u32.to_le_bytes()); // 32 MiB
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

/// A folder below the repository's scratch folder, never on the system drive's temp folder.
fn folder(name: &str) -> std::path::PathBuf {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../.scratch/pescan-tests")
        .join(format!("{name}-{}", std::process::id()));
    std::fs::create_dir_all(&path).unwrap();
    path
}

/// Scans a folder with these files and returns what `game.exe` misses.
fn missing_of(name: &str, files: &[(&str, &Pe)]) -> Vec<(Kind, String)> {
    let root = folder(name);
    for (file, pe) in files {
        std::fs::write(root.join(file), pe.build()).unwrap();
    }
    let mut result = scan::scan(std::slice::from_ref(&root), &|_| false);
    std::fs::remove_dir_all(&root).unwrap();
    let game = result.programs.remove(0);
    assert_eq!(game.rejected, None);
    game.missing
}

fn importing(list: &[(&str, &[&str])]) -> Pe {
    let mut pe = Pe::new();
    pe.imports(list);
    pe
}

fn exporting(names: &[&str], imports: &[(&str, &[&str])]) -> Pe {
    let mut pe = importing(imports);
    pe.exports(names);
    pe
}

#[test]
fn a_dll_name_cannot_leave_the_folder() {
    let root = folder("names");
    std::fs::write(root.join("a.dll"), b"x").unwrap();
    assert!(scan::beside(&root, "a.dll").is_some());
    for name in ["c:evil", "C:evil.dll", "..\\a.dll", "sub/a.dll", ".."] {
        assert_eq!(scan::beside(&root, name), None, "{name}");
    }
    std::fs::remove_dir_all(&root).unwrap();
}

#[test]
fn the_runtime_api_sets_load_the_ucrtbase_beside_the_program() {
    let game = importing(&[("api-ms-win-crt-heap-l1-1-0.dll", &["_my_alloc"])]);
    let ucrt = exporting(&["_my_alloc"], &[]);
    assert_eq!(missing_of("ucrt", &[("game.exe", &game), ("ucrtbase.dll", &ucrt)]), []);
}

#[test]
fn a_dll_with_big_thread_storage_is_loaded_as_in_the_kernel() {
    let game = importing(&[("helper.dll", &["help"])]);
    let mut helper = exporting(&["help"], &[]);
    let mut directory = [0u8; 40];
    directory[32..36].copy_from_slice(&0x20_0000u32.to_le_bytes());
    helper.tls = helper.put(&directory);
    assert_eq!(missing_of("tls", &[("game.exe", &game), ("helper.dll", &helper)]), []);
}

#[test]
fn a_dll_that_is_only_imported_by_number_is_not_loaded() {
    let game = importing(&[("helper.dll", &["#1"])]);
    let helper = exporting(&[], &[("KERNEL32.dll", &["CreateProcessWithTokenW"])]);
    let missing = missing_of("ordinal", &[("game.exe", &game), ("helper.dll", &helper)]);
    assert_eq!(missing, [(Kind::Ordinal, String::from("helper!#1"))]);
}

#[test]
fn a_function_a_dll_beside_the_program_lacks_keeps_its_name() {
    let game = importing(&[("helper.dll", &["gone"])]);
    let missing = missing_of("export", &[("game.exe", &game), ("helper.dll", &exporting(&["help"], &[]))]);
    assert_eq!(missing, [(Kind::Absent, String::from("helper!gone"))]);
}

#[test]
fn dlls_that_do_not_fit_beside_each_other_are_reported() {
    let game = importing(&[("one.dll", &["a"]), ("two.dll", &["b"])]);
    let (mut one, mut two) = (exporting(&["a"], &[]), exporting(&["b"], &[]));
    (one.size_of_image, two.size_of_image) = (0x320_0000, 0x320_0000);
    let missing = missing_of("room", &[("game.exe", &game), ("one.dll", &one), ("two.dll", &two)]);
    assert!(missing.iter().any(|(_, what)| what.contains("two") && what.contains("no room")), "{missing:?}");
}

#[test]
fn a_table_that_ends_in_the_zero_filled_part_of_a_section_is_read() {
    let mut pe = importing(&[("KERNEL32.dll", &["ExitProcess"])]);
    let length = pe.build().len() as u32 - 0x400;
    pe.raw_size = Some(length - 20); // the closing descriptor is not in the file
    let file = pe.build();
    let header = parse(&file).unwrap();
    assert_eq!(image::imports(&file, &header).unwrap().len(), 1);
}

#[test]
fn control_characters_from_a_file_do_not_reach_the_terminal() {
    let file = importing(&[("a\x1b]0;x.dll", &["f\x07g"])]).build();
    let header = parse(&file).unwrap();
    let imports = image::imports(&file, &header).unwrap();
    assert!(!format!("{}{}", imports[0].0, imports[0].1[0]).chars().any(char::is_control));
}

#[test]
fn a_file_without_mz_and_a_relocation_outside_the_sections_are_refused() {
    let mut file = Pe::new().build();
    file[0] = b'X';
    assert!(parse(&file).is_err());
    let mut pe = Pe::new();
    // one block: page 0x8000, one 64 bit relocation
    let at = pe.put(&[0, 0x80, 0, 0, 12, 0, 0, 0, 0, 0xA0, 0, 0]);
    pe.relocations = (at, 12);
    let file = pe.build();
    let header = parse(&file).unwrap();
    assert!(image::relocations(&file, &header).is_err());
}

/// A small deterministic fuzz run: the parsers may refuse a damaged file, they must not panic or hang.
#[test]
fn damaged_files_never_crash_the_parsers() {
    let mut pe = exporting(&["help"], &[("KERNEL32.dll", &["ExitProcess", "#7"])]);
    let at = pe.put(&[0, 0x10, 0, 0, 12, 0, 0, 0, 0, 0xA0, 0, 0]);
    pe.relocations = (at, 12);
    pe.tls = pe.put(&[0; 40]);
    let good = pe.build();
    let mut state = 0x2545_F491_4F6C_DD1Du64;
    let mut random = move |limit: usize| {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        (state % limit as u64) as usize
    };
    for round in 0..20_000 {
        let mut file = good.clone();
        for _ in 0..1 + random(8) {
            let at = random(file.len() - 4);
            let value = [0u32, 1, 0x7FFF_FFFF, 0xFFFF_FFFF, random(1 << 16) as u32][random(5)];
            file[at..at + 4].copy_from_slice(&value.to_le_bytes());
        }
        if round % 7 == 0 {
            file.truncate(random(file.len()));
        }
        if let Ok(header) = parse(&file) {
            let _ = image::imports(&file, &header);
            let _ = image::exports(&file, &header);
            let _ = image::relocations(&file, &header);
            let _ = image::thread_storage(&file, &header);
        }
    }
}
