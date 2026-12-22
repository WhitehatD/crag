//! Memory for a program that mostly lives a few milliseconds.
//!
//! The C library in a static Linux build (musl) asks the system for nearly every
//! block and keeps little of what it gets back: about a thousand calls in one
//! hook, and most of that is SQLite's. Here a small block is cut from a piece of
//! 256 KB and used again by the next that asks for its size. Nothing is given
//! back before the process ends; a large block goes to the system as before, and
//! is given back. SQLite gets its memory from the same place ([`to_sqlite`]).

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::UnsafeCell;
use std::ptr::null_mut;
use std::sync::atomic::{AtomicBool, Ordering};

/// The smallest block and the largest, in bytes. Between them the sizes double,
/// and every block stands at a multiple of the smallest.
const LEAST: usize = 16;
const MOST: usize = 64 << 10;
const SIZES: usize = (MOST / LEAST).trailing_zeros() as usize + 1;

/// What is asked of the system at a time.
const PIECE: usize = 256 << 10;

/// What is left of the last piece, and for each size the blocks given back. The
/// first bytes of a block given back say where the next is.
struct Kept {
    back: [*mut u8; SIZES],
    next: *mut u8,
    left: usize,
}

pub(crate) struct Heap {
    taken: AtomicBool,
    kept: UnsafeCell<Kept>,
}

// SAFETY: `kept` is only reached through `with`, by one thread at a time.
unsafe impl Sync for Heap {}

#[cfg_attr(target_env = "musl", global_allocator)]
static HEAP: Heap = Heap::new();

/// Which size a block of `layout` has here; `None` for one the system gives.
fn size_of(layout: Layout) -> Option<usize> {
    let small = layout.size() <= MOST && layout.align() <= LEAST;
    small.then(|| (layout.size().max(LEAST).next_power_of_two() / LEAST).trailing_zeros() as usize)
}

impl Heap {
    const fn new() -> Self {
        Heap {
            taken: AtomicBool::new(false),
            kept: UnsafeCell::new(Kept {
                back: [null_mut(); SIZES],
                next: null_mut(),
                left: 0,
            }),
        }
    }

    /// Do `f` while no other thread does. It takes a few instructions, so whoever
    /// waits asks again; after a while it lets others run, for the one it waits
    /// for may have been stopped half way.
    fn with<T>(&self, f: impl FnOnce(&mut Kept) -> T) -> T {
        let mut asked = 0u32;
        while self.taken.swap(true, Ordering::Acquire) {
            asked += 1;
            if asked.is_multiple_of(64) {
                std::thread::yield_now();
            } else {
                std::hint::spin_loop();
            }
        }
        // SAFETY: `taken` was free and is now this thread's.
        let out = f(unsafe { &mut *self.kept.get() });
        self.taken.store(false, Ordering::Release);
        out
    }

    fn take(&self, size: usize) -> *mut u8 {
        self.with(|kept| {
            let block = kept.back[size];
            if !block.is_null() {
                // SAFETY: a block given back says where the next one is.
                kept.back[size] = unsafe { block.cast::<*mut u8>().read() };
                return block;
            }
            let long = LEAST << size;
            if kept.left < long {
                // SAFETY: the size is not 0 and the alignment a power of two.
                let piece = unsafe { System.alloc(Layout::from_size_align_unchecked(PIECE, 64)) };
                if piece.is_null() {
                    return piece;
                }
                (kept.next, kept.left) = (piece, PIECE);
            }
            let block = kept.next;
            // SAFETY: at least `long` bytes of the piece are left.
            kept.next = unsafe { block.add(long) };
            kept.left -= long;
            block
        })
    }

    /// # Safety
    /// `block` came from [`Heap::take`] with the same `size` and is not used again.
    unsafe fn give_back(&self, block: *mut u8, size: usize) {
        self.with(|kept| {
            // SAFETY: a block holds at least one address, and nobody reads it now.
            unsafe { block.cast::<*mut u8>().write(kept.back[size]) };
            kept.back[size] = block;
        });
    }
}

