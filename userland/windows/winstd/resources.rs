// The menu and dialog resources of the test program, written as a .res file that the linker takes like rc.exe's.
// (Included by build.rs; a source archive needs no resource compiler for it.)

/// `RT_MENU` 5: one popup "Context" with two items. `RT_DIALOG` 6: an edit field, a check box, a number, OK, Cancel.
/// `RT_ACCELERATOR` 7 and `RT_DIALOG` 8 are for the keyboard (keys.rs).
fn write_resources(to: &Path) {
    let mut res = Vec::new();
    // the empty entry that marks a 32 bit resource file
    entry(&mut res, 0, 0, &[]);
    let mut menu = words(&[0, 0, 0x90]);
    menu.extend(text("&Context"));
    menu.extend(words(&[0, 501]));
    menu.extend(text("First thing"));
    menu.extend(words(&[0x80, 502]));
    menu.extend(text("Second thing"));
    entry(&mut res, 4, 5, &menu);
    // DLGTEMPLATE: style, extended style, controls, x, y, width, height, menu, class, title, font
    let style: u32 = 0x8000_0000 | 0x00C0_0000 | 0x0008_0000 | 0x80 | 0x40;
    let mut dialog = dwords(&[style, 0]);
    dialog.extend(words(&[5, 0, 0, 150, 90, 0, 0]));
    dialog.extend(text("A dialog from a resource"));
    dialog.extend(words(&[8]));
    dialog.extend(text("MS Shell Dlg"));
    let controls: [(u32, [u16; 4], u16, u16, &str); 5] = [
        (0x0081_0000, [10, 10, 90, 14], 10, 0x81, ""),
        (0x0003, [10, 30, 90, 12], 11, 0x80, "Fast"),
        (0, [110, 12, 30, 10], 12, 0x82, "0"),
        (0x0001, [20, 65, 45, 14], 1, 0x80, "OK"),
        (0, [80, 65, 45, 14], 2, 0x80, "Cancel"),
    ];
    for (style, place, id, class, label) in controls {
        while dialog.len() % 4 != 0 {
            dialog.push(0);
        }
        dialog.extend(dwords(&[style | 0x5000_0000, 0]));
        dialog.extend(words(&place));
        dialog.extend(words(&[id, 0xFFFF, class]));
        dialog.extend(text(label));
        dialog.extend(words(&[0]));
    }
    entry(&mut res, 5, 6, &dialog);
    entry(&mut res, 9, 7, &accelerators());
    entry(&mut res, 5, 8, &key_dialog());
    wave_entry(&mut res, 9, &wave_file());
    std::fs::write(to, res).expect("cannot write the resources");
}

/// Ctrl+R is command 107 (FVIRTKEY and FCONTROL, the end mark).
fn accelerators() -> Vec<u8> {
    words(&[0x80 | 0x09, b'R' as u16, 107, 0])
}

/// A label and its edit field, a check box, a group of two radio buttons and the buttons, with tab stops, groups and
/// mnemonics.
fn key_dialog() -> Vec<u8> {
    const TABSTOP: u32 = 0x1_0000;
    const GROUP: u32 = 0x2_0000;
    let style: u32 = 0x8000_0000 | 0x00C0_0000 | 0x0008_0000 | 0x80;
    let mut dialog = dwords(&[style, 0]);
    dialog.extend(words(&[9, 0, 0, 150, 90, 0, 0]));
    dialog.extend(text("Keyboard dialog"));
    let controls: [(u32, [u16; 4], u16, u16, &str); 9] = [
        (0, [8, 10, 30, 10], 9, 0x82, "&Name:"),
        (0x0080_0000 | GROUP | TABSTOP, [45, 8, 90, 14], 10, 0x81, ""),
        (GROUP | TABSTOP | 0x0003, [8, 28, 60, 12], 11, 0x80, "&Fast"),
        (GROUP | TABSTOP | 0x0009, [8, 44, 50, 12], 21, 0x80, "&Left"),
        (0x0009, [62, 44, 50, 12], 22, 0x80, "&Right"),
        (GROUP | TABSTOP | 0x0001, [8, 66, 40, 14], 1, 0x80, "OK"),
        (TABSTOP, [54, 66, 40, 14], 20, 0x80, "&Apply"),
        (TABSTOP | 0x0800_0000, [100, 28, 40, 14], 30, 0x80, "Never"),
        (TABSTOP, [100, 66, 40, 14], 2, 0x80, "Cancel"),
    ];
    for (style, place, id, class, label) in controls {
        while dialog.len() % 4 != 0 {
            dialog.push(0);
        }
        dialog.extend(dwords(&[style | 0x5000_0000, 0]));
        dialog.extend(words(&place));
        dialog.extend(words(&[id, 0xFFFF, class]));
        dialog.extend(text(label));
        dialog.extend(words(&[0]));
    }
    dialog
}

fn words(values: &[u16]) -> Vec<u8> {
    values.iter().flat_map(|v| v.to_le_bytes()).collect()
}

fn dwords(values: &[u32]) -> Vec<u8> {
    values.iter().flat_map(|v| v.to_le_bytes()).collect()
}

fn text(s: &str) -> Vec<u8> {
    s.encode_utf16().chain([0]).flat_map(|c| c.to_le_bytes()).collect()
}

fn entry(res: &mut Vec<u8>, kind: u16, name: u16, data: &[u8]) {
    res.extend(dwords(&[data.len() as u32, 32]));
    res.extend(words(&[0xFFFF, kind, 0xFFFF, name]));
    // data version, flags and language, version, characteristics
    res.extend(dwords(&[0]));
    res.extend(words(&[0x30, if kind == 0 { 0 } else { 0x409 }]));
    res.extend(dwords(&[0, 0]));
    res.extend(data);
    while res.len() % 4 != 0 {
        res.push(0);
    }
}

/// `WAVE` 9, for `PlaySound` (waveplay.rs): 0.3 s of a 2000 Hz square wave, 16 bit mono at 22050 Hz.
fn wave_file() -> Vec<u8> {
    const RATE: u32 = 22050;
    let samples: Vec<u16> = (0..RATE * 3 / 10).map(|i| if i * 4000 / RATE % 2 == 0 { 8000 } else { 0xE0C0 }).collect();
    let data = words(&samples);
    let mut file = b"RIFF".to_vec();
    file.extend(dwords(&[36 + data.len() as u32]));
    file.extend(b"WAVEfmt ");
    file.extend(dwords(&[16]));
    file.extend(words(&[1, 1]));
    file.extend(dwords(&[RATE, RATE * 2]));
    file.extend(words(&[2, 16]));
    file.extend(b"data");
    file.extend(dwords(&[data.len() as u32]));
    file.extend(data);
    file
}

/// An entry whose type is a string (`WAVE`), which `entry` cannot write.
fn wave_entry(res: &mut Vec<u8>, name: u16, data: &[u8]) {
    res.extend(dwords(&[data.len() as u32, 40]));
    res.extend(text("WAVE"));
    res.extend(words(&[0xFFFF, name, 0]));
    res.extend(dwords(&[0]));
    res.extend(words(&[0x30, 0x409]));
    res.extend(dwords(&[0, 0]));
    res.extend(data);
    while res.len() % 4 != 0 {
        res.push(0);
    }
}
