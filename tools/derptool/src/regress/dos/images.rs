//! Disk images the DOS checks build themselves: a FAT12 floppy and an ISO 9660 disc.

/// A 1.44 MB FAT12 floppy image without partition table, holding one file in the root directory.
pub(super) fn floppy_image(name: &[u8; 11], data: &[u8]) -> Vec<u8> {
    let mut img = vec![0u8; 1_474_560];
    img[0..3].copy_from_slice(&[0xEB, 0x3C, 0x90]);
    img[3..11].copy_from_slice(b"MSDOS5.0");
    let fields: [(usize, &[u8]); 9] = [
        (11, &512u16.to_le_bytes()),
        (13, &[1]),
        (14, &1u16.to_le_bytes()),
        (16, &[2]),
        (17, &224u16.to_le_bytes()),
        (19, &2880u16.to_le_bytes()),
        (21, &[0xF0]),
        (22, &9u16.to_le_bytes()),
        (24, &18u16.to_le_bytes()),
    ];
    for (at, bytes) in fields {
        img[at..at + bytes.len()].copy_from_slice(bytes);
    }
    img[26] = 2; // heads
    img[510..512].copy_from_slice(&[0x55, 0xAA]);
    for copy in 0..2 {
        let fat = 512 + copy * 9 * 512;
        img[fat..fat + 6].copy_from_slice(&[0xF0, 0xFF, 0xFF, 0xFF, 0x0F, 0x00]); // media, end, cluster 2 ends
    }
    let root = 512 * 19;
    img[root..root + 11].copy_from_slice(name);
    img[root + 11] = 0x20;
    img[root + 26..root + 28].copy_from_slice(&2u16.to_le_bytes());
    img[root + 28..root + 32].copy_from_slice(&(data.len() as u32).to_le_bytes());
    let start = 512 * (19 + 14);
    img[start..start + data.len()].copy_from_slice(data);
    img
}

/// A tiny ISO 9660 image (no Joliet): HELLO.TXT in the root directory.
pub fn iso_image(data: &[u8]) -> Vec<u8> {
    let mut img = vec![0u8; 2048 * 24];
    let both32 = |img: &mut [u8], at: usize, v: u32| {
        img[at..at + 4].copy_from_slice(&v.to_le_bytes());
        img[at + 4..at + 8].copy_from_slice(&v.to_be_bytes());
    };
    let record = |img: &mut [u8], at: usize, name: &[u8], extent: u32, size: u32| -> usize {
        let length = (33 + name.len() + 1) & !1;
        img[at] = length as u8;
        both32(img, at + 2, extent);
        both32(img, at + 10, size);
        img[at + 32] = name.len() as u8;
        img[at + 33..at + 33 + name.len()].copy_from_slice(name);
        length
    };
    let pvd = 2048 * 16;
    img[pvd] = 1;
    img[pvd + 1..pvd + 6].copy_from_slice(b"CD001");
    img[pvd + 6] = 1;
    both32(&mut img, pvd + 80, 24);
    img[pvd + 128..pvd + 130].copy_from_slice(&2048u16.to_le_bytes());
    img[pvd + 130..pvd + 132].copy_from_slice(&2048u16.to_be_bytes());
    record(&mut img, pvd + 156, &[0], 18, 2048);
    let end = 2048 * 17;
    img[end] = 255;
    img[end + 1..end + 6].copy_from_slice(b"CD001");
    let mut at = 2048 * 18;
    at += record(&mut img, at, &[0], 18, 2048);
    at += record(&mut img, at, &[1], 18, 2048);
    record(&mut img, at, b"HELLO.TXT;1", 19, data.len() as u32);
    img[2048 * 19..2048 * 19 + data.len()].copy_from_slice(data);
    img
}
