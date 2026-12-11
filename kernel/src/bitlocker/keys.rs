//! From what the user types to the volume key: the recovery password (48 digits) or the user password is stretched
//! (SHA-256, 2^20 rounds with the protector's salt), unwraps the volume master key (AES-CCM), which unwraps the
//! validation hash of the metadata and then the full volume encryption key. Every key is wiped when dropped.

use super::meta::{Meta, Method, Vmk, Wrapped, protection};
use crate::block::Result;
use crate::crypto::aes::Aes;
use crate::crypto::ccm;
use crate::crypto::sha256::sha256;
use alloc::vec::Vec;

const ROUNDS: u64 = 0x10_0000;

/// Key bytes that are overwritten when dropped.
pub struct Key(pub Vec<u8>);

impl Drop for Key {
    fn drop(&mut self) {
        self.0.fill(0);
        core::hint::black_box(&self.0);
    }
}

/// The 16 bytes of a recovery password: 8 groups of 6 digits, separated by '-', each a multiple of 11 below
/// 11 * 65536. `None` if the text is not in that form (it is then tried as a user password).
pub fn recovery(text: &[u8]) -> Option<Key> {
    let text = text.strip_suffix(b"\n").unwrap_or(text);
    if text.len() != 55 {
        return None;
    }
    let mut key = Key(Vec::with_capacity(16));
    for (n, group) in text.split(|&c| c == b'-').enumerate() {
        if n >= 8 || group.len() != 6 || !group.iter().all(u8::is_ascii_digit) {
            return None;
        }
        let value = group.iter().fold(0u32, |v, &d| v * 10 + u32::from(d - b'0'));
        if value % 11 != 0 || value / 11 > 0xFFFF {
            return None;
        }
        key.0.extend_from_slice(&((value / 11) as u16).to_le_bytes());
    }
    (key.0.len() == 16).then_some(key)
}

/// SHA-256 of SHA-256 of the password in UTF-16LE (no terminating zero). `None` for text that is not UTF-8.
fn password_hash(text: &[u8]) -> Option<[u8; 32]> {
    let text = core::str::from_utf8(text).ok()?;
    let mut utf16 = Key(Vec::with_capacity(text.len() * 2));
    for unit in text.encode_utf16() {
        utf16.0.extend_from_slice(&unit.to_le_bytes());
    }
    let mut once = sha256(&utf16.0);
    let twice = sha256(&once);
    once.fill(0);
    core::hint::black_box(&once);
    Some(twice)
}

/// The stretched key: 2^20 times SHA-256 over (last hash, initial hash, salt, counter), 88 bytes in two blocks.
pub fn stretch(initial: &[u8; 32], salt: &[u8; 16]) -> Key {
    let mut blocks = [[0u8; 64]; 2];
    blocks[0][32..].copy_from_slice(initial);
    blocks[1][..16].copy_from_slice(salt);
    blocks[1][24] = 0x80;
    blocks[1][56..].copy_from_slice(&(88u64 * 8).to_be_bytes());
    let mut count = 0u64;
    crate::hw::sha256::stretch(&mut blocks, ROUNDS, |b, digest| {
        for (out, word) in b[0][..32].chunks_exact_mut(4).zip(digest) {
            out.copy_from_slice(&word.to_be_bytes());
        }
        count += 1;
        b[1][16..24].copy_from_slice(&count.to_le_bytes());
    });
    let key = Key(blocks[0][..32].to_vec());
    blocks = [[0; 64]; 2];
    core::hint::black_box(&blocks);
    key
}

/// Opens a wrapped key entry with `key`: the decrypted entry must be a key entry of exactly the wrapped size; its
/// key bytes (after the 4-byte method) are returned. `None` if the tag does not match (wrong key or damage).
pub fn unwrap(key: &[u8], wrapped: &Wrapped) -> Option<Key> {
    let aes = Aes::new(key)?;
    let mut data = Key(wrapped.data.clone());
    if !ccm::open(&aes, &wrapped.nonce, &[], &mut data.0, &wrapped.tag) {
        return None;
    }
    let d = &data.0;
    let size = usize::from(u16::from_le_bytes([d[0], d[1]]));
    // entry header: size, type, value type 1 (a key), version; then the method and the key
    (size == d.len() && d[4..6] == [1, 0] && d.len() > 12).then(|| Key(d[12..].to_vec()))
}

