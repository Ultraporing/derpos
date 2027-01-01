//! The functions a 32 bit program and its DLLs can import: how many 32 bit arguments each takes (it removes them
//! itself) and which of them are addresses (bit n: argument n). Here KERNEL32's; USER32's and GDI32's are in
//! `table_gui.rs`, with COMCTL32's, and
//! WINMM's in `table_winmm.rs`, WS2_32's in `table_ws2.rs`. A function's number is its place in the six lists, one after the other.

use super::table_gui::{COMCTL32, GDI32, USER32};
use super::table_winmm::WINMM;
use super::table_ws2::WS2;
use crate::process::winapi::ordinals;

pub(super) struct Function {
    pub name: &'static str,
    pub arguments: u8,
    pub pointers: u16,
    /// It calls window procedures: its stub makes the calls the kernel lists.
    pub calls_back: bool,
}

pub(super) const fn f(name: &'static str, arguments: u8, pointers: u16) -> Function {
    Function { name, arguments, pointers, calls_back: false }
}

pub(super) fn functions() -> impl Iterator<Item = &'static Function> {
    KERNEL32.iter().chain(USER32).chain(GDI32).chain(COMCTL32).chain(WINMM).chain(WS2)
}

pub(super) fn get(number: u32) -> Option<&'static Function> {
    functions().nth(number as usize)
}

/// The number of a function, whichever DLL it is of.
pub(super) fn number(name: &str) -> Option<usize> {
    functions().position(|f| f.name == name)
}

/// The number of the function `name` of the DLL `dll` (its stem).
pub(super) fn find(dll: &str, name: &str) -> Option<usize> {
    let (before, list) = match dll {
        "kernel32" => (0, KERNEL32),
        "user32" => (KERNEL32.len(), USER32),
        "gdi32" => (KERNEL32.len() + USER32.len(), GDI32),
        "comctl32" => (KERNEL32.len() + USER32.len() + GDI32.len(), COMCTL32),
        "winmm" => (KERNEL32.len() + USER32.len() + GDI32.len() + COMCTL32.len(), WINMM),
        "ws2_32" | "wsock32" | "mswsock" => {
            (KERNEL32.len() + USER32.len() + GDI32.len() + COMCTL32.len() + WINMM.len(), WS2)
        }
        _ => return None,
    };
    // the two Winsock DLLs are imported by number, too
    let name = match name.strip_prefix('#') {
        Some(number) => ordinals::known(dll, number.parse().ok()?)?,
        None => name,
    };
    Some(before + list.iter().position(|f| f.name == name)?)
}

