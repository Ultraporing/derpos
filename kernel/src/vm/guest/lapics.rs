//! What the processors of the guest and its devices hand each other: interrupts, INIT, start-up and NMI messages wait
//! in a mailbox per local APIC until its processor takes them. All of it is atomics, so no sender ever waits for
//! another processor. Destinations and vectors come from the guest. Uses nothing of the kernel, so `derptool` tests it.

use super::apic::Apic;
use core::sync::atomic::{AtomicBool, AtomicU32, Ordering::SeqCst};

/// Processors a guest can have.
pub const MAX: usize = 8;
/// `Mailbox::host` of a processor that is not inside the guest.
pub const NOWHERE: u32 = u32::MAX;

const NMI: u32 = 1;
const INIT: u32 = 1 << 1;
const STARTUP: u32 = 1 << 2;
const STARTUP_VECTOR: u32 = 0xFF << 8;

/// The messages besides interrupts that waited.
#[derive(Default, Clone, Copy, PartialEq, Eq, Debug)]
pub struct Events {
    pub nmi: bool,
    pub init: bool,
    /// The vector of a start-up message; it came after the INIT, if there is one.
    pub startup: Option<u8>,
}

pub struct Mailbox {
    request: [AtomicU32; 8],
    level: [AtomicU32; 8],
    events: AtomicU32,
    /// What the APIC accepts and answers to, as its processor published it.
    on: AtomicBool,
    logical: AtomicU32,
    format: AtomicU32,
    /// The processor sleeps (a sender wakes its thread).
    pub halted: AtomicBool,
    /// The APIC id of the host core it runs the guest on (a sender interrupts it), else `NOWHERE`.
    pub host: AtomicU32,
}

impl Mailbox {
    fn new() -> Mailbox {
        Mailbox {
            request: Default::default(),
            level: Default::default(),
            events: AtomicU32::new(0),
            on: AtomicBool::new(false),
            logical: AtomicU32::new(0),
            format: AtomicU32::new(u32::MAX),
            halted: AtomicBool::new(false),
            host: AtomicU32::new(NOWHERE),
        }
    }

    fn waiting(&self) -> bool {
        self.events.load(SeqCst) != 0 || self.request.iter().any(|r| r.load(SeqCst) != 0)
    }
}

pub struct Lapics {
    boxes: [Mailbox; MAX],
    count: usize,
    /// Processors that got something new and have to be told.
    kicks: AtomicU32,
}

impl Lapics {
    pub fn new(count: usize) -> Lapics {
        Lapics { boxes: core::array::from_fn(|_| Mailbox::new()), count: count.clamp(1, MAX), kicks: AtomicU32::new(0) }
    }

    /// The machine was reset: nothing waits for any processor. None may be running.
    pub fn reset(&self) {
        for mailbox in &self.boxes {
            mailbox.request.iter().chain(&mailbox.level).for_each(|word| word.store(0, SeqCst));
            mailbox.events.store(0, SeqCst);
            mailbox.on.store(false, SeqCst);
            mailbox.logical.store(0, SeqCst);
            mailbox.format.store(u32::MAX, SeqCst);
            mailbox.halted.store(false, SeqCst);
            mailbox.host.store(NOWHERE, SeqCst);
        }
        self.kicks.store(0, SeqCst);
    }

    pub fn count(&self) -> usize {
        self.count
    }

    /// One bit per processor of the guest.
    pub fn all(&self) -> u32 {
        (1 << self.count) - 1
    }

    pub fn mailbox(&self, index: usize) -> &Mailbox {
        &self.boxes[index]
    }

    /// The processor `index` changed what its APIC accepts or answers to.
    pub fn publish(&self, index: usize, apic: &Apic) {
        let (logical, format) = apic.address();
        self.boxes[index].logical.store(logical, SeqCst);
        self.boxes[index].format.store(format, SeqCst);
        self.boxes[index].on.store(apic.on(), SeqCst);
    }

    /// Does a message to `destination` (physical or logical) reach the processor `index`?
    fn addressed(&self, index: usize, destination: u8, logical: bool) -> bool {
        if !logical {
            return usize::from(destination) == index || destination == 0xFF;
        }
        let id = (self.boxes[index].logical.load(SeqCst) >> 24) as u8;
        if self.boxes[index].format.load(SeqCst) >> 28 == 0xF {
            destination & id != 0
        } else {
            // clusters of four: the upper half names the cluster, the lower one processors in it
            destination == 0xFF || destination >> 4 == id >> 4 && destination & id & 0xF != 0
        }
    }

