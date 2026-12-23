//! `hello-winstd tools <program>`: process and module snapshots, job objects and tokens, as small tools use them. It
//! starts `<program>` (itself) with `tools wait` as children. The output is the same on Windows and on DerpOS.

use std::ffi::c_void;
use std::process::{Child, Command};

type Handle = isize;

#[link(name = "kernel32")]
unsafe extern "system" {
    fn CreateToolhelp32Snapshot(flags: u32, process: u32) -> Handle;
    fn Process32FirstW(snapshot: Handle, entry: *mut ProcessEntry) -> i32;
    fn Process32NextW(snapshot: Handle, entry: *mut ProcessEntry) -> i32;
    fn Thread32First(snapshot: Handle, entry: *mut [u32; 7]) -> i32;
    fn Thread32Next(snapshot: Handle, entry: *mut [u32; 7]) -> i32;
    fn GetCurrentThreadId() -> u32;
    fn Module32FirstW(snapshot: Handle, entry: *mut ModuleEntry) -> i32;
    fn K32GetModuleBaseNameW(process: Handle, module: *mut c_void, name: *mut u16, size: u32) -> u32;
    fn CreateJobObjectW(attributes: *mut c_void, name: *const u16) -> Handle;
    fn AssignProcessToJobObject(job: Handle, process: Handle) -> i32;
    fn SetInformationJobObject(job: Handle, class: i32, data: *const u8, length: u32) -> i32;
    fn QueryInformationJobObject(job: Handle, class: i32, data: *mut u8, length: u32, returned: *mut u32) -> i32;
    fn IsProcessInJob(process: Handle, job: Handle, result: *mut i32) -> i32;
    fn TerminateJobObject(job: Handle, code: u32) -> i32;
    fn CloseHandle(handle: Handle) -> i32;
    fn GetCurrentProcess() -> Handle;
    fn LocalFree(block: *mut c_void) -> *mut c_void;
}

#[link(name = "advapi32")]
unsafe extern "system" {
    fn OpenProcessToken(process: Handle, access: u32, token: *mut Handle) -> i32;
    fn GetTokenInformation(token: Handle, class: i32, data: *mut u64, length: u32, needed: *mut u32) -> i32;
    fn AllocateAndInitializeSid(
        authority: *const [u8; 6],
        count: u8,
        a: u32,
        b: u32,
        c: u32,
        d: u32,
        e: u32,
        f: u32,
        g: u32,
        h: u32,
        sid: *mut *mut c_void,
    ) -> i32;
    fn CheckTokenMembership(token: Handle, sid: *mut c_void, member: *mut i32) -> i32;
    fn ConvertSidToStringSidW(sid: *mut c_void, text: *mut *mut u16) -> i32;
    fn FreeSid(sid: *mut c_void) -> *mut c_void;
}

#[repr(C)]
struct ProcessEntry {
    size: u32,
    usage: u32,
    id: u32,
    heap: usize,
    module: u32,
    threads: u32,
    parent: u32,
    priority: i32,
    flags: u32,
    file: [u16; 260],
}

#[repr(C)]
struct ModuleEntry {
    size: u32,
    module: u32,
    process: u32,
    global: u32,
    local: u32,
    base: *mut u8,
    length: u32,
    handle: *mut c_void,
    name: [u16; 256],
    path: [u16; 260],
}

fn text(units: &[u16]) -> String {
    let end = units.iter().position(|&u| u == 0).unwrap_or(units.len());
    String::from_utf16_lossy(&units[..end]).to_lowercase()
}

fn own_name() -> String {
    std::env::current_exe().unwrap().file_name().unwrap().to_string_lossy().to_lowercase()
}

/// The parent and the program name of the process `id` in a snapshot.
unsafe fn find(id: u32) -> Option<(u32, String)> {
    unsafe {
        let snapshot = CreateToolhelp32Snapshot(2, 0);
        let mut entry: ProcessEntry = std::mem::zeroed();
        entry.size = size_of::<ProcessEntry>() as u32;
        let mut found = None;
        let mut more = Process32FirstW(snapshot, &mut entry);
        while more != 0 {
            if entry.id == id {
                found = Some((entry.parent, text(&entry.file)));
            }
            more = Process32NextW(snapshot, &mut entry);
        }
        CloseHandle(snapshot);
        found
    }
}

/// Whether a thread snapshot lists the thread `id` as one of this process.
unsafe fn listed(id: u32) -> bool {
    unsafe {
        let snapshot = CreateToolhelp32Snapshot(4, 0);
        // THREADENTRY32: size, usage, thread id, owner process id, priorities and flags
        let mut entry = [28u32, 0, 0, 0, 0, 0, 0];
        let mut found = false;
        let mut more = Thread32First(snapshot, &mut entry);
        while more != 0 {
            found |= entry[2] == id && entry[3] == std::process::id();
            more = Thread32Next(snapshot, &mut entry);
        }
        CloseHandle(snapshot);
        found
    }
}

