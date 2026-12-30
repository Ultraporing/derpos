//! A guest that starts firmware (OVMF) the way a processor comes out of reset: in real mode at 0xFFFF0000:0xFFF0, with
//! the image mapped so that it ends at 4 GiB (docs/guest.md). The image is untrusted like the rest of the guest: it is
//! only ever executed inside it. Writes to it change the guest's own copy, so the firmware keeps its variables in
//! memory.

use super::fwcfg::FwCfg;
use super::pci::Bus;
use super::ram::Ram;
use super::vcpu::Vcpu;
use super::{Guest, Machine, lapics};
use crate::vm::hv::{self, Control, Registers};
use alloc::sync::Arc;

const IMAGE_MIN: usize = 64 << 10;
/// Below the I/O APIC at 0xFEC00000.
const IMAGE_MAX: usize = 16 << 20;
/// What firmware needs at least.
const MEMORY_MIN: usize = 128 << 20;
/// EDX out of reset: family 6.
const SIGNATURE: u64 = 0x600;

impl Guest {
    /// A guest with `bytes` of memory that runs the firmware `image`, with disks and a network card as for Linux, and
    /// with `screen` a picture the firmware sets up.
    pub fn firmware(
        bytes: usize,
        image: &[u8],
        disks: &[u64],
        overlay: usize,
        network: bool,
        screen: bool,
        cpus: usize,
    ) -> Result<Guest, &'static str> {
        hv::available()?;
        if image.len() < IMAGE_MIN || image.len() > IMAGE_MAX || image.len() % 4096 != 0 {
            return Err("not a firmware image (64 KiB to 16 MiB, in whole pages, such as OVMF_CODE.fd)");
        }
        if bytes < MEMORY_MIN {
            return Err("firmware needs at least 128 MiB");
        }
        let ram = Ram::with_rom(bytes, image)?;
        let pci = Bus::with_south_bridge(disks, overlay, network);
        let cpus = cpus.clamp(1, lapics::MAX);
        let firmware = FwCfg::new(bytes as u64, &pci.interrupts(), screen, cpus as u8);
        let (control, registers) = at_reset(ram.root())?;
        Guest::assemble(control, registers, ram, pci, cpus, None, Some(firmware))
    }
}

/// A processor as it comes out of reset.
fn at_reset(root: u64) -> Result<(Control, Registers), &'static str> {
    let mut control = Control::new(root)?;
    control.reset_vector();
    Ok((control, Registers { rdx: SIGNATURE, ..Registers::default() }))
}

/// The boot processor of a machine that is reset.
pub(super) fn boot_processor(shared: Arc<Machine>) -> Result<Vcpu, &'static str> {
    let (control, registers) = at_reset(shared.ram.root())?;
    Ok(Vcpu::new(0, control, registers, shared))
}
