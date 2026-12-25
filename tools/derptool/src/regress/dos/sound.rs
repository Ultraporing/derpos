//! DOS programs that make sound: the audio stream is recorded and measured.

use super::sb_programs::*;
use super::*;

/// `out 224h, 34h / out 225h, 0` and the same for 35h: the mixer's FM volume off, in front of the AdLib test.
const MUTE_FM: &[u8] = b"\xBA\x24\x02\xB0\x34\xEE\x42\xB0\x00\xEE\x4A\xB0\x35\xEE\x42\xB0\x00\xEE";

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
    let t41 = r.work.join("t41.com");
    let _ = fs::write(&t41, T41);
    let t42 = r.work.join("t42.com");
    let _ = fs::write(&t42, T42);
    let t46 = r.work.join("t46.com");
    let _ = fs::write(&t46, T46);
    let t45 = r.work.join("t45.com");
    let _ = fs::write(&t45, T45);
    let t43 = r.work.join("t43.com");
    let _ = fs::write(&t43, [MUTE_FM, T22].concat());
    r.tool_ok(
        "mkdisk",
        &[
            s_(&image),
            format!("T20.COM={}", t20.display()),
            format!("T22.COM={}", t22.display()),
            format!("T27.COM={}", t27.display()),
            format!("T23.COM={}", t23.display()),
            format!("T41.COM={}", t41.display()),
            format!("T42.COM={}", t42.display()),
            format!("T43.COM={}", t43.display()),
            format!("T45.COM={}", t45.display()),
            format!("T46.COM={}", t46.display()),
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
    let o = r.boot(extra_sb.clone(), steps!["virt", "mount d0p1", "dos T23.COM"]);
    let skip = !o[0].contains("nested paging: yes");
    let m = if wav.exists() { measure_first(&wav) } else { None };
    r.check(
        "DOS: a Sound Blaster DMA block is played through the audio stream",
        skip || (o[2].contains("exit code 5") && m.is_some_and(|m| m.2 > 1000)),
    );
    let _ = fs::remove_file(&wav);
    let o = r.boot(extra_sb.clone(), steps!["virt", "mount d0p1", "dos T41.COM"]);
    let skip = !o[0].contains("nested paging: yes");
    let m = if wav.exists() { measure_first(&wav) } else { None };
    let seen = m.map(|m| format!(" ({:.0} Hz, {:.2} s)", m.0, m.1)).unwrap_or(String::from(" (0 Hz, 0 s)"));
    r.check(
        &format!("DOS: Sound Blaster ADPCM of 4, 2.6 and 2 bits plays a 1000 Hz square wave{seen}"),
        skip || o[2].contains("exit code 41") && m.is_some_and(|m| (m.0 - 1000.0).abs() < 120.0 && m.1 > 1.2),
    );
    let _ = fs::remove_file(&wav);
    let o = r.boot(extra_sb.clone(), steps!["virt", "mount d0p1", "dos T43.COM"]);
    let skip = !o[0].contains("nested paging: yes");
    r.check(
        "DOS: the mixer's FM volume silences the AdLib",
        skip || o[2].contains("dos T43.COM") && wav.exists() && measure_first(&wav).is_none(),
    );
    let _ = fs::remove_file(&wav);
    let o = r.boot(extra_sb.clone(), steps!["virt", "mount d0p1", "dos T45.COM"]);
    let skip = !o[0].contains("nested paging: yes");
    let m = if wav.exists() { measure_first(&wav) } else { None };
    let seen = m.map(|m| format!(" ({:.0} Hz, {:.2} s)", m.0, m.1)).unwrap_or(String::from(" (0 Hz, 0 s)"));
    // two notes of about 0.44 s back to back: one path alone would be half as long
    r.check(
        &format!("DOS: the MIDI port plays notes through the MPU-401 and the DSP{seen}"),
        skip || o[2].contains("exit code 45")
            && m.is_some_and(|m| (m.0 - 988.0).abs() < 60.0 && m.1 > 0.7 && m.1 < 1.5),
    );
    let _ = fs::remove_file(&wav);
    let o = r.boot(extra_sb, steps!["virt", "mount d0p1", "dos T46.COM"]);
    let skip = !o[0].contains("nested paging: yes");
    let m = if wav.exists() { measure_first(&wav) } else { None };
    let seen = m.map(|m| format!(" ({:.0} Hz, {:.2} s)", m.0, m.1)).unwrap_or(String::from(" (0 Hz, 0 s)"));
    // 880 Hz (the bend is reset), held by the pedal for about 0.44 s through "all notes off", ended by CC121
    r.check(
        &format!("DOS: MIDI controllers: pedal, all notes off, reset, and each port its own messages{seen}"),
        skip || o[2].contains("exit code 46")
            && m.is_some_and(|m| (m.0 - 880.0).abs() < 40.0 && m.1 > 0.35 && m.1 < 0.75),
    );
    // a codec with a microphone input whose "none" backend delivers silence
    let mut extra = r.ide("dos-sound.img", false);
    extra.extend(sv!["-cpu", "max", "-audiodev", "none,id=snd0", "-device", "intel-hda"]);
    extra.extend(sv!["-device", "hda-duplex,audiodev=snd0"]);
    let o = r.boot(extra, steps!["virt", "mount d0p1", "dos -m T42.COM", "dos T42.COM"]);
    let skip = !o[0].contains("nested paging: yes");
    r.check(
        "DOS: the Sound Blaster records from the microphone with `dos -m`",
        skip || o[2].contains("RECORDING from the microphone")
            && o[2].contains("recording stopped")
            && o[2].contains("exit code 42"),
    );
    r.check(
        "DOS: without `dos -m` the Sound Blaster records silence and opens no microphone",
        skip || o[3].contains("exit code 42") && !o[3].contains("RECORDING"),
    );
}
