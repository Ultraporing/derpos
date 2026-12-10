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
pub mod script;
mod target;

pub use event::{Event, KeyEvent, Mods, MouseEvent, Source};
pub use target::{Target, close, focus, open, queues, set_focus, want_pointer};

use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};

static DROPPED: AtomicU64 = AtomicU64::new(0);
static MOUSE_WANTED: AtomicBool = AtomicBool::new(false);
static POLLING: AtomicBool = AtomicBool::new(false);

/// Keyboard, mouse and serial port tell the input thread that they have something; without an IOAPIC the tick does.
fn route_interrupts() {
    let wake: crate::irq::Handler = |_| {
        crate::task::wake(crate::task::INPUT_KEY);
        true
    };
    if crate::keyboard::enable_interrupts() {
        crate::irq::route_isa(1, wake, 0);
        crate::irq::route_isa(12, wake, 0);
    }
    if crate::irq::route_isa(4, wake, 0).is_some() {
        crate::serial::enable_interrupt();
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
    // parked until a device interrupt wakes it; the tick covers a lost one and devices without
    crate::task::spawn(|| {
        loop {
            poll();
            crate::task::wait(crate::task::INPUT_KEY, 1);
        }
    });
}

/// Sends an event through the hooks to its queue: keys to the focused target, pointer reports to the desktop.
pub fn submit(event: Event) {
    let target = match event {
        Event::Key(_) => focus(),
        Event::Mouse(_) if MOUSE_WANTED.load(Ordering::Relaxed) => Target::DESKTOP,
        // a program that reads the pointer itself gets it only while it has the focus
        Event::Mouse(_) => match target::pointer() {
            Some(program) if program == focus() => program,
            _ => return,
        },
    };
    if hook::run(&event) {
        if target::deliver(target, event) {
            DROPPED.fetch_add(1, Ordering::Relaxed);
        }
        crate::task::wake(crate::task::DESKTOP_KEY);
    }
}

/// Hands a character straight to a target (the desktop forwards a key that arrived before the focus changed).
pub fn send_char(target: Target, c: char) {
    let key = KeyEvent { source: Source::Serial, code: 0, key: c, pressed: true, repeat: false, mods: Mods::NONE };
    if target::deliver(target, Event::Key(key)) {
        DROPPED.fetch_add(1, Ordering::Relaxed);
    }
}

/// Pointer reports are only kept while the desktop wants them.
pub fn wanted_mouse(wanted: bool) {
    MOUSE_WANTED.store(wanted, Ordering::Relaxed);
}

/// Reads what the devices have received and submits it. One reader at a time, so that events keep their order; a
/// second caller returns at once and finds them in its queue a moment later.
pub fn poll() {
    if POLLING.swap(true, Ordering::Acquire) {
        return;
    }
    crate::keyboard::poll();
    crate::usb::poll_input();
    crate::block::poll_media();
    crate::serial::poll();
    POLLING.store(false, Ordering::Release);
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
