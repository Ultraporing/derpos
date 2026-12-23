//! `hello-winstd procenv SELF`: what a child gets from its parent: the environment variables and the current folder.
//! `SELF` is this program's own file, started again as `child env ...` or `child cwd`. The output is the same on
//! Windows and on DerpOS: only the last part of a folder name is printed.

use crate::procs::{ProcessInfo, StartupInfo, finish, wide};
use std::ffi::c_void;

unsafe extern "system" {
    fn SetEnvironmentVariableW(name: *const u16, value: *const u16) -> i32;
    fn SetEnvironmentVariableA(name: *const u8, value: *const u8) -> i32;
    fn GetLastError() -> u32;
    fn CreateProcessW(
        application: *const u16,
        command_line: *mut u16,
        process_security: *const c_void,
        thread_security: *const c_void,
        inherit: i32,
        flags: u32,
        environment: *const c_void,
        directory: *const u16,
        startup: *const StartupInfo,
        info: *mut ProcessInfo,
    ) -> i32;
    fn CreateProcessA(
        application: *const u8,
        command_line: *mut u8,
        process_security: *const c_void,
        thread_security: *const c_void,
        inherit: i32,
        flags: u32,
        environment: *const c_void,
        directory: *const u8,
        startup: *const StartupInfo,
        info: *mut ProcessInfo,
    ) -> i32;
}

const UNICODE_ENVIRONMENT: u32 = 0x400;

fn set(name: &str, value: Option<&str>) -> (i32, u32) {
    let (name, value) = (wide(name), value.map(wide));
    let ok = unsafe { SetEnvironmentVariableW(name.as_ptr(), value.as_ref().map_or(std::ptr::null(), |v| v.as_ptr())) };
    (ok, if ok != 0 { 0 } else { unsafe { GetLastError() } })
}

/// A block of environment variables: each `NAME=value` and a NUL, and a last NUL.
fn block(entries: &[&str]) -> Vec<u16> {
    let mut block: Vec<u16> = entries.iter().flat_map(|e| e.encode_utf16().chain([0])).collect();
    block.extend([0, 0]);
    block
}

/// Starts the program with this environment (None: the parent's) and folder (None: the parent's).
fn start(program: &str, rest: &str, environment: Option<&[u16]>, folder: Option<&str>) -> Result<ProcessInfo, u32> {
    launch(program, rest, 0, environment, folder)
}

/// The same with more creation flags.
pub(crate) fn launch(
    program: &str,
    rest: &str,
    flags: u32,
    environment: Option<&[u16]>,
    folder: Option<&str>,
) -> Result<ProcessInfo, u32> {
    let mut line = wide(&format!("\"{program}\" child {rest}"));
    let folder = folder.map(wide);
    let startup = StartupInfo::new();
    let mut info = ProcessInfo::default();
    let ok = unsafe {
        CreateProcessW(
            std::ptr::null(),
            line.as_mut_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            0,
            flags | if environment.is_some() { UNICODE_ENVIRONMENT } else { 0 },
            environment.map_or(std::ptr::null(), |e| e.as_ptr().cast()),
            folder.as_ref().map_or(std::ptr::null(), |f| f.as_ptr()),
            &startup,
            &mut info,
        )
    };
    if ok != 0 { Ok(info) } else { Err(unsafe { GetLastError() }) }
}

fn run_child(name: &str, program: &str, rest: &str, environment: Option<&[u16]>, folder: Option<&str>) {
    match start(program, rest, environment, folder) {
        Ok(child) => finish(name, child),
        Err(e) => println!("{name}: start failed {e}"),
    }
}

fn tail(path: &std::path::Path) -> String {
    path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()
}