/// The validation hash, opened with the volume master key, must be the SHA-256 of the metadata copy in use.
fn validated(vmk: &[u8], meta: &Meta) -> Result<()> {
    let aes = Aes::new(vmk).ok_or("BitLocker: unusable master key")?;
    let mut data = Key(meta.validation.data.clone());
    if data.0.len() < 44 || !ccm::open(&aes, &meta.validation.nonce, &[], &mut data.0, &meta.validation.tag) {
        return Err("BitLocker: the metadata validation cannot be opened (the metadata was changed)");
    }
    let d = &data.0;
    // size, role 0, type 1, flags, hash type 0x2005 (SHA-256), unknown, the hash
    if d[2..6] != [0, 0, 1, 0] || d[8..10] != [0x05, 0x20] {
        return Err("BitLocker: the metadata validation has an unknown form");
    }
    let same = d[12..44].iter().zip(&meta.hash).fold(0u8, |x, (a, b)| x | (a ^ b)) == 0;
    if !same {
        return Err("BitLocker: the metadata was changed (its validation hash does not match)");
    }
    Ok(())
}

/// The volume key in the layout the method needs: XTS both halves, CBC the key, Elephant the CBC key followed by
/// the diffuser's sector key (both 16 or 32 bytes).
fn fvek_layout(method: Method, raw: Key) -> Result<Key> {
    let bad = Err("BitLocker: the volume key has the wrong size for its method");
    let key = match (method, raw.0.len()) {
        (Method::Xts128, 32) | (Method::Xts256, 64) | (Method::Cbc128, 16) | (Method::Cbc256, 32) => raw,
        // 16 bytes CBC key, 16 unused, 16 bytes sector key, 16 unused
        (Method::Elephant128, 64) => Key([&raw.0[..16], &raw.0[32..48]].concat()),
        (Method::Elephant256, 64) => raw,
        _ => return bad,
    };
    Ok(key)
}

/// The master key of one protector for `input`, or `None` if the protector does not take it.
fn try_vmk(vmk: &Vmk, input: &[u8], recovery_key: Option<&Key>) -> Option<Key> {
    let wrapped = vmk.wrapped.as_ref()?;
    let derived = match vmk.protection {
        protection::CLEAR => return unwrap(&vmk.clear.as_ref()?.0, wrapped),
        protection::RECOVERY => {
            let mut initial = sha256(&recovery_key?.0);
            let key = stretch(&initial, vmk.salt.as_ref()?);
            initial.fill(0);
            key
        }
        protection::PASSWORD if recovery_key.is_none() => {
            let mut initial = password_hash(input)?;
            let key = stretch(&initial, vmk.salt.as_ref()?);
            initial.fill(0);
            key
        }
        _ => return None,
    };
    unwrap(&derived.0, wrapped)
}

/// Why no protector could be tried with typed text (only TPM, startup key or smart card protectors). The start of
/// each text says what to do: the explorer's box shows only about 38 characters.
fn refusal(meta: &Meta) -> &'static str {
    let has = |p: u16| meta.vmks.iter().any(|v| v.protection == p);
    if has(protection::TPM) || has(protection::TPM_PIN) {
        "TPM only: type the recovery password (48 digits). BitLocker sealed the key in the TPM of the computer that \
         encrypted the volume, which DerpOS cannot ask"
    } else if has(protection::STARTUP_KEY) {
        "Startup key: type the path of the .BEK file on a mounted volume, or the recovery password"
    } else if has(protection::SMART_CARD) {
        "Smart card: type the recovery password. BitLocker smart card protectors are not supported"
    } else {
        "BitLocker: no key protector that DerpOS supports"
    }
}

