//! UEFI variable store editor (replaces virt-fw-vars): reads an OVMF_VARS image (firmware volume holding an EDK2
//! authenticated-variable store), lists variables, and enrolls Secure Boot keys (PK, KEK, db) plus SecureBootEnable.
//! Written from the public format description (UEFI spec 2.x, EDK2 variable store layout).

use super::sign;

type R<T> = Result<T, String>;

const FV_SIG: &[u8; 4] = b"_FVH";
const STORE_GUID: [u8; 16] = guid_bytes("aaf32c78-947b-439a-a180-2e144ec37792"); // authenticated variable store
const STORE_HDR: usize = 28; // GUID, u32 size, u8 format, u8 state, 6 reserved
const VAR_HDR: usize = 60; // authenticated variable header
const START_ID: u16 = 0x55AA;
const VAR_ADDED: u8 = 0x3F;
const VAR_DELETED: u8 = 0xFD; // mask: clearing this bit marks a variable deleted

pub const ATTR_NV_BS: u32 = 0x03;
pub const ATTR_AUTH: u32 = 0x27; // NV | BS | RT | TIME_BASED_AUTHENTICATED_WRITE_ACCESS

pub const GLOBAL_GUID: &str = "8be4df61-93ca-11d2-aa0d-00e098032b8c";
pub const IMAGE_SEC_GUID: &str = "d719b2cb-3d3a-4596-a3bc-dad00e67656f";
const SB_ENABLE_GUID: &str = "f0a30bc7-af08-4556-99c4-001009c93a44";
const X509_GUID: &str = "a5c059a1-94e4-4aa7-87b5-ab155c2bf072";

const fn hexv(c: u8) -> u8 {
    match c {
        b'0'..=b'9' => c - b'0',
        b'a'..=b'f' => c - b'a' + 10,
        b'A'..=b'F' => c - b'A' + 10,
        _ => 0,
    }
}

/// Textual GUID to the mixed-endian in-memory layout.
const fn guid_bytes(s: &str) -> [u8; 16] {
    let s = s.as_bytes();
    let mut raw = [0u8; 16];
    let (mut i, mut n) = (0, 0);
    while i + 1 < s.len() && n < 16 {
        if s[i] != b'-' {
            raw[n] = hexv(s[i]) << 4 | hexv(s[i + 1]);
            n += 1;
            i += 2;
        } else {
            i += 1;
        }
    }
    [
        raw[3], raw[2], raw[1], raw[0], raw[5], raw[4], raw[7], raw[6], raw[8], raw[9], raw[10], raw[11], raw[12],
        raw[13], raw[14], raw[15],
    ]
}

fn guid_text(b: &[u8]) -> String {
    format!(
        "{:02x}{:02x}{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
        b[3], b[2], b[1], b[0], b[5], b[4], b[7], b[6], b[8], b[9], b[10], b[11], b[12], b[13], b[14], b[15]
    )
}

fn check_guid(s: &str) -> R<[u8; 16]> {
    let ok = s.len() == 36
        && s.bytes()
            .enumerate()
            .all(|(i, c)| if matches!(i, 8 | 13 | 18 | 23) { c == b'-' } else { c.is_ascii_hexdigit() });
    if ok { Ok(guid_bytes(s)) } else { Err(format!("bad GUID {s}")) }
}

fn le16(b: &[u8], at: usize) -> usize {
    u16::from_le_bytes([b[at], b[at + 1]]) as usize
}
fn le32(b: &[u8], at: usize) -> usize {
    u32::from_le_bytes(b[at..at + 4].try_into().unwrap()) as usize
}
fn align4(n: usize) -> usize {
    (n + 3) & !3
}

pub struct Var {
    pub name: String,
    pub guid: String,
    pub attrs: u32,
    pub state: u8,
    pub size: usize,
}

pub struct Store {
    img: Vec<u8>,
    start: usize, // first variable
    end: usize,   // end of the variable store
    free: usize,  // first erased byte
}

impl Store {
    pub fn parse(img: Vec<u8>) -> R<Store> {
        if img.len() < 0x100 || &img[0x28..0x2C] != FV_SIG {
            return Err("not a firmware volume (no _FVH)".into());
        }
        let fv_len = u64::from_le_bytes(img[0x20..0x28].try_into().unwrap());
        let hdr_len = le16(&img, 0x30);
        if fv_len > img.len() as u64 || hdr_len < 0x38 || hdr_len + STORE_HDR > img.len() {
            return Err("firmware volume header inconsistent".into());
        }
        let s = hdr_len;
        if img[s..s + 16] != STORE_GUID {
            return Err("variable store is not of the authenticated format (GUID mismatch)".into());
        }
        let size = le32(&img, s + 16);
        if size < STORE_HDR || s + size > fv_len as usize {
            return Err("variable store size out of range".into());
        }
        if img[s + 20] != 0x5A || img[s + 21] != 0xFE {
            return Err("variable store is not Formatted/Healthy".into());
        }
        let mut st = Store { img, start: s + STORE_HDR, end: s + size, free: 0 };
        st.free = st.scan(|_, _| {})?;
        Ok(st)
    }

