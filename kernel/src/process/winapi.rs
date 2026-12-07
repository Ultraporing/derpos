//! Windows programs (PE32+ executables, x86-64) and a small part of the Win32 API.
//!
//! The loader maps the image, applies the base relocations and points every import at a
//! 16 byte stub in the program's window. A stub puts the function's number in `eax` and runs
//! `syscall`; `Process`'s system call entry sends such a process here instead of to the
//! Linux calls. Win32 functions are implemented on top of the Linux style file and memory
//! calls of `process.rs` (this is a child module of it). A function that is not implemented
//! ends the program with a message naming it when the program calls it.

use super::*;

/// Where the import stubs lie, from the program's image base.
pub(super) const STUBS: u64 = 0x900_0000;
/// Stubs that are machine code (memcpy, _initterm, ...) lie after the one page of 16 byte system call stubs.
const NATIVE: u64 = STUBS + 0x1000;
const SLOTS: u64 = 256;
/// A handle is the file descriptor plus this, so that no handle is 0.
const HANDLE_BASE: u64 = 0x100;
const INVALID_HANDLE: i64 = -1;
/// Where the thread environment block, the process block, scratch data and thread local storage lie.
pub(super) const WIN_AREA: u64 = BASE + 0x1_0000;
const SCRATCH: u64 = WIN_AREA + 0x2000;
const TLS_ARRAY: u64 = WIN_AREA + 0x3000;
const TLS_BLOCK: u64 = WIN_AREA + 0x4000;
const TLS_LIMIT: u64 = 0x10_0000;
const HEAP_CHUNK: u64 = 1 << 20;

/// What a Windows program's process keeps besides the common fields.
#[derive(Default)]
pub(super) struct State {
    stubs: Vec<(String, u64)>,
    slots: u64,
    natives: u64,
    heap_cur: u64,
    heap_end: u64,
    fls: u64,
    modules: Vec<String>,
    dlls: Vec<Dll>,
    next_dll: u64,
    classes: Vec<(String, u64, Option<u32>)>, // window classes: lower case name, window procedure, background
    objects: Vec<(u8, Option<u32>)>,          // GDI brushes (1) and pens (2) with their color; None is the null object
    quit: AtomicU64,                          // PostQuitMessage: 0 not asked, else the code plus 1
    hives: Vec<(String, Vec<u8>)>,            // registry hive files read so far
    hives_missing: Vec<String>,
    keys: Vec<(usize, u32)>, // open registry keys: hive and key cell
    init: Vec<(u64, u64)>,   // DllMain and module of the DLLs loaded with the program, in the order they start
    dll_main: u64,           // the DllMain of the DLL that was just loaded (0: none)
    absent: Vec<String>,     // modules that are not files (system DLLs), so that they are asked for once
    tls_data: Vec<u8>,       // what a new thread's thread local storage starts with
    tls_size: u64,
    tls_slots: u64,
}

/// How a DLL's file is fetched while the program is being loaded (the file server is not running then); None: ask for it.
type Fetch<'a> = Option<&'a mut dyn FnMut(&str) -> Option<Vec<u8>>>;

/// A DLL loaded from a file: its name without folder and extension, where it lies and its exported functions.
pub(super) struct Dll {
    stem: String,
    base: u64,
    exports: Vec<(String, u64)>,
}

/// Modules that are part of Windows: DerpOS provides their functions itself.
/// Registry key handles are this plus the index in `State::keys`.
const REG_BASE: u64 = 0x5000_0000;

const SYSTEM_DLLS: &[&str] = &[
    "kernel32",
    "ntdll",
    "kernelbase",
    "ucrtbase",
    "msvcrt",
    "user32",
    "advapi32",
    "bcrypt",
    "bcryptprimitives",
    "ws2_32",
    "shell32",
    "ole32",
    "oleaut32",
    "gdi32",
    "vcruntime140",
    "vcruntime140_1",
    "msvcp140",
    "userenv",
    "synchronization",
];
/// Where DLLs are placed: after the program's image, before the import stubs.
const DLL_AREA: u64 = IMAGE + 0x400_0000;
/// The DllMain functions to call at the start (entry, module; ends with 0), and before it the program's entry.
const DLL_TABLE: u64 = WIN_AREA + 0x1800;

/// Win32 functions that wait or that touch only the caller's own data: they run without the process lock,
/// so that a thread that waits does not hold up the others.
const FREE: &[&str] = &[
    "Sleep",
    "SwitchToThread",
    "WaitForSingleObject",
    "WaitForSingleObjectEx",
    "WaitOnAddress",
    "WakeByAddressAll",
    "WakeByAddressSingle",
    "AcquireSRWLockExclusive",
    "ReleaseSRWLockExclusive",
    "TryAcquireSRWLockExclusive",
    "AcquireSRWLockShared",
    "ReleaseSRWLockShared",
    "TryAcquireSRWLockShared",
    "SleepConditionVariableSRW",
    "WakeConditionVariable",
    "WakeAllConditionVariable",
    "GetCurrentThreadId",
    "GetCurrentProcessId",
    "TlsGetValue",
    "TlsSetValue",
    "GetLastError",
    "SetLastError",
    "GetTickCount",
    "QueryPerformanceCounter",
    "GetDlgItem",
    "ChainNext",
    "ShowWindow",
    "UpdateWindow",
    "DestroyWindow",
    "PostQuitMessage",
    "GetMessageW",
    "PeekMessageW",
    "TranslateMessage",
    "DispatchMessageW",
    "SendMessageW",
    "PostMessageW",
    "DefWindowProcW",
    "SetWindowTextW",
    "SetWindowLongPtrW",
    "GetWindowLongPtrW",
    "SetWindowLongW",
    "GetWindowLongW",
    "GetClientRect",
    "GetWindowRect",
    "InvalidateRect",
    "ValidateRect",
    "BeginPaint",
    "EndPaint",
    "GetDC",
    "ReleaseDC",
    "TextOutW",
    "TextOutA",
    "SetTextColor",
    "SetBkColor",
    "SetBkMode",
    "FillRect",
    "Rectangle",
    "MoveToEx",
    "LineTo",
    "SetPixel",
    "DrawTextW",
    "GetTextExtentPoint32W",
    "GetStockObject",
    "SelectObject",
    "DeleteObject",
    "GetSysColor",
    "GetSysColorBrush",
    "SetTimer",
    "KillTimer",
    "LoadCursorW",
    "LoadIconW",
    "LoadImageW",
    "GetSystemMetrics",
    "MessageBoxW",
    "GetKeyState",
    "GetAsyncKeyState",
    "SetCursor",
    "SetFocus",
    "GetFocus",
    "SetForegroundWindow",
    "BringWindowToTop",
    "SetWindowPos",
    "MoveWindow",
    "IsWindow",
    "IsWindowVisible",
    "ClientToScreen",
    "ScreenToClient",
    "GetCursorPos",
    "CreateFontW",
    "GetDeviceCaps",
    "EnableWindow",
    "GetParent",
    "GetDesktopWindow",
    "AdjustWindowRect",
    "AdjustWindowRectEx",
    "RegisterClassExA",
    "SetCapture",
    "ReleaseCapture",
    "GetActiveWindow",
    "SetActiveWindow",
    "GetDlgItem",
    "GetWindowTextW",
    "GetWindowTextLengthW",
    "IsDlgButtonChecked",
    "CheckDlgButton",
];

/// The functions that are system calls; the number of a stub is the position here (never 0).
const API: &[&str] = &[
    "",
    "ExitProcess",
    "GetStdHandle",
    "WriteFile",
    "WriteConsoleA",
    "ReadFile",
    "CreateFileA",
    "CloseHandle",
    "GetFileSize",
    "GetCommandLineA",
    "GetLastError",
    "SetLastError",
    "VirtualAlloc",
    "VirtualFree",
    "GetProcessHeap",
    "HeapAlloc",
    "HeapFree",
    "HeapReAlloc",
    "GetModuleHandleA",
    "GetModuleHandleW",
    "GetModuleHandleExW",
    "GetTickCount",
    "Sleep",
    "GetCurrentProcessId",
    "GetCurrentThreadId",
    "GetCurrentProcess",
    "GetCurrentThread",
    "DeleteFileA",
    "CreateDirectoryA",
    "RemoveDirectoryA",
    "SetUnhandledExceptionFilter",
    "AddVectoredExceptionHandler",
    "SetThreadStackGuarantee",
    "RtlCaptureContext",
    "RtlLookupFunctionEntry",
    "RtlVirtualUnwind",
    "WaitForSingleObject",
    "WaitForSingleObjectEx",
    "GetFullPathNameW",
    "SetFileInformationByHandle",
    "SetFileTime",
    "QueryPerformanceCounter",
    "QueryPerformanceFrequency",
    "CreateFileW",
    "GetFileInformationByHandle",
    "GetFileInformationByHandleEx",
    "GetCurrentDirectoryW",
    "GetCommandLineW",
    "lstrlenW",
    "GetProcAddress",
    "LoadLibraryA",
    "WideCharToMultiByte",
    "MultiByteToWideChar",
    "CreateMutexA",
    "ReleaseMutex",
    "GetEnvironmentVariableW",
    "GetModuleFileNameW",
    "WriteConsoleW",
    "GetConsoleMode",
    "GetConsoleOutputCP",
    "FlsAlloc",
    "FlsFree",
    "FlsSetValue",
    "FlsGetValue",
    "IsThreadAFiber",
    "FormatMessageW",
    "InitializeSListHead",
    "GetSystemTimeAsFileTime",
    "NtWriteFile",
    "NtReadFile",
    "RtlNtStatusToDosError",
    "WaitOnAddress",
    "WakeByAddressAll",
    "WakeByAddressSingle",
    "memcmp",
    "wcslen",
    "__current_exception",
    "__current_exception_context",
    "__C_specific_handler",
    "__CxxFrameHandler3",
    "_seh_filter_exe",
    "_set_app_type",
    "terminate",
    "_configure_narrow_argv",
    "_initialize_narrow_environment",
    "_get_initial_narrow_environment",
    "exit",
    "_exit",
    "__p___argc",
    "__p___argv",
    "_cexit",
    "_c_exit",
    "_register_thread_local_exe_atexit_callback",
    "_register_onexit_function",
    "_initialize_onexit_table",
    "_crt_atexit",
    "__setusermatherr",
    "_set_fmode",
    "__p__commode",
    "_configthreadlocale",
    "_set_new_mode",
    "free",
    "SetConsoleCtrlHandler",
    "GetACP",
    "IsDebuggerPresent",
    "GetSystemInfo",
    "GetProcessAffinityMask",
    "SwitchToThread",
    "GetCurrentDirectoryA",
    "IsProcessorFeaturePresent",
    "GetStartupInfoW",
    "GetSystemTimePreciseAsFileTime",
    "TerminateProcess",
    "UnhandledExceptionFilter",
    "EncodePointer",
    "DecodePointer",
    "RtlUnwindEx",
    "RtlPcToFileHeader",
    "RaiseException",
    "CreateThread",
    "ExitThread",
    "TlsAlloc",
    "TlsGetValue",
    "TlsSetValue",
    "TlsFree",
    "AcquireSRWLockExclusive",
    "ReleaseSRWLockExclusive",
    "TryAcquireSRWLockExclusive",
    "AcquireSRWLockShared",
    "ReleaseSRWLockShared",
    "TryAcquireSRWLockShared",
    "SleepConditionVariableSRW",
    "WakeConditionVariable",
    "WakeAllConditionVariable",
    "SetThreadDescription",
    "LoadLibraryW",
    "LoadLibraryExW",
    "FreeLibrary",
    "ChainNext",
    "RegisterClassExW",
    "RegisterClassW",
    "CreateWindowExW",
    "ShowWindow",
    "UpdateWindow",
    "DestroyWindow",
    "PostQuitMessage",
    "GetMessageW",
    "PeekMessageW",
    "TranslateMessage",
    "DispatchMessageW",
    "SendMessageW",
    "PostMessageW",
    "DefWindowProcW",
    "SetWindowTextW",
    "SetWindowLongPtrW",
    "GetWindowLongPtrW",
    "SetWindowLongW",
    "GetWindowLongW",
    "GetClientRect",
    "GetWindowRect",
    "InvalidateRect",
    "ValidateRect",
    "BeginPaint",
    "EndPaint",
    "GetDC",
    "ReleaseDC",
    "TextOutW",
    "TextOutA",
    "SetTextColor",
    "SetBkColor",
    "SetBkMode",
    "FillRect",
    "Rectangle",
    "MoveToEx",
    "LineTo",
    "SetPixel",
    "DrawTextW",
    "GetTextExtentPoint32W",
    "GetStockObject",
    "CreateSolidBrush",
    "CreatePen",
    "SelectObject",
    "DeleteObject",
    "GetSysColor",
    "GetSysColorBrush",
    "SetTimer",
    "KillTimer",
    "LoadCursorW",
    "LoadIconW",
    "LoadImageW",
    "GetSystemMetrics",
    "MessageBoxW",
    "GetKeyState",
    "GetAsyncKeyState",
    "SetCursor",
    "SetFocus",
    "GetFocus",
    "SetForegroundWindow",
    "BringWindowToTop",
    "SetWindowPos",
    "MoveWindow",
    "IsWindow",
    "IsWindowVisible",
    "ClientToScreen",
    "ScreenToClient",
    "GetCursorPos",
    "CreateFontW",
    "GetDeviceCaps",
    "EnableWindow",
    "GetParent",
    "GetDesktopWindow",
    "AdjustWindowRect",
    "AdjustWindowRectEx",
    "RegisterClassExA",
    "SetCapture",
    "ReleaseCapture",
    "GetActiveWindow",
    "SetActiveWindow",
    "GetDlgItem",
    "GetWindowTextW",
    "GetWindowTextLengthW",
    "IsDlgButtonChecked",
    "CheckDlgButton",
    "RegOpenKeyExW",
    "RegOpenKeyExA",
    "RegCloseKey",
    "RegQueryValueExW",
    "RegQueryValueExA",
    "RegEnumKeyExW",
    "RegEnumValueW",
    "RegGetValueW",
];
/// Numbers from here are imports that are not implemented; `Process::win_names` names them.
const UNKNOWN: u64 = 1000;
const NATIVE_NAMES: [&str; 9] =
    ["memcpy", "memmove", "memset", "_initterm", "_initterm_e", "strlen", "strcmp", "memchr", "$dll_return"];