fn threads() {
    let (tell, told) = std::sync::mpsc::channel();
    let (stop, stopped) = std::sync::mpsc::channel::<()>();
    let other = std::thread::spawn(move || {
        // SAFETY: takes no arguments
        tell.send(unsafe { GetCurrentThreadId() }).unwrap();
        let _ = stopped.recv();
    });
    let id = told.recv().unwrap();
    // SAFETY: the snapshot is closed again
    unsafe { println!("threads listed: {} {}", listed(GetCurrentThreadId()), listed(id)) };
    drop(stop);
    other.join().unwrap();
}

fn start(program: &str) -> (Child, Handle) {
    use std::os::windows::io::AsRawHandle;
    let child = Command::new(program).args(["tools", "wait"]).spawn().unwrap();
    let handle = child.as_raw_handle() as Handle;
    (child, handle)
}

fn lists() {
    unsafe {
        let own = find(std::process::id());
        println!("own process listed: {}", own.is_some_and(|p| p.1 == own_name()));
        let snapshot = CreateToolhelp32Snapshot(8, 0);
        let mut module: ModuleEntry = std::mem::zeroed();
        module.size = size_of::<ModuleEntry>() as u32;
        let first = Module32FirstW(snapshot, &mut module);
        println!("first module is the program: {}", first == 1 && text(&module.name) == own_name());
        println!("its path ends with its name: {}", text(&module.path).ends_with(&own_name()));
        CloseHandle(snapshot);
        let mut name = [0u16; 260];
        let n = K32GetModuleBaseNameW(GetCurrentProcess(), std::ptr::null_mut(), name.as_mut_ptr(), 260);
        println!("base name: {}", n > 0 && text(&name) == own_name());
    }
}

fn jobs(program: &str) {
    unsafe {
        // JOBOBJECT_EXTENDED_LIMIT_INFORMATION with "kill on job close"
        let mut limits = [0u64; 18];
        limits[2] = 0x2000;
        let job = CreateJobObjectW(std::ptr::null_mut(), std::ptr::null());
        let set = SetInformationJobObject(job, 9, limits.as_ptr().cast(), 144);
        let (mut child, handle) = start(program);
        let listed = find(child.id());
        println!("child listed with its parent: {}", listed.is_some_and(|p| p.0 == std::process::id()));
        let assigned = AssignProcessToJobObject(job, handle);
        let mut inside = 0;
        IsProcessInJob(handle, job, &mut inside);
        let mut account = [0u8; 48];
        QueryInformationJobObject(job, 1, account.as_mut_ptr(), 48, std::ptr::null_mut());
        println!("job: limit {set} assigned {assigned} inside {inside} active {}", account[40]);
        CloseHandle(job);
        println!("closing the job ends the child: {}", child.wait().is_ok());
        let job = CreateJobObjectW(std::ptr::null_mut(), std::ptr::null());
        let (mut child, handle) = start(program);
        AssignProcessToJobObject(job, handle);
        let ended = TerminateJobObject(job, 7);
        println!("terminated: {ended} exit code {:?}", child.wait().unwrap().code());
        CloseHandle(job);
    }
}

fn tokens() {
    unsafe {
        let mut token = 0;
        println!("token: {}", OpenProcessToken(GetCurrentProcess(), 8, &mut token));
        let (mut data, mut needed) = ([0u64; 16], 0u32);
        GetTokenInformation(token, 20, data.as_mut_ptr(), 4, &mut needed);
        println!("elevated: {}", data[0] as u32);
        GetTokenInformation(token, 25, data.as_mut_ptr(), 128, &mut needed);
        let sid = data[0] as *const u8;
        println!("integrity: {:#x}", sid.add(8).cast::<u32>().read_unaligned());
        let (mut administrators, mut member) = (std::ptr::null_mut(), -1);
        let authority = [0, 0, 0, 0, 0, 5];
        AllocateAndInitializeSid(&authority, 2, 32, 544, 0, 0, 0, 0, 0, 0, &mut administrators);
        CheckTokenMembership(0, administrators, &mut member);
        let mut string = std::ptr::null_mut();
        ConvertSidToStringSidW(administrators, &mut string);
        let units = std::slice::from_raw_parts(string, 12);
        println!("administrators {} member {member}", String::from_utf16_lossy(units));
        LocalFree(string.cast());
        FreeSid(administrators);
        CloseHandle(token);
    }
}

pub fn run(argument: &str) {
    if argument == "wait" {
        std::thread::sleep(std::time::Duration::from_secs(60));
        return;
    }
    lists();
    threads();
    jobs(argument);
    tokens();
}
