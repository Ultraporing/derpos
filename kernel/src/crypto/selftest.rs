//! Known-answer tests, run by the `selftest` command. The compressed samples
//! were produced by zlib and liblz4.

use super::crc32::{crc32, crc32c};
use super::hmac::{HmacSha256, hmac_sha256};
use super::inflate::{adler32, gzip_decompress, inflate, zlib_decompress};
use super::lz4;
use super::pbkdf2::pbkdf2_hmac_sha256;
use super::sha256::sha256;
use super::sha512::sha512;
use alloc::vec::Vec;

const FOX: &[u8] = b"The quick brown fox jumps over the lazy dog";
const TWO_BLOCKS: &[u8] = b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq";
const TEXT_LINE: &[u8] = b"hello hello hello hello, DerpOS DerpOS DerpOS!\x0a";
const DYNAMIC_SHA256: &str = "58917bbac0159fd0569e6824d611d842caae627efad4d6f58bd52cbfca3bf66d";

const RAW: &[u8] = b"\xcbH\xcd\xc9\xc9W\xc8@'u\x14\x5cR\x8b\x0a\xfc\x83Q)E\xae\x0c\x9a*\x07\x00";
const FIXED: &[u8] = b"\xcbH\xcd\xc9\xc9W\xc8@'u\x14\x5cR\x8b\x0a\xfc\x83Q)E\xae\x0c\x9a*\x07\x00";
const DYNAMIC: &[u8] = b"x\xda=P\x89\x11\xc00\x08Z\xc5\xd5\x00\xdd\x7f\x85\x82\xe6\x9a^\xdbD\x91'\x00Q]\x02\x0a\x12\x9ap\xc1K~\x06]9\xb9\xa8\x949\x1a\x905:0\x89\x1e`\xc4r\x81\xc6\xcc\x8e\x0e\x99\x91\xf1\xd1H\x1aP\x94\xc7;\xdd\xa3\xef\xd0!\x0c\xfe\x84\xb4Y\xe5\xad\xcc\x12\xa1\x08\xee\xdb\x16\x9b\x0e\xd3v\xf0\xa6\xf4X\x02d\x906\xc4\x89\x89\xc3,8\xbe\xde\x22m\x8a\xd1\x8c\xca\xa6\xdb_:\xfcS\xeb\x92c\x8dJ\x8e\xfa\x1a\xf6\x17\xfdD0\x03\xaf\x1a\xb6^\x99ly\xc1p\x862\x92@\xc3\xbb\x13\xb7\x87/=W\x16f\xec\xde\xe1:7A\xe9\x03\xd1\x01\x93\x8f";
const GZIP: &[u8] = b"\x1f\x8b\x08\x00\x00\x00\x00\x00\x02\xff\xcbH\xcd\xc9\xc9W\xc8@'u\x14\x5cR\x8b\x0a\xfc\x83Q)E\xae\x0c\x9a*\x07\x00\xb6`\xfa\xb4\x8d\x00\x00\x00";
const LZ4_BLOCK: &[u8] = b"mhello \x06\x00\x8a, DerpOS\x07\x00-!\x0a)\x00\x02;\x00\x0f/\x00/PpOS!\x0a";
const LZ4_FRAME: &[u8] = b"\x04\x22M\x18|@\x8d\x00\x00\x00\x00\x00\x00\x00\xd4&\x00\x00\x00mhello \x06\x00\x8a, DerpOS\x07\x00-!\x0a)\x00\x02;\x00\x0f/\x00/PpOS!\x0a\x19\xc0\x9e\xbe\x00\x00\x00\x00\x1e\xf8u\xb2";

type Decoder = fn(&[u8], usize) -> super::Result<Vec<u8>>;

/// Compares bytes against lower-case hex.
fn is_hex(bytes: &[u8], hex: &str) -> bool {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    bytes.len() * 2 == hex.len()
        && bytes.iter().flat_map(|&b| [DIGITS[(b >> 4) as usize], DIGITS[(b & 15) as usize]]).eq(hex.bytes())
}

/// Every truncation and a damaged copy of every byte must be handled without a
/// panic; returns whether all truncations were rejected.
fn damaged(sample: &[u8], decode: Decoder) -> bool {
    let mut copy = sample.to_vec();
    for i in 0..copy.len() {
        copy[i] ^= 0x55;
        let _ = decode(&copy, 1 << 16);
        copy[i] ^= 0x55;
    }
    (0..sample.len()).all(|n| decode(&sample[..n], 1 << 16).is_err())
}

fn round_trip(data: &[u8]) -> bool {
    let block = lz4::compress_block(data).and_then(|c| lz4::decompress_block(&c, data.len()));
    let frame = lz4::compress_frame(data).and_then(|c| lz4::decompress_frame(&c, data.len()));
    block.as_deref() == Ok(data) && frame.as_deref() == Ok(data)
}

/// Returns (name, passed) for every test.
pub fn run() -> Vec<(&'static str, bool)> {
    let mut results = run_checksums();
    results.extend(super::tlstest::run());
    results.extend(super::zstdtest::run());
    results
}

