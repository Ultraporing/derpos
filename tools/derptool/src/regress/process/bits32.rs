//! 32 bit programs on the demo stick.

use super::*;

/// 32 bit programs in compatibility mode (`elf32.rs`), and what they must not be able to do.
pub(super) fn bits32_steps() -> Vec<Step> {
    steps![
        "mount d0p1",
        "run x86.elf",
        "run x86.elf jump",
        "run x86.elf syscall",
        "run x86.elf fault",
        "run demo.elf int80",
        "run xlibc.elf",
        "run x86.elf tls",
        "run x86.elf",
        "run xbad.elf",
        "echo alive",
        "run demo.elf hostile",
        "run demo.elf badstack",
        "echo alive",
        "run demo.elf eatmem",
        "echo alive",
        "run xlibc.elf proc",
        "run xlibc.elf threads",
        "run xlibc.elf signals",
        "run zne16.exe",
        "run znegp.exe",
        "run zneks.exe",
        "run znebad.exe",
        "run zneimp.exe",
        "run zne16.exe",
        "echo alive",
        "mount d0p1 -w",
        "run znecrt.exe alpha beta",
        "run zneuaf.exe",
        "mount d0p1",
        "run xlibc.elf faults",
        "run zneint.exe",
        "run x86dyn.elf",
        "run xlibc.elf events",
        "mount d0p1 -w",
        "run z32.exe alpha beta",
        "run z32unk.exe",
        "run z32flt.exe",
        "run z32bad.exe",
        "run z32.exe",
        "run z32c.exe alpha",
        "mount d0p1",
        "run xlibc.elf sockets",
        "run z32dll.exe",
        "run z32no.exe",
        "run xlibc.elf maps",
        "run znefmt.exe",
        "run zneres.exe",
        "run znecode.exe",
        "echo alive",
        "run z32thr.exe",
        "run z32thf.exe",
        "run z32thr.exe",
        "run z32lst.exe",
        "run z32prk.exe",
        "run z32load.exe",
        "echo alive",
        "run z32flg.exe",
        "run z32seh.exe",
        "run z32eh.exe",
        "run z32eh.exe throw",
        "run z32eh.exe raise",
        "run z32eh.exe filter",
        "run z32eh.exe fault",
        "echo alive",
        "run z32sehl.exe",
        "run z32sehr.exe",
        "echo alive",
        "run z32eh.exe noncontinuable",
        "run zchild32.exe zchild64.exe",
        "run zchild64.exe zchild32.exe",
        "run zchild32.exe bad",
        "run zchild64.exe bad",
        "echo alive",
        "mount d0p1 -w",
        "run znersc.exe",
        "mount d0p1",
        "run xlibc.elf timers",
        "run z32net.exe",
    ]
}

