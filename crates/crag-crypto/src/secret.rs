//! Secret bytes that leave this crate, or come into it.

use zeroize::Zeroize;

/// Secret bytes: a random or derived key, or an opened text. They are held on
/// the heap, wiped when dropped, and read only through [`Secret::expose`], so
/// the word stands wherever a secret is used.
///
/// A struct that holds one cannot print it, copy it or compare it by accident;
/// [`crate::ct_eq`] compares two.
///
/// ```compile_fail,E0277
/// println!("{:?}", crag_crypto::random::<32>().unwrap());
/// ```
///
/// ```compile_fail,E0599
/// let copy = crag_crypto::random::<32>().unwrap().clone();
/// ```
///
/// ```compile_fail,E0369
/// let key = crag_crypto::random::<32>().unwrap();
/// let same = key == key;
/// ```
pub struct Secret<T: Zeroize>(Box<T>);

impl<T: Zeroize> Secret<T> {
    /// Takes in a secret that came from elsewhere: a file, another library.
    /// The copy it was made from is the caller's to clear.
    pub fn new(value: T) -> Self {
        Secret(Box::new(value))
    }

    pub fn expose(&self) -> &T {
        &self.0
    }

    pub(crate) fn expose_mut(&mut self) -> &mut T {
        &mut self.0
    }
}

impl<T: Zeroize> Drop for Secret<T> {
    fn drop(&mut self) {
        self.0.as_mut().zeroize();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;
    use std::rc::Rc;

    #[test]
    fn a_dropped_secret_is_wiped() {
        struct Spy(Rc<Cell<bool>>);
        impl Zeroize for Spy {
            fn zeroize(&mut self) {
                self.0.set(true);
            }
        }
        let wiped = Rc::new(Cell::new(false));
        let secret = Secret::new(Spy(wiped.clone()));
        assert!(!wiped.get());
        drop(secret);
        assert!(wiped.get());
    }
}