const KERNEL32: &[Function] = &[
    f("ExitProcess", 1, 0),
    // derpbase32.dll: no handler took a CPU fault
    f("DerpFaultStopped", 1, 1),
    f("GetThreadContext", 2, 2),
    f("SetThreadContext", 2, 2),
    f("DerpSetDebugRegisters", 1, 1),
    // derpbase32.dll: an exception nobody handled ends the program (code, whether to say so)
    f("DerpUnhandled", 2, 0),
    f("GetStdHandle", 1, 0),
    f("WriteFile", 5, 0b11010),
    f("ReadFile", 5, 0b11010),
    f("WriteConsoleA", 5, 0b01010),
    f("WriteConsoleW", 5, 0b01010),
    f("CreateFileA", 7, 0b0000001),
    f("CreateFileW", 7, 0b0000001),
    f("CloseHandle", 1, 0),
    f("GetFileSize", 2, 0b10),
    f("SetFilePointer", 4, 0b0100),
    f("DeleteFileA", 1, 1),
    f("DeleteFileW", 1, 1),
    f("CreateDirectoryA", 2, 1),
    f("GetCommandLineA", 0, 0),
    f("GetCommandLineW", 0, 0),
    f("GetLastError", 0, 0),
    f("SetLastError", 1, 0),
    f("GetProcessHeap", 0, 0),
    f("HeapAlloc", 3, 0),
    f("GlobalAlloc", 2, 0),
    f("GlobalLock", 1, 1),
    f("GlobalUnlock", 1, 1),
    f("GlobalSize", 1, 1),
    f("GlobalFree", 1, 1),
    f("HeapFree", 3, 0),
    f("GetTickCount", 0, 0),
    f("QueryPerformanceCounter", 1, 1),
    f("QueryPerformanceFrequency", 1, 1),
    f("GetSystemTimeAsFileTime", 1, 1),
    f("GetCurrentProcessId", 0, 0),
    f("GetCurrentThreadId", 0, 0),
    f("Sleep", 1, 0),
    f("GetModuleHandleA", 1, 1),
    // what the static C runtime of Microsoft's compiler (cl /MT) imports
    f("CompareStringW", 6, 0b010100),
    f("DecodePointer", 1, 0),
    f("DeleteCriticalSection", 1, 1),
    f("EncodePointer", 1, 0),
    f("EnterCriticalSection", 1, 1),
    f("FindClose", 1, 0),
    f("FindFirstFileExW", 6, 0b000101),
    f("FindNextFileW", 2, 0b10),
    f("FlsAlloc", 1, 0),
    f("FlsFree", 1, 0),
    f("FlsGetValue", 1, 0),
    f("FlsSetValue", 2, 0),
    f("FlushFileBuffers", 1, 0),
    f("FreeEnvironmentStringsW", 1, 1),
    f("FreeLibrary", 1, 0),
    f("GetACP", 0, 0),
    f("GetCPInfo", 2, 0b10),
    f("GetConsoleMode", 2, 0b10),
    f("GetConsoleOutputCP", 0, 0),
    f("GetCurrentProcess", 0, 0),
    f("GetEnvironmentStringsW", 0, 0),
    f("GetFileSizeEx", 2, 0b10),
    f("GetFileType", 1, 0),
    f("GetModuleFileNameW", 3, 0b010),
    f("GetModuleHandleExW", 3, 0b110),
    f("GetModuleHandleW", 1, 1),
    f("GetOEMCP", 0, 0),
    f("GetProcAddress", 2, 0),
    f("GetStartupInfoW", 1, 1),
    f("GetStartupInfoA", 1, 1),
    f("GetStringTypeW", 4, 0b1010),
    f("HeapReAlloc", 4, 0b0100),
    f("HeapSize", 3, 0b100),
    f("InitializeCriticalSectionEx", 3, 1),
    f("InitializeSListHead", 1, 1),
    f("IsDebuggerPresent", 0, 0),
    f("IsProcessorFeaturePresent", 1, 0),
    f("IsValidCodePage", 1, 0),
    f("LCMapStringW", 6, 0b010100),
    f("LeaveCriticalSection", 1, 1),
    f("LoadLibraryExW", 3, 1),
    f("MultiByteToWideChar", 6, 0b010100),
    f("ReadConsoleW", 5, 0b01010),
    f("SetEndOfFile", 1, 0),
    f("SetEnvironmentVariableW", 2, 0b11),
    // the distance is 64 bits in two arguments, so the address of the new position is the fourth
    f("SetFilePointerEx", 5, 0b01000),
    f("SetStdHandle", 2, 0),
    f("TerminateProcess", 2, 0),
    f("VirtualProtect", 4, 0b1001),
    f("WideCharToMultiByte", 8, 0b11010100),
    // what the DLLs of the C runtime (cl /MD) import besides
    f("InitializeCriticalSection", 1, 1),
    f("InitializeCriticalSectionAndSpinCount", 2, 1),
    f("TryEnterCriticalSection", 1, 1),
    f("InterlockedFlushSList", 1, 1),
    f("TlsAlloc", 0, 0),
    f("TlsFree", 1, 0),
    f("TlsGetValue", 1, 0),
    f("TlsSetValue", 2, 0),
    f("DisableThreadLibraryCalls", 1, 0),
    f("LoadLibraryA", 1, 1),
    f("LoadLibraryW", 1, 1),
    f("LoadLibraryExA", 3, 1),
    f("GetConsoleCP", 0, 0),
    f("SetConsoleMode", 2, 0),
    f("SetConsoleCtrlHandler", 2, 0),
    f("SetErrorMode", 1, 0),
    f("GetCurrentThread", 0, 0),
    f("OutputDebugStringA", 1, 1),
    f("OutputDebugStringW", 1, 1),
    f("GetCurrentDirectoryW", 2, 0b10),
    f("GetTempPathW", 2, 0b10),
    f("RemoveDirectoryW", 1, 1),
    f("GetDriveTypeW", 1, 1),
    f("GetLogicalDrives", 0, 0),
    f("MoveFileExW", 3, 0b011),
    f("GetFileAttributesExW", 3, 0b101),
    f("GetFileInformationByHandle", 2, 0b10),
    f("GetLocaleInfoW", 4, 0b0100),
    f("GetUserDefaultLCID", 0, 0),
    f("IsValidLocale", 2, 0),
    f("FileTimeToSystemTime", 2, 0b11),
    f("SystemTimeToFileTime", 2, 0b11),
    f("GetLocalTime", 1, 1),
    f("GetTimeZoneInformation", 1, 1),
    f("VirtualAlloc", 4, 0b0001),
    f("VirtualFree", 3, 0b001),
    // threads and what they wait for
    f("CreateThread", 6, 0b100000),
    f("ExitThread", 1, 0),
    f("FreeLibraryAndExitThread", 2, 0),
    f("GetExitCodeThread", 2, 0b10),
    f("ResumeThread", 1, 0),
    f("SuspendThread", 1, 0),
    f("SwitchToThread", 0, 0),
    f("SetThreadPriority", 2, 0),
    f("GetThreadPriority", 1, 0),
    f("WaitForSingleObject", 2, 0),
    f("WaitForMultipleObjects", 4, 0b0010),
    f("CreateEventA", 4, 0b1000),
    f("CreateEventW", 4, 0b1000),
    f("SetEvent", 1, 0),
    f("ResetEvent", 1, 0),
    f("CreateMutexA", 3, 0b100),
    f("CreateMutexW", 3, 0b100),
    f("ReleaseMutex", 1, 0),
    f("CreateSemaphoreA", 4, 0b1000),
    f("CreateSemaphoreW", 4, 0b1000),
    f("ReleaseSemaphore", 3, 0b100),
    // child processes and their pipes
    f("CreateProcessA", 10, 0b11_1100_1111),
    f("CreateProcessW", 10, 0b11_1100_1111),
    f("OpenProcess", 3, 0),
    f("GetExitCodeProcess", 2, 0b10),
    f("CreatePipe", 4, 0b0111),
    f("PeekNamedPipe", 6, 0b111010),
    f("DuplicateHandle", 7, 0b0001000),
    f("SetHandleInformation", 3, 0),
    f("GetHandleInformation", 2, 0b10),
    // the mixer channel of dsound.dll
    f("DerpAudioOpen", 0, 0),
    f("DerpAudioWrite", 2, 0b01),
    f("DerpAudioQueued", 0, 0),
    f("DerpAudioClose", 0, 0),
    // overlapped I/O, completion ports and alertable waits (of sockets); the functions that may run completion
    // routines have their calls made by their stubs
    f("CreateIoCompletionPort", 4, 0),
    f("GetQueuedCompletionStatus", 5, 0b01110),
    Function { calls_back: true, ..f("GetQueuedCompletionStatusEx", 6, 0b001010) },
    f("PostQueuedCompletionStatus", 4, 0),
    f("SetFileCompletionNotificationModes", 2, 0),
    f("GetOverlappedResult", 4, 0b0110),
    Function { calls_back: true, ..f("GetOverlappedResultEx", 5, 0b0110) },
    f("CancelIo", 1, 0),
    f("CancelIoEx", 2, 0b10),
    Function { calls_back: true, ..f("SleepEx", 2, 0) },
    Function { calls_back: true, ..f("WaitForSingleObjectEx", 3, 0) },
    Function { calls_back: true, ..f("WaitForMultipleObjectsEx", 5, 0b0010) },
];
