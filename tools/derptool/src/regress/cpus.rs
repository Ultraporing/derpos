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
            &["cmd:cpuinfo", "cmd:selftest", "expect:selftest:", "cmd:echo done"],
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
    }
}