// Functions a Windows program calls like C: no system call, machine code in the program's window.
// rdi and rsi are saved: they are not volatile in the Windows calling convention.
core::arch::global_asm!(
    ".global win_native_start",
    "win_native_start:",
    // memcpy(dst rcx, src rdx, count r8)
    ".global win_memcpy",
    "win_memcpy:",
    "push rdi",
    "push rsi",
    "mov rax, rcx",
    "mov rdi, rcx",
    "mov rsi, rdx",
    "mov rcx, r8",
    "rep movsb",
    "pop rsi",
    "pop rdi",
    "ret",
    ".global win_memmove",
    "win_memmove:",
    "push rdi",
    "push rsi",
    "mov rax, rcx",
    "mov rdi, rcx",
    "mov rsi, rdx",
    "mov rcx, r8",
    "cmp rdi, rsi",
    "jbe 2f",
    "lea rdx, [rsi+rcx]",
    "cmp rdi, rdx",
    "jae 2f",
    "std",
    "lea rdi, [rdi+rcx-1]",
    "lea rsi, [rsi+rcx-1]",
    "rep movsb",
    "cld",
    "pop rsi",
    "pop rdi",
    "ret",
    "2:",
    "rep movsb",
    "pop rsi",
    "pop rdi",
    "ret",
    ".global win_memset",
    "win_memset:",
    "push rdi",
    "mov r9, rcx",
    "mov rdi, rcx",
    "mov eax, edx",
    "mov rcx, r8",
    "rep stosb",
    "mov rax, r9",
    "pop rdi",
    "ret",
    // _initterm(first, end): calls every non-null function pointer in the table
    ".global win_initterm",
    "win_initterm:",
    "push rbx",
    "push rsi",
    "sub rsp, 40",
    "mov rbx, rcx",
    "mov rsi, rdx",
    "2:",
    "cmp rbx, rsi",
    "jae 3f",
    "mov rax, [rbx]",
    "test rax, rax",
    "jz 4f",
    "call rax",
    "4:",
    "add rbx, 8",
    "jmp 2b",
    "3:",
    "xor eax, eax",
    "add rsp, 40",
    "pop rsi",
    "pop rbx",
    "ret",
    // _initterm_e: stops at the first function that returns non-zero and returns that
    ".global win_initterm_e",
    "win_initterm_e:",
    "push rbx",
    "push rsi",
    "sub rsp, 40",
    "mov rbx, rcx",
    "mov rsi, rdx",
    "2:",
    "cmp rbx, rsi",
    "jae 3f",
    "mov rax, [rbx]",
    "test rax, rax",
    "jz 4f",
    "call rax",
    "test eax, eax",
    "jnz 5f",
    "4:",
    "add rbx, 8",
    "jmp 2b",
    "3:",
    "xor eax, eax",
    "5:",
    "add rsp, 40",
    "pop rsi",
    "pop rbx",
    "ret",
    ".global win_strlen",
    "win_strlen:",
    "xor eax, eax",
    "2:",
    "cmp byte ptr [rcx+rax], 0",
    "je 3f",
    "inc rax",
    "jmp 2b",
    "3:",
    "ret",
    ".global win_strcmp",
    "win_strcmp:",
    "2:",
    "movzx eax, byte ptr [rcx]",
    "movzx r8d, byte ptr [rdx]",
    "cmp eax, r8d",
    "jne 3f",
    "test eax, eax",
    "jz 4f",
    "inc rcx",
    "inc rdx",
    "jmp 2b",
    "3:",
    "sub eax, r8d",
    "ret",
    "4:",
    "xor eax, eax",
    "ret",
    ".global win_memchr",
    "win_memchr:",
    "test r8, r8",
    "jz 3f",
    "2:",
    "cmp byte ptr [rcx], dl",
    "je 4f",
    "inc rcx",
    "dec r8",
    "jnz 2b",
    "3:",
    "xor eax, eax",
    "ret",
    "4:",
    "mov rax, rcx",
    "ret",
    // where DllMain returns to: rax = the module (kept on the stack), then back to the caller of LoadLibrary
    ".global win_dllret",
    "win_dllret:",
    "mov rax, [rsp+0x20]",
    "add rsp, 0x28",
    "ret",
    ".global win_native_end",
    "win_native_end:",
);

unsafe extern "C" {
    static win_memcpy: u8;
    static win_memmove: u8;
    static win_memset: u8;
    static win_initterm: u8;
    static win_initterm_e: u8;
    static win_strlen: u8;
    static win_strcmp: u8;
    static win_memchr: u8;
    static win_dllret: u8;
    static win_native_end: u8;
}

/// The machine code of a native function: from its label to the next one.
fn native_code(name: &str) -> &'static [u8] {
    let order = [
        &raw const win_memcpy,
        &raw const win_memmove,
        &raw const win_memset,
        &raw const win_initterm,
        &raw const win_initterm_e,
        &raw const win_strlen,
        &raw const win_strcmp,
        &raw const win_memchr,
        &raw const win_dllret,
        &raw const win_native_end,
    ];
    let n = NATIVE_NAMES.iter().position(|x| *x == name).unwrap_or(0);
    unsafe { core::slice::from_raw_parts(order[n], order[n + 1] as usize - order[n] as usize) }
}