    /// Walks the variables; returns the offset of the first erased byte.
    fn scan(&self, mut f: impl FnMut(usize, Var)) -> R<usize> {
        let mut at = self.start;
        while at + 2 <= self.end && le16(&self.img, at) == START_ID as usize {
            if at + VAR_HDR > self.end {
                return Err("variable header past end of store".into());
            }
            let (ns, ds) = (le32(&self.img, at + 36), le32(&self.img, at + 40));
            let total = VAR_HDR
                .checked_add(ns)
                .and_then(|t| t.checked_add(ds))
                .filter(|t| at + t <= self.end && ns % 2 == 0 && ns >= 2);
            let total = total.ok_or("variable overruns the store")?;
            let name: Vec<u16> = (0..ns / 2 - 1).map(|i| le16(&self.img, at + VAR_HDR + 2 * i) as u16).collect();
            f(
                at,
                Var {
                    name: String::from_utf16_lossy(&name),
                    guid: guid_text(&self.img[at + 44..at + 60]),
                    attrs: le32(&self.img, at + 4) as u32,
                    state: self.img[at + 2],
                    size: ds,
                },
            );
            at += align4(total);
        }
        Ok(at.min(self.end))
    }

    pub fn list(&self) -> Vec<Var> {
        let mut v = vec![];
        self.scan(|_, x| v.push(x)).ok();
        v
    }

    pub fn free_bytes(&self) -> usize {
        self.end - self.free
    }

    fn remove(&mut self, name: &str, guid: &[u8; 16]) -> R<()> {
        let mut hits = vec![];
        self.scan(|at, v| {
            if v.name == name && guid_bytes(&v.guid) == *guid && v.state == VAR_ADDED {
                hits.push(at);
            }
        })?;
        for at in hits {
            self.img[at + 2] &= VAR_DELETED;
        }
        Ok(())
    }

    /// Adds (replaces) a variable with a zero timestamp, as edk2 accepts for time-based authenticated variables
    /// whose payload carries no authentication descriptor.
    pub fn set(&mut self, name: &str, guid: &str, attrs: u32, data: &[u8]) -> R<()> {
        let g = check_guid(guid)?;
        self.remove(name, &g)?;
        let nm: Vec<u8> = name.encode_utf16().chain([0]).flat_map(|c| c.to_le_bytes()).collect();
        let total = VAR_HDR + nm.len() + data.len();
        if self.free + align4(total) > self.end {
            return Err(format!("variable store full while adding {name}"));
        }
        let at = self.free;
        let mut rec = vec![0u8; VAR_HDR];
        rec[0..2].copy_from_slice(&START_ID.to_le_bytes());
        rec[2] = VAR_ADDED;
        rec[4..8].copy_from_slice(&attrs.to_le_bytes());
        // monotonic count 8..16, timestamp 16..32, pubkey index 32..36 stay zero
        rec[36..40].copy_from_slice(&(nm.len() as u32).to_le_bytes());
        rec[40..44].copy_from_slice(&(data.len() as u32).to_le_bytes());
        rec[44..60].copy_from_slice(&g);
        rec.extend_from_slice(&nm);
        rec.extend_from_slice(data);
        self.img[at..at + rec.len()].copy_from_slice(&rec);
        self.free = at + align4(total);
        Ok(())
    }

    pub fn into_image(self) -> Vec<u8> {
        self.img
    }
}

/// EFI_SIGNATURE_LIST holding one X.509 certificate.
pub fn signature_list(owner: &str, cert_der: &[u8]) -> R<Vec<u8>> {
    if cert_der.len() < 4 || cert_der[0] != 0x30 {
        return Err("certificate is not DER".into());
    }
    let sig_size = 16 + cert_der.len();
    let mut v = guid_bytes(X509_GUID).to_vec();
    v.extend_from_slice(&((28 + sig_size) as u32).to_le_bytes());
    v.extend_from_slice(&0u32.to_le_bytes());
    v.extend_from_slice(&(sig_size as u32).to_le_bytes());
    v.extend_from_slice(&check_guid(owner)?);
    v.extend_from_slice(cert_der);
    Ok(v)
}

