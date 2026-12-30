//! A firmware guest that reboots gets its machine back as at power on: the processors at the reset vector, the devices
//! reset. What a real machine keeps over a warm reset stays: the RAM (where OVMF holds its variables) and what was
//! written to the disks; the firmware region is the image again. A kernel that was started directly has no firmware to start again, so its
//! reboot ends the guest.

use super::vcpu::Vcpu;
use super::{Guest, Legacy, Machine, firmware};
use crate::vm::hv::{Control, Registers};
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::sync::atomic::Ordering::SeqCst;

impl Guest {
    /// The processors besides the boot processor, waiting to be started.
    pub(super) fn secondaries(shared: &Arc<Machine>) -> Result<Vec<Vcpu>, &'static str> {
        let mut others = Vec::new();
        for index in 1..shared.bus.count() {
            let control = Control::new(shared.ram.root())?;
            others.push(Vcpu::new(index, control, Registers::default(), shared.clone()));
        }
        Ok(others)
    }

    /// Resets the machine; no processor of it may be running.
    pub(super) fn reboot(&mut self) -> Result<(), &'static str> {
        let shared = self.boot.shared.clone();
        shared.ram.restore_rom();
        shared.bus.reset();
        {
            let mut pci = shared.pci.lock();
            pci.reset();
            shared.publish_ports(&pci);
        }
        {
            let mut legacy = shared.legacy.lock();
            let mut firmware = legacy.firmware.take();
            if let Some(firmware) = &mut firmware {
                firmware.reset();
            }
            // the picture is shown again once the firmware has set it up
            *legacy = Legacy::new(shared.bus.count(), None, firmware);
        }
        shared.quiet.store(0, SeqCst);
        shared.attention.store(false, SeqCst);
        shared.stopping.store(false, SeqCst);
        self.boot = firmware::boot_processor(shared.clone())?;
        self.others = Guest::secondaries(&shared)?;
        Ok(())
    }
}