// None of these is copied into the places that call it: there are tens of
// thousands, and the program would grow by more than a megabyte.
//
// SAFETY: a block is this heap's or the system's by its layout alone, so it goes
// back where it came from; none is in use twice.
unsafe impl GlobalAlloc for Heap {
    #[inline(never)]
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        match size_of(layout) {
            Some(size) => self.take(size),
            None => System.alloc(layout),
        }
    }

    #[inline(never)]
    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        let Some(size) = size_of(layout) else {
            // The system's are zero already: they are not touched.
            return System.alloc_zeroed(layout);
        };
        let block = self.take(size);
        if !block.is_null() {
            block.write_bytes(0, layout.size());
        }
        block
    }

    #[inline(never)]
    unsafe fn dealloc(&self, block: *mut u8, layout: Layout) {
        match size_of(layout) {
            Some(size) => self.give_back(block, size),
            None => System.dealloc(block, layout),
        }
    }

    #[inline(never)]
    unsafe fn realloc(&self, block: *mut u8, layout: Layout, long: usize) -> *mut u8 {
        let new = Layout::from_size_align_unchecked(long, layout.align());
        match (size_of(layout), size_of(new)) {
            (Some(a), Some(b)) if a == b => return block,
            (None, None) => return System.realloc(block, layout, long),
            _ => {}
        }
        let to = self.alloc(new);
        if !to.is_null() {
            to.copy_from_nonoverlapping(block, layout.size().min(long));
            self.dealloc(block, layout);
        }
        to
    }
}

/// Give SQLite its memory from here too. Called before anything opens a ledger:
/// SQLite does not change it afterwards.
#[cfg_attr(
    not(target_env = "musl"),
    allow(dead_code, reason = "elsewhere the C library does well")
)]
pub(crate) fn to_sqlite() {
    let methods = sqlite::METHODS;
    // SAFETY: SQLite copies the table, and has not been used yet; if it has, it
    // refuses and goes on as it was.
    unsafe {
        rusqlite::ffi::sqlite3_config(rusqlite::ffi::SQLITE_CONFIG_MALLOC, &raw const methods);
    }
}

/// SQLite's calls. It asks how long a block is, so that stands before each.
mod sqlite {
    use super::{GlobalAlloc, Layout, HEAP, LEAST, MOST};
    use rusqlite::ffi::{sqlite3_mem_methods, SQLITE_OK};
    use std::ffi::{c_int, c_void};
    use std::ptr::null_mut;

    /// The place of the length: as long as the smallest block, so that what
    /// follows stands where a block may.
    const BEFORE: usize = LEAST;

    pub(super) const METHODS: sqlite3_mem_methods = sqlite3_mem_methods {
        xMalloc: Some(malloc),
        xFree: Some(free),
        xRealloc: Some(realloc),
        xSize: Some(size),
        xRoundup: Some(roundup),
        xInit: Some(init),
        xShutdown: Some(shutdown),
        pAppData: null_mut(),
    };

    fn layout(long: usize) -> Layout {
        // SAFETY: the alignment is a power of two, and SQLite asks for less than
        // 2 GB.
        unsafe { Layout::from_size_align_unchecked(BEFORE + long, LEAST) }
    }

    /// The whole block of what SQLite was given, and how long SQLite's part is.
    unsafe fn whole(given: *mut c_void) -> (*mut u8, usize) {
        let block = given.cast::<u8>().sub(BEFORE);
        (block, block.cast::<usize>().read())
    }

    /// The part of `block` that is SQLite's, once its length stands before it.
    unsafe fn given(block: *mut u8, long: usize) -> *mut c_void {
        if block.is_null() {
            return null_mut();
        }
        block.cast::<usize>().write(long);
        block.add(BEFORE).cast()
    }

    unsafe extern "C" fn malloc(long: c_int) -> *mut c_void {
        let long = long.max(0) as usize;
        given(HEAP.alloc(layout(long)), long)
    }

    unsafe extern "C" fn free(block: *mut c_void) {
        if !block.is_null() {
            let (block, long) = whole(block);
            HEAP.dealloc(block, layout(long));
        }
    }