fn environment(program: &str) {
    println!("set: {:?}", set("DERP_A", Some("one")));
    println!("get: {:?} {:?}", std::env::var("DERP_A"), std::env::var("derp_a"));
    println!("name with =: {:?}", set("DERP=X", Some("x")).0);
    println!("remove missing: {:?}", set("DERP_NONE", None));
    run_child("inherited", program, "env", None, None);
    // an empty value is a value; a changed one is the new one
    set("DERP_A", Some(""));
    println!("empty: {:?}", std::env::var("DERP_A"));
    set("DERP_A", Some("two"));
    run_child("changed", program, "env", None, None);
    println!("remove: {:?}", set("DERP_A", None));
    println!("removed: {:?}", std::env::var("DERP_A").is_err());
    run_child("removed", program, "env", None, None);
    let own = block(&["DERP_B=own", "derp_c=lower", "=C:=C:\\x"]);
    run_child("own block", program, "env", Some(&own), None);
    // the same with a block of bytes, and no environment at all
    let ansi = b"DERP_C=ansi\0DERP_B=from bytes\0\0";
    let mut line = format!("\"{program}\" child env\0").into_bytes();
    let startup = StartupInfo::new();
    let mut info = ProcessInfo::default();
    let ok = unsafe {
        CreateProcessA(
            std::ptr::null(),
            line.as_mut_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            0,
            0,
            ansi.as_ptr().cast(),
            std::ptr::null(),
            &startup,
            &mut info,
        )
    };
    if ok != 0 {
        finish("ansi block", info);
    } else {
        println!("ansi block: start failed {}", unsafe { GetLastError() });
    }
    println!("ansi set: {}", unsafe { SetEnvironmentVariableA(c"DERP_D".as_ptr().cast(), c"four".as_ptr().cast()) });
    println!("ansi get: {:?}", std::env::var("DERP_D"));
    let empty = block(&[]);
    run_child("empty block", program, "env", Some(&empty[..1]), None);
    set("DERP_D", None);
}

fn folders(program: &str) {
    let start_folder = std::env::current_dir().unwrap_or_default();
    let _ = std::fs::create_dir("cwdsub");
    let _ = std::fs::write("cwdsub/marker.txt", "marker");
    println!("missing folder: {:?}", std::env::set_current_dir("cwdnone").map_err(|e| e.raw_os_error()));
    println!("file as folder: {:?}", std::env::set_current_dir("cwdsub/marker.txt").map_err(|e| e.raw_os_error()));
    println!("set: {:?}", std::env::set_current_dir("cwdsub").is_ok());
    println!(
        "now: {:?} {:?}",
        tail(&std::env::current_dir().unwrap_or_default()),
        std::fs::read_to_string("marker.txt")
    );
    run_child("inherited folder", program, "cwd", None, None);
    // the child starts in the folder it is given, whatever the parent's is
    run_child("given folder", program, "cwd", None, start_folder.to_str());
    println!("up: {:?}", std::env::set_current_dir("..").is_ok());
    println!("marker below: {:?}", std::fs::read_to_string("cwdsub/marker.txt"));
    println!("marker here: {:?}", std::fs::read_to_string("marker.txt").is_err());
    let sub = std::env::current_dir().unwrap_or_default().join("cwdsub");
    run_child("sub folder", program, "cwd", None, sub.to_str());
    println!("bad folder: {:?}", start(program, "cwd", None, Some("cwdnone\\nothing")).err());
    println!("file as child folder: {:?}", start(program, "cwd", None, sub.join("marker.txt").to_str()).err());
    println!("back: {:?}", std::env::set_current_dir(&start_folder).is_ok());
    let _ = std::fs::remove_file("cwdsub/marker.txt");
    let _ = std::fs::remove_dir("cwdsub");
}

pub fn run(program: &str) {
    environment(program);
    folders(program);
    println!("procenv: done");
}

/// The other side: what the child sees.
pub fn child(arguments: &[String]) {
    match arguments.first().map(String::as_str) {
        Some("env") => {
            let own: Vec<String> = std::env::vars()
                .filter(|(n, _)| n.to_ascii_uppercase().starts_with("DERP_"))
                .map(|(n, v)| format!("{n}={v}"))
                .collect();
            let mut own = own;
            own.sort();
            println!("child env: {own:?}");
            println!("child env: {:?} {:?}", std::env::var("derp_b"), std::env::var("DERP_NONE").is_err());
        }
        Some("cwd") => {
            let folder = std::env::current_dir().unwrap_or_default();
            // a folder of the test machine is not named: only whether it is the one with the marker
            let name = tail(&folder);
            let name = if name == "cwdsub" { name.as_str() } else { "another folder" };
            println!("child cwd: {name:?} {:?}", std::fs::read_to_string("marker.txt").is_ok());
        }
        _ => println!("child: what?"),
    }
}
