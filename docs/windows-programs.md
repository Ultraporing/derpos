# Windows programs

DerpOS runs 64-bit Windows programs (PE `.exe`) and simple 32-bit programs (console and windows with menus, dialogs and controls) from a mounted volume. This is its own Win32 layer, written for DerpOS:
no Windows runs underneath, and no Microsoft file ships with DerpOS. It is far from complete.

## Starting a program

    run [--as <user>] <file> [args]

In the file explorer, double-click it, or right-click and pick "Run as <name>". `--as` gives the program that Windows
user's folder ([volumes.md](volumes.md)). Ctrl+C stops the program, Ctrl+Alt+Del stops it for sure.

## What a program may write

On the volumes of an installed Windows (its system volume and the drives it has letters for) a Windows program writes,
renames and deletes only:

- below its own folder (not when that is a whole volume, `\Windows`, `\Users`, `\Program Files` or `\ProgramData`),
- below the profile of its user (`\Users\<name>`), except the registry hives (`NTUSER.DAT`, `UsrClass.dat`) and
  `Startup` folders, which would act on the next start of that Windows,
- below `\Windows\Temp`.

Everything else answers with "access denied" (error 5), and the first refusal is printed with its reason. The volume
must be mounted read-write (`mount <volume> -w`); a dirty or hibernated NTFS volume (Fast Startup) is never mounted
read-write, so shut that Windows down fully first. Volumes that belong to no installation, Linux programs and DOS
programs are not restricted by this rule.

### The write overlay

With a DerpFS volume that is mounted read-write and has the folder `winoverlay` in its root, what these rules do not
let onto the Windows volume is kept there instead, and the Windows volume is not changed:

    mount d1p1 /mnt/store -w
    mkdir /mnt/store/winoverlay

- Writes the rules allow still go to the Windows volume. On a read-only (also dirty or hibernated) volume they go to
  the overlay, and every program of that installation sees them.
- Writes anywhere else are seen only by the program that made them (told apart by where its file lies, so a child
  process of another program file does not see them), so that no program can plant a file where another one reads it.
  A program file that itself lies only in the overlay is the exception: it runs with the rights and the layer of the
  program that starts it.
- Creating, changing, deleting and renaming files and creating and removing folders work; renaming a folder that is on
  the volume fails like a move between volumes. The system DLLs of `System32` and WinSxS are always read from the
  volume.
- The overlay stays from one start to the next, per installation and volume (by their GUIDs or serial numbers). Without
  the store mounted, writes are refused as above and programs see the volume as it is. Deleting a folder below
  `winoverlay` with the shell forgets those changes. Programs cannot open the store.
- The store holds at most half of its volume and at most 1 GiB, or the number of MiB written in the file
  `winoverlay/limit`, and 16384 files and folders. File sizes count as the program sees them (sparse parts too). What
  would go past that fails for the program (the store is full); the volume itself keeps its free space.

## Where DLLs come from

1. DerpOS's own: the system functions (kernel32 and friends) and `shlwapi.dll`. These are never read from a file.
2. A file beside the program.
3. The folder the program named with `SetDllDirectory`.
4. C runtimes (`ucrtbase.dll`, `msvcrt.dll`, `vcruntime140.dll`, `msvcp140.dll`, ...) that do not lie beside the
   program: read only from `\Windows\System32` of the installed Windows the program belongs to. `ucrtbase.dll` and
   `msvcrt.dll` come from there first.
A program whose manifest (in its resources, else `<program>.manifest`) names a Visual C++ assembly gets that
assembly's runtime DLLs before all of the above but DerpOS's own: the newest matching folder of `\Windows\WinSxS` of
the installed Windows, else the folder of the assembly's name beside the program. Only the runtime DLLs are taken
from there; other assemblies (common controls, MFC) are ignored.

5. A file in the current folder (not after `SetDllDirectory` with a folder or an empty name).
6. The folders of the program's `PATH`, except those of Windows itself: its DLLs need the real Windows below them.

`LoadLibraryEx` changes the order as on Windows: with `LOAD_WITH_ALTERED_SEARCH_PATH` the DLL's own folder takes the
place of the program's, and the `LOAD_LIBRARY_SEARCH_...` flags (or `SetDefaultDllDirectories`) name the places, also
the folders of `AddDllDirectory`. A DLL that is loaded already is found by its name; a path means the file there, so two
DLLs of one name can be loaded from two folders.

Forwarded exports (`other.function`, `other.#5`) are followed when a program asks for the function. Delay-loaded
imports work through the helper of the MSVC runtime. `GetModuleFileName` tells the real path of the program and its
DLLs, so a program finds the files beside it. A DLL that is not there makes `LoadLibrary` fail with error 126, a file
that is no 64-bit DLL with 193. Not yet: publisher policy files and activation
contexts, `LOAD_LIBRARY_AS_DATAFILE` (the DLL is loaded normally).

