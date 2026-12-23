//! Process tokens and security identifiers. A program runs as one ordinary user: not elevated, medium integrity, no
//! privileges to switch on. That is what the answers say, so that a program does not assume rights it does not have.

use super::*;

/// The one token; every `OpenProcessToken` gives it.
const TOKEN: u64 = 0x5A00_0000;
const INVALID_HANDLE: u32 = 6;
const INVALID_PARAMETER: u32 = 87;
const INSUFFICIENT_BUFFER: u32 = 122;
const NO_TOKEN: u32 = 1008;
const NO_SUCH_PRIVILEGE: u32 = 1313;
const NOT_ALL_ASSIGNED: u32 = 1300;

/// S-1-5-21-1000000001-1000000002-1000000003-1001: the user of the program.
const USER_SID: [u32; 5] = [21, 1_000_000_001, 1_000_000_002, 1_000_000_003, 1001];
/// The names `LookupPrivilegeValue` knows, with their numbers.
const PRIVILEGES: [(&str, u32); 6] = [
    ("SeShutdownPrivilege", 19),
    ("SeDebugPrivilege", 20),
    ("SeBackupPrivilege", 17),
    ("SeRestorePrivilege", 18),
    ("SeChangeNotifyPrivilege", 23),
    ("SeSecurityPrivilege", 8),
];

/// The bytes of a SID: revision 1, the number of parts, the authority (big endian), the parts.
fn sid(authority: u8, parts: &[u32]) -> Vec<u8> {
    let mut data = alloc::vec![1, parts.len() as u8, 0, 0, 0, 0, 0, authority];
    parts.iter().for_each(|p| data.extend_from_slice(&p.to_le_bytes()));
    data
}

/// The SID as text, `S-1-5-32-544`.
fn sid_text(data: &[u8]) -> Option<String> {
    let authority = data.get(2..8)?.iter().fold(0u64, |v, &b| v << 8 | b as u64);
    let mut text = alloc::format!("S-{}-{authority}", data.first()?);
    for part in data.get(8..)?.chunks_exact(4) {
        text += &alloc::format!("-{}", u32::from_le_bytes([part[0], part[1], part[2], part[3]]));
    }
    Some(text)
}

impl Process {
    /// The bytes of the program's SID at `address`, if it is one.
    fn read_sid(&mut self, address: u64) -> Option<Vec<u8>> {
        if !self.accessible(address, 8, false) {
            return None;
        }
        let parts = (self.peek32(address) >> 8 & 0xFF) as u64;
        let length = 8 + 4 * parts;
        if self.peek32(address) & 0xFF != 1 || parts > 15 || !self.accessible(address, length, false) {
            return None;
        }
        (0..length).map(|i| self.read_byte(address + i).ok()).collect()
    }

    /// `GetTokenInformation(token, class, information, length, &needed)`.
    fn token_information(&mut self, [token, class, data, length]: [u64; 4], needed: u64) -> Result<(), u32> {
        if token != TOKEN {
            return Err(INVALID_HANDLE);
        }
        // a record with a SID and its attributes begins with the address of the SID, which follows it
        let labelled = |attributes: u32, sid: Vec<u8>| {
            let mut record = (data + 16).to_le_bytes().to_vec();
            record.extend_from_slice(&attributes.to_le_bytes());
            record.extend_from_slice(&[0; 4]);
            record.extend_from_slice(&sid);
            record
        };
        let record = match class as u32 {
            1 => labelled(0, sid(5, &USER_SID)),    // TokenUser
            8 => 1u32.to_le_bytes().to_vec(),       // TokenType: primary
            12 => 1u32.to_le_bytes().to_vec(),      // TokenSessionId
            18 => 1u32.to_le_bytes().to_vec(),      // TokenElevationType: default
            20 => 0u32.to_le_bytes().to_vec(),      // TokenElevation: not elevated
            25 => labelled(0x60, sid(16, &[8192])), // TokenIntegrityLevel: medium
            _ => return Err(INVALID_PARAMETER),
        };
        if !self.accessible(needed, 4, true) {
            return Err(INVALID_PARAMETER);
        }
        self.store_dword(needed, record.len() as u32);
        if (length & 0xFFFF_FFFF) < record.len() as u64 {
            return Err(INSUFFICIENT_BUFFER);
        }
        self.copy_out(data, &record).map_err(|_| INVALID_PARAMETER)
    }

    /// A block of the program's heap that holds `data`.
    fn give_block(&mut self, data: &[u8], out: u64) -> Result<(), u32> {
        let block = self.heap_alloc(data.len() as u64);
        if block == 0 || !self.accessible(out, 8, true) {
            return Err(8);
        }
        self.copy_out(block, data).map_err(|_| INVALID_PARAMETER)?;
        self.store_qword(out, block);
        Ok(())
    }
}

