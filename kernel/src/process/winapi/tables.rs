//! Tables: the Win32 functions, system DLLs and the memory layout of imports.

use super::*;

/// Registry key handles are this plus the index in `State::keys`.
pub(super) const REG_BASE: u64 = 0x5000_0000;

/// Where DLLs are placed: after the program's image, before the import stubs.
pub(super) const DLL_AREA: u64 = IMAGE + 0x1000_0000;
/// Where a Windows program's memory (heap, mappings) begins: past the stubs, 384 MiB into the window.
pub(super) const WIN_MAPPINGS: u64 = BASE + 0x1800_0000;
/// The most TLS callbacks and `DllMain` calls at the start of a program: the list lies on its stack.
pub(super) const DLL_CALLS: usize = 256;

/// Win32 functions that wait, or that touch only the program's memory: they run without the process lock, so that a
/// thread that waits does not hold up the others. A function that changes a list of the kernel (classes, GDI objects,
/// stubs, pages, files) must NOT be here: two threads would change it at once.
pub(super) const FREE: &[&str] = &[
    "EnterCriticalSection",
    "Sleep",
    "SleepEx",
    "ApcReturn",
    "WaveService",
    "MessageBoxA",
    "MessageBoxW",
    "MessageBoxExA",
    "MessageBoxExW",
    "GetQueuedCompletionStatus",
    "GetQueuedCompletionStatusEx",
    "WaitForMultipleObjects",
    "WaitForMultipleObjectsEx",
    "ThreadGate",
    "TpWorker",
    "SignalObjectAndWait",
    "WaitForThreadpoolWorkCallbacks",
    "WaitForThreadpoolTimerCallbacks",
    "WaitForThreadpoolWaitCallbacks",
    "CloseThreadpoolCleanupGroupMembers",
    "ProcessGate",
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
    "SleepConditionVariableCS",
    "DeleteTimerQueueTimer",
    "DeleteTimerQueue",
    "DeleteTimerQueueEx",
    "UnregisterWait",
    "UnregisterWaitEx",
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
    "GetMessageW",
];

/// Numbers from here are imports that are not implemented; `Process::win_names` names them.
pub(super) const UNKNOWN: u64 = 1000;
