//! The two ways a SCSI command gets to the device.

use super::{bot, uas};
use crate::block::Result;
use crate::dma::Dma;
use crate::usb::xhci::Controller;

/// How a command ended.
pub enum Reply {
    /// Good; the bytes that moved.
    Passed(usize),
    /// The device failed it. With the sense data where the transport brings it, else it has to be asked for.
    Failed(Option<[u8; 3]>),
}

pub enum Transport {
    Bulk(bot::Bulk),
    Uas(uas::Uas),
}

impl Transport {
    #[allow(clippy::too_many_arguments)]
    pub fn command(
        &mut self,
        c: &mut Controller,
        device: usize,
        io: &mut Dma,
        command: &[u8],
        data: u64,
        length: usize,
        read: bool,
    ) -> Result<Reply> {
        match self {
            Transport::Bulk(b) => b.command(c, device, io, command, data, length, read),
            Transport::Uas(u) => u.single(c, device, command, data, length, read),
        }
    }
}
