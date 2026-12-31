//! cpu-models: an old processor without XSAVE and a new one; the kernel's own tests pass and `cpuinfo` names what
//! each has.

use super::*;

pub fn g_cpu_models(r: &mut R) {
    for (sub, model, saved, used) in [
        ("old", "core2duo", "SSE2 (FXSAVE)", "used by DerpOS: none"),
        ("new", "max", "SSE2, AVX, AVX2 (XSAVE)", "CRC folding (PCLMULQDQ)"),
    ] {
        let (ok, out) = r.gui_with(
            sub,
            None,
            &["--cpu", model],
            &["cmd:cpuinfo", "cmd:power", "cmd:selftest", "expect:selftest:", "cmd:echo done"],
        );
        r.check(
            &format!("cpu {model}: cpuinfo names what is saved and used"),
            ok && out.contains(&format!("saved for programs: {saved}")) && out.contains(used),
        );
        let passed = out.lines().any(|l| {
            let mut words = l.trim().strip_prefix("selftest: ").unwrap_or("").split(' ');
            let (done, all) = (words.next(), words.nth(1));
            done.is_some() && done == all
        });
        r.check(&format!("cpu {model}: the self tests pass"), ok && passed);
        // QEMU is a hypervisor: the profile is kept, and no register is touched
        let told = ["profile: balanced, turbo/boost: on", "frequency control: none (running under a hypervisor"];
        let told = told.iter().chain(&["temperature: not reported here", "power draw: not reported here"]);
        r.check(
            &format!("cpu {model}: power says what a virtual machine offers"),
            ok && told.clone().all(|t| out.contains(t)),
        );
    }
}

/// cpu-isa: a Linux and a Windows program execute every instruction set extension their processor names and check the
/// state behind them (`hello-std isa`, `hello-winstd isa`): on QEMU's `max` with two processors, on one without them,
/// and, where BOCHS_DIR names a Bochs, on its Sapphire Rapids (AVX-512, WAITPKG, which QEMU's emulator lacks).
pub fn g_cpu_isa(r: &mut R) {
    for (model, cpus) in [("max", "2"), ("core2duo", "2")] {
        let mut extra = r.u();
        extra.extend(sv!["-cpu", model, "-smp", cpus]);
        let o = r.boot(extra, steps!["mount d0p1", "run musl.elf isa", "run WINSTD.EXE isa", "echo alive"]);
        let linux = o[1].contains("isa: done, 0 failed")
            && o[1].contains("isa: rdpmc refused true")
            && [
                "signal handler starts with initial registers",
                "signal frame holds the permitted state",
                "software counters",
                "breakpoints count",
                "breakpoint on another thread",
                "breakpoint raises SIGTRAP",
                "hardware counter or none",
                "perf refuses",
                "own switches not counted",
                "events removed on exec",
            ]
            .iter()
            .all(|line| o[1].contains(&format!("isa: {line} true")));
        let context = ["extended state in exceptions", "debug registers", "breakpoint behind mov ss"];
        let context = context.iter().chain(&["segments and alignment flag", "suspended thread's registers"]);
        let stopped = [
            "suspended in a wait",
            "context before the first instruction",
            "context set in a wait",
            "own context and refused ones",
            "left suspended",
        ];
        let context = context.chain(&stopped);
        let windows = context.clone().all(|line| o[2].contains(&format!("isa: {line} true")))
            && ["features told true", "xstate features true", "optional features true"]
                .iter()
                .all(|line| o[2].contains(&format!("isa: {line}")));
        let state = if model == "max" {
            ["gs base per thread true", "gs base after fork true", "pkey_mprotect true", "pkru per thread true"]
                .iter()
                .all(|line| o[1].contains(&format!("isa: {line}")))
                && o[1].contains("isa: kernel copies with keys denied true")
                && o[2].contains("isa: fs base per thread true")
        } else {
            o[1].contains("isa: fsgsbase absent true")
        };
        r.check(&format!("isa {model}: a Linux program runs every extension it is told of"), linux);
        r.check(&format!("isa {model}: a Windows program is told the truth"), windows && o[3].contains("alive"));
        r.check(&format!("isa {model}: segment bases and protection keys behave"), state);
        if !(linux && windows && state) {
            r.say(format!("isa {model}: {:?} {:?}", o[1], o[2]));
        }
    }
    bochs_isa(r);
    power_files(r);
}

/// A Linux program reads the power files of `/sys` and sets the profile there; `power` and `settings` show it.
fn power_files(r: &mut R) {
    let mut extra = r.u();
    extra.extend(sv!["-smp", "2"]);
    let o = r.boot(
        extra,
        steps![
            "mount d0p1",
            "run musl.elf power",
            "power",
            "power performance",
            "settings get power.profile",
            "power boost sideways",
        ],
    );
    let program = ["cpus online 0-1", "idle state C1", "idled true", "no cpufreq true", "profile written true"];
    let ok = program
        .iter()
        .chain(&["bad value refused true", "cpu MHz true"])
        .all(|line| o[1].contains(&format!("power: {line}")));
    r.check("power: a Linux program reads /sys and sets the profile there", ok);
    let shell = o[2].contains("profile: powersave") && o[4].contains("performance") && o[5].contains("usage: power");
    r.check("power: the command and the settings follow and set the profile", shell);
    if !(ok && shell) {
        r.say(format!("power: {:?} {:?} {:?} {:?}", &o[1], &o[2], &o[4], &o[5]));
    }
}

const POWER_BOCHS: &str = "power sapphire_rapids (Bochs): probing a processor without a hypervisor does no harm";

/// Without a Bochs the check passes and says that it did not run.
fn bochs_isa(r: &mut R) {
    let name = "isa sapphire_rapids (Bochs): AVX-512 and WAITPKG run, state survives";
    let Some(dir) = crate::bochs::dir() else {
        r.say("cpu-isa: no BOCHS_DIR, the Sapphire Rapids run is left out".into());
        r.check(name, true);
        r.check(POWER_BOCHS, true);
        return;
    };
    let efi = r.build.join("esp").join("EFI").join("BOOT").join("BOOTX64.EFI");
    let disk = r.work.join("user.img");
    let work = r.work.join("bochs");
    let _ = std::fs::create_dir_all(&work);
    let out = match crate::bochs::Bochs::start(&dir, &work, &efi, Some(&disk), "sapphire_rapids", 1) {
        Ok(mut bochs) => bochs.cmd("mount d0p1") + &bochs.cmd("run musl.elf isa") + &bochs.cmd("power"),
        Err(e) => e,
    };
    // QEMU's emulator does not check alignment, Bochs does
    let aligned = out.contains("alignment check true");
    // Bochs 3.1 raises #GP for MOVDIRI, which needs nothing of the system
    let ok =
        aligned && out.contains(" avx512f ") && out.contains(" waitpkg ") && out.contains("gs base per thread true");
    let rest = out.lines().filter(|l| l.contains(" FAIL ")).all(|l| l.contains("movdiri"));
    r.check(name, ok && rest);
    // no hypervisor here: the registers are probed for real, and missing or zero ones are left alone
    r.check(POWER_BOCHS, out.contains("profile: balanced") && out.contains("temperature:") && out.contains("CPU 0:"));
    if !(ok && rest) {
        r.say(format!("isa bochs: {out:?}"));
    }
}
