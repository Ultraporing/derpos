//! `vmtest`: a few real mode instructions in a guest, checked from outside.

use super::{Exit, Machine};
use crate::println;

/// mov ax,0x1234; mov bx,0x1111; add ax,bx; mov [0x2000],ax; out 0xE9,al; mov al,ah; out 0xE9,al; in al,0x42;
/// out 0xE9,al; hlt
const CODE: [u8; 22] = [
    0xB8, 0x34, 0x12, 0xBB, 0x11, 0x11, 0x01, 0xD8, 0xA3, 0x00, 0x20, 0xE6, 0xE9, 0x88, 0xE0, 0xE6, 0xE9, 0xE4, 0x42,
    0xE6, 0xE9, 0xF4,
];
const START: usize = 0x1000;

pub fn vmtest() {
    match run() {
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