pub(super) fn bits32_checks(r: &mut R, o: &Outs) {
    let works = |out: &str| {
        [
            "hello from 32 bit",
            "kernel pointer refused",
            "heap and mappings work",
            "vectors written",
            "registers kept",
            "thread storage kept",
            "exit code 7",
        ]
        .iter()
        .all(|w| out.contains(w))
    };
    r.check("32 bit program: system calls, preemption, exit code", works(&o[1]));
    let stopped = |out: &str, exception: &str| out.contains(exception) && !out.contains("NOT STOPPED");
    r.check("32 bit program cannot jump to 64 bit code", stopped(&o[2], "CPU exception 11"));
    r.check("32 bit program cannot use syscall", stopped(&o[3], "CPU exception 6"));
    r.check("32 bit program cannot read the kernel", stopped(&o[4], "CPU exception 14"));
    r.check("64 bit program using int 80h is stopped", stopped(&o[5], "CPU exception 128"));
    let libc = ["libc: hello 32 2.500", "libc: heap 1000 3145728", "libc: open -1 errno 2", "exit code 7"];
    r.check("32 bit program with a C library: printf, malloc, errno", libc.iter().all(|w| o[6].contains(w)));
    let files = ["libc: files ok size>0 1", "libc: time ok sleep ok", "libc: dir ok"];
    r.check("32 bit program: stat64, lseek, time, nanosleep and directories", files.iter().all(|w| o[6].contains(w)));
    let taken_back = o[7].contains("stack segment taken back") && o[7].contains("exit code 3");
    r.check("32 bit program: an emptied stack segment and event records", taken_back);
    r.check("32 bit programs run again afterwards", works(&o[8]) && o[10].contains("alive"));
    r.check("an interpreter with damaged headers is refused", o[9].contains("damaged interpreter"));
    r.check(
        "system calls with impossible arguments are refused",
        o[11].contains("bad thread storage refused") && o[11].contains("bad directory position refused"),
    );
    r.check(
        "memory of ended children comes back, and a program cannot take the last of it",
        o[14].contains("memory came back") && o[14].contains("refused in time") && o[15].contains("alive"),
    );
    r.check(
        "a signal without room on the stack ends the program only",
        o[12].contains("signal without a stack") && o[12].contains("exit code 139") && o[13].contains("alive"),
    );
    let proc = ["libc: fork ok", "libc: execd 2", "libc: exec ok", "exit code 7"];
    r.check("32 bit program: fork, vfork, waitpid, wait4 and execve", proc.iter().all(|w| o[16].contains(w)));
    let threads = ["libc: threads ok total 8000", "libc: clone ok", "exit code 7"];
    r.check(
        "32 bit program: pthreads with clone, thread local storage and futex",
        threads.iter().all(|w| o[17].contains(w)),
    );
    let signals = [
        "libc: frames ok",
        "libc: handler registers ok",
        "libc: sigreturn sanitised ok",
        "libc: sigmask ok",
        "libc: sigaltstack ok",
        "libc: signal arguments ok",
        "libc: forged frames ok",
        "libc: pthread_kill ok",
        "exit code 7",
    ];
    r.check(
        "32 bit program: signal frames, masks and tgkill, forged frames",
        signals.iter().all(|w| o[18].contains(w)),
    );
    let waits = ["libc: waitid ok", "libc: thread fork ok", "libc: execd 2", "libc: thread exec ok"];
    r.check("32 bit program: waitid, fork and execve from threads", waits.iter().all(|w| o[18].contains(w)));
    let faults = [
        "libc: faults 1 1 1 1",
        "libc: fatal faults 21 11 8",
        "libc: restart ok interrupt ok",
        "libc: sigsuspend ok sigchld ok",
        "exit code 7",
    ];
    r.check(
        "32 bit program: CPU faults as signals, SA_RESTART, rt_sigsuspend and SIGCHLD",
        faults.iter().all(|w| o[30].contains(w)),
    );
    let win16 = ["hello from 16 bit", "segments kept", "[NE16] a box from 16 bit", "exit code 7"];
    let works = |out: &str| win16.iter().all(|w| out.contains(w));
    r.check("16 bit program: segments, relocations, KERNEL and USER by ordinal, preemption", works(&o[19]));
    // a real CPU reports the limit as exception 13, QEMU does not check limits and faults on the page (14)
    let stopped = |out: &str, exception: &str| {
        out.contains("about to try") && out.contains(exception) && !out.contains("NOT STOPPED")
    };
    r.check(
        "16 bit program cannot reach beyond its segments or load a kernel selector",
        (stopped(&o[20], "CPU exception 13") || stopped(&o[20], "CPU exception 14"))
            && stopped(&o[21], "CPU exception 13")
            && stopped(&o[31], "int 80h outside the thunks"),
    );
    r.check(
        "16 bit program: a looping relocation chain and an unknown import are refused",
        o[22].contains("damaged NE file")
            && o[23].contains("does not provide")
            && !o[22].contains("NOT STOPPED")
            && works(&o[24])
            && o[25].contains("alive"),
    );
    let crt = ["alpha beta|", "sixteen bits read back", "memory works", "exit code 5"];
    r.check(
        "16 bit program: start-up code, command line, DOS files, global and local memory, imports by name",
        crt.iter().all(|w| o[27].contains(w)),
    );
    r.check(
        "16 bit program: a freed selector kept in ES faults the program, not the kernel",
        stopped(&o[28], "CPU exception 13") || stopped(&o[28], "CPU exception 14"),
    );
    let dynamic = ["x86ld: auxiliary vector and file mapping work", "x86dyn: the program runs", "exit code 7"];
    r.check("32 bit program with an interpreter: auxv, mmap2 of a file", dynamic.iter().all(|w| o[32].contains(w)));
    let events = ["libc: epoll eventfd ok", "libc: signalfd ok", "libc: timerfd ok", "exit code 7"];
    r.check("32 bit program: epoll, eventfd, signalfd and timerfd", events.iter().all(|w| o[33].contains(w)));
    let pe32 = [
        "hello from 32 bit Windows",
        "environment block ok",
        "file ok",
        "bad pointer refused",
        "z32.exe alpha beta",
        "exit code 7",
    ];
    r.check(
        "32 bit Windows program: imports, relocations, files, command line, exit",
        pe32.iter().all(|w| o[35].contains(w)),
    );
    r.check(
        "32 bit Windows program: a missing function, a fault and a broken file end it, the system goes on",
        o[36].contains("MessageBeep is not implemented")
            && o[37].contains("CPU exception 14")
            && o[38].contains("damaged PE file")
            && o[39].contains("file ok"),
    );
    // only a PC with Microsoft's compiler can build this one
    let built = [
        "c32: hello 42 2.500 1234567890123 alpha",
        "c32: heap 7 sorted 13579",
        "c32: file 10 line 123",
        "c32: gone 1",
        "c32: atexit ran",
        "c32: threads ok",
        "c32: registers ok",
        "c32: contexts ok",
        "exit code 7",
    ];
    r.check(
        "32 bit Windows program of Microsoft's compiler: static C runtime, stdio, heap, files, atexit",
        !crate::c32::available() || built.iter().all(|w| o[40].contains(w)),
    );
    let sockets = ["libc: tcp ok", "libc: udp ok", "libc: rights ok", "libc: direct ok", "exit code 7"];
    r.check(
        "32 bit program: sockets over loopback by socketcall and by number, sendmsg and recvmsg, passed descriptors",
        sockets.iter().all(|w| o[42].contains(w)),
    );
    let dlls = ["DllMain and TLS ok", "ordinal and forwarder ok", "GetProcAddress ok", "TLS slots ok", "exit code 7"];
    r.check(
        "32 bit Windows program with a DLL: exports, DllMain, thread local storage, GetProcAddress",
        dlls.iter().all(|w| o[43].contains(w)),
    );
    let timers = ["libc: env ok", "libc: root ok", "libc: timers ok", "libc: env handed on ok"];
    r.check(
        "32 bit program: environment, also across execv, alarm and setitimer",
        timers.iter().all(|w| o[77].contains(w)),
    );
    let winsock = ["c32net: start ok", "c32net: names ok", "c32net: sockets ok", "c32net: overlapped ok"];
    r.check(
        "32 bit Windows program: Winsock's 32 bit structures, imports by number, sockets over loopback",
        !crate::c32::available() || winsock.iter().all(|w| o[78].contains(w)),
    );
    let maps = ["libc: room ok", "libc: hint ok", "libc: noreplace ok", "libc: bad hints ok", "exit code 7"];
    r.check("32 bit program: mmap follows address hints", maps.iter().all(|w| o[45].contains(w)));
    r.check(
        "32 bit Windows program whose DllMain fails does not start",
        !o[44].contains("NOT STOPPED") && o[44].contains("exit code -1073741502"),
    );
    let formats = [
        "-2 65535 -100000 DEADBEEF z [ab  ] [-0007] % .|",
        "3+4|",
        "abcd|",
        "sixteen|",
        "six|",
        "resources ok",
        "exit code 6",
    ];
    r.check("16 bit program: wsprintf, string and menu resources", formats.iter().all(|w| o[46].contains(w)));
    r.check(
        "16 bit program: bad and excess resources are left out, wsprintf cannot write into code",
        o[47].contains("bad resources left out")
            && o[47].contains("exit code 6")
            && o[48].contains("about to try")
            && !o[48].contains("NOT STOPPED")
            && o[49].contains("alive"),
    );
    let threads = [
        "threads, waits and critical section ok",
        "suspended thread and ExitThread ok",
        "DllMain and TLS callbacks of threads ok",
        "DisableThreadLibraryCalls ok",
        "bad waits refused",
        "process detach ok",
        "exit code 7",
    ];
    r.check(
        "32 bit Windows program with threads: waits, critical sections, thread local storage, DllMain",
        threads.iter().all(|w| o[50].contains(w)),
    );
    r.check(
        "32 bit Windows program whose thread faults ends as a whole, the system goes on",
        o[51].contains("CPU exception 14") && threads.iter().all(|w| o[52].contains(w)),
    );
    r.check(
        "32 bit Windows program: the end of its last thread ends the process with the DLL detach calls",
        o[53].matches("process detach ok").count() == 1 && o[53].contains("exit code 7"),
    );
    let stopped = ["process detach ok", "other threads stopped", "orphaned section taken", "exit code 7"];
    r.check(
        "32 bit Windows program: the other threads stop before the DLL detach calls, their sections do not hang it",
        stopped.iter().all(|w| o[54].contains(w)),
    );
    let loads = [
        "dependency attach",
        "plugin attach",
        "loaded, older thread has its data",
        "thread notifications ok",
        "still loaded",
        "plugin detach",
        "dependency detach",
        "freed",
        "loaded and freed 200 times",
        "bad libraries refused",
        "forwarder loaded its DLL",
        // the one still loaded at the end hears of the end of the process
        "plugin detach",
        "dependency detach",
        "exit code 7",
    ];
    let mut rest = o[55].as_str();
    let in_order = loads.iter().all(|w| rest.split_once(w).map(|(_, after)| rest = after).is_some());
    r.check(
        "32 bit Windows program: LoadLibrary, GetProcAddress and FreeLibrary with DllMain and thread local storage",
        in_order && o[56].contains("alive"),
    );
    let flags = [
        "load flags ok",
        "references and pin ok",
        "no memory among the DLLs",
        "GetProcAddress needs no loader lock",
        "exit code 7",
    ];
    r.check(
        "32 bit Windows program: LoadLibraryEx flags, GetModuleHandleEx, VirtualAlloc among DLLs, GetProcAddress",
        flags.iter().all(|w| o[57].contains(w)),
    );
    let handlers = ["raised exception handled", "fault handled", "unwound", "exit code -536870903"];
    r.check(
        "32 bit Windows program: handlers at fs:[0], RaiseException, a fault, RtlUnwind, an unhandled exception",
        handlers.iter().all(|w| o[58].contains(w)) && !o[58].contains("NOT STOPPED"),
    );
    let exceptions = [
        "c32eh: raise 1 finally 11 continue 1",
        "c32eh: faults c0000005 c0000094 80000003 c0000005",
        "c32eh: repaired 1",
        "c32eh: vectored 1 1",
        "c32eh: c++ 5",
        "c32eh: destructors 21",
        "c32eh: threads 3",
        "c32eh: left DllMain 4",
        "exit code 7",
    ];
    r.check(
        "32 bit Windows program of Microsoft's compiler: __try, CPU faults, filters, C++ exceptions, threads",
        !crate::c32::available() || exceptions.iter().all(|w| o[59].contains(w)),
    );
    r.check(
        "32 bit Windows program of Microsoft's compiler: unhandled exceptions end only that program",
        !crate::c32::available()
            || o[60].contains("exit code 3")
                && o[61].contains("exit code -536870907")
                && o[61].contains("Windows exception 0xe0000005: not handled")
                && o[61].contains("plugin attach")
                && !o[61].contains("plugin detach")
                && o[62].contains("filter saw e0000005")
                && o[62].contains("exit code -536870907")
                && o[63].contains("CPU exception 14")
                && (60..64).all(|i| !o[i].contains("NOT STOPPED"))
                && o[64].contains("alive"),
    );
    r.check(
        "32 bit Windows program: a looping list of handlers and a handler that raises again and again end it only",
        o[65].contains("Windows exception 0xe0000009: not handled")
            && o[65].contains("exit code -536870903")
            && o[66].contains("CPU exception 14")
            && o[67].contains("alive"),
    );
    r.check(
        "32 bit Windows program: a filter cannot go on behind a noncontinuable exception",
        !crate::c32::available() || o[68].contains("exit code -1073741787") && !o[68].contains("NOT STOPPED"),
    );
    children_checks(r, o);
    win16_checks(r, o);
}