impl Process {
    /// Loads the program's PE32+ image; returns the entry point.
    pub(super) fn load_pe(&mut self, file: &[u8], fetch: &mut Fetch<'_>) -> Result<u64, &'static str> {
        self.map_image(file, IMAGE, true, 0, fetch).map(|(entry, _)| entry)
    }

    /// Maps a PE32+ image at `image` (the program, or a DLL), relocates it and fills its imports.
    /// Returns the entry point and the size.
    fn map_image(
        &mut self,
        file: &[u8],
        image: u64,
        main: bool,
        depth: u32,
        fetch: &mut Fetch<'_>,
    ) -> Result<(u64, u64), &'static str> {
        const BAD: &str = "damaged PE file";
        let bytes = |at: u64, n: u64| -> Result<&[u8], &'static str> {
            let end = at.checked_add(n).ok_or(BAD)?;
            file.get(usize::try_from(at).map_err(|_| BAD)?..usize::try_from(end).map_err(|_| BAD)?).ok_or(BAD)
        };
        let number = |at: u64, n: u64| -> Result<u64, &'static str> {
            Ok(bytes(at, n)?.iter().rev().fold(0, |value, &b| value << 8 | b as u64))
        };
        let pe = number(0x3C, 4)?;
        if bytes(pe, 4)? != b"PE\0\0" || number(pe + 4, 2)? != 0x8664 {
            return Err("not a 64-bit x86 Windows program");
        }
        let (sections, optional_size, optional) = (number(pe + 6, 2)?, number(pe + 20, 2)?, pe + 24);
        if number(optional, 2)? != 0x20B {
            return Err("not a PE32+ program");
        }
        let entry = number(optional + 16, 4)?;
        let image_base = number(optional + 24, 8)?;
        let (size, headers) = (number(optional + 56, 4)?, number(optional + 60, 4)?);
        let (imports, relocations, relocation_size) =
            (number(optional + 120, 4)?, number(optional + 152, 4)?, number(optional + 156, 4)?);
        let tls = number(optional + 184, 4)?;
        if size == 0 || size > 1 << 26 || headers > size || entry >= size || sections > 96 {
            return Err(BAD);
        }
        // the headers, then the sections
        self.copy_in(image, bytes(0, headers.min(file.len() as u64))?, false, false)?;
        for i in 0..sections {
            let s = optional + optional_size + i * 40;
            let (virtual_size, rva, raw_size, raw) =
                (number(s + 8, 4)?, number(s + 12, 4)?, number(s + 16, 4)?, number(s + 20, 4)?);
            let flags = number(s + 36, 4)?;
            let length = virtual_size.max(raw_size);
            if rva.checked_add(length).is_none_or(|e| e > size) {
                return Err(BAD);
            }
            let (write, execute) = (flags & 0x8000_0000 != 0, flags & 0x2000_0000 != 0);
            let mut page = (image + rva) & !(PAGE - 1);
            while page < image + rva + length {
                self.map(page, write, execute)?;
                page += PAGE;
            }
            if raw_size > 0 {
                self.copy_in(image + rva, bytes(raw, raw_size.min(virtual_size.max(1)))?, write, execute)?;
            }
        }
        // base relocations: the image does not lie where it was linked to
        let delta = image.wrapping_sub(image_base);
        let mut at = 0;
        while relocations != 0 && at + 8 <= relocation_size {
            let (page, block) = (
                self.read_dword(image + relocations + at)? as u64,
                self.read_dword(image + relocations + at + 4)? as u64,
            );
            if block < 8 || at + block > relocation_size {
                return Err(BAD);
            }
            for j in 0..(block - 8) / 2 {
                let entry = self.read_word16(image + relocations + at + 8 + j * 2)?;
                match entry >> 12 {
                    0 => {}
                    10 => {
                        let target = image + page + (entry as u64 & 0xFFF);
                        let value = self.read_qword(target)?.wrapping_add(delta);
                        self.write_qword(target, value)?;
                    }
                    _ => return Err("unsupported relocation in the Windows program"),
                }
            }
            at += block;
        }
        // imports: every function gets a stub
        let mut descriptor = imports;
        while imports != 0 {
            let (lookup, name, table) = (
                self.read_dword(image + descriptor)? as u64,
                self.read_dword(image + descriptor + 12)?,
                self.read_dword(image + descriptor + 16)? as u64,
            );
            if name == 0 && table == 0 {
                break;
            }
            let dll = self.c_string(image + name as u64)?;
            let mut index = 0;
            loop {
                let thunk = if lookup != 0 { lookup } else { table };
                let value = self.read_qword(image + thunk + index * 8)?;
                if value == 0 {
                    break;
                }
                let function = if value >> 63 != 0 {
                    alloc::format!("ordinal {}", value & 0xFFFF)
                } else {
                    let mut text = Vec::new();
                    for k in 0..256 {
                        match self.read_byte(image + (value & 0x7FFF_FFFF) + 2 + k)? {
                            0 => break,
                            b => text.push(b),
                        }
                    }
                    String::from_utf8_lossy(&text).into_owned()
                };
                let found = self.resolve_import(&dll, &function, depth, fetch);
                let stub = match found {
                    Some(address) => address,
                    None => self.stub_for(&function)?,
                };
                self.write_qword(image + table + index * 8, stub)?;
                index += 1;
            }
            descriptor += 20;
        }
        if !main {
            return Ok((image.checked_add(entry).filter(|&e| e < MAPPINGS).ok_or(BAD)?, size));
        }
        // the thread environment block (GS points to it), the process block and thread local storage
        for page in 0..4 {
            self.map(WIN_AREA + page * PAGE, true, false)?;
        }
        self.write_qword(WIN_AREA + 0x08, STACK_TOP)?;
        self.write_qword(WIN_AREA + 0x10, STACK_TOP - STACK_SIZE)?;
        self.write_qword(WIN_AREA + 0x30, WIN_AREA)?; // the block itself
        self.write_qword(WIN_AREA + 0x40, self.id as u64)?;
        self.write_qword(WIN_AREA + 0x48, self.id as u64)?;
        self.write_qword(WIN_AREA + 0x58, TLS_ARRAY)?;
        self.write_qword(WIN_AREA + 0x60, WIN_AREA + 0x1000)?;
        self.write_qword(WIN_AREA + 0x1000 + 0x10, image)?; // the PEB: where the image lies
        if tls != 0 {
            // IMAGE_TLS_DIRECTORY64 (its addresses are relocated already): raw data start and end, index, callbacks, zero fill
            let (start, end, zero) = (
                self.read_qword(image + tls)?,
                self.read_qword(image + tls + 8)?,
                self.read_dword(image + tls + 32)? as u64,
            );
            let length =
                end.checked_sub(start).and_then(|n| n.checked_add(zero)).filter(|&n| n <= TLS_LIMIT).ok_or(BAD)?;
            let mut at = TLS_BLOCK;
            while at < TLS_BLOCK + length {
                self.map(at, true, false)?;
                at += PAGE;
            }
            let mut data = alloc::vec![0u8; (end - start) as usize];
            for (i, byte) in data.iter_mut().enumerate() {
                *byte = self.read_byte(start + i as u64)?;
            }
            self.copy_in(TLS_BLOCK, &data, true, false)?;
            self.write_qword(TLS_ARRAY, TLS_BLOCK)?;
            self.winx.tls_size = length;
            self.winx.tls_data = data;
        }
        self.windows = true;
        self.gs_base = WIN_AREA;
        let entry = image.checked_add(entry).filter(|&e| e < MAPPINGS).ok_or(BAD)?;
        // DLLs that came with the program run their DllMain first: a stub calls them, then jumps to the real entry
        let init = core::mem::take(&mut self.winx.init);
        if init.is_empty() {
            return Ok((entry, size));
        }
        self.write_qword(DLL_TABLE - 8, entry)?;
        for (i, (main, module)) in init.iter().take(100).enumerate() {
            self.write_qword(DLL_TABLE + i as u64 * 16, *main)?;
            self.write_qword(DLL_TABLE + i as u64 * 16 + 8, *module)?;
        }
        Ok((self.stub_for("$dll_init")?, size))
    }

    /// A NUL terminated string of the program's memory.
    fn c_string(&mut self, address: u64) -> Result<String, &'static str> {
        let mut text = Vec::new();
        for k in 0..260 {
            match self.read_byte(address + k)? {
                0 => break,
                b => text.push(b),
            }
        }
        Ok(String::from_utf8_lossy(&text).into_owned())
    }

    /// The name of a module without folder and extension, in lower case.
    fn module_stem(name: &str) -> String {
        let name = name.rsplit(['/', '\\']).next().unwrap_or(name).to_ascii_lowercase();
        String::from(name.strip_suffix(".dll").unwrap_or(&name))
    }

    /// The functions a loaded DLL exports by name.
    fn exports(&mut self, image: u64) -> Vec<(String, u64)> {
        let mut list = Vec::new();
        let _ = (|| -> Result<(), &'static str> {
            let pe = self.read_dword(image + 0x3C)? as u64;
            let directory = self.read_dword(image + pe + 24 + 112)? as u64;
            let directory_size = self.read_dword(image + pe + 24 + 116)? as u64;
            if directory == 0 {
                return Ok(());
            }
            let (functions, names, ordinals, count) = (
                self.read_dword(image + directory + 28)? as u64,
                self.read_dword(image + directory + 32)? as u64,
                self.read_dword(image + directory + 36)? as u64,
                (self.read_dword(image + directory + 24)? as u64).min(4096),
            );
            for i in 0..count {
                let name = self.read_dword(image + names + i * 4)? as u64;
                let ordinal = self.read_word16(image + ordinals + i * 2)? as u64;
                let function = self.read_dword(image + functions + ordinal * 4)? as u64;
                // an address inside the export directory is a forwarder to another module: not supported
                if function >= directory && function < directory + directory_size {
                    continue;
                }
                list.push((self.c_string(image + name)?, image + function));
            }
            Ok(())
        })();
        list
    }

    /// Loads a DLL from a file (once), or finds it if it is loaded; None for the system's modules and missing files.
    fn load_library(&mut self, name: &str, depth: u32, fetch: &mut Fetch<'_>) -> Option<u64> {
        let stem = Self::module_stem(name);
        if let Some(dll) = self.winx.dlls.iter().find(|d| d.stem == stem) {
            return Some(dll.base);
        }
        if depth > 8
            || stem.starts_with("api-ms-")
            || SYSTEM_DLLS.contains(&stem.as_str())
            || self.winx.absent.contains(&stem)
        {
            return None;
        }
        let mut path = Self::convert_path(name);
        if !path.rsplit('/').next().unwrap_or("").contains('.') {
            path.push_str(".dll");
        }
        let file = match fetch {
            Some(fetch) => fetch(&path),
            None => self.ask(Request::Load(path)).ok(),
        };
        let Some(file) = file else {
            self.winx.absent.push(stem);
            return None;
        };
        let pe = u32::from_le_bytes(file.get(0x3C..0x40)?.try_into().ok()?) as usize;
        let size = u32::from_le_bytes(file.get(pe + 24 + 56..pe + 24 + 60)?.try_into().ok()?) as u64;
        let base = if self.winx.next_dll == 0 { DLL_AREA } else { self.winx.next_dll };
        let next = base + size.div_ceil(0x1_0000) * 0x1_0000;
        if next >= STUBS + IMAGE {
            return None;
        }
        self.winx.next_dll = next;
        let loaded_by_program = fetch.is_none();
        let (entry, _) = self.map_image(&file, base, false, depth + 1, fetch).ok()?;
        if entry != base {
            if loaded_by_program {
                self.winx.dll_main = entry;
            } else {
                self.winx.init.push((entry, base));
            }
        }
        let exports = self.exports(base);
        self.winx.dlls.push(Dll { stem, base, exports });
        Some(base)
    }

    /// Where an import of `function` from the module `dll` points if the module is a file, else None.
    fn resolve_import(&mut self, dll: &str, function: &str, depth: u32, fetch: &mut Fetch<'_>) -> Option<u64> {
        if function.starts_with("ordinal ") {
            return None;
        }
        let base = self.load_library(dll, depth, fetch)?;
        let module = self.winx.dlls.iter().find(|d| d.base == base)?;
        module.exports.iter().find(|(n, _)| n == function).map(|(_, a)| *a)
    }

    /// The C runtime's view of the command line: argc, argv and the wide command line, in the scratch page.
    pub(super) fn set_arguments(&mut self, arguments: &[&str], line: &str) -> Result<(), &'static str> {
        let mut strings = Vec::new();
        let mut pointers = Vec::new();
        for argument in arguments.iter().take(32) {
            pointers.push(SCRATCH + 0x200 + strings.len() as u64);
            strings.extend_from_slice(argument.as_bytes());
            strings.push(0);
            if strings.len() > 0x500 {
                break;
            }
        }
        pointers.push(0);
        self.copy_in(SCRATCH, &((pointers.len() as u32 - 1).to_le_bytes()), true, false)?;
        self.write_qword(SCRATCH + 8, SCRATCH + 0x100)?;
        let table: Vec<u8> = pointers.iter().flat_map(|p| p.to_le_bytes()).collect();
        self.copy_in(SCRATCH + 0x100, &table[..table.len().min(0x100)], true, false)?;
        self.copy_in(SCRATCH + 0x200, &strings[..strings.len().min(0x5F0)], true, false)?;
        let mut wide: Vec<u8> = line.encode_utf16().take(1000).flat_map(|u| u.to_le_bytes()).collect();
        wide.extend_from_slice(&[0, 0]);
        self.copy_in(SCRATCH + 0x800, &wide, true, false)
    }

    /// The address of the stub for a function, made on first use.
    fn stub_for(&mut self, name: &str) -> Result<u64, &'static str> {
        if let Some((_, address)) = self.winx.stubs.iter().find(|(n, _)| n == name) {
            return Ok(*address);
        }
        if name == "$dll_init" {
            // push rbx; push rsi; sub rsp, 40; mov rbx, TABLE; loop: call DllMain(module, 1, 0) for each; then jmp [entry]
            let mut code = Vec::new();
            code.extend_from_slice(&[0x53, 0x56, 0x48, 0x83, 0xEC, 0x28, 0x48, 0xBB]);
            code.extend_from_slice(&DLL_TABLE.to_le_bytes());
            code.extend_from_slice(&[
                0x48, 0x8B, 0x03, 0x48, 0x85, 0xC0, 0x74, 0x14, 0x48, 0x8B, 0x4B, 0x08, 0xBA, 1, 0, 0, 0,
            ]);
            code.extend_from_slice(&[0x45, 0x31, 0xC0, 0xFF, 0xD0, 0x48, 0x83, 0xC3, 0x10, 0xEB, 0xE4]);
            code.extend_from_slice(&[0x48, 0x83, 0xC4, 0x28, 0x5E, 0x5B, 0x48, 0xB8]);
            code.extend_from_slice(&(DLL_TABLE - 8).to_le_bytes());
            code.extend_from_slice(&[0xFF, 0x20]);
            let address = IMAGE + NATIVE + self.winx.natives * 128;
            self.winx.natives += 1;
            self.copy_in(address, &code, false, true)?;
            self.winx.stubs.push((String::from(name), address));
            return Ok(address);
        }
        let address = if NATIVE_NAMES.contains(&name) {
            let code = native_code(name);
            let address = IMAGE + NATIVE + self.winx.natives * 128;
            self.winx.natives += 1;
            self.copy_in(address, code, false, true)?;
            address
        } else {
            // stubs that run after a function of the program returned: its result is in rax, the call gets it in r10
            let thread_return = name == "$thread_return" || name == "$chain_next";
            let named = match name {
                "$thread_return" => "ExitThread",
                "$chain_next" => "ChainNext",
                other => other,
            };
            let id = match API.iter().position(|k| *k == named && !k.is_empty()) {
                Some(n) => n as u64,
                None => {
                    self.win_names.push(String::from(name));
                    UNKNOWN + self.win_names.len() as u64 - 1
                }
            };
            if self.winx.slots >= SLOTS {
                return Err("too many imports");
            }
            let address = IMAGE + STUBS + self.winx.slots * 16;
            self.winx.slots += 1;
            // mov r10, rcx; mov eax, id; syscall; ret
            let mut code = [0xCC; 16];
            // the thread function's result is in rax; ExitThread's argument is in r10
            code[..3].copy_from_slice(if thread_return { &[0x49, 0x89, 0xC2] } else { &[0x49, 0x89, 0xCA] });
            code[3] = 0xB8;
            code[4..8].copy_from_slice(&(id as u32).to_le_bytes());
            code[8..11].copy_from_slice(&[0x0F, 0x05, 0xC3]);
            self.copy_in(address, &code, false, true)?;
            address
        };
        self.winx.stubs.push((String::from(name), address));
        Ok(address)
    }

    fn read_byte(&mut self, address: u64) -> Result<u8, &'static str> {
        let physical = self.translate(address, false).ok_or("damaged PE file")?;
        Ok(unsafe { *(physical as *const u8) })
    }

    fn read_word16(&mut self, address: u64) -> Result<u16, &'static str> {
        Ok(self.read_byte(address)? as u16 | (self.read_byte(address + 1)? as u16) << 8)
    }

    fn read_dword(&mut self, address: u64) -> Result<u32, &'static str> {
        Ok(self.read_word16(address)? as u32 | (self.read_word16(address + 2)? as u32) << 16)
    }

    fn read_qword(&mut self, address: u64) -> Result<u64, &'static str> {
        Ok(self.read_dword(address)? as u64 | (self.read_dword(address + 4)? as u64) << 32)
    }

    fn write_qword(&mut self, address: u64, value: u64) -> Result<(), &'static str> {
        self.copy_in(address, &value.to_le_bytes(), true, false)
    }

    /// A NUL terminated UTF-16 string from user memory.
    fn wide(&mut self, address: u64, limit: u64) -> Option<String> {
        let mut units = Vec::new();
        for i in 0..limit {
            let low = self.translate(address.checked_add(i * 2)?, false)?;
            let high = self.translate(address.checked_add(i * 2 + 1)?, false)?;
            let unit = unsafe { (low as *const u8).read() as u16 | ((high as *const u8).read() as u16) << 8 };
            if unit == 0 {
                return Some(String::from_utf16_lossy(&units));
            }
            units.push(unit);
        }
        None
    }

    /// Writes `text` as UTF-16 with a NUL if it fits in `capacity` units. Returns the units written without the NUL,
    /// or, if it did not fit, the units needed with it.
    fn put_wide(&mut self, address: u64, capacity: u64, text: &str) -> u64 {
        let units: Vec<u16> = text.encode_utf16().collect();
        let needed = units.len() as u64 + 1;
        if address == 0 || capacity < needed || !self.accessible(address, needed * 2, true) {
            return needed;
        }
        for (i, u) in units.iter().chain(core::iter::once(&0)).enumerate() {
            unsafe { (address as *mut u16).add(i).write_unaligned(*u) }
        }
        needed - 1
    }

    /// A Windows path as DerpOS knows it: slashes, no drive letter.
    fn convert_path(path: &str) -> String {
        let path = path.replace('\\', "/");
        let path = path.strip_prefix("//?/").unwrap_or(&path);
        let path = if path.as_bytes().get(1) == Some(&b':') { &path[2..] } else { path };
        String::from(path)
    }

    fn windows_path(&mut self, address: u64) -> Option<String> {
        let path = self.path(address)?;
        Some(Self::convert_path(&path))
    }

    fn store_dword(&mut self, address: u64, value: u32) {
        if address != 0 && self.accessible(address, 4, true) {
            unsafe { (address as *mut u32).write_unaligned(value) }
        }
    }

    fn store_qword(&mut self, address: u64, value: u64) {
        if address != 0 && self.accessible(address, 8, true) {
            unsafe { (address as *mut u64).write_unaligned(value) }
        }
    }

    /// The fifth and later arguments lie on the stack, after the return address and the shadow space.
    fn stack_argument(&mut self, rsp: u64, n: u64) -> u64 {
        let at = rsp + 0x28 + n * 8;
        if self.accessible(at, 8, false) { unsafe { (at as *const u64).read_unaligned() } } else { 0 }
    }

    /// Memory for the program's heap: a bump allocator over pages, nothing is reused.
    fn heap_alloc(&mut self, size: u64) -> u64 {
        let need = size.max(1).div_ceil(16) * 16 + 16;
        if self.winx.heap_cur + need > self.winx.heap_end {
            let chunk = need.max(HEAP_CHUNK).div_ceil(PAGE) * PAGE;
            let start = self.mmap(0, chunk, 3, 0x22, u64::MAX, 0);
            if start < 0 {
                return 0;
            }
            (self.winx.heap_cur, self.winx.heap_end) = (start as u64, start as u64 + chunk);
        }
        let at = self.winx.heap_cur;
        self.winx.heap_cur += need;
        self.store_qword(at, size); // the size lies before the block
        at + 16
    }

    /// The index of the hive in the first of these files that exists and is a registry hive.
    fn hive_index(&mut self, candidates: &[String]) -> Option<usize> {
        for path in candidates {
            if let Some(i) = self.winx.hives.iter().position(|(p, _)| p == path) {
                return Some(i);
            }
        }
        for path in candidates {
            if self.winx.hives_missing.contains(path) {
                continue;
            }
            match self.ask(Request::Load(path.clone())) {
                Ok(data) if crate::registry::Hive::new(&data).is_some() => {
                    self.winx.hives.push((path.clone(), data));
                    return Some(self.winx.hives.len() - 1);
                }
                _ => self.winx.hives_missing.push(path.clone()),
            }
        }
        None
    }

    /// The hive and key cell for a key handle and a path below it. The predefined handles use the files of an
    /// installed Windows (HKEY_LOCAL_MACHINE\SOFTWARE is Windows/System32/config/SOFTWARE) or, if there is no
    /// Windows, NTUSER.DAT, SOFTWARE.HIV and the like in the root folder.
    fn registry_key(&mut self, handle: u64, sub: &str) -> Option<(usize, u32)> {
        let sub = sub.trim_matches(['\\', '/']);
        let open = handle.checked_sub(REG_BASE).filter(|&n| n < 4096);
        let (hive, start, rest): (usize, Option<u32>, String) = if let Some(n) = open {
            let (hive, key) = *self.winx.keys.get(n as usize)?;
            (hive, Some(key), String::from(sub))
        } else {
            match handle as u32 {
                0x8000_0001 => (
                    self.hive_index(&[String::from("/NTUSER.DAT"), String::from("/NTUSER.HIV")])?,
                    None,
                    String::from(sub),
                ),
                0x8000_0002 => {
                    let (name, rest) = sub.split_once(['\\', '/']).unwrap_or((sub, ""));
                    if name.is_empty() {
                        return None;
                    }
                    (
                        self.hive_index(&[
                            alloc::format!("/Windows/System32/config/{name}"),
                            alloc::format!("/{name}.HIV"),
                        ])?,
                        None,
                        String::from(rest),
                    )
                }
                0x8000_0000 => (
                    self.hive_index(&[
                        String::from("/Windows/System32/config/SOFTWARE"),
                        String::from("/SOFTWARE.HIV"),
                    ])?,
                    None,
                    alloc::format!("Classes\\{sub}"),
                ),
                _ => return None,
            }
        };
        let hive_data = &self.winx.hives[hive].1;
        let hive_view = crate::registry::Hive::new(hive_data)?;
        let key = hive_view.find_from(start.map_or_else(|| hive_view.root(), Some)?, &rest)?;
        Some((hive, key))
    }

    /// Gives a value's data to the program the way RegQueryValueEx does; returns the Windows error code.
    fn registry_answer(
        &mut self,
        kind: u32,
        mut data: Vec<u8>,
        ansi: bool,
        type_at: u64,
        data_at: u64,
        size_at: u64,
    ) -> u64 {
        if ansi && matches!(kind, 1 | 2 | 7) {
            let units: Vec<u16> = data.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
            data = String::from_utf16_lossy(&units).into_bytes();
            if data.last() != Some(&0) {
                data.push(0);
            }
        }
        self.store_dword(type_at, kind);
        if size_at == 0 {
            return if data_at == 0 { 0 } else { 87 };
        }
        if !self.accessible(size_at, 4, true) {
            return 87;
        }
        let capacity = unsafe { (size_at as *const u32).read_unaligned() } as usize;
        let length = data.len();
        unsafe { (size_at as *mut u32).write_unaligned(length as u32) };
        if data_at == 0 {
            return 0;
        }
        if capacity < length {
            return 234; // ERROR_MORE_DATA
        }
        if !self.accessible(data_at, length as u64, true) {
            return 87;
        }
        unsafe { core::ptr::copy_nonoverlapping(data.as_ptr(), data_at as *mut u8, length) };
        0
    }

    fn peek32(&mut self, address: u64) -> u32 {
        if address != 0 && self.accessible(address, 4, false) {
            unsafe { (address as *const u32).read_unaligned() }
        } else {
            0
        }
    }

    fn peek64(&mut self, address: u64) -> u64 {
        if address != 0 && self.accessible(address, 8, false) {
            unsafe { (address as *const u64).read_unaligned() }
        } else {
            0
        }
    }

    /// Wide or narrow text of the given length (in units; -1: up to the NUL).
    fn text_of(&mut self, address: u64, length: i32, wide: bool) -> Option<String> {
        if length < 0 {
            return if wide { self.wide(address, 1024) } else { self.path(address) };
        }
        let length = (length as u64).min(4096);
        let size = if wide { length * 2 } else { length };
        if !self.accessible(address, size, false) {
            return None;
        }
        Some(if wide {
            String::from_utf16_lossy(unsafe { core::slice::from_raw_parts(address as *const u16, length as usize) })
        } else {
            String::from_utf8_lossy(unsafe { core::slice::from_raw_parts(address as *const u8, length as usize) })
                .into_owned()
        })
    }

    /// Makes the program call functions (window procedures) before the system call returns. Each call is the function
    /// and rcx, rdx, r8, r9. The result of the system call is `result`, or the last function's if that is None.
    /// A frame on the program's stack holds the list; the stub `$chain_next` goes through it.
    fn call_chain(&mut self, rsp: u64, calls: &[(u64, [u64; 4])], result: Option<u64>) -> Done {
        let Some(first) = calls.first() else { return Done::Return(result.unwrap_or(0)) };
        let size = (0x48 + 40 * calls.len() as u64).div_ceil(16) * 16;
        let at = rsp - size;
        let Ok(stub) = self.stub_for("$chain_next") else { return Done::Return(0) };
        let mut data = alloc::vec![0u8; size as usize];
        data[0..8].copy_from_slice(&stub.to_le_bytes());
        data[0x30..0x38].copy_from_slice(&(calls.len() as u64).to_le_bytes());
        data[0x38..0x40].copy_from_slice(&result.unwrap_or(0).to_le_bytes());
        data[0x40..0x48].copy_from_slice(&(result.is_some() as u64).to_le_bytes());
        for (i, (function, args)) in calls.iter().enumerate() {
            let at = 0x48 + i * 40;
            data[at..at + 8].copy_from_slice(&function.to_le_bytes());
            for (k, a) in args.iter().enumerate() {
                data[at + 8 + k * 8..at + 16 + k * 8].copy_from_slice(&a.to_le_bytes());
            }
        }
        if self.copy_in(at, &data, true, false).is_err() {
            return Done::Return(0);
        }
        Done::Enter(first.0, at, first.1)
    }

    /// A spin free lock on a word: 0 free, 1 taken, 2 taken and somebody waits (the futex mutex of Drepper).
    fn srw_acquire(&mut self, address: u64) {
        if !self.accessible(address, 8, true) || address % 8 != 0 {
            return;
        }
        let word = unsafe { &*(address as *const AtomicU64) };
        let mut seen = match word.compare_exchange(0, 1, Ordering::Acquire, Ordering::Relaxed) {
            Ok(_) => return,
            Err(v) => v,
        };
        loop {
            if seen == 2 || word.compare_exchange(1, 2, Ordering::Relaxed, Ordering::Relaxed).is_err_and(|v| v != 0) {
                self.futex_wait_until(address, 2, None);
            }
            seen = match word.compare_exchange(0, 2, Ordering::Acquire, Ordering::Relaxed) {
                Ok(_) => return,
                Err(v) => v,
            };
            if self.interrupted() {
                return;
            }
        }
    }

    fn srw_release(&mut self, address: u64) {
        if !self.accessible(address, 8, true) || address % 8 != 0 {
            return;
        }
        if unsafe { &*(address as *const AtomicU64) }.swap(0, Ordering::Release) == 2 {
            self.futex_wake(address, 1);
        }
    }

    /// CreateThread: a stack, a thread environment block with its own thread local storage, and the thread.
    /// The handle is the address of a word that is 1 as long as the thread runs.
    fn create_thread(&mut self, stack_size: u64, function: u64, parameter: u64, id_address: u64) -> u64 {
        let fail = |p: &mut Process, code| {
            p.win_error = code;
            0
        };
        if self.own.live.load(Ordering::Acquire) >= THREAD_LIMIT {
            return fail(self, 8);
        }
        let stack_size =
            if stack_size == 0 { 1 << 20 } else { stack_size.clamp(1 << 16, 64 << 20) }.div_ceil(PAGE) * PAGE;
        let stack = self.mmap(0, stack_size, 3, 0x22, u64::MAX, 0);
        let block_size = 0x2000 + self.winx.tls_size.div_ceil(PAGE) * PAGE;
        let block = self.mmap(0, block_size, 3, 0x22, u64::MAX, 0);
        let done = self.heap_alloc(8);
        if stack < 0 || block < 0 || done == 0 {
            return fail(self, 8);
        }
        let (stack, block) = (stack as u64, block as u64);
        let top = stack + stack_size;
        let return_stub = match self.stub_for("$thread_return") {
            Ok(a) => a,
            Err(_) => return fail(self, 8),
        };
        let data = core::mem::take(&mut self.winx.tls_data);
        let ok = (|| -> Result<(), &'static str> {
            self.write_qword(block + 0x08, top)?;
            self.write_qword(block + 0x10, stack)?;
            self.write_qword(block + 0x30, block)?;
            self.write_qword(block + 0x40, self.id as u64)?;
            self.write_qword(block + 0x58, block + 0x1000)?;
            self.write_qword(block + 0x60, WIN_AREA + 0x1000)?;
            self.write_qword(block + 0x1000, block + 0x2000)?;
            self.copy_in(block + 0x2000, &data, true, false)?;
            self.write_qword(done, 1)?;
            self.write_qword(top - 0x28, return_stub)
        })();
        self.winx.tls_data = data;
        if ok.is_err() {
            return fail(self, 8);
        }
        let mut frame = Frame::user(function, top - 0x28);
        frame.saved[12] = parameter; // rcx
        let pointer = self as *mut Process as usize;
        let (handle, tid) = task::spawn_frame(frame, self.root, pointer, 0, done, block);
        self.own.live.fetch_add(1, Ordering::AcqRel);
        self.own.threads.lock().push(handle);
        let _ = self.write_qword(block + 0x48, tid as u64);
        if id_address != 0 {
            self.store_dword(id_address, tid);
        }
        done
    }

    /// Creates a handle for a Windows `CreateFile`.
    fn create_file(&mut self, path: String, access: u64, disposition: u32) -> u64 {
        let write = access & 0x4000_0000 != 0;
        let read = access & 0x8000_0000 != 0 || !write;
        let mut flags = match (read, write) {
            (_, false) => 0,
            (false, true) => 1,
            (true, true) => 2,
        };
        flags |= match disposition {
            1 => 0x40 | 0x80,
            2 => 0x40 | 0x200,
            4 => 0x40,
            5 => 0x200,
            _ => 0,
        };
        let result = self.open_named(Self::convert_path(&path), flags);
        if result < 0 {
            self.win_error = if result == ENOENT {
                2
            } else if result == EEXIST {
                80
            } else {
                5
            };
            INVALID_HANDLE as u64
        } else {
            result as u64 + HANDLE_BASE
        }
    }
}

