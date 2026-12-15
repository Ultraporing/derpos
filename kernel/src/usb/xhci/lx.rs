//! What the Linux driver layer asks of a device (see `usb/lx.rs`).

use super::*;

impl Controller {
    /// The device descriptor, the active configuration and the speed (xHCI speed id) of a live device.
    pub fn lx_device(&self, device: usize) -> Option<([u8; 18], &[u8], u32)> {
        let d = self.devices.get(device)?;
        (!d.dead && !d.gone && d.config.len() >= 9).then_some((d.descriptor, d.config.as_slice(), d.speed))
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
