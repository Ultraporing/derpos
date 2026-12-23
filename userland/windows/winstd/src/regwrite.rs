//! `hello-winstd regwrite <program>`: writing and deleting registry keys and values. On DerpOS nothing reaches the
//! hive: a child of the run sees the writes, the next run does not. It writes into HKEY_CURRENT_USER, so on a real
//! Windows it leaves nothing behind but it does write there.

type Key = isize;

#[link(name = "advapi32")]
unsafe extern "system" {
    fn RegCreateKeyExW(
        key: Key,
        sub: *const u16,
        reserved: u32,
        class: *const u16,
        options: u32,
        access: u32,
        security: *const u8,
        result: *mut Key,
        disposition: *mut u32,
    ) -> i32;
    fn RegOpenKeyExW(key: Key, sub: *const u16, options: u32, access: u32, result: *mut Key) -> i32;
    fn RegSetValueExW(key: Key, name: *const u16, reserved: u32, kind: u32, data: *const u8, size: u32) -> i32;
    fn RegGetValueW(
        key: Key,
        sub: *const u16,
        name: *const u16,
        flags: u32,
        kind: *mut u32,
        data: *mut u8,
        size: *mut u32,
    ) -> i32;
    fn RegDeleteValueW(key: Key, name: *const u16) -> i32;
    fn RegDeleteKeyW(key: Key, sub: *const u16) -> i32;
    fn RegDeleteTreeW(key: Key, sub: *const u16) -> i32;
    fn RegQueryInfoKeyW(
        key: Key,
        class: *mut u16,
        class_length: *mut u32,
        reserved: *mut u32,
        subkeys: *mut u32,
        longest_subkey: *mut u32,
        longest_class: *mut u32,
        values: *mut u32,
        longest_name: *mut u32,
        longest_data: *mut u32,
        security: *mut u32,
        time: *mut u64,
    ) -> i32;
    fn RegCloseKey(key: Key) -> i32;
}

const CURRENT_USER: Key = 0x8000_0001u32 as i32 as isize;
const ALL_ACCESS: u32 = 0xF003F;

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain([0]).collect()
}

/// The status of reading the value `name` of the key `sub` and its first four bytes as a number.
fn read(sub: &str, name: &str) -> (i32, u32) {
    let (mut data, mut size) = ([0u8; 64], 64u32);
    let status = unsafe {
        let (sub, name) = (wide(sub), wide(name));
        let kind = std::ptr::null_mut();
        RegGetValueW(CURRENT_USER, sub.as_ptr(), name.as_ptr(), 0xFFFF, kind, data.as_mut_ptr(), &mut size)
    };
    (status, u32::from_le_bytes([data[0], data[1], data[2], data[3]]))
}

fn create(sub: &str) -> (i32, Key, u32) {
    let (mut key, mut disposition) = (0, 0);
    let status = unsafe {
        let sub = wide(sub);
        let none = std::ptr::null();
        RegCreateKeyExW(
            CURRENT_USER,
            sub.as_ptr(),
            0,
            std::ptr::null(),
            0,
            ALL_ACCESS,
            none,
            &mut key,
            &mut disposition,
        )
    };
    (status, key, disposition)
}

fn set(key: Key, name: &str, value: u32) -> i32 {
    unsafe { RegSetValueExW(key, wide(name).as_ptr(), 0, 4, value.to_le_bytes().as_ptr(), 4) }
}

fn counts(key: Key) -> (u32, u32) {
    let (mut subkeys, mut values) = (0, 0);
    let null = std::ptr::null_mut::<u32>();
    unsafe {
        let time = std::ptr::null_mut();
        let class = std::ptr::null_mut();
        RegQueryInfoKeyW(key, class, null, null, &mut subkeys, null, null, &mut values, null, null, null, time);
    }
    (subkeys, values)
}

pub fn run(program: &str) {
    if program == "read" {
        println!("child reads: {:?}", read("Software\\DerpTest", "Number"));
        return;
    }
    let (status, key, disposition) = create("Software\\DerpTest");
    println!("create: {status} {disposition}");
    println!("again: {}", create("software\\derptest").2);
    println!("set: {} {}", set(key, "Number", 42), set(key, "Gone", 1));
    println!("read: {:?}", read("Software\\DerpTest", "number"));
    create("Software\\DerpTest\\Below");
    println!("counts: {:?}", counts(key));
    let child = std::process::Command::new(program).args(["regwrite", "read"]).output().unwrap();
    print!("{}", String::from_utf8_lossy(&child.stdout));
    unsafe {
        println!(
            "delete value: {} {}",
            RegDeleteValueW(key, wide("Gone").as_ptr()),
            read("Software\\DerpTest", "Gone").0
        );
        let own = wide("Software\\DerpTest");
        println!("delete a key with subkeys: {}", RegDeleteKeyW(CURRENT_USER, own.as_ptr()));
        // a value and a key of the hive: replaced and hidden for this run only
        let (_, existing, disposition) = create("Sub One");
        println!("existing key: {disposition} set {}", set(existing, "Greeting", 7));
        println!("replaced: {:?}", read("Sub One", "Greeting"));
        println!("hidden: {} {}", RegDeleteValueW(existing, wide("Blob").as_ptr()), read("Sub One", "Blob").0);
        RegCloseKey(existing);
        println!("delete tree: {}", RegDeleteTreeW(CURRENT_USER, own.as_ptr()));
        let mut gone = 0;
        println!("open deleted: {}", RegOpenKeyExW(CURRENT_USER, own.as_ptr(), 0, 0x20019, &mut gone));
        RegCloseKey(key);
    }
}
