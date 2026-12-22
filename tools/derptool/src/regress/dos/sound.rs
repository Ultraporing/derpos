//! DOS programs that make sound: the audio stream is recorded and measured.

use super::*;

pub fn g_dos_sound(r: &mut R) {
    let t20 = r.work.join("t20.com");
    let _ = fs::write(&t20, T20);
    let image = r.work.join("dos-sound.img");
    let _ = fs::remove_file(&image);
    let t22 = r.work.join("t22.com");
    let _ = fs::write(&t22, T22);
    let t23 = r.work.join("t23s.com");
    let t27 = r.work.join("t27.com");
    let _ = fs::write(&t27, T27);
    let _ = fs::write(&t23, T23);
    r.tool_ok(
        "mkdisk",
        &[
            s_(&image),
            format!("T20.COM={}", t20.display()),
            format!("T22.COM={}", t22.display()),
            format!("T27.COM={}", t27.display()),
            format!("T23.COM={}", t23.display()),
        ],
    );
    let wav = r.work.join("out.wav");
    let _ = fs::remove_file(&wav);
    let mut extra = r.ide("dos-sound.img", false);
    extra.extend(sv![
        "-cpu",
        "max",
        "-audiodev",
        format!("wav,id=snd0,path={}", wav.display()),
        "-device",
        "intel-hda",
        "-device",
        "hda-output,audiodev=snd0"
    ]);
    let o = r.boot(extra.clone(), steps!["virt", "mount d0p1", "dos T20.COM"]);
    let skip = !o[0].contains("nested paging: yes");
    let m = if wav.exists() { measure_first(&wav) } else { None };
    let seen = m.map(|m| format!(" ({:.0} Hz, {:.2} s)", m.0, m.1)).unwrap_or(String::from(" (0 Hz, 0 s)"));
    r.check(
        &format!("DOS: the PC speaker plays a 1000 Hz tone through the audio stream{seen}"),
        skip || m.map(|m| (m.0 - 1000.0).abs() < 100.0 && m.1 > 0.3 && m.1 < 0.8).unwrap_or(false),
    );
    let _ = fs::remove_file(&wav);
    let extra_sb = extra.clone();
    let o = r.boot(extra, steps!["virt", "mount d0p1", "dos T22.COM"]);
    let skip = !o[0].contains("nested paging: yes");
    let m = if wav.exists() { measure_first(&wav) } else { None };
    let seen = m.map(|m| format!(" ({:.0} Hz, {:.2} s)", m.0, m.1)).unwrap_or(String::from(" (0 Hz, 0 s)"));
    r.check(
        &format!("DOS: an AdLib channel plays a 1000 Hz tone through the audio stream{seen}"),
        skip || m.map(|m| (m.0 - 1000.0).abs() < 100.0 && m.1 > 0.3 && m.1 < 0.9).unwrap_or(false),
    );
    let _ = fs::remove_file(&wav);
    let o = r.boot(extra_sb.clone(), steps!["virt", "mount d0p1", "dos T27.COM"]);
    let skip = !o[0].contains("nested paging: yes");
    let m = if wav.exists() { measure_first(&wav) } else { None };
    let seen = m.map(|m| format!(" ({:.0} Hz, {:.2} s)", m.0, m.1)).unwrap_or(String::from(" (0 Hz, 0 s)"));
    r.check(
        &format!("DOS: the AdLib rhythm section plays a 1000 Hz tom-tom{seen}"),
        skip || o[2].contains("exit code 27") && m.map(|m| (m.0 - 1000.0).abs() < 100.0 && m.1 > 0.3).unwrap_or(false),
    );
    let _ = fs::remove_file(&wav);
    let o = r.boot(extra_sb, steps!["virt", "mount d0p1", "dos T23.COM"]);
    let skip = !o[0].contains("nested paging: yes");
    let m = if wav.exists() { measure_first(&wav) } else { None };
    r.check(
        "DOS: a Sound Blaster DMA block is played through the audio stream",
        skip || (o[2].contains("exit code 5") && m.is_some_and(|m| m.2 > 1000)),
    );
}
