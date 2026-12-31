//! The information units of UAS (big endian).

pub enum Iu {
    /// The command is complete.
    /// `deferred`: the sense data is about an earlier command.
    Sense { tag: u16, status: u8, sense: [u8; 3], deferred: bool },
    /// The answer to a task management function (or to a command the device could not take).
    Response { tag: u16, code: u8 },
    /// High speed only: the device wants the data of this command now.
    Ready { tag: u16, read: bool },
}

/// Parses what came on the status pipe; `None` for anything else, however short or long.
pub fn parse(data: &[u8]) -> Option<Iu> {
    let &[id, _, high, low, ..] = data else { return None };
    let tag = u16::from_be_bytes([high, low]);
    match id {
        3 => {
            let status = *data.get(6)?;
            let claimed = u16::from_be_bytes([*data.get(14)?, *data.get(15)?]) as usize;
            let sense = data.get(16..)?;
            let sense = &sense[..claimed.min(sense.len())];
            let deferred = matches!(sense.first().map(|code| code & 0x7F), Some(0x71 | 0x73));
            Some(Iu::Sense { tag, status, sense: sense_of(sense), deferred })
        }
        4 => Some(Iu::Response { tag, code: *data.get(7)? }),
        6 => Some(Iu::Ready { tag, read: true }),
        7 => Some(Iu::Ready { tag, read: false }),
        _ => None,
    }
}

/// Sense key, additional sense code and qualifier of fixed or descriptor format sense data.
fn sense_of(d: &[u8]) -> [u8; 3] {
    let byte = |n: usize| d.get(n).copied().unwrap_or(0);
    match byte(0) & 0x7F {
        0x70 | 0x71 => [byte(2) & 0x0F, byte(12), byte(13)],
        0x72 | 0x73 => [byte(1) & 0x0F, byte(2), byte(3)],
        _ => [0xFF, 0, 0],
    }
}

/// COMMAND IU: simple task, LUN 0, a CDB of 16 bytes.
pub fn command(tag: u16, cdb: &[u8; 16]) -> [u8; 32] {
    let mut iu = [0; 32];
    iu[0] = 1;
    iu[2..4].copy_from_slice(&tag.to_be_bytes());
    iu[16..].copy_from_slice(cdb);
    iu
}

/// TASK MANAGEMENT IU: LOGICAL UNIT RESET of LUN 0.
pub fn task_reset(tag: u16) -> [u8; 16] {
    let mut iu = [0; 16];
    iu[0] = 5;
    iu[2..4].copy_from_slice(&tag.to_be_bytes());
    iu[4] = 0x08;
    iu
}

/// Hostile status IUs: cut short, lying about their sense length, unknown.
pub fn selftest() -> bool {
    let mut sense = [0u8; 34];
    (sense[0], sense[3], sense[6], sense[15]) = (3, 7, 2, 18);
    (sense[16], sense[18], sense[28], sense[29]) = (0x70, 5, 0x24, 1);
    let full = matches!(parse(&sense), Some(Iu::Sense { tag: 7, status: 2, sense: [5, 0x24, 1], deferred: false }));
    let cut = (0..16).all(|n| parse(&sense[..n]).is_none());
    sense[14] = 0xFF; // a sense length far past the data
    let lying = matches!(parse(&sense[..19]), Some(Iu::Sense { sense: [5, 0, 0], .. }));
    let empty = matches!(parse(&sense[..16]), Some(Iu::Sense { sense: [0xFF, 0, 0], .. }));
    let ready = matches!(parse(&[6, 0, 1, 2]), Some(Iu::Ready { tag: 0x102, read: true }));
    full && cut && lying && empty && ready && parse(&[9, 0, 0, 1]).is_none() && parse(&[4, 0, 0, 1]).is_none()
}
