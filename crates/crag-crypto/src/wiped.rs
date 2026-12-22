//! Backend key objects that leave nothing behind.
//!
//! ring keeps an expanded key in plain memory and does not clear it. This
//! holds one on the heap, so moving the owner moves a pointer and not the
//! key, and clears the allocation once the key is dropped. It is the only
//! unsafe code in the crate.

#![allow(unsafe_code)]

use std::mem::MaybeUninit;
use std::ops::Deref;
use zeroize::Zeroize;

pub(crate) struct Wiped<T>(Box<MaybeUninit<T>>);

impl<T> Wiped<T> {
    pub(crate) fn new(key: T) -> Self {
        Wiped(Box::new(MaybeUninit::new(key)))
    }
}

impl<T> Deref for Wiped<T> {
    type Target = T;

    fn deref(&self) -> &T {
        // SAFETY: `new` is the only constructor and initialises the slot;
        // only `drop` empties it, and nothing can borrow `self` after that.
        unsafe { self.0.assume_init_ref() }
    }
}

impl<T> Drop for Wiped<T> {
    fn drop(&mut self) {
        drop_and_clear(&mut self.0);
    }
}

fn drop_and_clear<T>(slot: &mut MaybeUninit<T>) {
    // SAFETY: called once, from `drop`, on a slot `new` initialised. The slot
    // stays a `MaybeUninit`, for which every byte pattern is valid.
    unsafe { slot.assume_init_drop() };
    slot.zeroize();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_dropped_key_leaves_zeros() {
        let mut slot = MaybeUninit::new([0xA5u8; 64]);
        drop_and_clear(&mut slot);
        // SAFETY: the array was initialised and then overwritten with zeros.
        assert_eq!(unsafe { slot.assume_init() }, [0u8; 64]);
    }

    #[test]
    fn the_key_is_dropped_once() {
        let seen = std::rc::Rc::new(());
        drop(Wiped::new(seen.clone()));
        assert_eq!(std::rc::Rc::strong_count(&seen), 1);
    }
}
