//! Bochs on Windows: on a desktop of its own, so that no window of it (a message box of a device or of a log event)
//! can appear on the user's screen, and in a job object that ends it together with this program.

use std::ffi::{OsStr, c_void};
use std::os::windows::ffi::OsStrExt;
use std::path::Path;
use std::ptr::{null, null_mut};

type Handle = *mut c_void;

#[repr(C)]
struct StartupInfo {
    size: u32,
    reserved: *mut u16,
    desktop: *mut u16,
    title: *mut u16,
    numbers: [u32; 8],
    show: u16,
    reserved2_length: u16,
    reserved2: *mut u8,
    streams: [Handle; 3],
}

#[repr(C)]
struct ProcessInformation {
    process: Handle,
    thread: Handle,
    ids: [u32; 2],
}

const GENERIC_ALL: u32 = 0x1000_0000;
const CREATE_SUSPENDED: u32 = 4;
const CREATE_NO_WINDOW: u32 = 0x0800_0000;
const EXTENDED_LIMITS: i32 = 9;
const KILL_ON_JOB_CLOSE: u64 = 0x2000;

#[link(name = "user32")]
unsafe extern "system" {
    fn CreateDesktopW(
        name: *const u16,
        device: *const u16,
        mode: *const c_void,
        flags: u32,
        access: u32,
        security: *const c_void,
    ) -> Handle;
    fn CloseDesktop(desktop: Handle) -> i32;
}

#[link(name = "kernel32")]
unsafe extern "system" {
    fn CreateProcessW(
        application: *const u16,
        command: *mut u16,
        process: *const c_void,
        thread: *const c_void,
        inherit: i32,
        flags: u32,
        environment: *const c_void,
        directory: *const u16,
        startup: *const StartupInfo,
        information: *mut ProcessInformation,
    ) -> i32;
    fn CreateJobObjectW(security: *const c_void, name: *const u16) -> Handle;
    fn SetInformationJobObject(job: Handle, class: i32, information: *const c_void, length: u32) -> i32;
    fn AssignProcessToJobObject(job: Handle, process: Handle) -> i32;
    fn ResumeThread(thread: Handle) -> u32;
    fn TerminateProcess(process: Handle, code: u32) -> i32;
    fn WaitForSingleObject(handle: Handle, milliseconds: u32) -> u32;
    fn CloseHandle(handle: Handle) -> i32;
}

fn wide(text: &OsStr) -> Vec<u16> {
    text.encode_wide().chain([0]).collect()
}

pub struct Child {
    process: Handle,
    job: Handle,
    desktop: Handle,
}

impl Child {
    /// Starts `exe arguments` in `directory` on a new hidden desktop. Fails rather than start it anywhere else.
    pub fn spawn(exe: &Path, arguments: &str, directory: &Path) -> Result<Child, String> {
        let name = wide(OsStr::new(&format!("derptool-bochs-{}", std::process::id())));
        let mut command = wide(OsStr::new(&format!("\"{}\" {arguments}", exe.display())));
        let directory = wide(directory.as_os_str());
        // SAFETY: the strings are terminated and live through the calls, the structures have the layout of the API
        unsafe {
            let desktop = CreateDesktopW(name.as_ptr(), null(), null(), 0, GENERIC_ALL, null());
            if desktop.is_null() {
                return Err("cannot create a hidden desktop for Bochs".into());
            }
            let job = CreateJobObjectW(null(), null());
            let mut limits = [0u64; 18]; // JOBOBJECT_EXTENDED_LIMIT_INFORMATION; its flags are in the third word
            limits[2] = KILL_ON_JOB_CLOSE;
            let mut child = Child { process: null_mut(), job, desktop };
            if job.is_null() || SetInformationJobObject(job, EXTENDED_LIMITS, limits.as_ptr().cast(), 144) == 0 {
                return Err("cannot create a job for Bochs".into());
            }
            let mut startup: StartupInfo = std::mem::zeroed();
            startup.size = size_of::<StartupInfo>() as u32;
            startup.desktop = name.as_ptr().cast_mut();
            let mut made: ProcessInformation = std::mem::zeroed();
            let flags = CREATE_SUSPENDED | CREATE_NO_WINDOW;
            let started = CreateProcessW(
                null(),
                command.as_mut_ptr(),
                null(),
                null(),
                0,
                flags,
                null(),
                directory.as_ptr(),
                &startup,
                &mut made,
            );
            if started == 0 {
                return Err(format!("cannot start {}", exe.display()));
            }
            child.process = made.process;
            let joined = AssignProcessToJobObject(job, made.process) != 0;
            if joined {
                ResumeThread(made.thread);
            }
            CloseHandle(made.thread);
            if !joined {
                return Err("cannot put Bochs into its job".into()); // `drop` ends it
            }
            Ok(child)
        }
    }

    pub fn running(&mut self) -> bool {
        // SAFETY: our own process handle; 258 is WAIT_TIMEOUT
        unsafe { WaitForSingleObject(self.process, 0) == 258 }
    }
}

impl Drop for Child {
    fn drop(&mut self) {
        // SAFETY: handles this structure owns, each closed once
        unsafe {
            if !self.process.is_null() {
                TerminateProcess(self.process, 1);
                WaitForSingleObject(self.process, 10_000);
                CloseHandle(self.process);
            }
            if !self.job.is_null() {
                CloseHandle(self.job);
            }
            CloseDesktop(self.desktop);
        }
    }
}
