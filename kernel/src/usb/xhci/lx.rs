//! What the Linux driver layer asks of a device (see `usb/lx.rs`). The layer only gets devices that no driver of
//! DerpOS took: it must never reconfigure a keyboard, a stick or a hub that is in use.

use super::*;

impl Controller {
    /// The device descriptor, the active configuration and the speed (xHCI speed id) of a live device that no driver
    /// of DerpOS has. Only looks: `lx_claim` gives it to the Linux layer.
    pub fn lx_peek(&self, device: usize) -> Option<([u8; 18], &[u8], u32)> {
        let d = self.devices.get(device)?;
        // descriptor byte 4 is the device class, 9 a hub
        if d.dead || d.gone || d.config.len() < 9 || !d.drivers.is_empty() || d.descriptor[4] == 9 {
            return None;
        }
        Some((d.descriptor, d.config.as_slice(), d.speed))
    }

    /// `lx_peek`, and the device is the Linux layer's from then on (`lx_owns`).
    pub fn lx_claim(&mut self, device: usize) -> Option<([u8; 18], &[u8], u32)> {
        self.lx_peek(device)?;
        self.devices[device].lx = true;
        self.lx_peek(device)
    }

    /// Is the entry's device the Linux layer's? Still true after it is unplugged, until the entry is reused.
    pub fn lx_had(&self, device: usize) -> bool {
        self.devices.get(device).is_some_and(|d| d.lx)
    }

    /// Is this entry still the device the Linux layer was given? Not once it is unplugged, and not for the device
    /// that reuses the entry.
    pub fn lx_owns(&self, device: usize) -> bool {
        self.devices.get(device).is_some_and(|d| d.lx && !d.dead && !d.gone)
    }

    /// SET_CONFIGURATION with the descriptor of that configuration, which becomes the device's own.
    pub fn lx_set_config(&mut self, device: usize, config: &[u8]) -> Result<()> {
        if config.len() < 9 {
            return Err(Error::Failed);
        }
        self.control(device, 0x00, 9, config[5] as u16, 0, &mut [])?;
        self.devices[device].config = config.to_vec();
        Ok(())
    }

    /// SET_INTERFACE, and the endpoints of that setting made ready.
    pub fn lx_select(&mut self, device: usize, interface: u8, alt: u8) -> Result<()> {
        let config = self.devices.get(device).ok_or(Error::Failed)?.config.clone();
        let found = descriptors::interfaces_with_alt(&config, alt).into_iter().find(|i| i.number == interface);
        let Some(found) = found else { return Err(Error::Failed) };
        // a device with one setting may refuse SET_INTERFACE (STALL): then there is nothing to switch
        if alt != 0 {
            self.control(device, 0x01, 11, alt as u16, interface as u16, &mut [])?;
        }
        self.configure(device, &found)
    }
}
