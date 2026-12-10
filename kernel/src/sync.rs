//! `Lock`: a spin lock that also disables interrupts, for short sections.
//! `Mutex`: for long operations (drivers); the holder stays preemptible and
//! waiters sleep until it is released.

use core::cell::UnsafeCell;
use core::ops::{Deref, DerefMut};
use core::sync::atomic::{AtomicBool, AtomicU32, Ordering};

pub struct Lock<T> {
    taken: AtomicBool,
    value: UnsafeCell<T>,
}

unsafe impl<T: Send> Sync for Lock<T> {}

pub struct Guard<'a, T> {
    lock: &'a Lock<T>,
    interrupts_were_on: bool,
}

impl<T: Default> Default for Lock<T> {
    fn default() -> Self {
        Lock::new(T::default())
    }
}

impl<T> Lock<T> {
    pub const fn new(value: T) -> Self {
        Lock { taken: AtomicBool::new(false), value: UnsafeCell::new(value) }
    }

    pub fn lock(&self) -> Guard<'_, T> {
        let on = crate::cpu::interrupts_enabled();
        crate::cpu::cli();
        while self.taken.swap(true, Ordering::Acquire) {
            core::hint::spin_loop();
        }
        Guard { lock: self, interrupts_were_on: on }
    }

    /// The lock if nobody holds it; never waits.
    pub fn try_lock(&self) -> Option<Guard<'_, T>> {
        let on = crate::cpu::interrupts_enabled();
        crate::cpu::cli();
        if self.taken.swap(true, Ordering::Acquire) {
            if on {
                crate::cpu::sti();
            }
            return None;
        }
        Some(Guard { lock: self, interrupts_were_on: on })
    }

    /// For the panic and exception paths, where the holder will never return.
    pub fn force_unlock(&self) {
        self.taken.store(false, Ordering::Release);
    }
}

impl<T> Deref for Guard<'_, T> {
    type Target = T;
    fn deref(&self) -> &T {
        unsafe { &*self.lock.value.get() }
    }
}

impl<T> DerefMut for Guard<'_, T> {
    fn deref_mut(&mut self) -> &mut T {
        unsafe { &mut *self.lock.value.get() }
    }
}

impl<T> Drop for Guard<'_, T> {
    fn drop(&mut self) {
        self.lock.taken.store(false, Ordering::Release);
        if self.interrupts_were_on {
            crate::cpu::sti();
        }
    }
}

pub struct Mutex<T> {
    taken: AtomicBool,
    waiters: AtomicU32,
    value: UnsafeCell<T>,
}

unsafe impl<T: Send> Sync for Mutex<T> {}

pub struct MutexGuard<'a, T>(&'a Mutex<T>);

impl<T> Mutex<T> {
    pub const fn new(value: T) -> Self {
        Mutex { taken: AtomicBool::new(false), waiters: AtomicU32::new(0), value: UnsafeCell::new(value) }
    }

    pub fn lock(&self) -> MutexGuard<'_, T> {
        if self.taken.swap(true, Ordering::Acquire) {
            self.wait_for_it();
        }
        MutexGuard(self)
    }

    /// The lock if nobody holds it.
    pub fn try_lock(&self) -> Option<MutexGuard<'_, T>> {
        (!self.taken.swap(true, Ordering::Acquire)).then(|| MutexGuard(self))
    }

    #[cold]
    fn wait_for_it(&self) {
        self.waiters.fetch_add(1, Ordering::SeqCst);
        loop {
            let sleep = crate::cpu::interrupts_enabled() && crate::task::running();
            if sleep {
                // announced before the next try, so that a release in between wakes this thread
                crate::task::prepare_wait(self.key(), 1);
            }
            if !self.taken.swap(true, Ordering::SeqCst) {
                if sleep {
                    crate::task::cancel_wait();
                }
                break;
            }
            if sleep {
                crate::task::yield_now();
            } else {
                core::hint::spin_loop();
            }
        }
        self.waiters.fetch_sub(1, Ordering::SeqCst);
    }

    fn key(&self) -> usize {
        &self.taken as *const AtomicBool as usize
    }
}

impl<T> Deref for MutexGuard<'_, T> {
    type Target = T;
    fn deref(&self) -> &T {
        unsafe { &*self.0.value.get() }
    }
}

impl<T> DerefMut for MutexGuard<'_, T> {
    fn deref_mut(&mut self) -> &mut T {
        unsafe { &mut *self.0.value.get() }
    }
}

impl<T> Drop for MutexGuard<'_, T> {
    fn drop(&mut self) {
        self.0.taken.store(false, Ordering::SeqCst);
        if self.0.waiters.load(Ordering::SeqCst) != 0 {
            crate::task::wake(self.0.key());
        }
    }
}
