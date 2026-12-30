//! sound

use super::*;

pub fn g_sound(r: &mut R) {
    // the HDA card records into a WAV file; the pitch and length are measured
    let sound_boot = |r: &R, steps: Vec<Step>| -> (Outs, Option<(f64, f64, i32)>) {
        let wav = r.work.join("out.wav");
        let _ = fs::remove_file(&wav);
        let mut extra = sv![
            "-audiodev",
            format!("wav,id=snd0,path={}", wav.display()),
            "-device",
            "intel-hda",
            "-device",
            "hda-output,audiodev=snd0"
        ];
        extra.extend(r.u());
        let o = r.boot(extra, steps);
        let m = if wav.exists() { measure(&wav) } else { None };
        (o, m)
    };
    let fmt = |m: &Option<(f64, f64, i32)>| m.map(|m| format!(" ({:.0} Hz, {:.2} s)", m.0, m.1)).unwrap_or_default();
    let (o, m) = sound_boot(r, steps!["sound", "beep 1000 300", "beep 5 5"]);
    r.check("sound card found", o[0].contains("HDA codec") && o[0].contains("output"));
    r.check(
        &format!("beep: 1000 Hz for 0.3 s{}", fmt(&m)),
        m.map(|m| (m.0 - 1000.0).abs() < 60.0 && (m.1 - 0.3).abs() < 0.08 && m.2 > 6000).unwrap_or(false),
    );
    let (so, m) = sound_boot(r, steps!["streamtone 1000 400", "irq"]);
    r.check("sound: played buffers raise the completion interrupt", named_count(&so[1], "hda") > 0);
    let m = measure_first(&r.work.join("out.wav")).or(m);
    r.check(
        &format!("audio stream: 1000 Hz for 0.4 s through the ring buffer{}", fmt(&m)),
        so[0].lines().all(|l| !l.contains("streamtone:"))
            && m.map(|m| (m.0 - 1000.0).abs() < 80.0 && m.1 > 0.35 && m.1 < 0.6 && m.2 > 6000).unwrap_or(false),
    );
    r.check("bad beep arguments are reported", o[2].contains("usage: beep"));
    let (o, m) = sound_boot(r, steps!["mount d0p1", "play tone.wav", "play missing.wav"]);
    r.check(
        &format!("play: WAV file (22.05 kHz mono) at 800 Hz for 0.4 s{}", fmt(&m)),
        m.map(|m| (m.0 - 800.0).abs() < 60.0 && (m.1 - 0.4).abs() < 0.1).unwrap_or(false),
    );
    r.check("missing sound file is reported", o[2].contains("play: "));
    // a codec with a microphone input: QEMU's "none" backend delivers silence at the real rate
    let mut extra = sv!["-audiodev", "none,id=snd0", "-device", "intel-hda", "-device", "hda-duplex,audiodev=snd0"];
    extra.extend(r.u());
    let o = r.boot(extra, steps!["sound", "mount d0p1 -w", "record rec.wav 1", "record rec.wav 99"]);
    r.check("sound: duplex codec lists an input", o[0].contains("in:  line-in"));
    r.check(
        "record: 1 s from the microphone into a WAV file",
        o[2].contains("RECORDING") && o[2].contains("recording stopped") && o[2].contains("rec.wav: 48000 frames"),
    );
    r.check("bad record arguments are reported", o[3].contains("usage: record"));
    // a Windows program plays through winmm: three buffers of 0.2 s are heard, the two held back by a reset are not
    let (o, m) = sound_boot(r, steps!["mount d0p1", "run winstd.exe wave"]);
    // the first sound: two buffers back to back; then the pause, and one more buffer after it
    let first = measure_first(&r.work.join("out.wav")).or(m);
    let expected = include_str!("windows/wave.txt");
    r.check(
        "winmm: buffers are done by event and callback, pause and reset",
        expected.lines().all(|l| o[1].contains(l)),
    );
    r.check(
        &format!("winmm: a Windows program's 1000 Hz sound reaches the card{}", fmt(&first)),
        first.map(|m| (m.0 - 1000.0).abs() < 80.0 && m.1 > 0.35 && m.1 < 0.5 && m.2 > 6000).unwrap_or(false),
    );
    let (o, _) = sound_boot(r, steps!["mount d0p1 -w", "run winstd.exe waveplay"]);
    let expected = include_str!("windows/waveplay.txt");
    let said = expected.lines().all(|line| o[1].contains(line));
    if !said {
        println!("waveplay: {}", o[1]);
    }
    r.check("winmm: loops of buffers, thread messages and PlaySound", said);
    let heard = measure_each(&r.work.join("out.wav"));
    // in this order: the loop of 4 x 0.2 s, PlaySound of memory, a file twice, a resource and a looped sound
    let wanted = [(1000.0, 0.8), (500.0, 0.3), (1500.0, 0.3), (1500.0, 0.3), (2000.0, 0.3), (750.0, 0.5)];
    let mut rest = heard.iter();
    let found = wanted.iter().enumerate().all(|(i, &(hz, secs))| {
        // the looped sound plays until it is stopped: its length depends on the program's timer
        let slack = if i == wanted.len() - 1 { 0.25 } else { 0.08 };
        rest.any(|s| (s.0 - hz).abs() < hz * 0.08 && (s.1 - secs).abs() < slack)
    });
    let shown: Vec<String> = heard.iter().map(|s| format!("{:.0} Hz {:.2} s", s.0, s.1)).collect();
    if !found {
        println!("waveplay sounds: {shown:?}");
    }
    r.check("winmm: looped buffers and PlaySound are heard with their pitch and length (N Hz, N s)", found);
    // DirectSound, a 64 and a 32 bit program: the same four sounds, the last one at half the amplitude
    for (bits, program) in [(64, "dstest.exe"), (32, "dstest32.exe")] {
        let (o, _) = sound_boot(r, steps!["mount d0p1", format!("run {program}")]);
        let expected = include_str!("windows/dsound.txt");
        let said = expected.lines().all(|line| o[1].contains(line)) && !o[1].contains("FAIL");
        if !said {
            println!("{program}: {}", o[1]);
        }
        r.check(&format!("dsound: buffers, positions and refused arguments ({bits}-bit)"), said);
        let heard = measure_each(&r.work.join("out.wav"));
        let wanted = [(1000.0, 0.4, 12000), (500.0, 0.55, 12000), (2000.0, 0.2, 12000), (1500.0, 0.3, 6144)];
        let found = heard.len() == wanted.len()
            && wanted.iter().zip(&heard).enumerate().all(|(i, (&(hz, secs, peak), s))| {
                // the looped sound plays until it is stopped: its length depends on the program's timer
                let slack = if i == 1 { 0.25 } else { 0.08 };
                (s.0 - hz).abs() < hz * 0.08 && (s.1 - secs).abs() < slack && (s.2 - peak).abs() < peak / 8
            });
        if !found {
            println!("{program} sounds: {heard:?}");
        }
        r.check(&format!("dsound: the sounds are heard with pitch, length and volume ({bits}-bit) (N Hz, N s)"), found);
    }
}
