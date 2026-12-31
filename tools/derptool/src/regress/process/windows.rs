//! Windows programs on the demo stick: the steps and what the same program printed on Windows.

use super::*;

pub(super) fn win_steps() -> Vec<Step> {
    steps![
        "mount d0p1 -w",
        "run win.exe one \"two three\"",
        "cat WINOUT.TXT",
        "rm WINOUT.TXT",
        "run winstd.exe a b",
        "run winstd.exe size HELLO.TXT",
        "run winstd.exe copy HELLO.TXT W.TXT",
        "cat W.TXT",
        "rm W.TXT",
        "run winstd.exe threads 12",
        "run winstd.exe dll",
        "run winstd.exe dllimport",
        "run winstd.exe dllrt",
        "reg NTUSER.HIV",
        "run winstd.exe reg \"Sub One\" \"\"",
        // the program and its DLL in a folder that is not the current one
        "mkdir APP",
        "cp winstd.exe APP/winstd.exe",
        "mv testdll.dll APP/testdll.dll",
        "run APP/winstd.exe dll",
        "run APP/winstd.exe dllimport",
        "mv APP/testdll.dll testdll.dll",
        "rm APP/winstd.exe",
        "rm APP",
        "run winstd.exe files T",
        "run winstd.exe sync",
        "run winstd.exe memtime",
        "run winstd.exe procs winstd.exe",
        "run winstd.exe tls",
        "mkdir Windows",
        "mkdir Windows/System32",
        "cp testdll.dll Windows/System32/msvcr120.dll",
        "run winstd.exe crtsys",
        "run winstd.exe shlwapi",
        "run winstd.exe once",
        "run winstd.exe badthread",
        "echo alive",
        "run winstd.exe race",
        "echo alive",
        "run winstd.exe badptr",
        "echo alive",
        "run winstd.exe dllordinal",
        "run winstd.exe mapping",
        "run zbig.exe dll",
        "run zbig.exe threads 4",
        "run zbigger.exe",
        "run winstd.exe pool",
        "run winstd.exe poolforged",
        "echo alive",
        "run winstd.exe procenv winstd.exe",
        "run winstd.exe suspended winstd.exe",
        "run winstd.exe poolalone",
        "run winstd.exe seh",
        "run winstd.exe sehbad",
        "echo alive",
        "run winstd.exe pipes winstd.exe",
        "run winstd.exe sehfault",
        "run winstd.exe sehstack",
        "run winstd.exe sehunhandled",
        "echo alive",
        "run winstd.exe sehfilter",
        "echo alive",
        "run winstd.exe overlapped",
        "run winstd.exe capture winstd.exe",
        "run winstd.exe handlelist winstd.exe",
        "run winstd.exe sysext",
        "run winstd.exe wsock",
        "run winstd.exe sysui",
        "mkdir PLUG",
        "mkdir PLUG2",
        "mkdir PLUG3",
        "cp testdll.dll PLUG/plug.dll",
        "cp testdll.dll PLUG/peer.dll",
        "cp testdll.dll PLUG2/plug.dll",
        "cp testdll.dll PLUG2/late.dll",
        "cp testdll.dll PLUG3/more.dll",
        "cp testdll.dll PLUG3/extra.dll",
        "run winstd.exe dlls",
        "run winstd.exe dllloop",
        "echo alive",
        // a program in another folder than the shell's
        "mkdir GAME",
        "mkdir GAME/PLUG2",
        "cp winstd.exe GAME/winstd.exe",
        "cp testdll.dll GAME/testdll.dll",
        "cp testdll.dll GAME/PLUG2/late.dll",
        "run GAME/winstd.exe dllpath",
        "run winstd.exe dllbroken",
        "run winstd.exe completion",
        "run winstd.exe alertable winstd.exe",
        "run winstd.exe pipecalls",
        "run winstd.exe portforged",
        "run winstd.exe cxx",
        "run winstd.exe cxxnoexcept3",
        "run winstd.exe cxxnoexcept4",
        "run winstd.exe sehmore",
        "run winstd.exe sehsse",
        "run winstd.exe sehepilog",
        "run winstd.exe sehbroken",
        "echo alive",
        "run winstd.exe dllmain",
        "run winstd.exe chainforged 0",
        "run winstd.exe chainforged 1",
        "echo alive",
        "run winstd.exe names",
        "run ZTLSIDX.EXE",
        "echo alive",
    ]
}

