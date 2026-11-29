//! A kernel spin lock (raises to DISPATCH_LEVEL) protecting a value.

use core::cell::UnsafeCell;
use core::ops::{Deref, DerefMut};
use wdk_sys::ntddk::{KeAcquireSpinLockRaiseToDpc, KeReleaseSpinLock};
use wdk_sys::{KIRQL, KSPIN_LOCK};

pub struct SpinLock<T> {
    lock: UnsafeCell<KSPIN_LOCK>,
    data: UnsafeCell<T>,
}

// SAFETY: access to `data` is serialized by the kernel spin lock.
unsafe impl<T: Send> Sync for SpinLock<T> {}
unsafe impl<T: Send> Send for SpinLock<T> {}

impl<T> SpinLock<T> {
    pub const fn new(value: T) -> Self {
        // A zeroed KSPIN_LOCK is an initialized, released lock.
        Self { lock: UnsafeCell::new(0), data: UnsafeCell::new(value) }
    }

    /// Acquire at IRQL <= DISPATCH_LEVEL; never hold across waits.
    pub fn lock(&self) -> Guard<'_, T> {
        // SAFETY: the lock word lives as long as `self`.
        let irql = unsafe { KeAcquireSpinLockRaiseToDpc(self.lock.get()) };
        Guard { owner: self, irql }
    }
}

pub struct Guard<'a, T> {
    owner: &'a SpinLock<T>,
    irql: KIRQL,
}

impl<T> Deref for Guard<'_, T> {
    type Target = T;
    fn deref(&self) -> &T {
        // SAFETY: the lock is held.
        unsafe { &*self.owner.data.get() }
    }
}

impl<T> DerefMut for Guard<'_, T> {
    fn deref_mut(&mut self) -> &mut T {
        // SAFETY: the lock is held exclusively.
        unsafe { &mut *self.owner.data.get() }
    }
}

impl<T> Drop for Guard<'_, T> {
    fn drop(&mut self) {
        // SAFETY: acquired in `lock` at `irql`.
        unsafe { KeReleaseSpinLock(self.owner.lock.get(), self.irql) };
    }
}
