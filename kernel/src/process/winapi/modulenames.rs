//! Names of modules and of the functions that are not system calls (those are in `apinames.rs`).
//! `derptool pescan` includes this file by path, so it must not use anything of the kernel.

/// The C and C++ runtimes: real DLLs, taken from beside the program or else from the installed Windows (without
/// either, DerpOS's own versions of the common functions serve them).
pub(super) const RUNTIME_DLLS: &[&str] = &[
    "msvcrt",
    "ucrtbase",
    "vcruntime140",
    "vcruntime140_1",
    "msvcp140",
    "msvcp140_1",
    "msvcp140_2",
    "msvcp140_atomic_wait",
    "concrt140",
    "msvcp_win",
    "msvcr100",
    "msvcr110",
    "msvcr120",
    "msvcp100",
    "msvcp110",
    "msvcp120",
];

/// Modules that are part of Windows: DerpOS provides their functions itself.
pub(super) const SYSTEM_DLLS: &[&str] = &[
    "kernel32",
    "ntdll",
    "kernelbase",
    "user32",
    "advapi32",
    "bcrypt",
    "bcryptprimitives",
    "ws2_32",
    "shell32",
    "ole32",
    "oleaut32",
    "gdi32",
    "userenv",
    "synchronization",
    "winmm",
    "version",
    "imm32",
    "setupapi",
    "hid",
    "shcore",
    "dwmapi",
    "wsock32",
    "combase",
    "cryptbase",
    "cryptsp",
];

/// C functions that are machine code in the program's window.
pub(super) const NATIVE_NAMES: [&str; 8] =
    ["memcpy", "memmove", "memset", "_initterm", "_initterm_e", "strlen", "strcmp", "memchr"];

/// Functions that run in the program, from `derpbase.dll` (userland/windows/winbase).
pub(super) const USER_NAMES: &[&str] = &[
    "InitOnceInitialize",
    "InitOnceBeginInitialize",
    "InitOnceComplete",
    "InitOnceExecuteOnce",
    "EventRegister",
    "EventUnregister",
    "EventWrite",
    "EventWriteTransfer",
    "EventSetInformation",
    "EventEnabled",
    "EventProviderEnabled",
    "EventActivityIdControl",
    // structured exception handling (userland/windows/winbase/src/seh)
    "RaiseException",
    "RtlRaiseException",
    "RtlUnwind",
    "RtlUnwindEx",
    "RtlCaptureContext",
    "RtlRestoreContext",
    "RtlLookupFunctionEntry",
    "RtlVirtualUnwind",
    "__C_specific_handler",
    "SetUnhandledExceptionFilter",
    "UnhandledExceptionFilter",
    "AddVectoredExceptionHandler",
    "RemoveVectoredExceptionHandler",
    "AddVectoredContinueHandler",
    "RemoveVectoredContinueHandler",
];
