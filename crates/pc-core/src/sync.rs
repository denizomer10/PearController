//! Lock-free state exchange between the input thread and its readers.
//!
//! [`triple_buffer`] gives a wait-free single-producer / single-consumer
//! channel that always delivers the *latest* value: the producer never
//! blocks on a slow reader (the UI), and the reader never sees a torn value.

use std::cell::UnsafeCell;
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::Arc;

const DIRTY: u8 = 0b100;
const INDEX: u8 = 0b011;

struct Shared<T> {
    slots: [UnsafeCell<T>; 3],
    /// Index of the "middle" slot, plus [`DIRTY`] when it holds unread data.
    middle: AtomicU8,
}

// Each slot is owned by exactly one side at a time; ownership moves through
// the atomic `middle` swap, which orders the slot accesses.
unsafe impl<T: Send> Sync for Shared<T> {}
unsafe impl<T: Send> Send for Shared<T> {}

pub struct Writer<T> {
    shared: Arc<Shared<T>>,
    back: u8,
}

pub struct Reader<T> {
    shared: Arc<Shared<T>>,
    front: u8,
}

unsafe impl<T: Send> Send for Writer<T> {}
unsafe impl<T: Send> Send for Reader<T> {}

/// Create a connected writer/reader pair initialised with `init`.
pub fn triple_buffer<T: Copy + Send>(init: T) -> (Writer<T>, Reader<T>) {
    let shared = Arc::new(Shared {
        slots: [UnsafeCell::new(init), UnsafeCell::new(init), UnsafeCell::new(init)],
        middle: AtomicU8::new(1),
    });
    (Writer { shared: Arc::clone(&shared), back: 0 }, Reader { shared, front: 2 })
}

impl<T: Copy> Writer<T> {
    /// Publish `value` (wait-free).
    #[inline]
    pub fn write(&mut self, value: T) {
        unsafe { *self.shared.slots[self.back as usize].get() = value };
        let prev = self.shared.middle.swap(self.back | DIRTY, Ordering::AcqRel);
        self.back = prev & INDEX;
    }
}

impl<T: Copy> Reader<T> {
    /// The newest value if one was published since the last call.
    #[inline]
    pub fn read_new(&mut self) -> Option<T> {
        if self.shared.middle.load(Ordering::Relaxed) & DIRTY == 0 {
            return None;
        }
        let prev = self.shared.middle.swap(self.front, Ordering::AcqRel);
        self.front = prev & INDEX;
        Some(unsafe { *self.shared.slots[self.front as usize].get() })
    }

    /// The newest value (re-reads the last one when nothing new arrived).
    #[inline]
    pub fn latest(&mut self) -> T {
        self.read_new().unwrap_or_else(|| unsafe { *self.shared.slots[self.front as usize].get() })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn delivers_latest_only() {
        let (mut w, mut r) = triple_buffer(0u64);
        assert_eq!(r.read_new(), None);
        w.write(1);
        w.write(2);
        assert_eq!(r.read_new(), Some(2));
        assert_eq!(r.read_new(), None);
        assert_eq!(r.latest(), 2);
        w.write(3);
        assert_eq!(r.latest(), 3);
    }

    #[test]
    fn concurrent_values_are_never_torn() {
        #[derive(Clone, Copy)]
        struct Pair(u64, u64);
        let (mut w, mut r) = triple_buffer(Pair(0, 0));
        let t = std::thread::spawn(move || {
            for i in 1..=200_000u64 {
                w.write(Pair(i, i.wrapping_mul(31)));
            }
        });
        let mut last = 0;
        while last < 200_000 {
            if let Some(Pair(a, b)) = r.read_new() {
                assert_eq!(b, a.wrapping_mul(31));
                assert!(a >= last);
                last = a;
            }
        }
        t.join().unwrap();
    }
}