/// The volume key from an opened master key: the metadata validated, then the volume key unwrapped.
fn from_master(meta: &Meta, master: &Key) -> Result<Key> {
    validated(&master.0, meta)?;
    let raw = unwrap(&master.0, &meta.fvek).ok_or("BitLocker: the volume key cannot be opened")?;
    fvek_layout(meta.method, raw)
}

/// The volume key from a startup key file (.BEK): its GUID names the protector, its key unwraps the master key.
pub fn volume_key_from_file(meta: &Meta, file: &[u8]) -> Result<Key> {
    let startup = super::bek::parse(file, &meta.volume_guid)?;
    let Some(vmk) = meta.vmks.iter().find(|v| v.guid == startup.vmk) else {
        return Err("this startup key file belongs to another BitLocker volume (no key protector with its GUID)");
    };
    if vmk.protection & protection::TPM != 0 {
        return Err("TPM and startup key: this protector also needs the TPM of the computer that encrypted the \
                    volume, which DerpOS cannot ask: use the recovery password");
    }
    if vmk.protection != protection::STARTUP_KEY {
        return Err("this file names a key protector that is not a startup key");
    }
    let wrapped = vmk.wrapped.as_ref().ok_or("BitLocker: the startup key protector has no wrapped key")?;
    let master = unwrap(&startup.key.0, wrapped).ok_or("this startup key file does not open the volume (damaged?)")?;
    from_master(meta, &master)
}

/// The volume key for `input` (a recovery password or the user password; ignored by a clear key), and the name of
/// the protector that opened it.
pub fn volume_key(meta: &Meta, input: &[u8]) -> Result<(Key, &'static str)> {
    let recovery_key = recovery(input);
    let usable = |v: &&Vmk| match v.protection {
        protection::CLEAR => true,
        protection::RECOVERY => recovery_key.is_some(),
        protection::PASSWORD => recovery_key.is_none(),
        _ => false,
    };
    let mut tried = false;
    // a clear key first (no work), then the protectors that can take this kind of input
    let mut order: Vec<&Vmk> = meta.vmks.iter().filter(usable).collect();
    order.sort_by_key(|v| v.protection != protection::CLEAR);
    for vmk in order {
        tried = true;
        let Some(master) = try_vmk(vmk, input, recovery_key.as_ref()) else { continue };
        let how = match vmk.protection {
            protection::CLEAR => "clear key (BitLocker is suspended on this volume)",
            protection::RECOVERY => "recovery password",
            _ => "password",
        };
        return Ok((from_master(meta, &master)?, how));
    }
    let can_password = meta.vmks.iter().any(|v| v.protection == protection::PASSWORD);
    let can_recovery = meta.vmks.iter().any(|v| v.protection == protection::RECOVERY);
    let others = meta.vmks.iter().any(|v| !matches!(v.protection, protection::PASSWORD | protection::RECOVERY));
    match (tried, recovery_key.is_some()) {
        (true, _) => Err("wrong passphrase"),
        // text that is not a recovery password, and the volume has no password protector
        (false, false) if can_recovery && others => Err(refusal(meta)),
        (false, false) if can_recovery => {
            Err("No password: type the recovery password (48 digits); this BitLocker volume has no password protector")
        }
        // a recovery password, and the volume has none (only a password)
        (false, true) if can_password => Err("wrong passphrase"),
        _ => Err(refusal(meta)),
    }
}

/// Known answers: a recovery password from cryptsetup's test images and refused forms.
pub fn selftest() -> bool {
    let good = recovery(b"235818-357951-253979-013365-241120-245575-342914-591910")
        .is_some_and(|k| k.0[..4] == [0xBE, 0x53, 0x1D, 0x7F]);
    let refused = [
        &b"235818-357951-253979-013365-241120-245575-342914-591911"[..],
        b"235818-357951-253979-013365-241120-245575-342914",
        b"235818-357951-253979-013365-241120-245575-342914-5919100",
        b"235818 357951-253979-013365-241120-245575-342914-591910",
        b"720907-357951-253979-013365-241120-245575-342914-591910",
    ]
    .iter()
    .all(|t| recovery(t).is_none());
    good && refused
}