    unsafe extern "C" fn realloc(block: *mut c_void, long: c_int) -> *mut c_void {
        let (block, before) = whole(block);
        let long = long.max(0) as usize;
        given(HEAP.realloc(block, layout(before), BEFORE + long), long)
    }

    unsafe extern "C" fn size(block: *mut c_void) -> c_int {
        if block.is_null() {
            return 0;
        }
        whole(block).1 as c_int
    }

    /// As long as a block of that length really is, so that SQLite uses all of it.
    unsafe extern "C" fn roundup(long: c_int) -> c_int {
        let long = long.max(0) as usize + BEFORE;
        let long = match long {
            0..=MOST => long.next_power_of_two(),
            _ => long.next_multiple_of(8),
        };
        (long - BEFORE) as c_int
    }

    unsafe extern "C" fn init(_: *mut c_void) -> c_int {
        SQLITE_OK
    }

    unsafe extern "C" fn shutdown(_: *mut c_void) {}
}

#[cfg(test)]
mod tests {
    use super::*;

    fn of(size: usize) -> Layout {
        Layout::from_size_align(size, 8).unwrap()
    }

    #[test]
    fn a_block_is_as_long_as_was_asked_and_used_again() {
        let heap = Heap::new();
        for long in [1, 16, 17, 100, 4096, MOST - 1, MOST, MOST + 1, 1 << 20] {
            unsafe {
                let a = heap.alloc(of(long));
                a.write_bytes(7, long);
                let b = heap.alloc_zeroed(of(long));
                assert!((0..long).all(|i| b.add(i).read() == 0), "{long}");
                assert!((0..long).all(|i| a.add(i).read() == 7), "{long}");
                assert_eq!(a.addr() % LEAST, 0);
                heap.dealloc(a, of(long));
                if long <= MOST {
                    assert_eq!(heap.alloc(of(long)), a, "the same one again");
                    heap.dealloc(a, of(long));
                }
                heap.dealloc(b, of(long));
            }
        }
    }

    #[test]
    fn what_a_block_holds_goes_with_it_as_it_grows_and_shrinks() {
        let heap = Heap::new();
        unsafe {
            let mut long = 10;
            let mut block = heap.alloc(of(long));
            for i in 0..long {
                block.add(i).write(i as u8);
            }
            for to in [12, 40, 5000, MOST, MOST + 9, 1 << 20, MOST, 300, 10] {
                block = heap.realloc(block, of(long), to);
                long = to;
                assert!((0..10).all(|i| block.add(i).read() == i as u8), "{to}");
            }
            heap.dealloc(block, of(long));
        }
    }

    #[test]
    fn no_two_threads_are_given_the_same_block() {
        let heap = Heap::new();
        let one = |mark: u8| {
            for round in 0..2000 {
                let long = 16 + (round * 37) % 900;
                unsafe {
                    let block = heap.alloc(of(long));
                    block.write_bytes(mark, long);
                    std::thread::yield_now();
                    assert!((0..long).all(|i| block.add(i).read() == mark));
                    heap.dealloc(block, of(long));
                }
            }
        };
        std::thread::scope(|s| {
            for mark in 0..4 {
                s.spawn(move || one(mark));
            }
        });
    }

    #[test]
    fn sqlite_is_told_how_long_a_block_is() {
        let m = sqlite::METHODS;
        let (malloc, free) = (m.xMalloc.unwrap(), m.xFree.unwrap());
        let (realloc, size) = (m.xRealloc.unwrap(), m.xSize.unwrap());
        let roundup = m.xRoundup.unwrap();
        unsafe {
            assert_eq!(roundup(1), 16);
            assert_eq!(roundup(100), 112);
            assert_eq!(roundup(70_000), 70_000);
            let block = malloc(112).cast::<u8>();
            assert_eq!((size(block.cast()), block.addr() % 8), (112, 0));
            block.write_bytes(9, 112);
            let block = realloc(block.cast(), 90_000).cast::<u8>();
            assert_eq!(size(block.cast()), 90_000);
            assert!((0..112).all(|i| block.add(i).read() == 9));
            free(block.cast());
            free(null_mut());
        }
    }
}
