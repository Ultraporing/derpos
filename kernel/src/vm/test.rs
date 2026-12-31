//! `vmtest`: a few real mode instructions in a guest, checked from outside, and the protection keys of a guest.

use super::{Exit, Machine};
use crate::println;

/// mov ax,0x1234; mov bx,0x1111; add ax,bx; mov [0x2000],ax; out 0xE9,al; mov al,ah; out 0xE9,al; in al,0x42;
/// out 0xE9,al; hlt
const CODE: [u8; 22] = [
    0xB8, 0x34, 0x12, 0xBB, 0x11, 0x11, 0x01, 0xD8, 0xA3, 0x00, 0x20, 0xE6, 0xE9, 0x88, 0xE0, 0xE6, 0xE9, 0xE4, 0x42,
    0xE6, 0xE9, 0xF4,
];
const START: usize = 0x1000;
/// CPUID 7 (does the guest have protection keys?), and if so: CR4.OSXSAVE and PKE, XSETBV with all that CPUID 0xD
/// offers, WRPKRU and RDPKRU. It writes to 0xE9 the PKU bit and then PKRU's low byte.
const KEYS: [u8; 75] = [
    0x66, 0xB8, 0x07, 0x00, 0x00, 0x00, 0x66, 0x31, 0xC9, 0x0F, 0xA2, 0x88, 0xC8, 0x24, 0x08, 0xE6, 0xE9, 0x74, 0x37,
    0x0F, 0x20, 0xE0, 0x66, 0x0D, 0x00, 0x00, 0x44, 0x00, 0x0F, 0x22, 0xE0, 0x66, 0xB8, 0x0D, 0x00, 0x00, 0x00, 0x66,
    0x31, 0xC9, 0x0F, 0xA2, 0x66, 0x31, 0xC9, 0x66, 0x31, 0xD2, 0x0F, 0x01, 0xD1, 0x66, 0xB8, 0x50, 0x55, 0x55, 0x55,
    0x66, 0x31, 0xC9, 0x66, 0x31, 0xD2, 0x0F, 0x01, 0xEF, 0x66, 0x31, 0xC9, 0x0F, 0x01, 0xEE, 0xE6, 0xE9, 0xF4,
];

pub fn vmtest() {
    match run().and_then(|()| keys()) {
        Ok(()) => println!("vmtest: OK"),
        Err(e) => println!("vmtest: {e}"),
    }
}

fn run() -> Result<(), &'static str> {
    let mut machine = Machine::new(64 << 10)?;
    machine.memory.ram()[START..START + CODE.len()].copy_from_slice(&CODE);
    machine.set_entry(START as u16);
    let mut written = [0u8; 3];
    let mut count = 0;
    for _ in 0..10_000 {
        match machine.run() {
            Exit::Out { port: 0xE9, value, bytes: 1 } if count < written.len() => {
                written[count] = value as u8;
                count += 1;
            }
            Exit::In { port: 0x42, bytes: 1 } => machine.answer(0x99, 1),
            Exit::Interrupted | Exit::Iret => {}
            Exit::Call { .. } => return Err("unexpected VMMCALL"),
            Exit::Halt => {
                let stored = machine.memory.ram()[0x2000..0x2002] == [0x45, 0x23];
                return if stored && written == [0x45, 0x23, 0x99] { Ok(()) } else { Err("wrong results") };
            }
            Exit::Out { .. } | Exit::In { .. } => return Err("unexpected port access"),
            Exit::TaskSwitch => return Err("unexpected task switch"),
            Exit::Other(code) => {
                println!("exit code {code:#x}");
                return Err("unexpected exit");
            }
        }
    }
    Err("the guest did not finish")
}

fn keys() -> Result<(), &'static str> {
    let mut machine = Machine::new(64 << 10)?;
    machine.memory.ram()[START..START + KEYS.len()].copy_from_slice(&KEYS);
    machine.set_entry(START as u16);
    let expected: &[u8] = if crate::cpu::features::protection_keys() { &[8, 0x50] } else { &[0] };
    let mut written = alloc::vec::Vec::new();
    for _ in 0..10_000 {
        match machine.run() {
            Exit::Out { port: 0xE9, value, bytes: 1 } if written.len() < 4 => written.push(value as u8),
            Exit::Interrupted | Exit::Iret => {}
            Exit::Halt => return if written == expected { Ok(()) } else { Err("wrong protection keys") },
            _ => return Err("unexpected exit with protection keys"),
        }
    }
    Err("the guest did not finish")
}
