// The menu and dialog resources of the test program, written as a .res file that the linker takes like rc.exe's.
// (Included by build.rs; a source archive needs no resource compiler for it.)

/// `RT_MENU` 5: one popup "Context" with two items. `RT_DIALOG` 6: an edit field, a check box, a number, OK, Cancel.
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
        (0x0080_0000, [10, 10, 90, 14], 10, 0x81, ""),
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
    std::fs::write(to, res).expect("cannot write the resources");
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