pub(super) fn win_checks(r: &mut R, owin: &Outs) {
    let windows_says = [
        "again: 183",
        "list: [\"one.txt:5\", \"sub/\", \"two.log:10\"]",
        "find *.txt: Ok([\"one.txt\"])",
        "find ?wo.*: Ok([\"two.log\"])",
        "find none: Err(2)",
        "kinds: true false",
        "missing: ffffffff 2",
        "edit: 456789 012345ab",
        "handle: 1 5 3 1 1 hel",
        "copy: 1 0 80",
        "drive: 3 1",
        "list: [\"copy.txt:3\", \"moved.log:8\", \"one.txt:3\", \"sub/\"]",
        "delete a folder: true",
        "remove a file as folder: true",
        "remove a full folder: 145",
        "temp: true",
        "files: done, true",
        "past end: 0",
        "after cutting: 0",
        "copy onto itself: 0 32 12345",
        "move onto itself: 1 12345",
        "new name in capitals: 1 Ok([\"A.TXT\"])",
        "move onto a file: 0 183",
        "replace it: 1 - 12345",
        "replace with nothing: 0 12345",
        "delete while open: 0 32",
        "no information: 0 5",
        "grow: 1 2097152",
        "big copy: 1 true",
        "there at once: true",
        "temp path: true",
        "edges: done",
    ];
    let missing: Vec<&str> = windows_says.iter().filter(|line| !owin[23].contains(**line)).copied().collect();
    if !missing.is_empty() {
        println!("files: not as on Windows: {missing:?}\n{}", owin[23]);
    }
    r.check("Windows program: files and folders behave as on Windows", missing.is_empty());
    // the files in windows/ are what the same program printed on Windows
    let as_on_windows = [
        (
            24,
            include_str!("../windows/sync.txt"),
            "Windows program: events, semaphores, waits and threads behave as on Windows",
        ),
        (25, include_str!("../windows/memtime.txt"), "Windows program: memory, time and locale behave as on Windows"),
        (26, include_str!("../windows/procs.txt"), "Windows program: child processes and pipes behave as on Windows"),
        (
            27,
            include_str!("../windows/tls.txt"),
            "Windows program: thread local storage of a DLL behaves as on Windows",
        ),
        (31, include_str!("../windows/crtsys.txt"), "Windows program: a runtime DLL comes from the installed Windows"),
        (32, include_str!("../windows/shlwapi.txt"), "Windows program: the path and string functions of shlwapi"),
        (33, include_str!("../windows/once.txt"), "Windows program: one-time initialization behaves as on Windows"),
        (
            41,
            include_str!("../windows/mapping.txt"),
            "Windows program: file mappings and FormatMessage behave as on Windows",
        ),
        (
            45,
            include_str!("../windows/pool.txt"),
            "Windows program: the thread pool and SignalObjectAndWait behave as on Windows",
        ),
        (
            48,
            include_str!("../windows/procenv.txt"),
            "Windows program: a child gets its parent's environment and folder, or its own, as on Windows",
        ),
        (
            49,
            include_str!("../windows/suspended.txt"),
            "Windows program: a child started suspended waits for ResumeThread, as on Windows",
        ),
        (
            50,
            include_str!("../windows/poolalone.txt"),
            "Windows program: a pool timer and wait run without any work item, as on Windows",
        ),
        (
            51,
            include_str!("../windows/seh.txt"),
            "Windows program: structured exception handling and the x64 unwinder behave as on Windows",
        ),
        (
            54,
            include_str!("../windows/pipes.txt"),
            "Windows program: named pipes between threads and processes behave as on Windows",
        ),
        (
            55,
            include_str!("../windows/sehfault.txt"),
            "Windows program: CPU faults are exceptions with Windows' codes and parameters, and vectored handlers work",
        ),
        (
            61,
            include_str!("../windows/overlapped.txt"),
            "Windows program: overlapped I/O on named pipes and files behaves as on Windows",
        ),
        (
            62,
            include_str!("../windows/capture.txt"),
            "Windows program: std::process::Command captures a child's output and error streams",
        ),
        (
            63,
            include_str!("../windows/handlelist.txt"),
            "Windows program: a child started with a handle list inherits only those handles",
        ),
        (
            64,
            include_str!("../windows/sysext.txt"),
            "Windows program: system questions, interlocked lists, random numbers and COM start-up as on Windows",
        ),
        (
            65,
            include_str!("../windows/wsock.txt"),
            "Windows program: Winsock start-up and calls without a network behave as on Windows",
        ),
        (
            66,
            include_str!("../windows/sysui.txt"),
            "Windows program: winmm, version, imm32, setupapi, hid and user32 pointer, key and display calls behave as on Windows",
        ),
        (
            76,
            include_str!("../windows/dlls.txt"),
            "Windows program: DLL search order, forwarded exports, delay-loaded imports and module names as on Windows",
        ),
        (
            98,
            include_str!("../windows/dllmain.txt"),
            "Windows program: DllMain and TLS callbacks at thread and process ends, FreeLibrary, a refusing DllMain",
        ),
        (86, include_str!("../windows/completion.txt"), "Windows program: I/O completion ports behave as on Windows"),
        (
            87,
            include_str!("../windows/alertable.txt"),
            "Windows program: ReadFileEx, WriteFileEx and QueueUserAPC routines run in alertable waits as on Windows",
        ),
        (
            88,
            include_str!("../windows/pipecalls.txt"),
            "Windows program: CallNamedPipe, overlapped TransactNamedPipe and PIPE_NOWAIT behave as on Windows",
        ),
        (
            90,
            include_str!("../windows/cxx.txt"),
            "Windows program: C++ exceptions with the tables of __CxxFrameHandler3 and 4, and Rust panics, as on Windows",
        ),
        (
            93,
            include_str!("../windows/sehmore.txt"),
            "Windows program: x87 faults, privileged instructions, faults in DLL functions and noncontinuable exceptions",
        ),
        (
            95,
            include_str!("../windows/sehepilog.txt"),
            "Windows program: unwinding from every instruction of an epilog gives what Windows gives",
        ),
        (
            102,
            include_str!("../windows/names.txt"),
            "Windows program: names of handles, SearchPath, volumes, opened objects and the older thread pool",
        ),
    ];
    for (step, expected, check) in as_on_windows {
        if !owin[step].contains(expected) {
            println!("not as on Windows:\n{}", owin[step]);
        }
        r.check(check, owin[step].contains(expected));
    }
    r.check(
        "Windows program: a thread function that is no address ends the program only",
        owin[34].contains("starting a thread nowhere")
            && !owin[34].contains("still here")
            && owin[35].contains("alive"),
    );
    r.check(
        "Windows program: window classes and brushes from four threads",
        owin[36].contains("race: done, 4 threads") && owin[37].contains("alive"),
    );
    r.check(
        "Windows program: addresses at the end of memory are refused",
        owin[38].contains("badptr: done") && owin[39].contains("alive"),
    );
    r.check(
        "Windows program: forged thread pool handles and callbacks do no harm",
        owin[46].contains("callback nowhere: true")
            && owin[46].contains("pool forged done, work ran 1")
            && owin[47].contains("alive"),
    );
    let forged = [
        "forged port: 0 6",
        "bad address: 0 998 0 998",
        "the packet is still there: 1 ffff800000001000",
        "posts end: true 1450",
        "ports end: true 1450",
        "routines end: true 1450",
        "they run: 192",
        "no routine: 0 87",
        "overlapped nowhere: 0 998",
        "a routine nowhere",
    ];
    let refused = forged.iter().all(|line| owin[89].contains(line)) && !owin[89].contains("still here");
    if !refused {
        println!("forged ports: {}", owin[89]);
    }
    r.check("Windows program: forged completion ports and routines do no harm", refused && owin[90].contains("alive"));
    r.check(
        "Windows program: a forged list of DLL calls ends the program only",
        [99, 100].iter().all(|&s| owin[s].contains("chainforged: ") && !owin[s].contains("still here"))
            && owin[101].contains("alive"),
    );
    r.check(
        "Windows program: a TLS index that lies in the kernel's memory is refused",
        owin[103].contains("the thread local storage is broken") && owin[104].contains("alive"),
    );
    r.check(
        "Windows program: an exception nobody handles ends the program with its code",
        owin[52].contains("sehbad: raising")
            && !owin[52].contains("still here")
            && owin[52].contains("exit code -536866252") // 0xE0001234
            && owin[53].contains("alive"),
    );
    r.check(
        "Windows program: imports by ordinal come from the DLL's export table",
        owin[40].contains("dllordinal: add 42 counter 101"),
    );
    r.check(
        "Windows program: an image of 96 MiB more runs, with its DLL and threads (#84)",
        owin[42].contains("dll: add 42, counter 101 102") && owin[43].contains("threads 4: shared"),
    );
    r.check(
        "Windows program: an image over 256 MiB is refused with its reason (#84)",
        owin[44].contains("bigger than 256 MiB"),
    );
    r.check(
        "Windows program: DLLs are found beside the program first",
        owin[18].contains("dll: add 42, counter 101 102") && owin[19].contains("dllimport: add 42"),
    );
    r.check(
        "Windows program with Rust std and the MSVC runtime",
        owin[4].contains("sum 55, args [\"A\", \"B\"]")
            && owin[5].contains("HELLO.TXT is 18 bytes")
            && owin[6].contains("copied 18 bytes")
            && owin[7].contains("Hello from FAT32!")
            && owin[9].contains("threads 12: shared 71994000, joined 71994000, received 71994000")
            && owin[10].contains("dll: add 42, counter 101 102, greeting \"hello from a DLL\", missing null true")
            && owin[11].contains("dllimport: add 42")
            && owin[12].contains("dllrt: counter 101 102")
            && owin[13].contains("Answer = REG_DWORD    42 (0x2a)")
            && owin[14]
                .contains("reg: status 0 kind 0 Greeting=\"Hello Registry\" missing 2 blob 0 kind 3 [1, 2, 3, 4, 5]")
            && owin[14].contains("reg: subkeys [\"Sub One\", \"Sub Two\"]"),
    );
    r.check(
        "Windows program: PE loaded, kernel32 calls, files",
        owin[1].contains("Hello from a Windows program")
            && owin[1].contains("command line: win.exe one \"two three\"")
            && owin[1].contains("HELLO.TXT has 18 bytes: Hello from FAT32!")
            && owin[1].contains("exit code 7")
            && owin[2].contains("written by a Windows program"),
    );
    r.check(
        "Windows program: a forwarded export that names itself is not found, and the program goes on",
        owin[77].contains("loop: loaded error 127")
            && owin[77].contains("still works: 42")
            && owin[78].contains("alive"),
    );
    r.check(
        "Windows program: a DLL is found in a folder of the program's own PATH",
        owin[84].contains("not in the path: error 126") && owin[84].contains("in the path: loaded true plug2/late.dll"),
    );
    let broken = ["broken: error 193", "gone: true true", "other: 101 102", "partner alone: loaded 101 1001"];
    r.check(
        "Windows program: a DLL that fails to load takes the DLLs loaded for it along",
        broken.iter().all(|line| owin[85].contains(line)),
    );
    r.check(
        "Windows program: a stack overflow is an exception the program can handle, again and again, in every thread",
        (1..=3).all(|n| {
            owin[56].contains(&format!("overflow {n}: 1 code c00000fd reset true"))
                && owin[56].contains(&format!("overflow of a thread {n}: 1 code c00000fd reset true"))
        }) && owin[56].contains("sehstack: done"),
    );
    r.check(
        "Windows program: a C++ exception that leaves a noexcept function ends the program",
        [91, 92].iter().all(|&step: &usize| {
            owin[step].contains("noexcept: throwing")
                && !owin[step].contains("still here")
                && owin[step].contains("exit code -1073740791") // 0xC0000409
        }),
    );
    // QEMU without KVM never raises SSE faults: then no line has an exception
    let sse = include_str!("../windows/sehsse.txt");
    let none = sse.lines().filter(|line| line.starts_with("sse ")).all(|line| {
        let name = line.split(':').next().unwrap_or(line);
        owin[94].contains(&format!("{name}: 0 code 0 "))
    });
    r.check(
        "Windows program: SSE faults have Windows' codes (where the CPU raises them)",
        owin[94].contains(sse) || none && owin[94].contains("sehsse: done"),
    );
    r.check(
        "Windows program: a fault on a damaged stack ends the program only",
        owin[96].contains("sehbroken: illegal instruction")
            && !owin[96].contains("still here")
            && owin[96].contains("exit code 139")
            && owin[97].contains("alive"),
    );
    r.check(
        "Windows program: a CPU fault nobody handles still stops the program with exit code 139",
        owin[57].contains("sehunhandled: dividing")
            && owin[57].contains("program stopped: CPU exception 0")
            && !owin[57].contains("still here")
            && owin[57].contains("exit code 139")
            && owin[58].contains("alive"),
    );
    r.check(
        "Windows program: the unhandled exception filter sees a CPU fault",
        owin[59].contains("top filter: code c0000094")
            && !owin[59].contains("still here")
            && owin[60].contains("alive"),
    );
}