/// `userland/windows/children` prints the same on Windows, except that there is no limit and nobody ends the child
/// that is left suspended.
fn children_checks(r: &mut R, o: &Outs) {
    let children = [
        "exit codes: 0 42",
        "wide: 1 6",
        "redirect: through the pipes 3",
        "inherit yes: 0 [used]",
        "inherit not marked: 1 []",
        "inherit not asked: 1 []",
        "inherit duplicate: 0 [used]",
        "inherit file: 0",
        "no handles: 0 [none",
        "terminate: 258 259 1 9",
        "suspended: 258 1 5",
        "refused: 87 2 6 6",
        "limit: kept",
        "other size: 17",
        "orphan: 0",
        "children: done",
        "exit code 7",
    ];
    let all = |out: &str| children.iter().all(|w| out.contains(w)) && out.matches("through the pipes 3").count() == 2;
    r.check(
        "32 bit Windows program with children: CreateProcess, pipes, inherited handles, TerminateProcess, the limit",
        all(&o[69]),
    );
    r.check("Windows programs start each other across 32 and 64 bit", all(&o[70]));
    let refused = |out: &str| {
        let words = ["bad pointers: 0 0 0 0 0 0 0 0", "other process: 0 5 0 5 0 6", "exit code 7"];
        words.iter().all(|w| out.contains(w))
    };
    r.check(
        "Windows programs: bad pointers to CreateProcess and CreatePipe and handles of other processes are refused",
        refused(&o[71]) && refused(&o[72]) && o[73].contains("alive"),
    );
}

fn win16_checks(r: &mut R, o: &Outs) {
    let loaded = ["rcdata says hi|", "named type too|", "FILE|", "loaded ok", "exit code 8"];
    r.check(
        "16 bit program: loaded resources, file functions and accelerator tables",
        loaded.iter().all(|w| o[75].contains(w)) && o[75].matches("rcdata says hi|").count() == 2,
    );
}
