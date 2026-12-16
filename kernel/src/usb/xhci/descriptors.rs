//! Interface and endpoint descriptor parsing.

use super::*;

impl Interface {
    /// (address, max packet) of the first endpoint of a type (2 bulk, 3 interrupt).
    pub fn endpoint(&self, kind: u8, input: bool) -> Option<(u8, u16)> {
        self.endpoints
            .iter()
            .find(|e| e.attributes & 3 == kind && (e.address >> 7 != 0) == input)
            .map(|e| (e.address, e.packet))
    }
}

pub fn interfaces(config: &[u8]) -> Vec<Interface> {
    interfaces_with_alt(config, 0)
}

/// The interfaces in their alternate setting `alt` (a USB network card has its bulk endpoints in setting 1).
pub fn interfaces_with_alt(config: &[u8], alt: u8) -> Vec<Interface> {
    let mut out: Vec<Interface> = Vec::new();
    let (mut at, mut active) = (0, false);
    while at + 2 <= config.len() {
        let len = config[at] as usize;
        if len < 2 || at + len > config.len() {
            break;
        }
        let d = &config[at..at + len];
        match d[1] {
            4 if len >= 9 => {
                active = d[3] == alt;
                if active {
                    out.push(Interface { number: d[2], class: [d[5], d[6], d[7]], endpoints: Vec::new() });
                }
            }
            5 if len >= 7 && active => {
                if let Some(i) = out.last_mut() {
                    let packet = u16::from_le_bytes([d[4], d[5]]);
                    i.endpoints.push(EndpointInfo {
                        address: d[2],
                        attributes: d[3],
                        packet,
                        interval: d[6],
                        burst: 0,
                        max_streams: 0,
                        pipe: 0,
                        use_streams: 0,
                    });
                }
            }
            0x30 if len >= 3 && active => {
                // SuperSpeed endpoint companion
                if let Some(e) = out.last_mut().and_then(|i| i.endpoints.last_mut()) {
                    e.burst = d[2];
                    if len >= 4 && e.attributes & 3 == 2 {
                        e.max_streams = d[3] & 0x1F;
                    }
                }
            }
            0x24 if len >= 3 && active => {
                // UAS pipe usage (other classes use this type before their endpoints: the class is checked)
                if let Some(i) = out.last_mut().filter(|i| i.class == [8, 6, 0x62]) {
                    if let Some(e) = i.endpoints.last_mut() {
                        e.pipe = d[2];
                    }
                }
            }
            _ => {}
        }
        at += len;
    }
    out
}