pub(super) fn call(p: &mut Process, rsp: u64, name: &str, a: [u64; 4]) -> Done {
    let answer = |p: &mut Process, result: Result<(), u32>| match result {
        Ok(()) => Done::Return(1),
        Err(error) => {
            p.set_error(error);
            Done::Return(0)
        }
    };
    let wide = name.ends_with('W');
    match name {
        // OpenProcessToken(process, access, &token)
        "OpenProcessToken" => {
            let done = p.process_handle(a[0]).map(|_| p.store_qword(a[2], TOKEN)).ok_or(INVALID_HANDLE);
            answer(p, done)
        }
        // no thread impersonates anybody
        "OpenThreadToken" => answer(p, Err(NO_TOKEN)),
        "CloseHandle" if a[0] == TOKEN => Done::Return(1),
        "GetTokenInformation" => {
            let needed = p.stack_argument(rsp, 0);
            let done = p.token_information(a, needed);
            answer(p, done)
        }
        // LookupPrivilegeValue(system, name, &luid)
        "LookupPrivilegeValueA" | "LookupPrivilegeValueW" => {
            let wanted = p.text_of(a[1], -1, wide).unwrap_or_default();
            let found = PRIVILEGES.iter().find(|(n, _)| n.eq_ignore_ascii_case(&wanted));
            let done = found.map(|&(_, luid)| p.store_qword(a[2], luid as u64)).ok_or(NO_SUCH_PRIVILEGE);
            answer(p, done)
        }
        // AdjustTokenPrivileges(token, disable all, new, length, previous, &needed): succeeds, and the last error
        // says that nothing was switched on
        "AdjustTokenPrivileges" => {
            if a[0] != TOKEN {
                return answer(p, Err(INVALID_HANDLE));
            }
            p.set_error(if a[1] & 0xFFFF_FFFF != 0 { 0 } else { NOT_ALL_ASSIGNED });
            Done::Return(1)
        }
        // AllocateAndInitializeSid(&authority, count, part 0 to 7, &sid)
        "AllocateAndInitializeSid" => {
            let count = (a[1] & 0xFF) as usize;
            let authority = p.read_byte(a[0].wrapping_add(5));
            let mut parts = [a[2] as u32, a[3] as u32, 0, 0, 0, 0, 0, 0];
            for (i, part) in parts.iter_mut().enumerate().skip(2) {
                *part = p.stack_argument(rsp, i as u64 - 2) as u32;
            }
            let out = p.stack_argument(rsp, 6);
            let done = match authority {
                Ok(authority) if (1..=8).contains(&count) => p.give_block(&sid(authority, &parts[..count]), out),
                _ => Err(INVALID_PARAMETER),
            };
            answer(p, done)
        }
        // the block stays in the program's heap
        "FreeSid" => Done::Return(0),
        "IsValidSid" => Done::Return(p.read_sid(a[0]).is_some() as u64),
        "GetLengthSid" => Done::Return(p.read_sid(a[0]).map_or(0, |s| s.len() as u64)),
        "EqualSid" => {
            let (one, two) = (p.read_sid(a[0]), p.read_sid(a[1]));
            Done::Return((one.is_some() && one == two) as u64)
        }
        // CheckTokenMembership(token or null, sid, &member): the user itself, Everyone and Users
        "CheckTokenMembership" => {
            let done = match p.read_sid(a[1]) {
                Some(s) if a[0] == 0 || a[0] == TOKEN => {
                    let member = s == sid(5, &USER_SID) || s == sid(1, &[0]) || s == sid(5, &[32, 545]);
                    p.store_dword(a[2], member as u32);
                    Ok(())
                }
                _ => Err(INVALID_PARAMETER),
            };
            answer(p, done)
        }
        // ConvertSidToStringSid(sid, &text): the text is freed with LocalFree
        "ConvertSidToStringSidA" | "ConvertSidToStringSidW" => {
            let text = p.read_sid(a[0]).and_then(|s| sid_text(&s));
            let done = text.ok_or(INVALID_PARAMETER).and_then(|text| {
                let data: Vec<u8> = match wide {
                    true => text.encode_utf16().chain([0]).flat_map(u16::to_le_bytes).collect(),
                    false => text.bytes().chain([0]).collect(),
                };
                p.give_block(&data, a[1])
            });
            answer(p, done)
        }
        "IsUserAnAdmin" => Done::Return(0),
        _ => Done::Next,
    }
}

pub(super) fn selftest() -> bool {
    sid_text(&sid(5, &[32, 544])).as_deref() == Some("S-1-5-32-544") && sid(16, &[8192]).len() == 12
}
