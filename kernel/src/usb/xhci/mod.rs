//! xHCI host controller: rings, commands, transfers, enumeration of root ports.

use super::delay_ms;
use crate::dma::Dma;
use crate::{cpu, pci, println};
use alloc::string::String;
use alloc::vec::Vec;
use core::sync::atomic::{Ordering, fence};

mod descriptors;
mod device;
mod events;
mod hotplug;
mod hub;
mod lx;
mod start;
mod streams;
mod stuck;
mod transfer;

pub use descriptors::{interfaces, interfaces_with_alt};
pub use hub::selftest as hub_selftest;
pub use start::start;

const RING_TRBS: usize = 256; // one page; the last TRB links back
const MAX_DEVICES: usize = 16;

const NORMAL: u32 = 1;
const SETUP: u32 = 2;
const DATA: u32 = 3;
const STATUS: u32 = 4;
const LINK: u32 = 6;
const ENABLE_SLOT: u32 = 9;
const DISABLE_SLOT: u32 = 10;
const ADDRESS_DEVICE: u32 = 11;
const CONFIGURE_ENDPOINT: u32 = 12;
const EVALUATE_CONTEXT: u32 = 13;
const RESET_ENDPOINT: u32 = 14;
const STOP_ENDPOINT: u32 = 15;
const SET_DEQUEUE: u32 = 16;
const TRANSFER_EVENT: u32 = 32;
const COMMAND_EVENT: u32 = 33;

const ISP: u32 = 1 << 2;
const IOC: u32 = 1 << 5;
const IDT: u32 = 1 << 6;

const CC_SUCCESS: u8 = 1;
const CC_STALL: u8 = 6;
const CC_SHORT: u8 = 13;

// operational registers
const USBCMD: usize = 0x00;
const USBSTS: usize = 0x04;
const PAGESIZE: usize = 0x08;
const CRCR: usize = 0x18;
const DCBAAP: usize = 0x30;
const CONFIG: usize = 0x38;

// PORTSC
const CCS: u32 = 1;
const PED: u32 = 1 << 1;
const PR: u32 = 1 << 4;
const PP: u32 = 1 << 9;
const WRC: u32 = 1 << 19;
const PRC: u32 = 1 << 21;
const WPR: u32 = 1 << 31;
const CHANGES: u32 = 0x00FE_0000;
const KEEP: u32 = 0x0E00_C3E0;

#[derive(Debug, PartialEq)]
pub enum Error {
    Failed,
    Stalled,
}

pub type Result<T> = core::result::Result<T, Error>;

fn read32(at: usize) -> u32 {
    unsafe { (at as *const u32).read_volatile() }
}

fn write32(at: usize, value: u32) {
    unsafe { (at as *mut u32).write_volatile(value) }
}

fn write64(at: usize, value: u64) {
    write32(at, value as u32);
    write32(at + 4, (value >> 32) as u32);
}

fn wait(at: usize, mask: u32, want: u32, ms: u64) -> bool {
    let end = cpu::Deadline::after_ms(ms);
    while read32(at) & mask != want {
        if end.expired() {
            return false;
        }
        core::hint::spin_loop();
    }
    true
}

fn wait_any(at: usize, mask: u32, ms: u64) -> bool {
    let end = cpu::Deadline::after_ms(ms);
    while read32(at) & mask == 0 {
        if end.expired() {
            return false;
        }
        core::hint::spin_loop();
    }
    true
}

struct Ring {
    page: Dma,
    index: usize,
    cycle: u32,
}

impl Ring {
    fn new() -> Option<Ring> {
        let mut page = Dma::new(4096)?;
        let link = (RING_TRBS - 1) * 16;
        let base = page.addr();
        page.write32(link, base as u32);
        page.write32(link + 4, (base >> 32) as u32);
        page.write32(link + 12, LINK << 10 | 2);
        Some(Ring { page, index: 0, cycle: 1 })
    }

    /// Dequeue pointer value for the next TRB, including the cycle state.
    fn head(&self) -> u64 {
        (self.page.addr() + self.index as u64 * 16) | self.cycle as u64
    }

    /// Writes one TRB and returns its address. The cycle bit is written last.
    fn push(&mut self, parameter: u64, status: u32, control: u32) -> u64 {
        let at = self.index * 16;
        let address = self.page.addr() + at as u64;
        self.page.write32(at, parameter as u32);
        self.page.write32(at + 4, (parameter >> 32) as u32);
        self.page.write32(at + 8, status);
        fence(Ordering::SeqCst);
        self.page.write32(at + 12, control | self.cycle);
        self.index += 1;
        if self.index == RING_TRBS - 1 {
            self.page.write32(self.index * 16 + 12, LINK << 10 | 2 | self.cycle);
            self.index = 0;
            self.cycle ^= 1;
        }
        fence(Ordering::SeqCst);
        address
    }
}

