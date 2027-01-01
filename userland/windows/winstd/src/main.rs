//! A Windows program with Rust's standard library (and the MSVC runtime), run by DerpOS's PE loader
//! and by Windows itself. `hello-winstd size FILE` prints a file's size, `copy A B` copies a file.

mod alertable;
mod badptr;
mod chainforged;
mod clipboard;
mod common;
mod completion;
mod context;
mod crt;
mod cxx;
mod dllmain;
mod dlls;
mod epilog;
mod fibers;
mod files;
mod gdi;
mod gui;
mod handlelist;
mod isa;
mod keys;
mod mapping;
mod memtime;
mod menus;
mod msgbox;
mod names;
mod net;
mod netapi;
mod netasync;
mod netoverlapped;
mod netreview;
mod once;
mod overlapped;
mod pipecalls;
mod pipes;
mod poke;
mod pool;
mod portforged;
mod procenv;
mod procs;
mod race;
mod regwrite;
mod seh;
mod sehfault;
mod sehmore;
mod sentquit;
mod shlwapi;
mod sizes;
mod stopped;
mod suspended;
mod sxs;
mod sync;
mod sysext;
mod sysui;
mod tls;
mod tools;
mod wave;
mod waveplay;
mod winpos;
mod writelayer;
mod writes;
mod wsock;

