//! A small deflate compressor for the PNG screenshots: greedy LZ77 over a 32 KiB window and the fixed Huffman code
//! of RFC 1951. Screenshots are mostly flat colour, so this is enough to make them 50 to 100 times smaller than
//! stored blocks. std only.

const LENGTH_BASE: [u16; 29] =
    [3, 4, 5, 6, 7, 8, 9, 10, 11, 13, 15, 17, 19, 23, 27, 31, 35, 43, 51, 59, 67, 83, 99, 115, 131, 163, 195, 227, 258];
const LENGTH_EXTRA: [u8; 29] = [0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 1, 2, 2, 2, 2, 3, 3, 3, 3, 4, 4, 4, 4, 5, 5, 5, 5, 0];
const DISTANCE_BASE: [u16; 30] = [
    1, 2, 3, 4, 5, 7, 9, 13, 17, 25, 33, 49, 65, 97, 129, 193, 257, 385, 513, 769, 1025, 1537, 2049, 3073, 4097, 6145,
    8193, 12289, 16385, 24577,
];
const DISTANCE_EXTRA: [u8; 30] =
    [0, 0, 0, 0, 1, 1, 2, 2, 3, 3, 4, 4, 5, 5, 6, 6, 7, 7, 8, 8, 9, 9, 10, 10, 11, 11, 12, 12, 13, 13];

struct Bits {
    out: Vec<u8>,
    buffer: u32,
    count: u32,
}

impl Bits {
    /// `count` bits of `value`, least significant first (the order of extra bits).
    fn put(&mut self, value: u32, count: u32) {
        self.buffer |= value << self.count;
        self.count += count;
        while self.count >= 8 {
            self.out.push(self.buffer as u8);
            self.buffer >>= 8;
            self.count -= 8;
        }
    }

    /// A Huffman code: its bits go out most significant first.
    fn code(&mut self, code: u32, length: u32) {
        let reversed = code.reverse_bits() >> (32 - length);
        self.put(reversed, length);
    }

    fn literal(&mut self, symbol: u32) {
        match symbol {
            0..=143 => self.code(0x30 + symbol, 8),
            144..=255 => self.code(0x190 + symbol - 144, 9),
            256..=279 => self.code(symbol - 256, 7),
            _ => self.code(0xC0 + symbol - 280, 8),
        }
    }

    fn pair(&mut self, length: usize, distance: usize) {
        let l = LENGTH_BASE.iter().rposition(|&b| b as usize <= length).unwrap_or(0);
        self.literal(257 + l as u32);
        self.put((length - LENGTH_BASE[l] as usize) as u32, LENGTH_EXTRA[l] as u32);
        let d = DISTANCE_BASE.iter().rposition(|&b| b as usize <= distance).unwrap_or(0);
        self.code(d as u32, 5);
        self.put((distance - DISTANCE_BASE[d] as usize) as u32, DISTANCE_EXTRA[d] as u32);
    }
}

fn adler32(data: &[u8]) -> u32 {
    let (mut a, mut b) = (1u32, 0u32);
    for chunk in data.chunks(5552) {
        for &x in chunk {
            a += x as u32;
            b += a;
        }
        a %= 65521;
        b %= 65521;
    }
    b << 16 | a
}

/// A zlib stream (one block, fixed Huffman code).
pub fn zlib(data: &[u8]) -> Vec<u8> {
    let mut bits = Bits { out: vec![0x78, 0x01], buffer: 0, count: 0 };
    bits.put(1, 1); // last block
    bits.put(1, 2); // fixed Huffman code
    const HASH: usize = 1 << 15;
    let mut head = vec![usize::MAX; HASH];
    let mut previous = vec![usize::MAX; data.len()];
    let hash = |at: usize| {
        (data[at] as usize * 506_832_829 ^ (data[at + 1] as usize) << 7 ^ (data[at + 2] as usize) << 3) & (HASH - 1)
    };
    let mut at = 0;
    while at < data.len() {
        let (mut best, mut distance) = (0, 0);
        if at + 3 <= data.len() {
            let mut candidate = head[hash(at)];
            let mut tries = 0;
            while candidate != usize::MAX && at - candidate <= 32768 && tries < 16 {
                let limit = (data.len() - at).min(258);
                let length = (0..limit).take_while(|&i| data[candidate + i] == data[at + i]).count();
                if length > best {
                    (best, distance) = (length, at - candidate);
                }
                candidate = previous[candidate];
                tries += 1;
            }
        }
        let step = if best >= 3 {
            bits.pair(best, distance);
            best
        } else {
            bits.literal(data[at] as u32);
            1
        };
        for i in at..at + step {
            if i + 3 <= data.len() {
                let h = hash(i);
                previous[i] = head[h];
                head[h] = i;
            }
        }
        at += step;
    }
    bits.literal(256);
    bits.put(0, 7); // flush
    let mut out = bits.out;
    out.extend(adler32(data).to_be_bytes());
    out
}