`DllMain` and TLS callbacks are called when a module is loaded, when a thread starts and ends and when the program
ends with `ExitProcess` (not after `TerminateProcess` or Ctrl+C). A `DllMain` that returns FALSE makes `LoadLibrary`
fail with 1114, or ends the program at its start with `0xC0000142`. `FreeLibrary` drops a reference; the last one
detaches the DLL and what only it needed. Their memory is not used again, and a DLL with thread local storage can be
loaded at most about 128 times in one run. Different from Windows: the threads of the thread pool get no calls, and
other threads keep running while the program ends.

A DLL is a foreign program like the `.exe`: it runs in the program's own memory with the program's rights.

## What works

- Process and module lists (`CreateToolhelp32Snapshot` with `Process32...` and `Module32...`, `EnumProcesses`,
  `EnumProcessModules`, `GetModuleBaseName`, `GetModuleFileNameEx`, `QueryFullProcessImageName`): a program sees
  itself and the processes it started, and only its own modules (not the system's). No thread lists
- Job objects: create, assign, terminate, the process list and count, and "kill on job close". Processes a member
  starts belong to the job. Every other limit is refused with `ERROR_NOT_SUPPORTED`, so that none is believed to hold
- Tokens and SIDs: the program is one ordinary user, not elevated, medium integrity; `AdjustTokenPrivileges` reports
  `ERROR_NOT_ALL_ASSIGNED`
- Fibers (in `derpbase.dll`, up to 64 MiB of stack each). Fiber local storage is the thread's, not the fiber's
- Registry: reading the hives of the installed Windows, and writing (`RegCreateKeyEx`, `RegSetValueEx`,
  `RegDeleteValue`, `RegDeleteKey`, `RegDeleteTree`). No hive file is ever changed: writes and deletions are kept in
  memory (1024 keys, 4 MiB) for the program and the processes it starts, and are gone when the run ends
- Files and folders, the console, pipes, child processes (`CreateProcess`, exit codes, handle inheritance, the
  environment and current folder of a child)
- Named pipes (#92): `CreateNamedPipeA/W`, `ConnectNamedPipe`, `DisconnectNamedPipe`, `CreateFile` of `\\.\pipe\name`,
  `WaitNamedPipeA/W`, `CallNamedPipeA/W`, `TransactNamedPipe`, `PeekNamedPipe`, `SetNamedPipeHandleState`,
  `GetNamedPipeInfo` and `GetNamedPipeHandleStateA/W`, in byte and message mode, inbound, outbound or duplex. The
  names belong to one run: the program and the programs it starts see each other's pipes, nothing else does. Limits:
  32 names, 128 instances, 200 characters per name, 64 KiB per direction (a message at most that long). Calls wait,
  except on handles opened with `FILE_FLAG_OVERLAPPED` and in the mode `PIPE_NOWAIT` (a transaction waits even then, as
  on Windows). There is no client impersonation, and the security attributes only decide whether a child inherits the
  handle
- Overlapped I/O (#92): `ReadFile`, `WriteFile`, `ConnectNamedPipe` and `TransactNamedPipe` with an `OVERLAPPED` on a
  handle opened with `FILE_FLAG_OVERLAPPED` (`CreateNamedPipe`, `CreateFile`), `GetOverlappedResult(Ex)`, `CancelIo`,
  `CancelIoEx`, the event of the `OVERLAPPED` and `HasOverlappedIoCompleted`. What cannot finish at once returns
  `ERROR_IO_PENDING` and is queued with the process (64 operations, 4 MiB of data waiting to be written); it finishes
  while the program runs: in the wait functions, in `GetOverlappedResult` and at most once per tick in any other call, so a result can come up
  to 10 ms late. The `OVERLAPPED` and the buffer are checked again at that moment. A written buffer is copied at the
  call. Closing the handle cancels what waits. Files finish at once, from the offset in the `OVERLAPPED`. `CancelIo`
  ends the operations the calling thread started, `CancelIoEx` those of any thread. Rust's
  `std::process::Command` with captured output works (it makes its pipes with `NtOpenFile`, `NtCreateNamedPipeFile`
  and reads them overlapped); `NUL` opens as an empty device
- Completion ports (#92): `CreateIoCompletionPort`, `GetQueuedCompletionStatus(Ex)`, `PostQueuedCompletionStatus` and
  `SetFileCompletionNotificationModes` (`FILE_SKIP_COMPLETION_PORT_ON_SUCCESS`), for named pipes and files and with any
  number of threads. Limits: 64 ports, 16384 packets per port; when a port is full, posting to it and starting an
  operation on its files fail with error 1450, so no result is lost. The number of threads that may run at once is
  ignored. Sockets use ports too (see below). No `BindIoCompletionCallback` and no thread pool I/O objects
- Completion routines (#92): `ReadFileEx`, `WriteFileEx` and `QueueUserAPC` (at most 1024 waiting). They run in their
  thread while it waits alertably: `SleepEx`, `WaitForSingleObjectEx`, `WaitForMultipleObjectsEx`,
  `SignalObjectAndWait`, `GetOverlappedResultEx` and `GetQueuedCompletionStatusEx`. Unlike on Windows a routine queued
  for a thread that has not begun yet runs at its first alertable wait, not before its function
- `STARTUPINFOEX` with `PROC_THREAD_ATTRIBUTE_HANDLE_LIST`: the child inherits just the listed handles (they must be
  inheritable). Other attributes are refused
- Environment variables and the current folder of the program (`SetEnvironmentVariable`, `SetCurrentDirectory`);
  a relative name starts in the current folder once one is set, a folder is checked to exist
- Memory: `VirtualAlloc` and relatives, heaps, `GlobalAlloc`/`LocalAlloc`, file mappings (`CreateFileMapping`,
  `MapViewOfFile`, ...; see below)
- Threads with thread local storage, also in DLLs; TLS callbacks
- Imports by ordinal: from a DLL file via its export table; the well-known numbers of ws2_32, wsock32 and oleaut32 by name
- Events, semaphores, mutexes, waitable timers, `WaitForSingleObject`/`WaitForMultipleObjects`
- One-time initialization (`InitOnce...`)
- The thread pool (work, timer and wait objects, cleanup groups, `QueueUserWorkItem`) and `SignalObjectAndWait`: all pools
  share up to 16 worker threads. Timer queue timers and `RegisterWaitForSingleObject` run on the same workers (a wait
  that repeats is armed again when its callback has ended, not at once as on Windows)
- Names and volumes: `GetFinalPathNameByHandle`, `GetLongPathName`/`GetShortPathName` (there are no short names),
  `SearchPath`, `GetVolumeInformation` (every drive says NTFS without a label), `GetVolumePathName`, `OpenEvent`,
  `OpenSemaphore`, `OpenMutex`, `GetLocaleInfoEx`, condition variables with critical sections. Links, `DeviceIoControl`,
  `ReadDirectoryChangesW` are refused with an error
- Time, time zones, a small set of locale functions (invariant and English)
- Path and string functions of `shlwapi`
- Event tracing functions (`EventRegister`, ...): accepted, nothing is recorded
- Start-up questions of larger programs (#34): folders of Windows, machine and user name, drive letters, processors
  (counts, masks, current number), priority classes (kept, not used), power status, disk space, `MulDiv`,
  `VerifyVersionInfoW` and `RtlGetVersion` (Windows 10 22H2), interlocked lists, `ProcessPrng`/`BCryptGenRandom`/
  `SystemFunction036`/`CryptGenRandom`, COM start-up (`CoInitializeEx`, `CoTaskMemAlloc`; no class is registered, so
  `CoCreateInstance` fails with `REGDB_E_CLASSNOTREG`). Console calls (`GetConsoleScreenBufferInfo`,
  `SetConsoleTextAttribute`, ...) fail with "invalid handle", like for a redirected console
- Network (#312): Winsock (`ws2_32` and `wsock32`, 32 and 64 bit) on the same sockets, rights and limits as Linux
  programs ([linux-programs.md](linux-programs.md)): TCP and UDP over IPv4, loopback over IPv4 and IPv6, `connect`,
  `bind`, `listen`, `accept`, `send`/`recv` and their `WSA` forms, `shutdown`, the usual socket options, non-blocking
  mode (also a `connect` that does not wait), `select`, `WSAPoll`, `getaddrinfo`, `gethostbyname` (IPv4 names from the
  DNS server; `localhost` and `derpos` without it). The network reaches a program only if it was started with
  `run --listen`, ports below 1024 are not bound, and a program has at most 16 sockets and 4 network connections. A
  child process has Winsock of its own; loopback works between it and its parent.
- Asynchronous sockets (#312): event objects (`WSAEventSelect` and its companions, noticed by all wait functions),
  `WSAAsyncSelect` and the `WSAAsyncGetXByY` lookups (window messages, the program needs the desktop), overlapped
  `WSASend`, `WSARecv`, `WSASendTo`, `WSARecvFrom`, `ReadFile` and `WriteFile` with events, completion routines or a
  completion port, `WSAGetOverlappedResult`, `CancelIoEx`, and `AcceptEx`, `GetAcceptExSockaddrs`, `ConnectEx` and
  `DisconnectEx` (from `mswsock` or `SIO_GET_EXTENSION_FUNCTION_POINTER`), for 32 and 64 bit. The limits of overlapped
  I/O above apply. A send on a network connection copies into the connection's buffer (64 to
  512 KiB by memory) and is over; the system sends it, also after `shutdown` and `closesocket`. Notices can come up to 10 ms
  late.
  Not there: raw sockets, IPv6 beyond loopback, `TransmitFile`, `WSARecvMsg`/`WSASendMsg`, 16-bit `winsock`
- Pieces SDL2 class programs ask for (#34): `winmm` (`timeGetTime`, `timeBeginPeriod`, `timeGetDevCaps` work; MIDI, mixer
  and sound input calls say there is no device, `joyGetPosEx` fails; sound output see below), `version` (no file has version data),
  `imm32` (no input context), `setupapi` and `hid` (no device set, `HidD_GetHidGuid` is real), and user32/gdi32:
  `GetCursorPos` (the pointer last seen in the program's window), `GetKeyState`/`GetAsyncKeyState`/`GetKeyboardState`
  (the keys held), `MapVirtualKey`, `ShowCursor`, `GetSystemMetrics` and `GetDeviceCaps` with more values,
  `EnumDisplaySettings`, `EnumDisplayDevices`, `ChangeDisplaySettings` (one mode, 1280 by 800, cannot be changed),
  `MonitorFrom...`, `GetMonitorInfo`, `EnumDisplayMonitors` (one monitor), DPI calls (always 96), `AdjustWindowRect`
  (the frame of the desktop's windows), cursor and icon handles. No joystick is ever there (the kernel reads no gamepad)
- Sound output (#34): `waveOutOpen`, `PrepareHeader`, `Write`, `Reset`, `Pause`, `Restart`, `GetPosition`, `Close`,
  volume and device caps play through the mixer of the sound card (without a card there is no device). PCM of 8, 16, 24
  or 32 bits and float, mono or stereo, 4 to 192 kHz. A buffer is done when the mixer has taken it: event, window
  message, thread message (`CALLBACK_THREAD`, with `PostThreadMessage` to threads of the program's own) or callback
  function. Loops (`WHDR_BEGINLOOP`/`ENDLOOP`, `waveOutBreakLoop`; the buffers of a loop are done after its last
  pass, nested loops are not read). Four devices per program
- `PlaySound` and `sndPlaySound` (#236): a WAV file, an image in memory or a `WAVE` resource (PCM or float, at most
  16 MiB), in the call or in the background, looped with `SND_LOOP | SND_ASYNC`; one sound at a time. There are no
  system sounds: aliases and the default sound fail, and the Windows media folders are not searched. No WASAPI
- DirectSound (#236), for 64 and 32 bit programs: DerpOS's own `dsound.dll` (one beside the program wins), which mixes
  in the program and needs a sound card. `DirectSoundCreate`/`Create8` and the enumeration, the primary buffer (its
  volume is that of everything), secondary buffers of PCM with 8 or 16 bits, mono or stereo, 100 Hz to 200 kHz, up to
  16 MiB: `Lock`/`Unlock`, `Play` once or looped, `Stop`, play and write cursor, status, volume, pan, frequency and
  `DuplicateSoundBuffer`. What is played is mixed about 50 ms ahead, so `Stop` and changes are heard that much later.
  Not there: 3D sound, effects, position notifications (`IDirectSoundNotify`), capture and `CoCreateInstance` of
  DirectSound
- 32 bit programs have of `winmm` only the timer and the joystick calls (there is none); no `waveOut` or `PlaySound`
- Window positions and sizes (#96): windows have real places on the screen (`GetWindowRect`, `GetClientRect`,
  `ClientToScreen`, `ScreenToClient`, `MapWindowPoints`, the pointer calls); `SetWindowPos` and `MoveWindow` move and
  resize them (the z order stays). The window procedure gets `WM_SIZE` and `WM_MOVE`, also when the user drags,
  maximises or resizes a window with a sizing frame, `WM_ERASEBKGND` when a paint begins, and `WM_MOUSEWHEEL` with
  screen coordinates. Such a window
  resizes at every edge and corner; windows without a sizing frame keep their size. Not yet: minimise messages,
  `WM_WINDOWPOSCHANGED`, hiding top windows, the order of windows
- Size limits (#240): a window with a sizing frame gets `WM_GETMINMAXINFO` once, when it is created (after `WM_CREATE`);
  its `ptMinTrackSize` and `ptMaxTrackSize` bound sizing and maximising by the user. A later change is not asked for
- Structured exception handling (#85): `RaiseException`, `__try`/`__except`/`__finally` through `__C_specific_handler`,
  `RtlCaptureContext`, `RtlLookupFunctionEntry`, `RtlVirtualUnwind`, `RtlUnwindEx`, `RtlRestoreContext` and
  `SetUnhandledExceptionFilter`; see below
- Off-screen drawing (#96): `CreateCompatibleDC`, `CreateCompatibleBitmap`, `CreateDIBSection` (32 bit, the program writes
  the pixels itself), `SelectObject` of bitmaps, `BitBlt`, `StretchBlt` (positive sizes, nearest pixel), `PatBlt`,
  `GetPixel`, `Ellipse`, `DeleteDC`, with the usual raster operations (copy, invert, and, or, xor, black, white,
  brush). A memory context is a hidden surface of the desktop table, so `FillRect`, `TextOut`, `Rectangle` and the rest
  draw on it like on a window. Sizes are at most 4096 per side, a program holds at most 24 Mi pixels of bitmaps,
  256 memory contexts and 128 MiB of DIB sections; handles are table indexes checked per program, and nothing is
  drawn outside the surface. The drawing functions work on DIB sections too. `GetDIBits` and `SetDIBits` (24 and 32 bit,
  uncompressed), `CreateBitmap` (32 bit and monochrome), `GetObject` of a bitmap and `GetDC(0)` (for making compatible
  bitmaps). There is one font of 8 by 16 (`GetTextMetrics`). Not yet: mirrored blits, other fonts and sizes, clipping
  regions
- `MessageBox` (A, W, Ex): on the desktop a window with the buttons and the icon of its type; the calling thread waits,
  Enter takes the default button, Escape and the close button cancel. The wait is a message loop (`derpbase.dll`), so
  the thread's other windows are painted and their timers run. Without the desktop the text goes to the terminal and the
  answer is No or Cancel where there is one
- The clipboard (`OpenClipboard`, `SetClipboardData`, `GetClipboardData` and what goes with them) holds text only
  (`CF_TEXT`, `CF_OEMTEXT`, `CF_UNICODETEXT`) and is the one of DerpOS and of Linux programs (docs/linux-programs.md)
- Menus (#96): `CreateMenu`, `CreatePopupMenu`, `AppendMenu`, `InsertMenu`, `DeleteMenu`, `CheckMenuItem`,
  `EnableMenuItem`, `SetMenu`, `TrackPopupMenu(Ex)`, `LoadMenu` (standard and `MENUEX` templates). The desktop draws
  the bar above the client area and the popups, and sends `WM_COMMAND`; Escape closes. At most 128 menus of 64 items a
  program, 8 popups deep. A window class's menu name is ignored
- Menu keyboard (#240): F10 or a tap of the left Alt selects the menu bar, Alt and a letter opens a menu; arrows, Enter,
  Escape and the `&` mnemonics (underlined) work in the bar, in popups and in `TrackPopupMenu`. Another Alt and letter
  comes as `WM_SYSKEYDOWN` and `WM_SYSCHAR`; F1 to F12 as `WM_KEYDOWN`
- Accelerators (#240): `CreateAcceleratorTable`, `LoadAccelerators`, `TranslateAccelerator`, `DestroyAcceleratorTable`
  (16 tables of 128 entries a program). The command of a greyed menu item is not sent. `GetKeyState` of Shift, Ctrl and
  Alt answers as of the key message the program took
- Controls: `BUTTON` (push, check box, radio, group box), `STATIC`, `EDIT` (one line), `LISTBOX` (one column, 256
  rows, wheel and arrow keys). No scroll bars of their own. `ShowWindow`, `SetWindowPos` and `WS_VISIBLE` hide and show
  a control
- Combo boxes and common controls (#240): `COMBOBOX` as a drop-down list (`CB_` messages, `CBN_SELCHANGE`,
  `CBN_DROPDOWN`, `CBN_CLOSEUP`; click, wheel, arrows, Space, Enter and Escape), `msctls_progress32` (`PBM_`) and
  `msctls_statusbar32` (parts and texts, always along the bottom); `InitCommonControlsEx` answers TRUE
- Editable combo boxes (#240): without `CBS_DROPDOWNLIST` the field takes typing (at its end, Backspace; no caret moves
  or selection), with `CBN_EDITCHANGE`, `CB_LIMITTEXT`, `CB_FINDSTRING`, `CB_FINDSTRINGEXACT` and `CB_SELECTSTRING`.
  `CBS_SIMPLE` looks like a drop-down
- Scroll bars (#240): `WS_HSCROLL` and `WS_VSCROLL` of a window (taken from its client area) and the `SCROLLBAR`
  control, with `SetScrollInfo`, `GetScrollInfo`, `SetScrollPos`, `GetScrollPos`, `SetScrollRange`, `GetScrollRange`,
  `ShowScrollBar`, and `WM_HSCROLL` or `WM_VSCROLL` for arrows, pages, the dragged thumb and keys. Arrows do not repeat
  while held, a bar with nothing to scroll stays, no `SBM_` messages
- Tab controls (#240): `SysTabControl32` with `TCM_` messages (W), one row of up to 32 captions, `TCN_SELCHANGING` (its
  answer is ignored; the selection still is the old one until `TCN_SELCHANGE` is taken), `TCN_SELCHANGE`, `NM_CLICK` and `TCM_ADJUSTRECT`. No icons
- List views (#240): `SysListView32` as a report with `LVM_` messages (W): columns, rows with a number each, one selected
  row, `NM_CLICK`, `NM_DBLCLK`, `LVN_ITEMCHANGED`, `LVN_COLUMNCLICK`, wheel and keys. At most 16 columns and 512 KiB of
  rows a window. No icons, check boxes, selection of several rows, sorting, editing of labels, scroll bars or custom
  drawing; the other views show the first column
- `WM_NOTIFY` is posted, not sent: it reaches the window procedure through the message loop and its answer is ignored

  ![Combo box, progress bar and status bar](screenshots/win-controls.png)

  ![Tab control, list view, combo box and scroll bars](screenshots/win-controls-more.png)

- Dialogs: `DialogBoxParam`, `DialogBoxIndirectParam`, `CreateDialog(Indirect)Param`, `EndDialog`, `IsDialogMessage`,
  the `DlgItem` helpers, standard and extended templates. A dialog unit is 2 pixels
- Dialog keyboard (#240): Tab and Shift+Tab go through the `WS_TABSTOP` controls, the arrows through the buttons of a
  `WS_GROUP` group (a radio button reached is chosen), Space presses the button with the focus, Enter that button or else
  the default one (`BS_DEFPUSHBUTTON`, else OK), Escape Cancel, Alt and a letter the control with that mnemonic (a label:
  the control after it). `SetFocus`, `GetFocus`, `GetNextDlgTabItem`, `GetNextDlgGroupItem`, `WM_GETDLGCODE`,
  `BM_CLICK`, `DM_GETDEFID` and `DM_SETDEFID`. A message box moves its focus with Tab and the arrows too. No
  `MapDialogRect`
- Focus messages (#240): `WM_ACTIVATE`, `WM_SETFOCUS` and `WM_KILLFOCUS` of windows, `EN_`, `CBN_`, `LBN_` and (with
  `BS_NOTIFY`) `BN_SETFOCUS`/`KILLFOCUS`, `NM_SETFOCUS`/`KILLFOCUS`. They are posted, after the change
- Disabled windows (#240): `EnableWindow` and `IsWindowEnabled` for windows and controls. A modal dialog and a
  `MessageBox` with an owner disable it: it takes no keys and clicks, and they stay above it. `GWLP_HWNDPARENT` names
  the owner
- Minimising: `WM_SIZE` with `SIZE_MINIMIZED` and back, `ShowWindow`, `CloseWindow`, `IsIconic`. A thread gets the
  messages of the windows it made

## What does not work yet

- 32-bit programs beyond simple console and window programs (see below), most 16-bit ones
- Many programs with windows of their own (tree views, toolbars and other common controls, fonts), and 3D games
- Completion routines of timers, file mappings between programs
- `shlwapi`: the URL, registry and stream functions; comparing text has no locale word sort

A program that calls a missing function stops and names it: `the Windows function <name> is not implemented`.

## 16-bit programs (Windows 3.x, NE)

![A 16-bit Windows program's window](screenshots/win-16bit.png)

`run` starts an NE program; the CPU runs its code natively in compatibility mode, on the page tables of a 32-bit
program, with one descriptor per segment in a local descriptor table (`kernel/src/process/win16`, `cpu/ldt.rs`). Data
and stack segments are marked 32-bit, so returning from the kernel restores the whole stack pointer. The file is checked
as hostile input: at most 128 segments of at most 64 KiB, 16 modules, 4096 entry points, 65536 patched places; the
program may use 255 segments in all. A window procedure is not called by the kernel: the call that sends the message
goes on at the procedure on the program's own stack, which returns into the call's thunk.

- Loaded: code and data segments, the automatic data segment with stack and local heap, the entry table with movable
  segments, imports by ordinal and by name. Floating point fixups are left out (the CPU has an FPU).
- Start-up: `InitTask`, `WaitEvent`, `InitApp`; a PSP with the command line and an environment segment.
- `KERNEL`: strings, `GlobalAlloc` and friends (at most 64 KiB a block), a local heap (the handle is the offset),
  `MakeProcInstance`, `GetModuleFileName`, `DOS3Call`, `OutputDebugString`, `FatalExit`.
- `INT 21h`: output (02h, 09h), files (3Ch to 42h, under the same rules about where a Windows program may write),
  date and time, version, PSP, end (4Ch).
- `USER` and `GDI`: top level windows on the desktop, a message loop, window procedures, painting with `TextOut`,
  rectangles, lines and solid brushes, timers, `MessageBox`.
- Controls: `BUTTON` (check boxes, radio buttons and group boxes too), `STATIC`, `EDIT` and `LISTBOX` as children of a
  window, with `WM_COMMAND`, `SetDlgItemText`, `GetDlgItemInt`, `SendDlgItemMessage`, check marks and `EnableWindow`;
  they are the Windows layer's controls.
- Menus (from the class, `CreateWindow`, `LoadMenu` or `CreateMenu`/`AppendMenu`) with `CheckMenuItem`,
  `EnableMenuItem` and `GetSubMenu`; `LoadString`; `wsprintf` and `wvsprintf`.
- Modal dialogs: `DialogBox`, `DialogBoxParam` and `EndDialog` from a dialog template, with Tab, the arrows, Enter,
  Escape and mnemonics. A dialog unit is 2 by 2 pixels.
- Modeless dialogs: `CreateDialog`, `CreateDialogParam` and `IsDialogMessage`; `WM_CLOSE` that the dialog does not
  handle cancels it. Destroying a window destroys its modeless dialogs. A dialog is shown even if its template lacks
  `WS_VISIBLE` (`ShowWindow` does nothing yet).
- Accelerators: `LoadAccelerators`, `TranslateAccelerator` and `GetKeyState` (Shift, Ctrl, Alt, as they were with the
  last message).
- Resources: `FindResource`, `LoadResource`, `LockResource`, `SizeofResource` and `FreeResource`, by number or name;
  a loaded resource is a global block. The kernel copies the resources from the file when it loads it (1024, 1 MiB:
  menus, dialogs, string tables and accelerators first; bad or further ones are left out).
- `KERNEL` file functions: `_lopen`, `_lcreat`, `_lread`, `_lwrite`, `_llseek`, `_lclose`. `MoveWindow`.
- Not there yet: a dialog's own menu or window class, icons, cursors and bitmaps, `TrackPopupMenu`, hiding controls,
  combo boxes and scroll bars, fonts, mouse capture, `OpenFile`, profile (`.INI`) functions, searching folders,
  segments larger than 64 KiB, NE libraries. A program that needs one of these is refused or stopped. Only test
  programs of this repository have been run, in QEMU without KVM, which ignores segment limits: real Windows 3.x
  programs are likely to need more.

## Exceptions and unwinding

The x64 exception functions run in the program (`derpbase.dll`, `userland/windows/winbase/src/seh`), the way ntdll runs
them on Windows; the kernel only says which module an address lies in (`RtlPcToFileHeader`). A frame is unwound with
the unwind codes of the `.pdata` table of its module, and the handler of each frame is called in two passes: the first
asks the filters (`__except`) or language handlers, the second runs the termination handlers (`__finally`, destructors)
on the way to the frame that handles it. Language handlers of the C++ runtime (its DLLs, or a copy linked into the program) use
the same functions; `STATUS_UNWIND_CONSOLIDATE`, their way to run a `catch` block below the frames that are given up, works.
A frame is also unwound from the middle of an epilog, whose instructions are read as Windows does. An exception nobody handles ends the program with the exception code as its exit code (the filter
of `SetUnhandledExceptionFilter` decides first). The tables are checked against the size of their image, chains and
walks have limits, and a stack pointer that does not rise ends the walk.

Processor faults are exceptions too (#85). The kernel writes an `EXCEPTION_RECORD` and a `CONTEXT` on the stack of the
thread that faulted and continues it at `KiUserExceptionDispatcher` of `derpbase.dll`, which runs the vectored
handlers, the frame handlers and the filter like `RaiseException` does. The codes are Windows': access violation
(`0xC0000005`, parameter 0 is 0 read, 1 write, 8 execute, parameter 1 the address; a general protection fault is one
with address -1), divide by zero, breakpoint (`int3`), single step, illegal instruction, privileged instruction,
floating point and alignment faults. The status of the x87 and SSE units says which floating point
fault it was. A stack overflow into the last 28 KiB of a thread's stack is `STATUS_STACK_OVERFLOW` and has 24 of them to
run its handler on. They are closed again as soon as the stack is unwound, so the next overflow is an exception too;
`_resetstkoflw` does the same (on Windows a program has to call it). A handler that continues execution gets the registers it left in the context, including the floating point
registers. The kernel trusts nothing the program controls: the frame is built only after the whole range on the stack is
checked to be the program's writable memory, it starts zeroed, and when the frame does not fit, no `derpbase.dll` is
loaded, or the search for a handler itself faults (a damaged stack), the program ends as before (`program stopped: CPU exception`, exit
code 139). A fault nobody handles ends the same way, after the filter of `SetUnhandledExceptionFilter` had its say.
`AddVectoredExceptionHandler`, `AddVectoredContinueHandler` and their `Remove` functions work (64 handlers of each kind,
kept in lock free tables). As on Windows, a vectored handler may go on after a noncontinuable
exception, but a frame handler that tries gets `STATUS_NONCONTINUABLE_EXCEPTION`.

C++ exceptions work without a runtime DLL, too (`seh/cxx`): `_CxxThrowException` and the handlers `__CxxFrameHandler3` and
`__CxxFrameHandler4` read the tables Microsoft's compiler (and Rust, for panics) writes: destructors, `catch` by type,
reference, base class and `...`, `throw;`, exceptions that leave a `catch` block, and `noexcept`. If a runtime DLL lies
beside the program or in the installation, that one is used. `memcpy`, `strlen`, `_initterm` and their like also run in
`derpbase.dll`, with unwind information, so that a fault in them can be caught.

Not yet: the history table of `RtlLookupFunctionEntry`, dynamic exception specifications (`throw(type)`, removed in
C++17), and an exception in a `__finally` block that leaves a running unwind (a collided unwind). 32-bit programs have
their own, frame based handling (below).

## 32-bit programs (PE32)

`run` starts a 32-bit program in compatibility mode, on the page tables of a 32-bit program
(`kernel/src/process/win32`). The file is checked as hostile input (image up to 640 MiB, 96 sections, 64 DLLs, 1024
imports); an image whose own address is not free is relocated. Every import goes to a stub that turns the 32-bit
arguments into a call of the 64-bit layer, so the same rules about writes and the overlay apply.

- Of `kernel32.dll` (`kernel/src/process/win32/table.rs`): files, console, heap, time, environment, code pages and
  what the start-up of Microsoft's static C runtime asks for, so a console program built with `cl /MT` runs.
  A call of anything that is not there ends the program and names it.
- Windows (`table_gui.rs`, on the same window layer as for 64-bit programs): classes, windows and the system's
  controls, the message loop (`GetMessage`, `PeekMessage`, `DispatchMessage`, `SendMessage`, `PostMessage`,
  `PostQuitMessage`), timers with and without a procedure, painting (`BeginPaint`, brushes, pens, lines, rectangles,
  text, memory contexts with `BitBlt`, `StretchDIBits`). Mostly the Unicode (`W`) forms only. Window and timer
  procedures run in the program, from lists the kernel keeps. Not yet: `CreateDIBSection`, raw input, the ANSI
  forms of dialogs, `LoadString`, `FindResource`, `GetProcAddress` on `user32.dll` or `gdi32.dll`.
- `MessageBox`, menus (also from resources, `TrackPopupMenu`), accelerators, dialogs from templates and resources and
  the common controls work as for 64-bit programs: the modal loops and the reading of resources are those of
  `derpbase.dll`, built a second time for 32 bits (`derpbase32.dll`, loaded with a program that imports them).
- DLLs: those the program imports are loaded with it, from its folder, up to 64 (at most 224 MiB). Of the installed
  Windows only the C runtimes are taken, from `\Windows\SysWOW64` (`msvcrt` and `ucrtbase` from there first), so a
  program built with `cl /MD` can run. Exports by name, number and forwarder, `DllMain` at the start (one that fails
  stops the start), its calls when threads and the process end, TLS callbacks and `__declspec(thread)` data work.
- `LoadLibrary`/`LoadLibraryEx`, `GetProcAddress` (also forwarders, which load their DLL) and `FreeLibrary` work
  while the program runs, with `DllMain`, TLS callbacks and `__declspec(thread)` data, also for threads that are there
  already. A name is looked for beside the program, then among the installed C runtimes, then in the current folder; a
  path means that file (`LOAD_WITH_ALTERED_SEARCH_PATH`: what it needs is looked for in its folder first; with a
  `LOAD_LIBRARY_SEARCH_...` flag only the places it names are searched). Loads as data or without resolving are
  refused with 50. `GetModuleHandleEx` counts a reference and honours `PIN`. A
  `DllMain` that returns FALSE makes the load fail with 1114, a file that is no 32-bit DLL with 193. The last
  `FreeLibrary` detaches the DLL and what only it needed and gives their memory back.
- Threads: `CreateThread` (also suspended), `ExitThread`, waits on one or several threads, events, mutexes and
  semaphores, critical sections, `Sleep`, `SwitchToThread`, `TlsAlloc` and thread priorities (kept, not used). Each
  thread has its own environment block, `__declspec(thread)` data, last error and stack with a guard page; at most 64
  run at once. DLLs and TLS callbacks hear of threads starting and ending, `DisableThreadLibraryCalls` is honoured,
  one at a time under a loader lock. `ExitProcess`, the return of the entry point and the end of the last thread
  give them the process detach call, after the other threads are stopped; critical sections and mutexes those held
  do not block it.
- Exceptions (frame based, `userland/windows/winbase/src/seh32`, in `derpbase32.dll`, which every 32-bit program has):
  `RaiseException`, `RtlUnwind`, vectored handlers, the unhandled exception filter and CPU faults reach the handlers
  the program registers at `fs:[0]`, so `__try`/`__except`/`__finally` and C++ exceptions of Microsoft's compiler work
  in every thread. A registration must lie in the thread's stack, aligned and above the one before it; else the walk
  ends. An exception may leave a window procedure or a `DllMain` for a handler outside it. An exception nobody handles
  ends that program only, at once (no DLL hears of it): with its code, or for a fault as before (exit code 139).
- Child processes, as for 64-bit programs, and across the two: `CreateProcessA/W` (also suspended), `OpenProcess`,
  waits, `GetExitCodeProcess`, `TerminateProcess`, `CreatePipe`, `PeekNamedPipe`, `DuplicateHandle`,
  `SetHandleInformation` and standard handles. `DuplicateHandle` only works within the program (another process: refused). With
  `STARTF_USESTDHANDLES`, a zero or invalid standard handle leaves the child without one. A child gets only its standard handles and, with `bInheritHandles`, the
  handles marked for it; event, mutex, thread and process handles are never inherited. At most 16 children run at
  once. A child runs on when its parent ends; one still suspended then ends, as only the parent could resume it.
  `STARTUPINFOEX` handle lists are refused with `ERROR_NOT_SUPPORTED`.
- Not yet: stack overflows as exceptions (they end the program), the SafeSEH tables are not consulted, `__finally`
  blocks do not run when the unhandled exception filter asks to run the handler. APCs, thread pools,
  overlapped I/O. FS points to the thread environment block with the usual first fields. Tested with programs made for
  this repository (`z32win.exe` for the windows), one of them (by hand) a `cl /MD` program with a DLL.

## File mappings

A mapping over a file or over the page file (handle -1) works inside one program: its threads share the memory, also
by name. Views of one mapping are the same memory. A view of a file is written back when it is unmapped, flushed
(`FlushViewOfFile`) or the program ends, not at every write, and the program's own open handles of the file see it
then. A mapping over a writable file may be longer than the file, which then grows. Copy-on-write views get their own
copy. The memory of a mapping and its views is given back when they are gone, as are the stack and environment block of
a thread that ends. Not supported: mappings shared between programs, `SEC_IMAGE`, views at an address of the
program's choice.

## Finding out why a program does not run

`derptool pescan <folder>` reads the programs in a folder on the host PC, changes nothing and runs nothing, and lists
what would keep them from running (missing functions, DLLs, 32-bit). The report stays on your machine.

## How it is tested

Child processes of both sizes are tested with `userland/windows/children`, which prints the same on Windows except
for the limit on children and the suspended child nobody resumes.

Each feature has a mode in the test program `userland/windows/winstd` (`hello-winstd <mode>`). Its output on real Windows is stored
in `tools/derptool/src/regress/windows/`, and `derptool regress` compares the output under DerpOS with it.
