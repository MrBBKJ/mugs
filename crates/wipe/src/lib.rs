//! A global allocator that zeroes small blocks when they are freed, so that passwords and
//! tokens do not stay behind in freed memory: also the copies that libraries make.
//!
//! Not covered: the web view and C libraries (their own allocators), the stack, and memory
//! still in use.
#![allow(unsafe_code)]

use std::alloc::{GlobalAlloc, Layout, System};

/// Blocks up to this size are wiped. A password, a token or a packet with one fits; screen
/// pictures and file buffers do not, and keep their speed. (The hosts file as JSON can be
/// larger: it is wiped where it is made.)
pub const LIMIT: usize = 16 * 1024;

/// `#[global_allocator] static ALLOC: wipe::Wiping = wipe::Wiping(std::alloc::System);`
pub struct Wiping<A = System>(pub A);

// SAFETY: every block comes from and goes back to `A` with the layout it was asked for;
// only its own bytes are written, before it is given back.
unsafe impl<A: GlobalAlloc> GlobalAlloc for Wiping<A> {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        unsafe { self.0.alloc(layout) }
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        unsafe { self.0.alloc_zeroed(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        unsafe {
            if layout.size() <= LIMIT {
                ptr.write_bytes(0, layout.size());
                // Without it the compiler may drop a write to memory that is freed next.
                zeroize::optimization_barrier(&ptr);
            }
            self.0.dealloc(ptr, layout);
        }
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        unsafe {
            if layout.size() > LIMIT {
                return self.0.realloc(ptr, layout, new_size);
            }
            // The system's `realloc` may move the block and free the old one as it is.
            // SAFETY: the caller gives a `new_size` that is valid for this alignment.
            let new = Layout::from_size_align_unchecked(new_size, layout.align());
            let moved = self.0.alloc(new);
            if !moved.is_null() {
                moved.copy_from_nonoverlapping(ptr, layout.size().min(new_size));
                self.dealloc(ptr, layout);
            }
            moved
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    /// Keeps what each block held when it was freed.
    #[derive(Default)]
    struct Spy(Mutex<Vec<Vec<u8>>>);

    // SAFETY: passes everything to `System`; reads a block only while it is still allocated.
    unsafe impl GlobalAlloc for Spy {
        unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
            unsafe { System.alloc(layout) }
        }

        unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
            unsafe {
                let held = std::slice::from_raw_parts(ptr, layout.size()).to_vec();
                self.0.lock().unwrap().push(held);
                System.dealloc(ptr, layout);
            }
        }
    }

    /// A block of `size` bytes, all 7, grown or shrunk to `new_size` and freed: what was
    /// still in the blocks given back.
    fn freed(size: usize, new_size: usize) -> Vec<Vec<u8>> {
        let a = Wiping(Spy::default());
        let layout = Layout::from_size_align(size, 1).unwrap();
        // SAFETY: sizes are not 0; each block is used within its size and freed once.
        unsafe {
            let p = a.alloc(layout);
            p.write_bytes(7, size);
            let p = a.realloc(p, layout, new_size);
            let kept = size.min(new_size);
            assert!(std::slice::from_raw_parts(p, kept).iter().all(|&b| b == 7));
            a.dealloc(p, Layout::from_size_align(new_size, 1).unwrap());
        }
        a.0.0.into_inner().unwrap()
    }

    #[test]
    fn small_blocks_are_zero_when_given_back() {
        for (size, new_size) in [(32, 64), (64, 8), (LIMIT, 2 * LIMIT)] {
            let blocks = freed(size, new_size);
            // The old block of the `realloc`, wiped.
            assert_eq!(blocks[0], vec![0; size]);
            if new_size <= LIMIT {
                assert_eq!(blocks[1], vec![0; new_size]);
            }
        }
    }

    #[test]
    fn large_blocks_are_left_alone() {
        let blocks = freed(2 * LIMIT, 4 * LIMIT);
        assert!(blocks.last().unwrap().contains(&7));
    }
}
