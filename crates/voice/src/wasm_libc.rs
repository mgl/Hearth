//! The few C library functions libopus needs on wasm32-unknown-unknown, which
//! has no libc: the allocator (backed by Rust's) and the transcendental math
//! (from `libm`). `memcpy` and friends come from Rust's compiler-builtins.

#![expect(unsafe_code, reason = "the C library of libopus")]

use std::alloc::{Layout, alloc, alloc_zeroed, dealloc, realloc as re};
use std::ffi::c_void;

/// Every block starts with its size so `free` can rebuild the layout.
const HEADER: usize = 16;
const ALIGN: usize = 16;

fn layout(size: usize) -> Option<Layout> {
    Layout::from_size_align(size.checked_add(HEADER)?, ALIGN).ok()
}

/// Writes the header of a block, and gives what follows it.
///
/// # Safety
/// `base` is null, or a new block of `layout(size)`.
unsafe fn finish(base: *mut u8, size: usize) -> *mut c_void {
    if base.is_null() {
        return std::ptr::null_mut();
    }
    // SAFETY: `base` points to at least HEADER + size bytes, 16-aligned.
    unsafe {
        (base as *mut usize).write(size);
        base.add(HEADER) as *mut c_void
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn malloc(size: usize) -> *mut c_void {
    match layout(size) {
        // SAFETY: non-zero size layout.
        Some(l) => unsafe { finish(alloc(l), size) },
        None => std::ptr::null_mut(),
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn calloc(n: usize, size: usize) -> *mut c_void {
    let Some(total) = n.checked_mul(size) else {
        return std::ptr::null_mut();
    };
    match layout(total) {
        // SAFETY: non-zero size layout.
        Some(l) => unsafe { finish(alloc_zeroed(l), total) },
        None => std::ptr::null_mut(),
    }
}

/// # Safety
/// `p` is null, or a live block of this allocator.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn free(p: *mut c_void) {
    if p.is_null() {
        return;
    }
    // SAFETY: `p` came from malloc/calloc/realloc above.
    unsafe {
        let base = (p as *mut u8).sub(HEADER);
        let size = (base as *const usize).read();
        dealloc(base, layout(size).unwrap());
    }
}

/// # Safety
/// `p` is null, or a live block of this allocator.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn realloc(p: *mut c_void, size: usize) -> *mut c_void {
    if p.is_null() {
        return malloc(size);
    }
    let Some(new) = layout(size) else {
        return std::ptr::null_mut();
    };
    // SAFETY: `p` came from this allocator; the header holds its size.
    unsafe {
        let base = (p as *mut u8).sub(HEADER);
        let old = (base as *const usize).read();
        finish(re(base, layout(old).unwrap(), new.size()), size)
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn abort() -> ! {
    panic!("libopus called abort()")
}

macro_rules! math {
    ($($name:ident($($a:ident),+) -> $t:ty;)*) => {$(
        #[unsafe(no_mangle)]
        pub extern "C" fn $name($($a: $t),+) -> $t { libm::$name($($a),+) }
    )*};
}

math! {
    expf(x) -> f32; exp(x) -> f64;
    logf(x) -> f32; log(x) -> f64;
    log10f(x) -> f32; log10(x) -> f64;
    log2f(x) -> f32; log2(x) -> f64;
    powf(x, y) -> f32; pow(x, y) -> f64;
    sinf(x) -> f32; sin(x) -> f64;
    cosf(x) -> f32; cos(x) -> f64;
    tanf(x) -> f32; tan(x) -> f64;
    tanhf(x) -> f32; tanh(x) -> f64;
    atanf(x) -> f32; atan(x) -> f64;
    atan2f(y, x) -> f32; atan2(y, x) -> f64;
    acosf(x) -> f32; acos(x) -> f64;
    asinf(x) -> f32; asin(x) -> f64;
    exp2f(x) -> f32; exp2(x) -> f64;
    fmodf(x, y) -> f32; fmod(x, y) -> f64;
}

/// # Safety
/// Both are C strings, which end with a zero.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn strcmp(a: *const u8, b: *const u8) -> i32 {
    let mut i = 0;
    loop {
        // SAFETY: neither string has ended before `i`.
        let (x, y) = unsafe { (*a.add(i), *b.add(i)) };
        if x != y || x == 0 {
            return x as i32 - y as i32;
        }
        i += 1;
    }
}
