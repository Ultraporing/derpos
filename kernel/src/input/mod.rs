//! The input layer: every key press and release and every pointer report of the PS/2, USB and serial
//! drivers enters here as an `Event`, whatever device it came from (docs/input.md).
//!
//! `submit` first runs the kernel's hooks (`hook`): they see each event before anyone else and may
//! consume it (Ctrl+C, the chord that leaves the desktop). What is left goes to the queue of the
//! focused `Target` (keys) or of the desktop (pointer). Consumers read their own queue with
//! `next_event` or `next_char`. All queues are bounded; when one is full the oldest event is dropped
//! and counted.

mod builtin;
pub mod codes;
pub mod encode;
mod event;
pub mod hook;
pub mod ps2;
mod queue;
pub mod repeat;
pub mod script;
mod target;

pub use event::{Event, KeyEvent, Mods, MouseEvent, Source};
pub use target::{
    Target, close, drop_typed, flushes, focus, open, queues, room, route_serial, set_focus, want_pointer, wants_pointer,
};

use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};

static DROPPED: AtomicU64 = AtomicU64::new(0);
static MOUSE_WANTED: AtomicBool = AtomicBool::new(false);
static POLLING: AtomicBool = AtomicBool::new(false);
/// A device that is there has no interrupt: the input thread looks at every tick.
static TICK_POLL: AtomicBool = AtomicBool::new(false);
/// A device interrupt came since the input thread last started to look.
static KICKED: AtomicBool = AtomicBool::new(false);
/// The longest the input thread sleeps when every device has an interrupt: a lost one costs at most this.
const FALLBACK_TICKS: u64 = crate::cpu::TIMER_HZ / 4;

/// Every input device that is there raises an interrupt: nobody needs to look for input in a busy loop.
pub fn interrupt_driven() -> bool {
    !TICK_POLL.load(Ordering::Relaxed)
}

/// Called by device interrupt handlers: there is input to read.
pub fn kick() -> crate::irq::Claim {
    KICKED.store(true, Ordering::Release);
    crate::task::wake(crate::task::INPUT_KEY);
    crate::irq::Claim::Woke
}

/// Keyboard, mouse and serial port tell the input thread that they have something; without an IOAPIC the tick does.
/// Each handler first asks its device whether it has a byte (the status port only, nothing is read away).
fn route_interrupts() {
    use crate::irq::{Claim, Handler, route_isa};
    let ps2: Handler = |_| if crate::cpu::inb(0x64) & 1 != 0 { kick() } else { Claim::NotMine };
    let serial: Handler = |_| if crate::cpu::inb(0x3FD) & 1 != 0 { kick() } else { Claim::NotMine };
    if crate::keyboard::enable_interrupts() {
        let keyboard = route_isa(1, "ps2 keyboard", ps2, 0).is_some();
        let mouse = route_isa(12, "ps2 mouse", ps2, 0).is_some();
        if !keyboard || !mouse {
            TICK_POLL.store(true, Ordering::Relaxed);
        }
    }
    if route_isa(4, "com1", serial, 0).is_some() {
        crate::serial::enable_interrupt();
    } else {
        TICK_POLL.store(true, Ordering::Relaxed);
    }
}

/// Runs `job`, which talks to a device itself, while nobody else reads the devices.
pub fn exclusive<R>(job: impl FnOnce() -> R) -> R {
    while POLLING.swap(true, Ordering::Acquire) {
        crate::task::yield_now();
    }
    let result = job();
    POLLING.store(false, Ordering::Release);
    result
}

/// Registers the kernel's own hooks and starts the input thread. Once, at boot.
pub fn init() {
    builtin::register_all();
    route_interrupts();
    repeat::apply_ps2(); // the PS/2 keyboard repeats like the USB ones from the start
    // parked until a device interrupt wakes it; a slow look covers a lost one, the tick devices without
    crate::task::spawn(|| {
        loop {
            KICKED.store(false, Ordering::Release);
            let due = poll();
            let ticks = if TICK_POLL.load(Ordering::Relaxed) {
                1
            } else {
                due.saturating_sub(crate::cpu::ticks()).clamp(1, FALLBACK_TICKS)
            };
            crate::irq::sleep_unless(crate::task::INPUT_KEY, ticks, || KICKED.load(Ordering::Acquire));
        }
    });
}

/// The keys of the caller's text console (its shell and the program it runs in the foreground).
pub fn console_target() -> Target {
    Target::console(crate::task::console())
}

/// Where a key goes: to the focused target, except that the serial port always types on console 1 while a text
/// console is on the screen (the serial line belongs to console 1).
pub fn key_target(key: &KeyEvent) -> Target {
    match focus() {
        target if key.source == Source::Serial && target.console_number().is_some() => target::serial(),
        target => target,
    }
}

