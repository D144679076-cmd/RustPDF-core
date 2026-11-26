//! C heap (`malloc` family) on top of Rust's global allocator.
//!
//! QuickJS allocates through `malloc`/`realloc`/`free`.  Each block carries a
//! 16-byte header holding the payload size so `free`/`realloc` can rebuild the
//! [`Layout`] (C gives no size at free time).  16-byte alignment satisfies
//! every C type on wasm32.

use std::alloc::{alloc, alloc_zeroed, dealloc, Layout};

/// Header size and payload alignment (bytes).
const HEADER: usize = 16;

fn layout_for(payload: usize) -> Option<Layout> {
    let total = payload.checked_add(HEADER)?;
    Layout::from_size_align(total, HEADER).ok()
}

/// Allocates `size` bytes; returns null on failure.
///
/// # Safety
/// The returned pointer must only be released through [`free_block`] or
/// [`realloc_block`].
pub(crate) unsafe fn malloc_block(size: usize, zeroed: bool) -> *mut u8 {
    let Some(layout) = layout_for(size) else {
        return core::ptr::null_mut();
    };
    // SAFETY: layout has non-zero size (HEADER > 0) and valid alignment.
    let base = unsafe {
        if zeroed {
            alloc_zeroed(layout)
        } else {
            alloc(layout)
        }
    };
    if base.is_null() {
        return base;
    }
    // SAFETY: base is a live allocation of at least HEADER bytes, aligned to 16.
    unsafe {
        (base as *mut usize).write(size);
        base.add(HEADER)
    }
}

/// Releases a block from [`malloc_block`]; null is a no-op.
///
/// # Safety
/// `ptr` must be null or a live pointer previously returned by this module.
pub(crate) unsafe fn free_block(ptr: *mut u8) {
    if ptr.is_null() {
        return;
    }
    // SAFETY: per the contract the header sits HEADER bytes before ptr.
    unsafe {
        let base = ptr.sub(HEADER);
        let size = (base as *const usize).read();
        if let Some(layout) = layout_for(size) {
            dealloc(base, layout);
        }
    }
}

/// C `realloc` semantics: null grows to `malloc`, size 0 frees and returns
/// null, failure leaves the original block intact and returns null.
///
/// # Safety
/// `ptr` must be null or a live pointer previously returned by this module.
pub(crate) unsafe fn realloc_block(ptr: *mut u8, new_size: usize) -> *mut u8 {
    // SAFETY: forwarded contracts; header read is valid for live blocks.
    unsafe {
        if ptr.is_null() {
            return malloc_block(new_size, false);
        }
        if new_size == 0 {
            free_block(ptr);
            return core::ptr::null_mut();
        }
        let old_size = ((ptr.sub(HEADER)) as *const usize).read();
        let fresh = malloc_block(new_size, false);
        if fresh.is_null() {
            return fresh;
        }
        core::ptr::copy_nonoverlapping(ptr, fresh, old_size.min(new_size));
        free_block(ptr);
        fresh
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn malloc_is_16_aligned_and_writable() {
        // SAFETY: block is freshly allocated, written within bounds, freed once.
        unsafe {
            let p = malloc_block(100, false);
            assert!(!p.is_null());
            assert_eq!(p as usize % 16, 0);
            core::ptr::write_bytes(p, 0xAB, 100);
            free_block(p);
        }
    }

    #[test]
    fn calloc_zeroes() {
        // SAFETY: bounds respected; freed once.
        unsafe {
            let p = malloc_block(64, true);
            assert!((0..64).all(|i| *p.add(i) == 0));
            free_block(p);
        }
    }

    #[test]
    fn realloc_preserves_prefix_grow_and_shrink() {
        // SAFETY: each pointer is passed to realloc/free exactly once.
        unsafe {
            let mut p = realloc_block(core::ptr::null_mut(), 8);
            for i in 0..8 {
                *p.add(i) = i as u8;
            }
            p = realloc_block(p, 4096);
            assert!((0..8).all(|i| *p.add(i) == i as u8));
            p = realloc_block(p, 3);
            assert!((0..3).all(|i| *p.add(i) == i as u8));
            assert!(realloc_block(p, 0).is_null());
        }
    }

    #[test]
    fn free_null_is_noop_and_huge_fails() {
        // SAFETY: null free is defined; huge request must fail cleanly.
        unsafe {
            free_block(core::ptr::null_mut());
            assert!(malloc_block(usize::MAX - 8, false).is_null());
        }
    }

    #[test]
    fn many_blocks_churn() {
        // SAFETY: all blocks freed once after use.
        unsafe {
            let ptrs: Vec<_> = (1..200).map(|n| malloc_block(n * 7, false)).collect();
            assert!(ptrs.iter().all(|p| !p.is_null()));
            for p in ptrs {
                free_block(p);
            }
        }
    }
}