fn main() {
    let args: Vec<String> = std::env::args().collect();
    match args.get(1).map(String::as_str) {
        Some("size") => match std::fs::metadata(&args[2]) {
            Ok(m) => println!("{} is {} bytes", args[2], m.len()),
            Err(e) => println!("{}: {e}", args[2]),
        },
        Some("copy") => {
            match std::fs::read(&args[2]).and_then(|data| std::fs::write(&args[3], &data).map(|()| data.len())) {
                Ok(n) => println!("copied {n} bytes"),
                Err(e) => println!("copy failed: {e}"),
            }
        }
        Some("badptr") => badptr::run(),
        Some("tools") => tools::run(&args[2]),
        Some("fibers") => fibers::run(),
        Some("regwrite") => regwrite::run(&args[2]),
        Some("sxs") => sxs::run(),
        Some("poke") => poke::foreign(&args[2]),
        Some("race") => race::run(),
        Some("isa") => isa::run(),
        Some("seh") => seh::run(),
        Some("sehbad") => seh::unhandled(),
        Some("sehfault") => sehfault::run(),
        Some("sehstack") => sehmore::stack(sehfault::overflow),
        Some("sehunhandled") => sehfault::unhandled(),
        Some("sehfilter") => sehfault::filter(),
        Some("sehepilog") => epilog::run(),
        Some("sehsse") => sehmore::sse(),
        Some("sehbroken") => sehfault::broken(),
        Some("sehmore") => sehmore::run(),
        Some("cxx") => cxx::run(),
        Some("cxxnoexcept3") => cxx::leave_noexcept(3),
        Some("cxxnoexcept4") => cxx::leave_noexcept(4),
        Some("clipboard") => clipboard::run(&args[2..]),
        Some("sync") => sync::run(),
        Some("crt") => crt::run(),
        Some("sysext") => sysext::run(),
        Some("wsock") => wsock::run(),
        Some("net") => net::run(&args[2], &args[3]),
        Some("netserve") => net::serve(&args[2]),
        Some("netnotices") => netasync::notices(),
        Some("sysui") => sysui::run(),
        Some("menus") => menus::run(),
        Some("keys") => keys::run(),
        Some("common") => common::run(),
        Some("msgbox") => msgbox::run(),
        Some("names") => names::run(),
        Some("wave") => wave::run(),
        Some("waveplay") => waveplay::run(),
        Some("dlls") => dlls::run(),
        Some("dllpath") => dlls::path(),
        Some("dllloop") => dlls::endless(),
        Some("dllbroken") => dlls::broken(),
        Some("shlwapi") => shlwapi::run(std::env::args().nth(2)),
        Some("once") => once::run(),
        Some("pool") => pool::run(),
        Some("poolalone") => pool::alone(),
        Some("poolforged") => pool::forged(),
        Some("crtsys") => crt::system(),
        Some("tls") => tls::run(),
        Some("writes") => writes::run(),
        Some("overlay") => writelayer::run(&args[2]),
        Some("dllmain") => dllmain::run(),
        Some("dllrefused") => println!("dllrefused: the program ran"),
        Some("procs") => procs::run(&args[2]),
        Some("pipes") => pipes::run(&args[2]),
        Some("overlapped") => overlapped::run(),
        Some("completion") => completion::run(),
        Some("alertable") => alertable::run(&args[2]),
        Some("echochild") => alertable::echo_child(),
        Some("pipecalls") => pipecalls::run(),
        Some("portforged") => portforged::run(),
        Some("chainforged") => chainforged::run(&args[2]),
        Some("handlelist") => handlelist::run(&args[2]),
        Some("handlechild") => handlelist::child(&args[2..]),
        Some("capture") => overlapped::capture(&args[2]),
        Some("capturechild") => overlapped::capture_child(&args[2..]),
        Some("procenv") => procenv::run(&args[2]),
        Some("suspended") => suspended::run(&args[2]),
        Some("child") => procs::child(&args[2..]),
        Some("mapping") => mapping::run(),
        Some("memtime") => memtime::run(),
        Some("badthread") => sync::bad_thread(),
        Some("files") => {
            if let Err(e) = files::run(&args[2]) {
                println!("files: {e}");
            }
        }
        // loads TESTDLL.DLL from disk and calls its functions
        Some("dll") => {
            use std::ffi::{CStr, c_char, c_void};
            unsafe extern "system" {
                fn LoadLibraryA(name: *const c_char) -> *mut c_void;
                fn GetProcAddress(module: *mut c_void, name: *const c_char) -> *mut c_void;
            }
            unsafe {
                let module = LoadLibraryA(c"testdll.dll".as_ptr());
                if module.is_null() {
                    println!("dll: not found");
                    return;
                }
                let add: extern "system" fn(i32, i32) -> i32 =
                    std::mem::transmute(GetProcAddress(module, c"add".as_ptr()));
                let counter: extern "system" fn() -> i32 =
                    std::mem::transmute(GetProcAddress(module, c"counter".as_ptr()));
                let greeting: extern "system" fn() -> *const c_char =
                    std::mem::transmute(GetProcAddress(module, c"greeting".as_ptr()));
                let missing = GetProcAddress(module, c"nothing".as_ptr());
                println!(
                    "dll: add {}, counter {} {}, greeting {:?}, missing null {}",
                    add(40, 2),
                    counter(),
                    counter(),
                    CStr::from_ptr(greeting()),
                    missing.is_null()
                );
            }
        }
        // a window with the Win32 API: paints text, counts clicks and typed characters, ends with the key q
        Some("gui") => gui::run(),
        Some("sentquit") => sentquit::run(),
        // off-screen drawing: memory device contexts, bitmaps and BitBlt
        Some("gdi") => gdi::run(),
        // positions, sizes, DIB sections and bitmaps with no window shown, then one the user resizes
        Some("winpos") => winpos::run(),
        Some("sizes") => sizes::run(),
        // reads values below HKEY_CURRENT_USER with the registry functions of advapi32
        Some("reg") => {
            use std::ffi::c_void;
            #[link(name = "advapi32", kind = "raw-dylib")]
            unsafe extern "system" {
                fn RegOpenKeyExW(key: isize, sub: *const u16, options: u32, access: u32, result: *mut isize) -> i32;
                fn RegQueryValueExW(
                    key: isize,
                    name: *const u16,
                    reserved: *mut u32,
                    kind: *mut u32,
                    data: *mut u8,
                    size: *mut u32,
                ) -> i32;
                fn RegEnumKeyExW(
                    key: isize,
                    index: u32,
                    name: *mut u16,
                    len: *mut u32,
                    reserved: *mut u32,
                    class: *mut u16,
                    class_len: *mut u32,
                    time: *mut c_void,
                ) -> i32;
                fn RegCloseKey(key: isize) -> i32;
            }
            let wide = |s: &str| -> Vec<u16> { s.encode_utf16().chain([0]).collect() };
            unsafe {
                let mut key = 0isize;
                let status =
                    RegOpenKeyExW(0x8000_0001u32 as i32 as isize, wide(&args[2]).as_ptr(), 0, 0x20019, &mut key);
                if status != 0 {
                    println!("reg: open failed {status}");
                    return;
                }
                let (mut kind, mut buffer, mut size) = (0u32, [0u8; 256], 256u32);
                let status = RegQueryValueExW(
                    key,
                    wide("Greeting").as_ptr(),
                    std::ptr::null_mut(),
                    &mut kind,
                    buffer.as_mut_ptr(),
                    &mut size,
                );
                let text = String::from_utf16_lossy(
                    &buffer[..size as usize]
                        .chunks(2)
                        .map(|c| u16::from_le_bytes([c[0], c.get(1).copied().unwrap_or(0)]))
                        .take_while(|&u| u != 0)
                        .collect::<Vec<u16>>(),
                );
                let missing = RegQueryValueExW(
                    key,
                    wide("Nothing").as_ptr(),
                    std::ptr::null_mut(),
                    &mut kind,
                    buffer.as_mut_ptr(),
                    &mut size,
                );
                let (mut kind2, mut size2) = (0u32, 256u32);
                let blob = RegQueryValueExW(
                    key,
                    wide("Blob").as_ptr(),
                    std::ptr::null_mut(),
                    &mut kind2,
                    buffer.as_mut_ptr(),
                    &mut size2,
                );
                println!(
                    "reg: status {status} kind {kind} Greeting={text:?} missing {missing} blob {blob} kind {kind2} {:?}",
                    &buffer[..size2 as usize]
                );
                RegCloseKey(key);
                let mut parent = 0isize;
                if RegOpenKeyExW(
                    0x8000_0001u32 as i32 as isize,
                    wide(args.get(3).map_or("", |s| s.as_str())).as_ptr(),
                    0,
                    0x20019,
                    &mut parent,
                ) == 0
                {
                    let mut names = Vec::new();
                    for i in 0.. {
                        let (mut name, mut len) = ([0u16; 64], 64u32);
                        if RegEnumKeyExW(
                            parent,
                            i,
                            name.as_mut_ptr(),
                            &mut len,
                            std::ptr::null_mut(),
                            std::ptr::null_mut(),
                            std::ptr::null_mut(),
                            std::ptr::null_mut(),
                        ) != 0
                        {
                            break;
                        }
                        names.push(String::from_utf16_lossy(&name[..len as usize]));
                    }
                    names.sort();
                    println!("reg: subkeys {names:?}");
                }
            }
        }
        // a DLL that only LoadLibrary loads: its DllMain runs before LoadLibrary returns
        Some("dllrt") => {
            use std::ffi::{c_char, c_void};
            unsafe extern "system" {
                fn LoadLibraryA(name: *const c_char) -> *mut c_void;
                fn GetProcAddress(module: *mut c_void, name: *const c_char) -> *mut c_void;
            }
            unsafe {
                let module = LoadLibraryA(c"other.dll".as_ptr());
                let counter: extern "system" fn() -> i32 =
                    std::mem::transmute(GetProcAddress(module, c"counter".as_ptr()));
                println!("dllrt: counter {} {}", counter(), counter());
            }
        }
        // the DLL as an import of the program itself (resolved by the loader, not by GetProcAddress)
        Some("dllimport") => {
            #[link(name = "testdll", kind = "raw-dylib")]
            unsafe extern "system" {
                fn add(a: i32, b: i32) -> i32;
            }
            println!("dllimport: add {}", unsafe { add(20, 22) });
        }
        // the same DLL by ordinal (4 is add, 5 is counter in the sorted export table): looked up by number, not by name
        Some("dllordinal") => {
            #[link(name = "testdll", kind = "raw-dylib")]
            unsafe extern "system" {
                #[link_ordinal(4)]
                fn by_number_add(a: i32, b: i32) -> i32;
                #[link_ordinal(5)]
                fn by_number_counter() -> i32;
            }
            println!("dllordinal: add {} counter {}", unsafe { by_number_add(20, 22) }, unsafe { by_number_counter() });
        }
        // threads: each adds up a range into a shared counter under a mutex and sends its part through a channel
        Some("threads") => {
            use std::sync::{Arc, Mutex, mpsc};
            let count: u64 = args.get(2).and_then(|n| n.parse().ok()).unwrap_or(4);
            let shared = Arc::new(Mutex::new(0u64));
            let (sender, receiver) = mpsc::channel();
            let workers: Vec<_> = (0..count)
                .map(|i| {
                    let (shared, sender) = (shared.clone(), sender.clone());
                    std::thread::spawn(move || {
                        let part: u64 = (i * 1000..(i + 1) * 1000).sum();
                        *shared.lock().unwrap() += part;
                        sender.send(part).unwrap();
                        part
                    })
                })
                .collect();
            drop(sender);
            let joined: u64 = workers.into_iter().map(|w| w.join().unwrap()).sum();
            let received: u64 = receiver.iter().sum();
            println!("threads {count}: shared {}, joined {joined}, received {received}", shared.lock().unwrap());
        }
        _ => {
            let total: u32 = (1..=10).sum();
            let words: Vec<String> = args.iter().skip(1).map(|a| a.to_uppercase()).collect();
            println!("Hello from Rust std on Windows, sum {total}, args {words:?}");
        }
    }
}