/// RFC 7914 section 11 (one and two output blocks) and a longer run (4096 rounds, computed with an independent
/// implementation).
fn pbkdf2_known_answers() -> bool {
    let derive = |password: &[u8], salt: &[u8], rounds: u32, length: usize| {
        let mut out = alloc::vec![0u8; length];
        pbkdf2_hmac_sha256(password, salt, rounds, &mut out);
        out
    };
    is_hex(
        &derive(b"passwd", b"salt", 1, 64),
        "55ac046e56e3089fec1691c22544b605f94185216dde0465e68b9d57c20dacbc49ca9cccf179b645991664b39d77ef317c71b845b1e30bd509112041d3a19783",
    ) && is_hex(
        &derive(b"password", b"salt", 1, 32),
        "120fb6cffcf8b32c43e7225256c4f837a86548c92ccc35480805987cb70be17b",
    ) && is_hex(
        &derive(b"password", b"salt", 4096, 32),
        "c5e478d59288c841aa530db6845c4c8d962893a001ce4e11a4963873aa98134a",
    )
}

fn run_checksums() -> Vec<(&'static str, bool)> {
    let text = TEXT_LINE.repeat(3);
    let ok = |r: super::Result<Vec<u8>>| r.as_deref() == Ok(&text[..]);
    let n = text.len();
    // 200000 bytes: one long run, then noise from a xorshift generator.
    let mut mixed = alloc::vec![b'x'; 100_000];
    let mut x = 0x2545_F491u32;
    mixed.extend((0..100_000).map(|_| {
        x ^= x << 13;
        x ^= x >> 17;
        x ^= x << 5;
        x as u8
    }));
    let million = alloc::vec![b'a'; 1_000_000];
    let tag = hmac_sha256(b"Jefe", b"what do ya want for nothing?");
    let mut mac = HmacSha256::new(b"Jefe");
    mac.update(b"what do ya want for nothing?");

    alloc::vec![
        ("crc32", crc32(b"123456789") == 0xCBF4_3926 && crc32(FOX) == 0x414fa339 && crc32(b"") == 0),
        ("crc32c", crc32c(b"123456789") == 0xE306_9283 && crc32c(&[0; 32]) == 0x8A91_36AA),
        ("adler32", adler32(b"Wikipedia") == 0x11E6_0398),
        ("xxh32", lz4::xxh32(b"") == 0x02CC_5D05),
        ("sha256 empty", is_hex(&sha256(b""), "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855")),
        ("sha256 abc", is_hex(&sha256(b"abc"), "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad")),
        (
            "sha256 two blocks",
            is_hex(&sha256(TWO_BLOCKS), "248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1")
        ),
        (
            "sha256 million a",
            is_hex(&sha256(&million), "cdc76e5c9914fb9281a1c7e284d73e67f1809a48a497200e046d39ccc7112cd0")
        ),
        (
            "sha512 empty",
            is_hex(
                &sha512(b""),
                "cf83e1357eefb8bdf1542850d66d8007d620e4050b5715dc83f4a921d36ce9ce47d0d13c5d85f2b0ff8318d2877eec2f63b931bd47417a81a538327af927da3e"
            )
        ),
        (
            "sha512 abc",
            is_hex(
                &sha512(b"abc"),
                "ddaf35a193617abacc417349ae20413112e6fa4e89a97ea20a9eeee64b55d39a2192992a274fc1a836ba3c23a3feebbd454d4423643ce80e2a9ac94fa54ca49f"
            )
        ),
        (
            "sha512 million a",
            is_hex(
                &sha512(&million),
                "e718483d0ce769644e2e42c7bc15b4638e1f98b13b2044285632a803afa973ebde0ff244877ea60a4cb0432ce577c31beb009c5c2c49aa2e4eadb217ad8cc09b"
            )
        ),
        ("hmac-sha256", is_hex(&tag, "5bdcc146bf60754e6a042426089575c75a003f089d2739839dec58b964ec3843")),
        ("hmac verify", mac.clone().verify(&tag) && !mac.clone().verify(&tag[..31]) && !mac.verify(&[0; 32])),
        ("pbkdf2-hmac-sha256", pbkdf2_known_answers()),
        ("deflate", ok(inflate(RAW, n)) && ok(inflate(FIXED, n))),
        ("zlib dynamic", zlib_decompress(DYNAMIC, 400).is_ok_and(|d| is_hex(&sha256(&d), DYNAMIC_SHA256))),
        ("gzip", ok(gzip_decompress(GZIP, n))),
        ("inflate limit", inflate(RAW, n - 1).is_err() && gzip_decompress(GZIP, n - 1).is_err()),
        (
            "inflate damaged",
            damaged(RAW, inflate) && damaged(DYNAMIC, zlib_decompress) && damaged(GZIP, gzip_decompress)
        ),
        ("lz4 block", ok(lz4::decompress_block(LZ4_BLOCK, n))),
        ("lz4 frame", ok(lz4::decompress_frame(LZ4_FRAME, n))),
        (
            "lz4 limit",
            lz4::decompress_block(LZ4_BLOCK, n - 1).is_err() && lz4::decompress_frame(LZ4_FRAME, n - 1).is_err()
        ),
        // A truncated raw block can still be a valid shorter one.
        ("lz4 damaged", {
            damaged(LZ4_BLOCK, lz4::decompress_block);
            damaged(LZ4_FRAME, lz4::decompress_frame)
        }),
        ("lz4 round trip", round_trip(b"") && round_trip(&text) && round_trip(&mixed)),
        ("lz4 fast = reference", super::compare::lz4()),
        ("lzo fast = reference", super::compare::lzo()),
        ("inflate fast = reference", super::compare::inflate()),
    ]
}