enum Done {
    Return(u64),
    /// Continue in user mode at this address with this stack and rcx (DllMain(module, 1, 0)).
    Enter(u64, u64, [u64; 4]),
    /// Return to the caller with this result after the stack was rewound to this address.
    Unwind(u64, u64),
    Exit(i32),
    ThreadExit(i32),
}

/// A system call of a Windows program: `rax` is the function, the arguments are in r10 (rcx), rdx, r8 and r9.
pub(super) fn dispatch(process: &mut Process, own: &Own, frame: &mut Frame) -> bool {
    let id = frame.saved[14];
    let args = [frame.saved[5], frame.saved[11], frame.saved[7], frame.saved[6]];
    cpu::sti();
    let free = FREE.contains(&API.get(id as usize).copied().unwrap_or(""));
    if !free {
        own.lock();
    }
    let done = call(process, frame.rsp, id, args);
    let unlock = || {
        if !free {
            own.unlock()
        }
    };
    match done {
        Done::Exit(code) | Done::ThreadExit(code) => {
            process.thread_exit(matches!(done, Done::Exit(_)), code & 0xFF);
            unlock();
            cpu::cli();
            task::exit_user();
            true
        }
        Done::Enter(rip, rsp, args) => {
            unlock();
            cpu::cli();
            frame.rip = rip;
            frame.rsp = rsp;
            frame.vector = 0x81; // not a plain syscall return: sysret would overwrite rcx
            (frame.saved[12], frame.saved[11], frame.saved[7], frame.saved[6]) = (args[0], args[1], args[2], args[3]);
            killed_for(Some(process), frame)
        }
        Done::Unwind(value, rsp) => {
            unlock();
            cpu::cli();
            frame.rsp = rsp;
            frame.saved[14] = value;
            killed_for(Some(process), frame)
        }
        Done::Return(value) => {
            unlock();
            cpu::cli();
            frame.saved[14] = value;
            killed_for(Some(process), frame)
        }
    }
}

/// Windows of programs have handles from here (the id is added); device contexts and GDI objects have their own ranges.
const WND_BASE: u64 = 0x200_0000;
const DC_BASE: u64 = 0x6000_0000;
const OBJECT_BASE: u64 = 0x7100_0000;

fn a_stack(p: &mut Process, rsp: u64, n: u64) -> i32 {
    p.stack_argument(rsp, n) as i32
}

fn window_of(handle: u64) -> Option<u32> {
    handle.checked_sub(WND_BASE).filter(|&id| id > 0 && id < 0x10_0000).map(|id| id as u32)
}

fn context_of(handle: u64) -> Option<u32> {
    handle.checked_sub(DC_BASE).filter(|&id| id > 0 && id < 0x10_0000).map(|id| id as u32)
}

/// COLORREF (0x00BBGGRR) to 0xRRGGBB.
fn rgb(color: u32) -> u32 {
    (color & 0xFF) << 16 | (color & 0xFF00) | (color >> 16 & 0xFF)
}

/// System colors by index (COLOR_WINDOW and so on) as 0xRRGGBB.
fn system_color(index: u32) -> u32 {
    match index {
        1 => 0x2A5A7A,
        5 | 4 => 0xFFFFFF,
        8 | 18 => 0x000000,
        2 => 0x1C3F94,
        15 | 22 | 3 => 0xC0C0C0,
        _ => 0xE0E0E0,
    }
}

/// The time in ticks at which a wait of `milliseconds` ends; None for INFINITE.
fn deadline_in(milliseconds: u64) -> Option<u64> {
    let ms = milliseconds & 0xFFFF_FFFF;
    (ms != 0xFFFF_FFFF).then(|| cpu::ticks() + ms.min(1 << 30) * cpu::TIMER_HZ / 1000)
}