/// Certificate file (PEM or DER) to DER.
pub fn load_cert(path: &str) -> R<Vec<u8>> {
    let raw = std::fs::read(path).map_err(|e| format!("{path}: {e}"))?;
    if raw.first() == Some(&0x30) {
        return Ok(raw);
    }
    Ok(sign::pem(path, &["CERTIFICATE"])?.1)
}

/// Writes vars_out = vars_in with PK, KEK, db set to the given certificates (owner GUID text) and Secure Boot on.
/// Equivalent to `virt-fw-vars --set-pk G pk --add-kek G kek --add-db G db --secure-boot` on an empty store.
pub fn enroll(vars_in: &str, vars_out: &str, owner: &str, pk: &str, kek: &str, db: &str) -> R<()> {
    let mut st = Store::parse(std::fs::read(vars_in).map_err(|e| format!("{vars_in}: {e}"))?)?;
    // db and KEK first, PK last: the PK ends setup mode
    st.set("db", IMAGE_SEC_GUID, ATTR_AUTH, &signature_list(owner, &load_cert(db)?)?)?;
    st.set("KEK", GLOBAL_GUID, ATTR_AUTH, &signature_list(owner, &load_cert(kek)?)?)?;
    st.set("PK", GLOBAL_GUID, ATTR_AUTH, &signature_list(owner, &load_cert(pk)?)?)?;
    st.set("SecureBootEnable", SB_ENABLE_GUID, ATTR_NV_BS, &[1])?;
    std::fs::write(vars_out, st.into_image()).map_err(|e| format!("{vars_out}: {e}"))
}

/// `derptool varstore <vars.fd>`: lists the variables of a store (for manual checks).
pub fn run(args: &[String]) -> i32 {
    if args.first().map(String::as_str) == Some("enroll") {
        let [_, vars_in, vars_out, pk, kek, db] = args else {
            eprintln!("usage: derptool varstore enroll <empty vars.fd> <out vars.fd> <PK cert> <KEK cert> <db cert>");
            return 2;
        };
        // owner GUID of keys enrolled by hand (any value; it only labels the entries)
        return match enroll(vars_in, vars_out, "6f1c2a52-5d0e-4a8b-9b53-0c3d9a1e7f11", pk, kek, db) {
            Ok(()) => 0,
            Err(e) => {
                eprintln!("varstore enroll: {e}");
                1
            }
        };
    }
    let Some(path) = args.first() else {
        eprintln!("usage: derptool varstore <vars.fd> | varstore enroll <in> <out> <PK> <KEK> <db>");
        return 2;
    };
    match describe(path) {
        Ok(text) => {
            print!("{text}");
            0
        }
        Err(e) => {
            eprintln!("varstore: {e}");
            1
        }
    }
}

fn describe(vars: &str) -> R<String> {
    let st = Store::parse(std::fs::read(vars).map_err(|e| format!("{vars}: {e}"))?)?;
    let mut s = String::new();
    for v in st.list() {
        s += &format!("{} {} attrs={:#x} state={:#x} size={}\n", v.guid, v.name, v.attrs, v.state, v.size);
    }
    Ok(s + &format!("{} bytes free\n", st.free_bytes()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn blank() -> Vec<u8> {
        let mut img = vec![0xFFu8; 0x2000];
        img[..0x48].fill(0);
        img[0x20..0x28].copy_from_slice(&0x2000u64.to_le_bytes());
        img[0x28..0x2C].copy_from_slice(FV_SIG);
        img[0x30..0x32].copy_from_slice(&0x48u16.to_le_bytes());
        img[0x48..0x58].copy_from_slice(&STORE_GUID);
        img[0x58..0x5C].copy_from_slice(&0x1000u32.to_le_bytes());
        img[0x5C] = 0x5A;
        img[0x5D] = 0xFE;
        img
    }

    #[test]
    fn guid_roundtrip() {
        assert_eq!(guid_text(&guid_bytes(GLOBAL_GUID)), GLOBAL_GUID);
    }

    #[test]
    fn set_and_list() {
        let mut st = Store::parse(blank()).unwrap();
        st.set("PK", GLOBAL_GUID, ATTR_AUTH, &[1, 2, 3]).unwrap();
        st.set("PK", GLOBAL_GUID, ATTR_AUTH, &[4]).unwrap();
        let l = st.list();
        assert_eq!(l.len(), 2);
        assert_eq!(l[0].state, 0x3D);
        assert_eq!(l[1].state, VAR_ADDED);
        assert!(Store::parse(st.into_image()).is_ok());
    }

    #[test]
    fn garbage_is_rejected() {
        let mut img = blank();
        img[0x64..0x66].copy_from_slice(&START_ID.to_le_bytes());
        img[0x64 + 36..0x64 + 40].copy_from_slice(&0xFFFF_FFF0u32.to_le_bytes());
        assert!(Store::parse(img).is_err());
    }
}
