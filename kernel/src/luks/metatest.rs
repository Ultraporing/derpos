//! The refusal rules of `meta.rs`, checked on the metadata of a volume made by cryptsetup 2.8.8 (the argon2id
//! fixture of the regress) and on single changes to it.

use super::json;
use super::meta;
use alloc::string::String;

const SAMPLE: &str = concat!(
    r#"{"keyslots":{"0":{"type":"luks2","key_size":64,"af":{"type":"luks1","stripes":4000,"hash":"sha256"},"#,
    r#""area":{"type":"raw","offset":"32768","size":"258048","encryption":"aes-xts-plain64","key_size":64},"#,
    r#""kdf":{"type":"argon2id","time":4,"memory":32768,"cpus":4,"#,
    r#""salt":"psKnCvCDMIwGCSyITVfZ9wwmLcGmQb30Muns2mQKrGg="}}},"tokens":{},"#,
    r#""segments":{"0":{"type":"crypt","offset":"294912","size":"dynamic","iv_tweak":"0","#,
    r#""encryption":"aes-xts-plain64","sector_size":4096}},"#,
    r#""digests":{"0":{"type":"pbkdf2","keyslots":["0"],"segments":["0"],"hash":"sha256","iterations":1000,"#,
    r#""salt":"9BRBD57Y1bgmqfJOR8268U395vy6uONry5XiVKwxbJQ=","#,
    r#""digest":"5F6ef0ME4QiRQVhD8SueQfMbbT0hmQ0Z/kbOhI2KWBw="}},"#,
    r#""config":{"json_size":"12288","keyslots_size":"262144"}}"#
);

/// Each change makes the metadata unacceptable.
const REFUSED: [(&str, &str); 15] = [
    (r#""type":"luks2","key_size""#, r#""type":"reencrypt","key_size""#),
    (r#""config":{"#, r#""config":{"requirements":{"mandatory":["online-reencrypt"]},"#),
    (r#""sector_size":4096}"#, r#""sector_size":4096,"integrity":{"type":"hmac(sha256)"}}"#),
    (r#""iv_tweak":"0""#, r#""iv_tweak":"1""#),
    (r#""offset":"32768""#, r#""offset":"18446744073709551615""#),
    (r#""size":"258048""#, r#""size":"1258048""#),
    (r#""segments":["0"]"#, r#""segments":["1"]"#),
    (r#"{"keyslots""#, r#"{"extra":1,"keyslots""#),
    (r#""encryption":"aes-xts-plain64","key_size""#, r#""encryption":"cipher_null-ecb","key_size""#),
    (r#""memory":32768"#, r#""memory":4194305"#),
    (r#""cpus":4"#, r#""cpus":0"#),
    (r#""offset":"294912""#, r#""offset":"294913""#),
    (r#""keyslots":["0"]"#, r#""keyslots":["1"]"#),
    (r#""hash":"sha256"},"area""#, r#""hash":"sha1"},"area""#),
    (r#""size":"dynamic""#, r#""size":"65537""#),
];

fn check(text: &str) -> bool {
    json::parse(text.as_bytes()).is_ok_and(|v| meta::parse(&v, 16384, 360448).is_ok())
}

pub fn selftest() -> bool {
    let good = json::parse(SAMPLE.as_bytes()).is_ok_and(|v| {
        meta::parse(&v, 16384, 360448).is_ok_and(|m| {
            m.slots.len() == 1 && m.segment.sector == 4096 && m.segment.offset == 294912 && m.digest.digest.len() == 32
        })
    });
    let refused = REFUSED.iter().all(|(from, to)| SAMPLE.contains(from) && !check(&SAMPLE.replacen(from, to, 1)));
    // the volume too small for the data
    let small = json::parse(SAMPLE.as_bytes()).is_ok_and(|v| meta::parse(&v, 16384, 294912).is_err());
    let mut bytes = String::from(SAMPLE).into_bytes();
    for at in 0..bytes.len() {
        bytes[at] ^= 0x01;
        if let Ok(v) = json::parse(&bytes) {
            let _ = meta::parse(&v, 16384, 360448);
        }
        bytes[at] ^= 0x01;
    }
    good && refused && small
}