fn call(p: &mut Process, rsp: u64, id: u64, a: [u64; 4]) -> Done {
    let fd = |handle: u64| handle.wrapping_sub(HANDLE_BASE);
    let ok = |condition: bool, p: &mut Process| {
        p.win_error = if condition { 0 } else { 5 };
        Done::Return(condition as u64)
    };
    if id >= UNKNOWN {
        let name = p.win_names.get((id - UNKNOWN) as usize).cloned().unwrap_or_default();
        console::print_for(p.output_terminal, &alloc::format!("\nthe Windows function {name} is not implemented\n"));
        return Done::Exit(127);
    }
    let name = API.get(id as usize).copied().unwrap_or("");
    let none = Done::Return(0);
    match name {
        "ExitProcess" | "exit" | "_exit" | "terminate" => Done::Exit(a[0] as i32),
        "TerminateProcess" => Done::Exit(a[1] as i32),
        // a few features the C runtime asks about: SSE2 and the ones every x86-64 CPU has; no fast fail
        "IsProcessorFeaturePresent" => Done::Return(matches!(a[0], 6 | 10 | 12 | 13 | 14) as u64),
        "GetStartupInfoW" => {
            if p.accessible(a[0], 104, true) {
                unsafe { core::ptr::write_bytes(a[0] as *mut u8, 0, 104) }
                p.store_dword(a[0], 104);
            }
            none
        }
        "EncodePointer" | "DecodePointer" => Done::Return(a[0]),
        "UnhandledExceptionFilter" | "RtlUnwindEx" | "RtlPcToFileHeader" | "RaiseException" => none,
        // GetStdHandle: -10 input, -11 output, -12 error
        "GetStdHandle" => Done::Return(match a[0] as u32 {
            0xFFFF_FFF6 => HANDLE_BASE,
            0xFFFF_FFF5 => HANDLE_BASE + 1,
            0xFFFF_FFF4 => HANDLE_BASE + 2,
            _ => INVALID_HANDLE as u64,
        }),
        // WriteFile and WriteConsoleA(handle, buffer, count, &written, reserved)
        "WriteFile" | "WriteConsoleA" => {
            let n = p.write(fd(a[0]), a[1], a[2] & 0xFFFF_FFFF);
            if n >= 0 {
                p.store_dword(a[3], n as u32);
            }
            ok(n >= 0, p)
        }
        // WriteConsoleW(handle, UTF-16 buffer, units, &written, reserved): converted to UTF-8 in heap memory
        "WriteConsoleW" => {
            let units = (a[2] & 0xFFFF_FFFF).min(1 << 16);
            if !p.accessible(a[1], units * 2, false) {
                return ok(false, p);
            }
            let text =
                String::from_utf16_lossy(unsafe { core::slice::from_raw_parts(a[1] as *const u16, units as usize) });
            let bytes = text.into_bytes();
            let buffer = p.heap_alloc(bytes.len() as u64);
            if buffer == 0 || p.copy_in(buffer, &bytes, true, false).is_err() {
                return ok(false, p);
            }
            let written = p.write(fd(a[0]), buffer, bytes.len() as u64);
            if written >= 0 {
                p.store_dword(a[3], units as u32);
            }
            ok(written >= 0, p)
        }
        "ReadFile" => {
            let n = p.read(fd(a[0]), a[1], a[2] & 0xFFFF_FFFF);
            if n >= 0 {
                p.store_dword(a[3], n as u32);
            }
            ok(n >= 0, p)
        }
        // NtWriteFile and NtReadFile(handle, event, apc, context, &status block, buffer, length, &offset, key)
        "NtWriteFile" | "NtReadFile" => {
            let (block, buffer, length, offset) = (
                p.stack_argument(rsp, 0),
                p.stack_argument(rsp, 1),
                p.stack_argument(rsp, 2) & 0xFFFF_FFFF,
                p.stack_argument(rsp, 3),
            );
            let handle = fd(a[0]);
            let restore = p.file(handle).map(|f| f.at);
            if offset != 0 && p.accessible(offset, 8, false) {
                let at = unsafe { (offset as *const i64).read_unaligned() };
                if at >= 0 {
                    if let Some(f) = p.file(handle) {
                        f.at = at as usize;
                    }
                }
            }
            let n =
                if name == "NtWriteFile" { p.write(handle, buffer, length) } else { p.read(handle, buffer, length) };
            if offset != 0 {
                if let (Some(at), Some(f)) = (restore, p.file(handle)) {
                    f.at = at;
                }
            }
            let status: u64 = if n < 0 {
                0xC000_0001
            } else if n == 0 && name == "NtReadFile" && length > 0 {
                0xC000_0011
            } else {
                0
            };
            p.store_qword(block, status);
            p.store_qword(block + 8, if n > 0 { n as u64 } else { 0 });
            Done::Return(status)
        }
        // CreateFileA/W(name, access, share, security, disposition, flags, template)
        "CreateFileA" | "CreateFileW" => {
            let disposition = p.stack_argument(rsp, 0) as u32;
            let path = if name == "CreateFileA" { p.path(a[0]) } else { p.wide(a[0], 1024) };
            let Some(path) = path else {
                p.win_error = 87;
                return Done::Return(INVALID_HANDLE as u64);
            };
            Done::Return(p.create_file(path, a[1], disposition))
        }
        "CloseHandle" if a[0] >= BASE => Done::Return(1),
        "CloseHandle" => {
            let result = p.close(fd(a[0]));
            ok(result >= 0, p)
        }
        // GetFileSize(handle, &high)
        "GetFileSize" => {
            let size = p.file(fd(a[0])).filter(|f| !f.dir && f.pipe.is_none()).map(|f| f.len());
            match size {
                Some(size) => {
                    p.store_dword(a[1], (size >> 32) as u32);
                    Done::Return(size & 0xFFFF_FFFF)
                }
                None => Done::Return(0xFFFF_FFFF),
            }
        }
        // GetFileInformationByHandle(handle, &info): a BY_HANDLE_FILE_INFORMATION of 52 bytes
        "GetFileInformationByHandle" => {
            let Some((dir, size)) = p.file(fd(a[0])).filter(|f| f.pipe.is_none()).map(|f| (f.dir, f.len())) else {
                return ok(false, p);
            };
            if !p.accessible(a[1], 52, true) {
                return ok(false, p);
            }
            let mut info = [0u8; 52];
            info[0..4].copy_from_slice(&(if dir { 0x10u32 } else { 0x20 }).to_le_bytes());
            info[32..36].copy_from_slice(&((size >> 32) as u32).to_le_bytes());
            info[36..40].copy_from_slice(&(size as u32).to_le_bytes());
            info[40..44].copy_from_slice(&1u32.to_le_bytes());
            unsafe { core::ptr::copy_nonoverlapping(info.as_ptr(), a[1] as *mut u8, 52) }
            ok(true, p)
        }
        // GetFileInformationByHandleEx(handle, class, buffer, size): basic (0), standard (1), attribute tag (9)
        "GetFileInformationByHandleEx" => {
            let Some((dir, size)) = p.file(fd(a[0])).filter(|f| f.pipe.is_none()).map(|f| (f.dir, f.len())) else {
                return ok(false, p);
            };
            let attributes: u32 = if dir { 0x10 } else { 0x20 };
            let mut out = [0u8; 40];
            let length = match a[1] {
                0 => {
                    out[32..36].copy_from_slice(&attributes.to_le_bytes());
                    40
                }
                1 => {
                    out[0..8].copy_from_slice(&size.to_le_bytes());
                    out[8..16].copy_from_slice(&size.to_le_bytes());
                    out[16..20].copy_from_slice(&1u32.to_le_bytes());
                    out[21] = dir as u8;
                    24
                }
                9 => {
                    out[0..4].copy_from_slice(&attributes.to_le_bytes());
                    8
                }
                _ => {
                    p.win_error = 87;
                    return Done::Return(0);
                }
            };
            if a[3] < length as u64 || !p.accessible(a[2], length as u64, true) {
                p.win_error = 24;
                return Done::Return(0);
            }
            unsafe { core::ptr::copy_nonoverlapping(out.as_ptr(), a[2] as *mut u8, length) }
            ok(true, p)
        }
        "GetCommandLineA" => Done::Return(p.cmdline),
        "GetCommandLineW" => Done::Return(SCRATCH + 0x800),
        "GetLastError" => Done::Return(p.win_error as u64),
        "SetLastError" => {
            p.win_error = a[0] as u32;
            none
        }
        // VirtualAlloc(address, size, type, protection)
        "VirtualAlloc" => {
            let protection = match a[3] as u32 & 0xFF {
                0x01 => 0,
                0x02 => 1,
                0x04 => 3,
                0x10 => 4,
                0x20 => 5,
                0x40 => 7,
                _ => 3,
            };
            let result = p.mmap(0, a[1], protection, 0x22, u64::MAX, 0);
            Done::Return(if result < 0 { 0 } else { result as u64 })
        }
        "VirtualFree" | "HeapFree" | "free" => Done::Return(1),
        "GetProcessHeap" => Done::Return(0x1000),
        "HeapAlloc" => Done::Return(p.heap_alloc(a[2])),
        // HeapReAlloc(heap, flags, memory, size)
        "HeapReAlloc" => {
            let old = if a[2] >= 16 && p.accessible(a[2] - 16, 8, false) {
                unsafe { ((a[2] - 16) as *const u64).read_unaligned() }
            } else {
                0
            };
            let new = p.heap_alloc(a[3]);
            if new != 0 && a[2] != 0 {
                let n = old.min(a[3]);
                if p.accessible(a[2], n, false) && p.accessible(new, n, true) {
                    unsafe { core::ptr::copy_nonoverlapping(a[2] as *const u8, new as *mut u8, n as usize) }
                }
            }
            Done::Return(new)
        }
        "GetModuleHandleA" | "GetModuleHandleW" => {
            if a[0] != 0 {
                let module = if name == "GetModuleHandleA" { p.path(a[0]) } else { p.wide(a[0], 260) };
                let stem = module.map(|m| Process::module_stem(&m)).unwrap_or_default();
                if let Some(dll) = p.winx.dlls.iter().find(|d| d.stem == stem) {
                    return Done::Return(dll.base);
                }
            }
            Done::Return(IMAGE)
        }
        "GetModuleHandleExW" => {
            p.store_qword(a[2], IMAGE);
            Done::Return(1)
        }
        "GetModuleFileNameW" => {
            let n = p.put_wide(a[1], a[2], "C:\\program.exe");
            Done::Return(n.min(a[2]))
        }
        "GetTickCount" => Done::Return(cpu::ticks() * 1000 / cpu::TIMER_HZ),
        "QueryPerformanceCounter" => {
            p.store_qword(a[0], cpu::ticks() * 10_000);
            Done::Return(1)
        }
        "QueryPerformanceFrequency" => {
            p.store_qword(a[0], 1_000_000);
            Done::Return(1)
        }
        "GetSystemTimeAsFileTime" | "GetSystemTimePreciseAsFileTime" => {
            p.store_qword(a[0], crate::clock::unix_time() * 10_000_000 + 116_444_736_000_000_000);
            none
        }
        "Sleep" => {
            let until = cpu::ticks() + (a[0] & 0xFFFF_FFFF).min(3_600_000) * cpu::TIMER_HZ / 1000;
            while cpu::ticks() < until && !p.interrupted() {
                task::sleep(1);
            }
            none
        }
        "SwitchToThread" => {
            task::yield_now();
            Done::Return(1)
        }
        "GetCurrentProcessId" => Done::Return(p.id as u64),
        "GetCurrentThreadId" => Done::Return(task::current_tid() as u64),
        "GetCurrentProcess" => Done::Return(u64::MAX),
        "GetCurrentThread" => Done::Return(u64::MAX - 1),
        "DeleteFileA" | "RemoveDirectoryA" => {
            let Some(path) = p.windows_path(a[0]) else { return Done::Return(0) };
            let result = match p.ask(Request::Remove(path)) {
                Ok(_) => 0,
                Err(e) => Process::errno(e),
            };
            ok(result == 0, p)
        }
        "CreateDirectoryA" => {
            let Some(path) = p.windows_path(a[0]) else { return Done::Return(0) };
            let result = match p.ask(Request::Mkdir(path)) {
                Ok(_) => 0,
                Err(e) => Process::errno(e),
            };
            ok(result == 0, p)
        }
        "GetCurrentDirectoryW" => Done::Return(p.put_wide(a[1], a[0], "C:\\")),
        "GetCurrentDirectoryA" => {
            if a[0] >= 4 && p.accessible(a[1], 4, true) {
                unsafe { core::ptr::copy_nonoverlapping(b"C:\\\0".as_ptr(), a[1] as *mut u8, 4) }
                Done::Return(3)
            } else {
                Done::Return(4)
            }
        }
        // GetFullPathNameW(name, size, buffer, &file part): the name as it is
        "GetFullPathNameW" => {
            let Some(path) = p.wide(a[0], 1024) else { return none };
            let n = p.put_wide(a[2], a[1], &path);
            p.store_qword(a[3], 0);
            Done::Return(n)
        }
        "lstrlenW" | "wcslen" => {
            let mut n = 0;
            while n < 1 << 20
                && p.accessible(a[0] + n * 2, 2, false)
                && unsafe { ((a[0] + n * 2) as *const u16).read_unaligned() } != 0
            {
                n += 1;
            }
            Done::Return(n)
        }
        "memcmp" => {
            if !p.accessible(a[0], a[2], false) || !p.accessible(a[1], a[2], false) {
                return none;
            }
            let (x, y) = unsafe {
                (
                    core::slice::from_raw_parts(a[0] as *const u8, a[2] as usize),
                    core::slice::from_raw_parts(a[1] as *const u8, a[2] as usize),
                )
            };
            Done::Return(
                x.iter().zip(y).find(|(x, y)| x != y).map_or(0, |(x, y)| (*x as i32 - *y as i32) as u32 as u64),
            )
        }
        // LoadLibraryA and GetProcAddress: a module is only a name, a function is a stub
        "LoadLibraryA" | "LoadLibraryW" | "LoadLibraryExW" => {
            let module = if name == "LoadLibraryA" { p.path(a[0]) } else { p.wide(a[0], 260) };
            let Some(module) = module else { return none };
            p.winx.dll_main = 0;
            if let Some(base) = p.load_library(&module, 0, &mut None) {
                // a DLL that was just loaded gets DllMain(module, DLL_PROCESS_ATTACH, 0) before LoadLibrary returns:
                // the stack gets a frame that ends in a stub which hands the module to the caller
                let entry = core::mem::take(&mut p.winx.dll_main);
                if entry != 0 {
                    if let Ok(stub) = p.stub_for("$dll_return") {
                        let at = rsp - 0x30;
                        let mut frame = [0u8; 0x30];
                        frame[0..8].copy_from_slice(&stub.to_le_bytes());
                        frame[0x28..0x30].copy_from_slice(&base.to_le_bytes());
                        if p.copy_in(at, &frame[..0x30], true, false).is_ok() {
                            return Done::Enter(entry, at, [base, 1, 0, 0]);
                        }
                    }
                }
                return Done::Return(base);
            }
            p.winx.modules.push(module);
            Done::Return(0x7FFE_0000 + p.winx.modules.len() as u64 * 0x1_0000)
        }
        // ---- user32 and gdi32: windows of programs on the desktop
        "RegisterClassExW" | "RegisterClassW" | "RegisterClassExA" => {
            let (wndproc, background, class) = (p.peek64(a[0] + 8), p.peek64(a[0] + 48), p.peek64(a[0] + 64));
            let class_name = if name == "RegisterClassExA" { p.path(class) } else { p.wide(class, 256) };
            let Some(class_name) = class_name else { return Done::Return(0) };
            let color = match background {
                0 => None,
                1..=31 => Some(system_color(background as u32 - 1)),
                handle => {
                    handle.checked_sub(OBJECT_BASE).and_then(|n| p.winx.objects.get(n as usize)).and_then(|o| o.1)
                }
            };
            p.winx.classes.push((class_name.to_ascii_lowercase(), wndproc, color));
            Done::Return(0xC000 + p.winx.classes.len() as u64 - 1)
        }
        // CreateWindowExW(exstyle, class, title, style, x, y, width, height, parent, menu, instance, parameter)
        "CreateWindowExW" => {
            let (width, height, parameter) =
                (p.stack_argument(rsp, 2) as i32, p.stack_argument(rsp, 3) as i32, p.stack_argument(rsp, 7));
            if !crate::gui::active() {
                console::print_for(
                    p.output_terminal,
                    "\nthis Windows program needs the desktop: start it after 'gui'\n",
                );
                p.win_error = 1400;
                return none;
            }
            let class = if a[1] >= 0x1_0000 { p.wide(a[1], 256).map(|c| c.to_ascii_lowercase()) } else { None };
            // controls of the system: BUTTON and STATIC are children of a window and drawn by the desktop
            if let (Some(c), Some(parent)) = (class.as_deref(), window_of(p.stack_argument(rsp, 4))) {
                if c == "button" || c == "static" || c == "edit" {
                    let (x, y) = (a_stack(p, rsp, 0), a_stack(p, rsp, 1));
                    let text = if a[2] != 0 { p.wide(a[2], 256).unwrap_or_default() } else { String::new() };
                    let control = p.stack_argument(rsp, 5);
                    let handle = crate::gui::native::add_child(
                        parent,
                        control,
                        match c {
                            "button" if a[3] & 0xF == 2 || a[3] & 0xF == 3 => 3,
                            "button" => 1,
                            "edit" => 2,
                            _ => 0,
                        },
                        (x, y, width.max(1), height.max(1)),
                        text,
                    );
                    if handle == 0 {
                        p.win_error = 1400;
                    }
                    return Done::Return(handle);
                }
            }
            let entry = match class {
                Some(c) => p.winx.classes.iter().find(|k| k.0 == c).cloned(),
                None => p.winx.classes.get((a[1] as usize).wrapping_sub(0xC000)).cloned(),
            };
            let Some((_, wndproc, background)) = entry else {
                p.win_error = 1407;
                return none;
            };
            let title = if a[2] != 0 { p.wide(a[2], 256).unwrap_or_default() } else { String::new() };
            // the size given is the outer one on Windows: a frame and a title bar of about this much
            let (width, height) = if width == i32::MIN || height == i32::MIN {
                (640, 480)
            } else {
                (width.max(60) - 16, height.max(60) - 39)
            };
            let id = crate::gui::native::create(p.id as u32, title, width, height, wndproc, background);
            let hwnd = WND_BASE + id as u64;
            // CREATESTRUCTW: parameter, instance, menu, parent, height, width, y, x, style, name, class, exstyle
            let create = p.heap_alloc(80);
            if create != 0 {
                let mut data = [0u8; 80];
                data[0..8].copy_from_slice(&parameter.to_le_bytes());
                data[32..36].copy_from_slice(&height.to_le_bytes());
                data[36..40].copy_from_slice(&width.to_le_bytes());
                data[48..52].copy_from_slice(&(a[3] as u32).to_le_bytes());
                data[56..64].copy_from_slice(&a[2].to_le_bytes());
                data[64..72].copy_from_slice(&a[1].to_le_bytes());
                let _ = p.copy_in(create, &data, true, false);
            }
            // WM_NCCREATE and WM_CREATE go to the window procedure before CreateWindowEx returns
            p.call_chain(rsp, &[(wndproc, [hwnd, 0x81, 0, create]), (wndproc, [hwnd, 1, 0, create])], Some(hwnd))
        }
        "ShowWindow"
        | "EnableWindow"
        | "SetWindowPos"
        | "MoveWindow"
        | "SetForegroundWindow"
        | "BringWindowToTop"
        | "UpdateWindow"
        | "SetFocus"
        | "SetActiveWindow"
        | "SetCapture"
        | "ReleaseCapture" => Done::Return((name != "ShowWindow" && name != "EnableWindow") as u64),
        "IsWindow" | "IsWindowVisible" => {
            Done::Return(window_of(a[0]).is_some_and(|id| crate::gui::native::with(id, |_| ()).is_some()) as u64)
        }
        "GetFocus" | "GetActiveWindow" | "GetParent" => none,
        "GetDesktopWindow" => Done::Return(1),
        "DestroyWindow" => {
            let Some(id) = window_of(a[0]) else { return none };
            let wndproc = crate::gui::native::with(id, |w| w.wndproc);
            crate::gui::native::close(id);
            match wndproc {
                Some(wndproc) => p.call_chain(rsp, &[(wndproc, [a[0], 2, 0, 0])], Some(1)),
                None => none,
            }
        }
        "PostQuitMessage" => {
            p.winx.quit.store((a[0] as u32 as u64) + 1, Ordering::Release);
            none
        }
        // GetMessageW(&message, window, min, max) waits; PeekMessageW(&message, window, min, max, flags) does not
        "GetMessageW" | "PeekMessageW" => {
            let filter = window_of(a[1]);
            loop {
                let found = crate::gui::native::next_message(p.id as u32, filter, cpu::ticks());
                let (hwnd, message, wparam, lparam) = match found {
                    Some((id, event)) => (WND_BASE + id as u64, event.message, event.wparam, event.lparam),
                    None => match p.winx.quit.load(Ordering::Acquire) {
                        0 => {
                            if name == "PeekMessageW" {
                                return none;
                            }
                            if p.interrupted() {
                                return Done::Return(u64::MAX);
                            }
                            task::sleep(1);
                            continue;
                        }
                        code => (0, 0x12, code - 1, 0),
                    },
                };
                if !p.accessible(a[0], 48, true) {
                    return Done::Return(u64::MAX);
                }
                let mut data = [0u8; 48];
                data[0..8].copy_from_slice(&hwnd.to_le_bytes());
                data[8..12].copy_from_slice(&message.to_le_bytes());
                data[16..24].copy_from_slice(&wparam.to_le_bytes());
                data[24..32].copy_from_slice(&lparam.to_le_bytes());
                data[32..36].copy_from_slice(&((cpu::ticks() * 1000 / cpu::TIMER_HZ) as u32).to_le_bytes());
                unsafe { core::ptr::copy_nonoverlapping(data.as_ptr(), a[0] as *mut u8, 48) }
                return Done::Return(if name == "PeekMessageW" { 1 } else { (message != 0x12) as u64 });
            }
        }
        "TranslateMessage" => none,
        "DispatchMessageW" => {
            let (hwnd, message, wparam, lparam) =
                (p.peek64(a[0]), p.peek32(a[0] + 8), p.peek64(a[0] + 16), p.peek64(a[0] + 24));
            let Some(id) = window_of(hwnd) else { return none };
            let Some(wndproc) = crate::gui::native::with(id, |w| w.wndproc) else { return none };
            // a timer with a function calls that: function(window, WM_TIMER, id, time)
            if message == 0x113 && lparam != 0 {
                return p.call_chain(rsp, &[(lparam, [hwnd, 0x113, wparam, cpu::ticks()])], None);
            }
            p.call_chain(rsp, &[(wndproc, [hwnd, message as u64, wparam, lparam])], None)
        }
        "SendMessageW" if a[0] >= crate::gui::native::CHILD_BASE && a[0] < DC_BASE => {
            Done::Return(crate::gui::native::child_message(a[0], a[1] as u32, a[2]))
        }
        "IsDlgButtonChecked" | "CheckDlgButton" => {
            let handle = window_of(a[0]).map_or(0, |id| crate::gui::native::child_by_control(id, a[1]));
            if handle == 0 {
                return none;
            }
            if name == "CheckDlgButton" {
                crate::gui::native::child_message(handle, 0xF1, a[2]);
                return Done::Return(1);
            }
            Done::Return(crate::gui::native::child_message(handle, 0xF0, 0))
        }
        "SendMessageW" => {
            let Some(wndproc) = window_of(a[0]).and_then(|id| crate::gui::native::with(id, |w| w.wndproc)) else {
                return none;
            };
            p.call_chain(rsp, &[(wndproc, a)], None)
        }
        "PostMessageW" => {
            let Some(id) = window_of(a[0]) else { return none };
            crate::gui::native::post(id, a[1] as u32, a[2], a[3]);
            Done::Return(1)
        }
        "ChainNext" => {
            // the list is on the stack: the stub that called us was entered by `ret` from the function, so the frame is just below
            let at = rsp - 8;
            let (index, count, fixed, result) =
                (p.peek64(at + 0x28) + 1, p.peek64(at + 0x30), p.peek64(at + 0x40), p.peek64(at + 0x38));
            let size = (0x48 + 40 * count).div_ceil(16) * 16;
            if index < count {
                let entry = at + 0x48 + index * 40;
                let (function, args) = (
                    p.peek64(entry),
                    [p.peek64(entry + 8), p.peek64(entry + 16), p.peek64(entry + 24), p.peek64(entry + 32)],
                );
                p.store_qword(at + 0x28, index);
                return Done::Enter(function, at, args);
            }
            Done::Unwind(if fixed != 0 { result } else { a[0] }, at + size)
        }
        // DefWindowProcW(window, message, wparam, lparam)
        "DefWindowProcW" => {
            let id = window_of(a[0]);
            match a[1] as u32 {
                0x10 => {
                    // WM_CLOSE destroys the window
                    let Some(id) = id else { return none };
                    let wndproc = crate::gui::native::with(id, |w| w.wndproc);
                    crate::gui::native::close(id);
                    match wndproc {
                        Some(wndproc) => p.call_chain(rsp, &[(wndproc, [a[0], 2, 0, 0])], Some(0)),
                        None => none,
                    }
                }
                0xF => {
                    if let Some(id) = id {
                        crate::gui::native::with(id, |w| w.paint = false);
                    }
                    none
                }
                0x14 | 0x81 | 0x84 => Done::Return(1),
                _ => none,
            }
        }
        // GetWindowTextW(window, buffer, size) and GetWindowTextLengthW(window) of controls and windows
        "GetWindowTextW" | "GetWindowTextLengthW" => {
            let text = if a[0] >= crate::gui::native::CHILD_BASE && a[0] < DC_BASE {
                crate::gui::native::child_text(a[0])
            } else {
                window_of(a[0]).and_then(|id| crate::gui::native::with(id, |w| w.title.clone()))
            };
            let Some(text) = text else { return none };
            let units: Vec<u16> = text.encode_utf16().collect();
            if name == "GetWindowTextLengthW" {
                return Done::Return(units.len() as u64);
            }
            let room = (a[2] as i32).max(0) as usize;
            if room == 0 || !p.accessible(a[1], room as u64 * 2, true) {
                return none;
            }
            let n = units.len().min(room - 1);
            unsafe {
                core::ptr::copy_nonoverlapping(units.as_ptr(), a[1] as *mut u16, n);
                (a[1] as *mut u16).add(n).write_unaligned(0);
            }
            Done::Return(n as u64)
        }
        "GetDlgItem" => Done::Return(window_of(a[0]).map_or(0, |id| crate::gui::native::child_by_control(id, a[1]))),
        "SetWindowTextW" if a[0] >= crate::gui::native::CHILD_BASE && a[0] < DC_BASE => {
            let Some(title) = p.wide(a[1], 256) else { return none };
            Done::Return(crate::gui::native::set_child_text(a[0], title) as u64)
        }
        "SetWindowTextW" => {
            let (Some(id), Some(title)) = (window_of(a[0]), p.wide(a[1], 256)) else { return none };
            crate::gui::native::with(id, |w| w.title = title);
            Done::Return(1)
        }
        "SetWindowLongPtrW" | "SetWindowLongW" | "GetWindowLongPtrW" | "GetWindowLongW" => {
            let Some(id) = window_of(a[0]) else { return none };
            let set = name.starts_with("Set");
            let index = a[1] as i32;
            let value = a[2];
            Done::Return(
                crate::gui::native::with(id, |w| match (index, set) {
                    (-21, false) => w.userdata,
                    (-21, true) => core::mem::replace(&mut w.userdata, value),
                    (-4, false) => w.wndproc,
                    (-4, true) => core::mem::replace(&mut w.wndproc, value),
                    _ => 0,
                })
                .unwrap_or(0),
            )
        }
        "GetClientRect" | "GetWindowRect" => {
            let Some((width, height)) =
                window_of(a[0]).and_then(|id| crate::gui::native::with(id, |w| (w.width, w.height)))
            else {
                return none;
            };
            if !p.accessible(a[1], 16, true) {
                return none;
            }
            let rect = [0i32, 0, width, height];
            for (i, v) in rect.iter().enumerate() {
                unsafe { (a[1] as *mut i32).add(i).write_unaligned(*v) }
            }
            Done::Return(1)
        }
        "AdjustWindowRect" | "AdjustWindowRectEx" | "ClientToScreen" | "ScreenToClient" | "SetCursor" => {
            Done::Return(1)
        }
        "GetCursorPos" => {
            if p.accessible(a[0], 8, true) {
                unsafe { core::ptr::write_bytes(a[0] as *mut u8, 0, 8) }
            }
            Done::Return(1)
        }
        "InvalidateRect" => {
            if let Some(id) = window_of(a[0]) {
                crate::gui::native::with(id, |w| w.paint = true);
            }
            Done::Return(1)
        }
        "ValidateRect" => {
            if let Some(id) = window_of(a[0]) {
                crate::gui::native::with(id, |w| w.paint = false);
            }
            Done::Return(1)
        }
        // BeginPaint(window, &PAINTSTRUCT): erases with the class background; the structure holds the context and the area
        "BeginPaint" => {
            let Some(id) = window_of(a[0]) else { return none };
            let Some((width, height)) = crate::gui::native::with(id, |w| {
                w.paint = false;
                if let Some(color) = w.background {
                    let (width, height) = (w.width, w.height);
                    w.fill(0, 0, width, height, color);
                }
                (w.width, w.height)
            }) else {
                return none;
            };
            if p.accessible(a[1], 72, true) {
                let mut data = [0u8; 72];
                data[0..8].copy_from_slice(&(DC_BASE + id as u64).to_le_bytes());
                data[8..12].copy_from_slice(&1u32.to_le_bytes());
                data[20..24].copy_from_slice(&width.to_le_bytes());
                data[24..28].copy_from_slice(&height.to_le_bytes());
                unsafe { core::ptr::copy_nonoverlapping(data.as_ptr(), a[1] as *mut u8, 72) }
            }
            Done::Return(DC_BASE + id as u64)
        }
        "EndPaint" | "ReleaseDC" | "DeleteObject" => Done::Return(1),
        "GetDC" => Done::Return(window_of(a[0]).map_or(0, |id| DC_BASE + id as u64)),
        "TextOutW" | "TextOutA" => {
            // TextOut(context, x, y, text, length)
            let length = p.stack_argument(rsp, 0) as i32;
            let (Some(id), Some(text)) = (context_of(a[0]), p.text_of(a[3], length, name == "TextOutW")) else {
                return none;
            };
            crate::gui::native::with(id, |w| w.text(a[1] as i32, a[2] as i32, text.chars()));
            Done::Return(1)
        }
        "SetTextColor" | "SetBkColor" => {
            let Some(id) = context_of(a[0]) else { return none };
            let new = rgb(a[1] as u32);
            let old = crate::gui::native::with(id, |w| {
                core::mem::replace(
                    if name == "SetTextColor" { &mut w.context.text } else { &mut w.context.background },
                    new,
                )
            });
            Done::Return(old.map_or(0, rgb) as u64)
        }
        "SetBkMode" => {
            let Some(id) = context_of(a[0]) else { return none };
            let old = crate::gui::native::with(id, |w| core::mem::replace(&mut w.context.transparent, a[1] == 1));
            Done::Return(if old == Some(true) { 1 } else { 2 })
        }
        // FillRect(context, &rect, brush): the brush is a handle, or a system color index plus 1
        "FillRect" => {
            let Some(id) = context_of(a[0]) else { return none };
            let rect = [
                p.peek32(a[1]) as i32,
                p.peek32(a[1] + 4) as i32,
                p.peek32(a[1] + 8) as i32,
                p.peek32(a[1] + 12) as i32,
            ];
            let color = match a[2] {
                1..=31 => Some(system_color(a[2] as u32 - 1)),
                handle => {
                    handle.checked_sub(OBJECT_BASE).and_then(|n| p.winx.objects.get(n as usize)).and_then(|o| o.1)
                }
            };
            if let Some(color) = color {
                crate::gui::native::with(id, |w| w.fill(rect[0], rect[1], rect[2], rect[3], color));
            }
            Done::Return(1)
        }
        // Rectangle(context, left, top, right, bottom): filled with the brush, outlined with the pen
        "Rectangle" => {
            let (left, top, right, bottom) = (a[1] as i32, a[2] as i32, a[3] as i32, p.stack_argument(rsp, 0) as i32);
            let Some(id) = context_of(a[0]) else { return none };
            crate::gui::native::with(id, |w| {
                let context = w.context;
                if let Some(color) = context.brush {
                    w.fill(left, top, right, bottom, color);
                }
                if let Some(color) = context.pen {
                    w.line((left, top), (right - 1, top), color);
                    w.line((right - 1, top), (right - 1, bottom - 1), color);
                    w.line((right - 1, bottom - 1), (left, bottom - 1), color);
                    w.line((left, bottom - 1), (left, top), color);
                }
            });
            Done::Return(1)
        }
        "MoveToEx" => {
            let Some(id) = context_of(a[0]) else { return none };
            let old =
                crate::gui::native::with(id, |w| core::mem::replace(&mut w.context.at, (a[1] as i32, a[2] as i32)));
            if let (Some(old), true) = (old, p.accessible(a[3], 8, true)) {
                unsafe {
                    (a[3] as *mut i32).write_unaligned(old.0);
                    (a[3] as *mut i32).add(1).write_unaligned(old.1);
                }
            }
            Done::Return(1)
        }
        "LineTo" => {
            let Some(id) = context_of(a[0]) else { return none };
            crate::gui::native::with(id, |w| {
                let (from, color) = (w.context.at, w.context.pen);
                if let Some(color) = color {
                    w.line(from, (a[1] as i32, a[2] as i32), color);
                }
                w.context.at = (a[1] as i32, a[2] as i32);
            });
            Done::Return(1)
        }
        "SetPixel" => {
            let Some(id) = context_of(a[0]) else { return none };
            crate::gui::native::with(id, |w| w.pixel(a[1] as i32, a[2] as i32, rgb(a[3] as u32)));
            Done::Return(a[3] & 0xFF_FFFF)
        }
        // DrawTextW(context, text, length, &rect, format): one line; DT_CENTER (1), DT_RIGHT (2), DT_VCENTER (4)
        "DrawTextW" => {
            let format = p.stack_argument(rsp, 0) as u32;
            let (Some(id), Some(text)) = (context_of(a[0]), p.text_of(a[1], a[2] as i32, true)) else { return none };
            let rect = [
                p.peek32(a[3]) as i32,
                p.peek32(a[3] + 4) as i32,
                p.peek32(a[3] + 8) as i32,
                p.peek32(a[3] + 12) as i32,
            ];
            let line: String = text.chars().take_while(|&c| c != '\n' && c != '\r').collect();
            let columns = crate::gui::native::columns(line.chars());
            let x = if format & 1 != 0 {
                rect[0] + (rect[2] - rect[0] - columns * 8) / 2
            } else if format & 2 != 0 {
                rect[2] - columns * 8
            } else {
                rect[0]
            };
            let y = if format & 4 != 0 { rect[1] + (rect[3] - rect[1] - 16) / 2 } else { rect[1] };
            crate::gui::native::with(id, |w| w.text(x, y, line.chars()));
            Done::Return(16)
        }
        // GetTextExtentPoint32W(context, text, length, &size)
        "GetTextExtentPoint32W" => {
            let Some(text) = p.text_of(a[1], a[2] as i32, true) else { return none };
            if p.accessible(a[3], 8, true) {
                unsafe {
                    (a[3] as *mut i32).write_unaligned(crate::gui::native::columns(text.chars()) * 8);
                    (a[3] as *mut i32).add(1).write_unaligned(16);
                }
            }
            Done::Return(1)
        }
        "GetStockObject" => {
            // WHITE_BRUSH 0, LTGRAY 1, GRAY 2, DKGRAY 3, BLACK 4, NULL 5; pens: WHITE 6, BLACK 7, NULL 8
            Done::Return(match a[0] {
                0 => 0x7180_0000,
                1 => 0x7180_0001,
                2 => 0x7180_0002,
                3 => 0x7180_0003,
                4 => 0x7180_0004,
                5 => 0x7180_0005,
                6 => 0x7180_0006,
                7 => 0x7180_0007,
                8 => 0x7180_0008,
                _ => 0x7200_0001, // fonts and the rest
            })
        }
        "CreateSolidBrush" | "CreatePen" => {
            let color = rgb(if name == "CreatePen" { a[2] as u32 } else { a[0] as u32 });
            let null = name == "CreatePen" && a[0] == 5;
            p.winx.objects.push((if name == "CreatePen" { 2 } else { 1 }, if null { None } else { Some(color) }));
            Done::Return(OBJECT_BASE + p.winx.objects.len() as u64 - 1)
        }
        "SelectObject" => {
            let Some(id) = context_of(a[0]) else { return none };
            // (kind, color) of the object: stock objects first
            let object = match a[1] {
                0x7180_0000 => Some((1, Some(0xFFFFFF))),
                0x7180_0001 => Some((1, Some(0xC0C0C0))),
                0x7180_0002 => Some((1, Some(0x808080))),
                0x7180_0003 => Some((1, Some(0x404040))),
                0x7180_0004 => Some((1, Some(0))),
                0x7180_0005 => Some((1, None)),
                0x7180_0006 => Some((2, Some(0xFFFFFF))),
                0x7180_0007 => Some((2, Some(0))),
                0x7180_0008 => Some((2, None)),
                handle => handle.checked_sub(OBJECT_BASE).and_then(|n| p.winx.objects.get(n as usize)).copied(),
            };
            crate::gui::native::with(id, |w| match object {
                Some((1, color)) => w.context.brush = color,
                Some((2, color)) => w.context.pen = color,
                _ => {}
            });
            Done::Return(0x7180_0000)
        }
        "GetSysColor" => Done::Return({
            let c = system_color(a[0] as u32);
            ((c & 0xFF) << 16 | (c & 0xFF00) | (c >> 16 & 0xFF)) as u64
        }),
        "GetSysColorBrush" => Done::Return(a[0] + 1),
        // SetTimer(window, id, milliseconds, function)
        "SetTimer" => {
            let Some(window) = window_of(a[0]) else { return none };
            let id = if a[1] == 0 { 1 } else { a[1] };
            let interval = ((a[2] & 0xFFFF_FFFF).max(10)) * cpu::TIMER_HZ / 1000;
            crate::gui::native::with(window, |w| {
                w.timers.retain(|t| t.0 != id);
                w.timers.push((id, interval.max(1), cpu::ticks() + interval, a[3]));
            });
            Done::Return(id)
        }
        "KillTimer" => {
            if let Some(window) = window_of(a[0]) {
                crate::gui::native::with(window, |w| w.timers.retain(|t| t.0 != a[1]));
            }
            Done::Return(1)
        }
        "LoadCursorW" | "LoadIconW" | "LoadImageW" | "CreateFontW" => Done::Return(1),
        "GetSystemMetrics" => Done::Return(match a[0] {
            0 => 1280,
            1 => 800,
            _ => 0,
        }),
        "GetDeviceCaps" => Done::Return(if a[1] == 88 || a[1] == 90 { 96 } else { 0 }),
        "GetKeyState" | "GetAsyncKeyState" => none,
        "MessageBoxW" => {
            let (text, caption) = (p.wide(a[1], 512).unwrap_or_default(), p.wide(a[2], 128).unwrap_or_default());
            console::print_for(p.output_terminal, &alloc::format!("\n[{caption}] {text}\n"));
            Done::Return(1)
        }
        "FreeLibrary" => Done::Return(1),
        // RegOpenKeyEx(key, subkey, options, access, &result)
        "RegOpenKeyExW" | "RegOpenKeyExA" => {
            let sub = if a[1] == 0 {
                Some(String::new())
            } else if name == "RegOpenKeyExA" {
                p.path(a[1])
            } else {
                p.wide(a[1], 512)
            };
            let result = p.stack_argument(rsp, 0);
            let Some(sub) = sub else { return Done::Return(87) };
            match p.registry_key(a[0], &sub) {
                Some(entry) if p.winx.keys.len() < 4096 => {
                    p.winx.keys.push(entry);
                    p.store_qword(result, REG_BASE + p.winx.keys.len() as u64 - 1);
                    Done::Return(0)
                }
                _ => Done::Return(2),
            }
        }
        "RegCloseKey" => Done::Return(0),
        // RegQueryValueEx(key, name, reserved, &type, data, &size)
        "RegQueryValueExW" | "RegQueryValueExA" => {
            let value_name = if a[1] == 0 {
                Some(String::new())
            } else if name == "RegQueryValueExA" {
                p.path(a[1])
            } else {
                p.wide(a[1], 512)
            };
            let (data_at, size_at) = (p.stack_argument(rsp, 0), p.stack_argument(rsp, 1));
            let Some(value_name) = value_name else { return Done::Return(87) };
            let Some(&(hive, key)) = a[0].checked_sub(REG_BASE).and_then(|n| p.winx.keys.get(n as usize)) else {
                return Done::Return(6);
            };
            let found = crate::registry::Hive::new(&p.winx.hives[hive].1)
                .and_then(|h| h.values(key).into_iter().find(|v| v.name.eq_ignore_ascii_case(&value_name)));
            match found {
                Some(v) => {
                    Done::Return(p.registry_answer(v.kind, v.data, name == "RegQueryValueExA", a[3], data_at, size_at))
                }
                None => {
                    p.store_dword(a[3], 0);
                    Done::Return(2)
                }
            }
        }
        // RegGetValueW(key, subkey, value, flags, &type, data, &size)
        "RegGetValueW" => {
            let sub = if a[1] == 0 { Some(String::new()) } else { p.wide(a[1], 512) };
            let value_name = if a[2] == 0 { Some(String::new()) } else { p.wide(a[2], 512) };
            let (type_at, data_at, size_at) =
                (p.stack_argument(rsp, 0), p.stack_argument(rsp, 1), p.stack_argument(rsp, 2));
            let (Some(sub), Some(value_name)) = (sub, value_name) else { return Done::Return(87) };
            let Some((hive, key)) = p.registry_key(a[0], &sub) else { return Done::Return(2) };
            let found = crate::registry::Hive::new(&p.winx.hives[hive].1)
                .and_then(|h| h.values(key).into_iter().find(|v| v.name.eq_ignore_ascii_case(&value_name)));
            match found {
                Some(v) => Done::Return(p.registry_answer(v.kind, v.data, false, type_at, data_at, size_at)),
                None => Done::Return(2),
            }
        }
        // RegEnumKeyExW(key, index, &name, &name length, reserved, class, class length, time)
        "RegEnumKeyExW" => {
            let Some(&(hive, key)) = a[0].checked_sub(REG_BASE).and_then(|n| p.winx.keys.get(n as usize)) else {
                return Done::Return(6);
            };
            let subkey = crate::registry::Hive::new(&p.winx.hives[hive].1)
                .and_then(|h| h.subkeys(key).into_iter().nth(a[1] as usize));
            let Some((entry, _)) = subkey else { return Done::Return(259) };
            if !p.accessible(a[3], 4, true) {
                return Done::Return(87);
            }
            let capacity = unsafe { (a[3] as *const u32).read_unaligned() } as u64;
            let n = p.put_wide(a[2], capacity, &entry);
            if n >= capacity {
                unsafe { (a[3] as *mut u32).write_unaligned(n as u32) };
                return Done::Return(234);
            }
            unsafe { (a[3] as *mut u32).write_unaligned(n as u32) };
            Done::Return(0)
        }
        // RegEnumValueW(key, index, &name, &name length, reserved, &type, data, &data length)
        "RegEnumValueW" => {
            let (type_at, data_at, size_at) =
                (p.stack_argument(rsp, 1), p.stack_argument(rsp, 2), p.stack_argument(rsp, 3));
            let Some(&(hive, key)) = a[0].checked_sub(REG_BASE).and_then(|n| p.winx.keys.get(n as usize)) else {
                return Done::Return(6);
            };
            let value = crate::registry::Hive::new(&p.winx.hives[hive].1)
                .and_then(|h| h.values(key).into_iter().nth(a[1] as usize));
            let Some(v) = value else { return Done::Return(259) };
            if !p.accessible(a[3], 4, true) {
                return Done::Return(87);
            }
            let capacity = unsafe { (a[3] as *const u32).read_unaligned() } as u64;
            let n = p.put_wide(a[2], capacity, &v.name);
            unsafe { (a[3] as *mut u32).write_unaligned(n as u32) };
            if n >= capacity {
                return Done::Return(234);
            }
            Done::Return(p.registry_answer(v.kind, v.data, false, type_at, data_at, size_at))
        }
        "GetProcAddress" => {
            if a[1] < 0x1_0000 {
                p.win_error = 127;
                return none;
            }
            let Some(function) = p.path(a[1]) else { return none };
            if let Some(dll) = p.winx.dlls.iter().find(|d| d.base == a[0]) {
                return match dll.exports.iter().find(|(n, _)| *n == function) {
                    Some((_, address)) => Done::Return(*address),
                    None => {
                        p.win_error = 127;
                        none
                    }
                };
            }
            // a function that is not implemented is not there: the program falls back or does without
            if !NATIVE_NAMES.contains(&function.as_str()) && !API.contains(&function.as_str()) {
                p.win_error = 127;
                return none;
            }
            match p.stub_for(&function) {
                Ok(address) => Done::Return(address),
                Err(_) => none,
            }
        }
        // WideCharToMultiByte(codepage, flags, wide, units, narrow, bytes, default, &used)
        "WideCharToMultiByte" => {
            let (units, narrow, capacity) = (a[3] as i32, p.stack_argument(rsp, 0), p.stack_argument(rsp, 1) as i32);
            let text = if units < 0 {
                p.wide(a[2], 1 << 16)
            } else if p.accessible(a[2], units as u64 * 2, false) {
                Some(String::from_utf16_lossy(unsafe {
                    core::slice::from_raw_parts(a[2] as *const u16, units as usize)
                }))
            } else {
                None
            };
            let Some(mut text) = text else { return none };
            if units < 0 {
                text.push('\0');
            }
            let bytes = text.as_bytes();
            if capacity == 0 {
                return Done::Return(bytes.len() as u64);
            }
            if bytes.len() > capacity as usize || !p.accessible(narrow, bytes.len() as u64, true) {
                p.win_error = 122;
                return none;
            }
            unsafe { core::ptr::copy_nonoverlapping(bytes.as_ptr(), narrow as *mut u8, bytes.len()) }
            Done::Return(bytes.len() as u64)
        }
        // MultiByteToWideChar(codepage, flags, narrow, bytes, wide, units)
        "MultiByteToWideChar" => {
            let (bytes, wide, capacity) = (a[3] as i32, p.stack_argument(rsp, 0), p.stack_argument(rsp, 1) as i32);
            let length = if bytes < 0 {
                let mut n = 0;
                while n < 1 << 16 && p.accessible(a[2] + n, 1, false) && unsafe { *((a[2] + n) as *const u8) } != 0 {
                    n += 1;
                }
                n + 1
            } else {
                bytes as u64
            };
            if !p.accessible(a[2], length, false) {
                return none;
            }
            let text =
                String::from_utf8_lossy(unsafe { core::slice::from_raw_parts(a[2] as *const u8, length as usize) })
                    .into_owned();
            let units: Vec<u16> = text.encode_utf16().collect();
            if capacity == 0 {
                return Done::Return(units.len() as u64);
            }
            if units.len() > capacity as usize || !p.accessible(wide, units.len() as u64 * 2, true) {
                p.win_error = 122;
                return none;
            }
            for (i, u) in units.iter().enumerate() {
                unsafe { (wide as *mut u16).add(i).write_unaligned(*u) }
            }
            Done::Return(units.len() as u64)
        }
        // GetConsoleMode: no handle is a console, so programs write with WriteFile
        "GetConsoleMode" => ok(false, p),
        "GetConsoleOutputCP" | "GetACP" => Done::Return(65001),
        "FlsAlloc" => {
            p.winx.fls += 1;
            Done::Return(p.winx.fls)
        }
        "FlsFree"
        | "FlsSetValue"
        | "CreateMutexA"
        | "ReleaseMutex"
        | "SetFileInformationByHandle"
        | "SetFileTime"
        | "SetConsoleCtrlHandler" => Done::Return(1),
        "FlsGetValue"
        | "IsThreadAFiber"
        | "IsDebuggerPresent"
        | "SetUnhandledExceptionFilter"
        | "RtlCaptureContext"
        | "RtlLookupFunctionEntry"
        | "RtlVirtualUnwind"
        | "FormatMessageW"
        | "GetEnvironmentVariableW"
        | "GetProcessAffinityMask" => none,
        "AddVectoredExceptionHandler" | "SetThreadStackGuarantee" => Done::Return(1),
        // a thread handle is the address of the word that becomes 0 when the thread ends; other objects are always signalled
        "WaitForSingleObject" | "WaitForSingleObjectEx" => {
            if a[0] < BASE {
                return none;
            }
            let deadline = deadline_in(a[1]);
            loop {
                if !p.accessible(a[0], 4, false) || unsafe { (a[0] as *const u32).read_volatile() } == 0 {
                    return none;
                }
                let r = p.futex_wait_until(a[0], 1, deadline);
                if r == ETIMEDOUT {
                    return Done::Return(0x102);
                }
                if r == EINTR {
                    return Done::Return(0xFFFF_FFFF);
                }
            }
        }
        // WaitOnAddress(address, &compare, size, milliseconds)
        "WaitOnAddress" => {
            let size = a[2];
            if !matches!(size, 1 | 2 | 4 | 8) || !p.accessible(a[0], size, false) || !p.accessible(a[1], size, false) {
                p.win_error = 87;
                return none;
            }
            let deadline = if a[3] & 0xFFFF_FFFF == 0xFFFF_FFFF { None } else { deadline_in(a[3] & 0xFFFF_FFFF) };
            let equal = |p: &mut Process| {
                p.accessible(a[0], size, false)
                    && unsafe {
                        core::slice::from_raw_parts(a[0] as *const u8, size as usize)
                            == core::slice::from_raw_parts(a[1] as *const u8, size as usize)
                    }
            };
            if size == 4 && a[0] % 4 == 0 {
                let expected = unsafe { (a[1] as *const u32).read_unaligned() } as u64;
                if p.futex_wait_until(a[0], expected, deadline) == ETIMEDOUT {
                    p.win_error = 1460;
                    return none;
                }
                return Done::Return(1);
            }
            while equal(p) {
                if deadline.is_some_and(|d| cpu::ticks() >= d) {
                    p.win_error = 1460;
                    return none;
                }
                if p.interrupted() {
                    break;
                }
                task::sleep(1);
            }
            Done::Return(1)
        }
        "WakeByAddressAll" => {
            p.futex_wake(a[0], u64::MAX);
            none
        }
        "WakeByAddressSingle" => {
            p.futex_wake(a[0], 1);
            none
        }
        "AcquireSRWLockExclusive" | "AcquireSRWLockShared" => {
            p.srw_acquire(a[0]);
            none
        }
        "ReleaseSRWLockExclusive" | "ReleaseSRWLockShared" => {
            p.srw_release(a[0]);
            none
        }
        "TryAcquireSRWLockExclusive" | "TryAcquireSRWLockShared" => Done::Return(
            (p.accessible(a[0], 8, true)
                && unsafe {
                    (&*(a[0] as *const AtomicU64)).compare_exchange(0, 1, Ordering::Acquire, Ordering::Relaxed).is_ok()
                }) as u64,
        ),
        // SleepConditionVariableSRW(condition, lock, milliseconds, flags)
        "SleepConditionVariableSRW" => {
            if !p.accessible(a[0], 4, true) {
                return none;
            }
            let seen = unsafe { (a[0] as *const u32).read_volatile() } as u64;
            p.srw_release(a[1]);
            let deadline = if a[2] & 0xFFFF_FFFF == 0xFFFF_FFFF { None } else { deadline_in(a[2] & 0xFFFF_FFFF) };
            let r = p.futex_wait_until(a[0], seen, deadline);
            p.srw_acquire(a[1]);
            if r == ETIMEDOUT {
                p.win_error = 1460;
                return none;
            }
            Done::Return(1)
        }
        "WakeConditionVariable" | "WakeAllConditionVariable" => {
            if p.accessible(a[0], 4, true) {
                unsafe { (&*(a[0] as *const AtomicU32)).fetch_add(1, Ordering::Release) };
                p.futex_wake(a[0], if name == "WakeConditionVariable" { 1 } else { u64::MAX });
            }
            none
        }
        "SetThreadDescription" => none,
        "TlsAlloc" => {
            if p.winx.tls_slots >= 64 {
                p.win_error = 1168;
                return Done::Return(0xFFFF_FFFF);
            }
            p.winx.tls_slots += 1;
            Done::Return(p.winx.tls_slots - 1)
        }
        "TlsFree" => Done::Return(1),
        "TlsGetValue" | "TlsSetValue" => {
            let slot = task::gs_base() + 0x200 + (a[0] & 63) * 8;
            if a[0] >= 64 || !p.accessible(slot, 8, true) {
                p.win_error = 87;
                return none;
            }
            p.win_error = 0;
            if name == "TlsSetValue" {
                unsafe { (slot as *mut u64).write_unaligned(a[1]) };
                Done::Return(1)
            } else {
                Done::Return(unsafe { (slot as *const u64).read_unaligned() })
            }
        }
        "ExitThread" => Done::ThreadExit(a[0] as i32),
        // CreateThread(attributes, stack size, function, parameter, flags, &id)
        "CreateThread" => {
            let id_address = p.stack_argument(rsp, 1);
            Done::Return(p.create_thread(a[1], a[2], a[3], id_address))
        }
        "InitializeSListHead" => {
            if p.accessible(a[0], 16, true) {
                unsafe { core::ptr::write_bytes(a[0] as *mut u8, 0, 16) }
            }
            none
        }
        "RtlNtStatusToDosError" => Done::Return(5),
        "GetSystemInfo" => {
            if p.accessible(a[0], 48, true) {
                let cpus = task::cpus().len();
                let mut info = [0u8; 48];
                info[4..8].copy_from_slice(&4096u32.to_le_bytes());
                info[8..16].copy_from_slice(&0x10000u64.to_le_bytes());
                info[16..24].copy_from_slice(&(END - 0x10000).to_le_bytes());
                info[24..32].copy_from_slice(&((1u64 << cpus.min(63)) - 1).to_le_bytes());
                info[32..36].copy_from_slice(&(cpus as u32).to_le_bytes());
                info[36..40].copy_from_slice(&8664u32.to_le_bytes());
                info[40..44].copy_from_slice(&0x10000u32.to_le_bytes());
                unsafe { core::ptr::copy_nonoverlapping(info.as_ptr(), a[0] as *mut u8, 48) }
            }
            none
        }
        // the C runtime start-up and shut-down
        "__current_exception" | "__current_exception_context" | "__p__commode" => Done::Return(SCRATCH + 0x20),
        "__p___argc" => Done::Return(SCRATCH),
        "__p___argv" => Done::Return(SCRATCH + 8),
        "_get_initial_narrow_environment" => Done::Return(SCRATCH + 0x10),
        "__C_specific_handler" | "__CxxFrameHandler3" => Done::Return(1),
        "_set_app_type"
        | "_seh_filter_exe"
        | "_configure_narrow_argv"
        | "_initialize_narrow_environment"
        | "_cexit"
        | "_c_exit"
        | "_register_thread_local_exe_atexit_callback"
        | "_register_onexit_function"
        | "_initialize_onexit_table"
        | "_crt_atexit"
        | "__setusermatherr"
        | "_set_fmode"
        | "_configthreadlocale"
        | "_set_new_mode" => none,
        _ => {
            console::print_for(p.output_terminal, &alloc::format!("\nthe Windows function {name} has no code\n"));
            Done::Exit(127)
        }
    }
}