/// Sends an event through the hooks to its queue: keys to the focused target, pointer reports to the desktop.
pub fn submit(event: Event) {
    let target = match &event {
        Event::Key(key) => key_target(key),
        Event::Mouse(_) if MOUSE_WANTED.load(Ordering::Relaxed) => Target::DESKTOP,
        // a program that reads the pointer itself gets it only while it has the focus
        Event::Mouse(_) => match focus() {
            program if wants_pointer(program) => program,
            _ => return,
        },
    };
    if hook::run(&event) {
        if target::deliver(target, event) {
            DROPPED.fetch_add(1, Ordering::Relaxed);
        }
        crate::task::wake(crate::task::DESKTOP_KEY);
        if target.console_number().is_some() {
            crate::process::wake_background(); // the idle shell
        }
    }
}

/// The code of a `Source::Serial` event that DerpOS made itself (`send_char`); a terminal's keys have 0.
const FORWARDED: u16 = 1;

/// Was this key pressed on a keyboard or sent over the serial line, not typed by DerpOS?
pub fn from_the_user(key: &KeyEvent) -> bool {
    key.source != Source::Serial || key.code != FORWARDED
}

/// Throws away what was typed ahead for `target`.
pub fn flush(target: Target) {
    for _ in 0..4096 {
        if next_event(target).is_none() {
            break;
        }
    }
}

/// `next_char` for the answer to a question that only the person at the machine may give.
pub fn next_typed_by_user(target: Target) -> Option<char> {
    while let Some(event) = next_event(target) {
        if let Event::Key(key) = event
            && from_the_user(&key)
            && let Some(c) = key.typed()
        {
            return Some(c);
        }
    }
    None
}

pub fn selftest() -> bool {
    let key = |source, code| KeyEvent { source, code, key: 'y', pressed: true, repeat: false, mods: Mods::NONE };
    from_the_user(&key(Source::Serial, 0))
        && from_the_user(&key(Source::Ps2, 0x15))
        && from_the_user(&key(Source::Usb, 0x1C))
        && !from_the_user(&key(Source::Serial, FORWARDED))
}

/// Hands a character straight to a target (the desktop forwards a key that arrived before the focus changed).
pub fn send_char(target: Target, c: char) {
    let key =
        KeyEvent { source: Source::Serial, code: FORWARDED, key: c, pressed: true, repeat: false, mods: Mods::NONE };
    if target::deliver(target, Event::Key(key)) {
        DROPPED.fetch_add(1, Ordering::Relaxed);
    }
    if target.console_number().is_some() {
        crate::process::wake_background();
    }
}

/// Hands a pointer report to a program of a terminal window that asked for them (the desktop reads them first).
pub fn send_mouse(target: Target, report: MouseEvent) {
    if target::deliver(target, Event::Mouse(report)) {
        DROPPED.fetch_add(1, Ordering::Relaxed);
    }
    crate::process::wake_background();
}

/// Pointer reports are only kept while the desktop wants them.
pub fn wanted_mouse(wanted: bool) {
    MOUSE_WANTED.store(wanted, Ordering::Relaxed);
}

/// Reads what the devices have received and submits it. One reader at a time, so that events keep their order; a
/// second caller returns at once and finds them in its queue a moment later. Returns the tick by which the devices
/// want another look even without an interrupt.
pub fn poll() -> u64 {
    if POLLING.swap(true, Ordering::Acquire) {
        return crate::cpu::ticks() + 1;
    }
    crate::keyboard::poll();
    let due = crate::usb::poll_input();
    crate::block::poll_media();
    crate::serial::poll();
    POLLING.store(false, Ordering::Release);
    due
}

/// The next event of `target`; looks at the hardware only when the queue is empty.
pub fn next_event(target: Target) -> Option<Event> {
    if let Some(event) = target::pop(target) {
        return Some(event);
    }
    poll();
    target::pop(target)
}

/// The next character typed for `target` (releases, pointer reports and keys without a character are skipped).
pub fn next_char(target: Target) -> Option<char> {
    while let Some(event) = next_event(target) {
        if let Event::Key(key) = event
            && let Some(c) = key.typed()
        {
            return Some(c);
        }
    }
    None
}

/// The `input` command: where keys go and what the queues hold.
pub fn report() {
    crate::println!("focus: {}", focus().name());
    for (target, waiting, dropped) in queues() {
        crate::println!("queue {}: {waiting} waiting, {dropped} dropped", target.name());
    }
    crate::println!(
        "hooks: {}, events consumed by hooks: {}, events dropped (queue full): {}",
        hook::count(),
        hook::consumed(),
        DROPPED.load(Ordering::Relaxed)
    );
}