    fn mark(&self, index: usize) {
        self.kicks.fetch_or(1 << index, SeqCst);
    }

    /// An interrupt for the processor `index`; false: its APIC does not accept it.
    fn post(&self, index: usize, vector: u8, level: bool) -> bool {
        let mailbox = &self.boxes[index];
        if !mailbox.on.load(SeqCst) || vector < 16 {
            return false;
        }
        let (word, bit) = (usize::from(vector >> 5), 1u32 << (vector & 31));
        if level {
            mailbox.level[word].fetch_or(bit, SeqCst);
        } else {
            mailbox.level[word].fetch_and(!bit, SeqCst);
        }
        // one that waits already has been announced
        if mailbox.request[word].fetch_or(bit, SeqCst) & bit == 0 {
            self.mark(index);
        }
        true
    }

    /// An interrupt to a destination, to all it names or (`lowest` priority) to the first that takes it; false if none
    /// did.
    pub fn fixed(&self, destination: u8, logical: bool, lowest: bool, vector: u8, level: bool) -> bool {
        let mut accepted = false;
        for index in 0..self.count {
            if self.addressed(index, destination, logical) && self.post(index, vector, level) {
                accepted = true;
                if lowest {
                    break;
                }
            }
        }
        accepted
    }

    fn signal(&self, index: usize, event: u32) {
        let mailbox = &self.boxes[index];
        if event & INIT != 0 {
            // a start-up message before it is stale
            mailbox.events.fetch_and(!(STARTUP | STARTUP_VECTOR), SeqCst);
        }
        if event & STARTUP != 0 {
            mailbox.events.fetch_and(!STARTUP_VECTOR, SeqCst);
        }
        mailbox.events.fetch_or(event, SeqCst);
        self.mark(index);
    }

    /// The interrupt command of the processor `from`: `command` is the low word of the ICR, `destination` the APIC id
    /// in the high one.
    pub fn send(&self, from: usize, command: u32, destination: u8) {
        let (vector, mode) = (command as u8, command >> 8 & 7);
        let logical = command & 1 << 11 != 0;
        let shorthand = command >> 18 & 3;
        // "INIT level de-assert" only synchronises arbitration ids
        if mode == 5 && command & 1 << 14 == 0 && command & 1 << 15 != 0 {
            return;
        }
        for index in 0..self.count {
            let named = match shorthand {
                0 => self.addressed(index, destination, logical),
                1 => index == from,
                2 => true,
                _ => index != from,
            };
            if !named {
                continue;
            }
            match mode {
                0 => {
                    self.post(index, vector, false);
                }
                1 => {
                    if self.post(index, vector, false) {
                        return;
                    }
                }
                4 => self.signal(index, NMI),
                5 => self.signal(index, INIT),
                6 => self.signal(index, STARTUP | u32::from(vector) << 8),
                _ => {}
            }
        }
    }

    /// Is something waiting for the processor `index`?
    pub fn pending(&self, index: usize) -> bool {
        self.boxes[index].waiting()
    }

    /// Has any processor an INIT, start-up or NMI message it has not seen?
    pub fn any_event(&self) -> bool {
        self.boxes[..self.count].iter().any(|b| b.events.load(SeqCst) != 0)
    }

    /// The processor `index` takes what waits for it: interrupts go into its `apic`.
    pub fn take(&self, index: usize, apic: &mut Apic) -> Events {
        let mailbox = &self.boxes[index];
        let events = mailbox.events.swap(0, SeqCst);
        for (word, request) in mailbox.request.iter().enumerate() {
            if request.load(SeqCst) == 0 {
                continue;
            }
            let mut bits = request.swap(0, SeqCst);
            let level = mailbox.level[word].load(SeqCst);
            while bits != 0 {
                let bit = bits.trailing_zeros();
                apic.deliver((word as u32 * 32 + bit) as u8, level >> bit & 1 != 0);
                bits &= bits - 1;
            }
        }
        Events {
            nmi: events & NMI != 0,
            init: events & INIT != 0,
            startup: (events & STARTUP != 0).then_some((events >> 8) as u8),
        }
    }

    /// The processors to tell since the last call.
    pub fn take_kicks(&self) -> u32 {
        if self.kicks.load(SeqCst) == 0 { 0 } else { self.kicks.swap(0, SeqCst) }
    }
}