#[derive(Default)]
struct Endpoint {
    ring: Option<Ring>,
    data_trb: u64,
    last_trb: u64,
    length: u32,
    residual: u32,
    busy: bool,
    submitted: bool,
    code: u8,
    /// The tick the transfer was queued, and whether its doorbell was rung a second time (`stuck.rs`).
    since: u64,
    rung_again: bool,
    /// A bulk endpoint with streams has no ring of its own but one per stream.
    streams: Option<streams::Streams>,
}

pub struct Device {
    slot: u8,
    /// The port of the root hub the device hangs on (behind hubs too).
    port: usize,
    /// The hub ports on the way, a nibble each (0: on the root port itself).
    route: u32,
    /// Hub and port of the transaction translator of a low or full speed device behind a high speed hub.
    tt: Option<(u8, u8)>,
    hub_ports: u8,
    hub_ttt: u32,
    hub_multi: bool,
    speed: u32,
    pub dead: bool,
    /// Counts the devices that used this entry: whoever holds the entry's number (a disk) compares it, so a new
    /// device in a reused entry is not taken for the old one.
    pub generation: u32,
    /// Unplugged: no longer listed.
    pub gone: bool,
    /// The tick of the last bulk OUT transfer to this device that none of its IN transfers has answered since, else
    /// 0, and how far the watchdog went for it: 0 nothing, 1 doorbell rung again, 2 restarted (`stuck.rs`, #209).
    last_out: u64,
    out_step: u8,
    input: Dma,
    output: Dma,
    buffer: Dma,
    endpoints: [Endpoint; 32], // by device context index, 1 = EP0
    descriptor: [u8; 18],
    pub config: Vec<u8>,
    product: String,
    pub drivers: Vec<&'static str>,
    /// Given to the Linux driver layer (`lx.rs`).
    lx: bool,
}

/// An interface (alternate setting 0) with its endpoint descriptors.
#[derive(Clone)]
pub struct Interface {
    pub number: u8,
    pub class: [u8; 3],
    pub endpoints: Vec<EndpointInfo>,
}

#[derive(Clone)]
pub struct EndpointInfo {
    pub address: u8,
    pub attributes: u8,
    pub packet: u16,
    interval: u8,
    burst: u8,
    /// SuperSpeed bulk: the device takes 2^max_streams streams (0: none).
    pub max_streams: u8,
    /// UAS pipe usage: 1 command, 2 status, 3 data in, 4 data out (0: not said).
    pub pipe: u8,
    /// Set by a driver before `configure`: a stream context array of 2^use_streams entries (0: no streams).
    pub use_streams: u8,
}

struct EventRing {
    page: Dma,
    index: usize,
    cycle: u32,
    registers: usize, // of its interrupter
}

pub struct Controller {
    function: pci::Function,
    op: usize,
    runtime: usize,
    doorbells: usize,
    context_size: usize,
    max_slots: u32,
    ports: usize,
    max_psa: u8, // log2 of the largest stream context array, 0 without streams
    port_major: [u8; 256],
    dcbaa: Dma,
    command_ring: Ring,
    /// Ring 0: what a thread waits for. Ring 1, where there is a second message: what devices report by themselves.
    rings: Vec<EventRing>,
    command_trb: u64,
    command_result: Option<(u8, u8)>,
    dead: bool,
    interrupt: bool, // events raise a message interrupt, waiting threads sleep
    pub devices: Vec<Device>,
    /// Devices set up since the class drivers last looked.
    pub fresh: Vec<usize>,
    /// Devices that were removed since the class drivers last looked.
    pub removed: Vec<usize>,
    /// A device of the Linux driver layer was removed. Kept apart from `removed`: its entry may be a new device's
    /// before anybody looks.
    #[cfg(feature = "linux-drivers")]
    pub lx_lost: bool,
    next_look: u64,
    next_hub_look: u64,
    settle: [u64; 256],
    _tables: Vec<Dma>, // event ring segment table and scratchpad pages
}

impl Controller {
    /// Events raise a message: nobody needs to look for them at every tick.
    pub fn interrupt_driven(&self) -> bool {
        self.interrupt || self.dead
    }

    /// The tick at which the root ports want their next look (hot plug); never for a controller given up.
    pub fn next_look(&self) -> u64 {
        if self.dead { u64::MAX } else { self.next_look }
    }
}

fn dci(address: u8) -> usize {
    (address & 15) as usize * 2 + (address >> 7) as usize
}
