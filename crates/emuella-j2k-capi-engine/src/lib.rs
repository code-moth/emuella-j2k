// SPDX-License-Identifier: Apache-2.0
//! The C API of emuella-j2k: decode and encode JPEG 2000 and HTJ2K from C and C++.
//!
//! This crate builds a shared library (`cdylib`) and a static library (`staticlib`) whose
//! functions are declared in the hand-written header `include/emuella_j2k.h`. It wraps the
//! general engine (`emuella-j2k-engine`): every Part 1 and HTJ2K codestream, bare or in a JP2,
//! JPH, JPX or Motion JPEG 2000 file, decoded to `int32` planes, and the engine's encoder.
//!
//! # Conventions
//!
//! - Every fallible function returns an `ej2k_status`, `EJ2K_OK` (0) or an error code that
//!   follows the engine's error kinds; `ej2k_last_error` gives the message of the last failing
//!   call on the calling thread.
//! - Objects are opaque handles (`ej2k_codestream`, `ej2k_image`, `ej2k_buffer`, `ej2k_stop`)
//!   released by their `*_free` functions, which accept null.
//! - Structures start with a `struct_size`. Option structures are filled with defaults by
//!   `ej2k_*_options_init(&options, sizeof options)`; later ABI versions only append fields,
//!   so a caller built against an older header passes a smaller size and keeps working, and a
//!   caller built against a newer one is accepted where the fields this library does not know
//!   are zero. Output structures are filled up to the caller's `struct_size`.
//! - No panic crosses the boundary: each entry point catches one and reports
//!   `EJ2K_ERR_INTERNAL`.
//!
//! The functions are `unsafe extern "C"` for Rust callers too: they take raw pointers, whose
//! validity is the caller's to ensure, as each function's `# Safety` section states.
//!
//! ```
//! use emuella_j2k_capi_engine::*;
//! let samples = [7_i32; 16];
//! let component = ej2k_component {
//!     samples: samples.as_ptr(), stride: 0, precision: 8, is_signed: 0, dx: 1, dy: 1,
//! };
//! let mut options = std::mem::MaybeUninit::<ej2k_encode_options>::uninit();
//! let mut buffer = std::ptr::null_mut();
//! let mut image = std::ptr::null_mut();
//! let (mut data, mut size) = (std::ptr::null(), 0);
//! let mut plane = ej2k_plane { struct_size: size_of::<ej2k_plane>() as u32, ..Default::default() };
//! // SAFETY: every pointer is to a live local, of the size given.
//! unsafe {
//!     ej2k_encode_options_init(options.as_mut_ptr(), size_of::<ej2k_encode_options>());
//!     let mut options = options.assume_init();
//!     (options.width, options.height) = (4, 4);
//!     assert_eq!(ej2k_encode(&component, 1, &options, &mut buffer), EJ2K_OK);
//!     ej2k_buffer_get(buffer, &mut data, &mut size);
//!     assert_eq!(ej2k_decode_memory(data, size, 0, std::ptr::null(), &mut image), EJ2K_OK);
//!     ej2k_image_plane(image, 0, &mut plane);
//!     assert_eq!(std::slice::from_raw_parts(plane.data, 16), &samples);
//!     ej2k_image_free(image);
//!     ej2k_buffer_free(buffer);
//! }
//! ```

// The C boundary is raw pointers throughout; each use is checked and commented.
#![allow(unsafe_code)]
#![allow(non_camel_case_types)]

mod decode;
mod encode;
mod file;
mod jpx_write;

use std::cell::RefCell;
use std::ffi::{CString, c_char};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::{AtomicBool, Ordering};

pub use decode::*;
pub use encode::*;
pub use file::*;
pub use jpx_write::*;

use emuella_j2k_engine::Error;

/// A status code: `EJ2K_OK` or one of the `EJ2K_ERR_*` codes.
pub type ej2k_status = i32;

/// Success.
pub const EJ2K_OK: ej2k_status = 0;
/// A null pointer, a `struct_size` too small, an option out of range.
pub const EJ2K_ERR_ARGUMENT: ej2k_status = 1;
/// The data ends before what its markers or boxes say it holds.
pub const EJ2K_ERR_TRUNCATED: ej2k_status = 2;
/// The data breaks the standard.
pub const EJ2K_ERR_CORRUPT: ej2k_status = 3;
/// Something the standard allows that the codec does not handle.
pub const EJ2K_ERR_UNSUPPORTED: ej2k_status = 4;
/// The work would pass a limit the caller set, or the memory at hand.
pub const EJ2K_ERR_LIMIT: ej2k_status = 5;
/// The request cannot be served: an index past the end, an area outside the image.
pub const EJ2K_ERR_REQUEST: ej2k_status = 6;
/// The caller's stop flag was raised.
pub const EJ2K_ERR_STOPPED: ej2k_status = 7;
/// A defect in the library: a caught panic.
pub const EJ2K_ERR_INTERNAL: ej2k_status = 8;

/// The ABI version the library implements: `EMUELLA_J2K_ABI_VERSION` of its header.
pub const EMUELLA_J2K_ABI_VERSION: u32 = 1;

/// A failure on its way to the caller: a status and a message.
pub(crate) struct Fail {
    status: ej2k_status,
    message: String,
}

pub(crate) type Result<T> = std::result::Result<T, Fail>;

pub(crate) fn argument<T>(message: impl Into<String>) -> Result<T> {
    Err(Fail {
        status: EJ2K_ERR_ARGUMENT,
        message: message.into(),
    })
}

pub(crate) fn request<T>(message: impl Into<String>) -> Result<T> {
    Err(Fail {
        status: EJ2K_ERR_REQUEST,
        message: message.into(),
    })
}

impl From<Error> for Fail {
    fn from(e: Error) -> Self {
        let status = match e {
            Error::Truncated(_) => EJ2K_ERR_TRUNCATED,
            Error::Corrupt(_) => EJ2K_ERR_CORRUPT,
            Error::Unsupported(_) => EJ2K_ERR_UNSUPPORTED,
            Error::Limit(_) => EJ2K_ERR_LIMIT,
            Error::Request(_) => EJ2K_ERR_REQUEST,
            Error::Stopped => EJ2K_ERR_STOPPED,
        };
        Self {
            status,
            message: e.to_string(),
        }
    }
}

thread_local! {
    static LAST_ERROR: RefCell<Option<CString>> = const { RefCell::new(None) };
}

fn set_last_error(message: Option<String>) {
    let message = message.map(|m| {
        CString::new(m.replace('\0', " ")).unwrap_or_else(|_| c"(unprintable error)".into())
    });
    // A thread being torn down has no slot left; the message is then dropped.
    let _ = LAST_ERROR.try_with(|slot| *slot.borrow_mut() = message);
}

/// Run an entry point: clear the thread's error, catch any panic, and turn the outcome into a
/// status, recording the message of a failure.
pub(crate) fn guard(f: impl FnOnce() -> Result<()>) -> ej2k_status {
    set_last_error(None);
    match catch_unwind(AssertUnwindSafe(f)) {
        Ok(Ok(())) => EJ2K_OK,
        Ok(Err(fail)) => {
            set_last_error(Some(fail.message));
            fail.status
        }
        Err(payload) => {
            let what = payload
                .downcast_ref::<&str>()
                .map(|s| s.to_string())
                .or_else(|| payload.downcast_ref::<String>().cloned())
                .unwrap_or_else(|| "a panic".into());
            set_last_error(Some(format!("internal error: {what}")));
            EJ2K_ERR_INTERNAL
        }
    }
}

/// Run a free function, swallowing any panic in a drop.
pub(crate) fn guard_free(f: impl FnOnce()) {
    let _ = catch_unwind(AssertUnwindSafe(f));
}

/// `ptr` as a reference, or an argument error naming `what`.
///
/// # Safety
/// A non-null `ptr` must point to a live, properly aligned `T` for `'a`.
pub(crate) unsafe fn as_ref<'a, T>(ptr: *const T, what: &str) -> Result<&'a T> {
    // SAFETY: the caller's contract; null is caught here.
    match unsafe { ptr.as_ref() } {
        Some(r) => Ok(r),
        None => argument(format!("{what} is null")),
    }
}

/// Store `value` through an out pointer, or an argument error where it is null.
///
/// # Safety
/// A non-null `out` must be valid for writing a `T`.
pub(crate) unsafe fn put<T>(out: *mut T, value: T, what: &str) -> Result<()> {
    if out.is_null() {
        return argument(format!("{what} is null"));
    }
    // SAFETY: non-null, and valid for writes by the caller's contract.
    unsafe { out.write(value) };
    Ok(())
}

/// `len` items from `ptr`, which may be null where `len` is 0.
///
/// # Safety
/// A non-null `ptr` must point to `len` initialized `T`s that live for `'a`.
pub(crate) unsafe fn slice<'a, T>(ptr: *const T, len: usize, what: &str) -> Result<&'a [T]> {
    if len == 0 {
        return Ok(&[]);
    }
    if ptr.is_null() {
        return argument(format!("{what} is null with a count of {len}"));
    }
    if len
        .checked_mul(size_of::<T>())
        .is_none_or(|n| n > isize::MAX as usize)
    {
        return argument(format!("{what}: {len} items is more than memory holds"));
    }
    // SAFETY: non-null, `len` items by the caller's contract, the size checked above.
    Ok(unsafe { std::slice::from_raw_parts(ptr, len) })
}

/// A structure that begins with a `uint32_t struct_size` and grows only by appending.
///
/// # Safety
/// The implementing type is `#[repr(C)]` with a `u32` first field, and every bit pattern of
/// its first `V1_SIZE` bytes that a C caller can produce is a valid value.
pub(crate) unsafe trait Versioned: Copy {
    /// The size of the structure as ABI version 1 defined it: the least a caller may pass.
    const V1_SIZE: usize;
    /// The defaults for fields the caller's version lacks.
    fn defaults() -> Self;
}

/// Read a caller's options structure: the prefix it knows over the defaults. A larger
/// structure, from a newer header, is accepted where the fields beyond this library's are
/// zero.
///
/// # Safety
/// A non-null `ptr` must point to at least its own `struct_size` readable bytes.
pub(crate) unsafe fn read_versioned<T: Versioned>(ptr: *const T, what: &str) -> Result<T> {
    if ptr.is_null() {
        return argument(format!("{what} is null"));
    }
    // SAFETY: the structure begins with a u32, readable by the caller's contract.
    let size = unsafe { ptr.cast::<u32>().read_unaligned() } as usize;
    if size < T::V1_SIZE {
        return argument(format!(
            "{what}: struct_size {size} is less than {}; prepare it with its init function",
            T::V1_SIZE
        ));
    }
    let ours = size_of::<T>();
    if size > ours {
        // SAFETY: `size` bytes are readable by the caller's contract.
        let extra = unsafe { std::slice::from_raw_parts(ptr.cast::<u8>().add(ours), size - ours) };
        if extra.iter().any(|&b| b != 0) {
            return argument(format!(
                "{what}: fields past this library's {ours} bytes are set; the library is older \
                 than the header"
            ));
        }
    }
    let mut value = T::defaults();
    // SAFETY: `min(size, ours)` bytes are readable from `ptr` and writable in `value`, which
    // do not overlap; T's contract makes the bytes a valid value.
    unsafe {
        std::ptr::copy_nonoverlapping(
            ptr.cast::<u8>(),
            (&raw mut value).cast::<u8>(),
            size.min(ours),
        );
    }
    Ok(value)
}

/// Fill a caller's options structure of `size` bytes with the defaults.
///
/// # Safety
/// A non-null `ptr` must be valid for writing `size` bytes.
pub(crate) unsafe fn init_versioned<T: Versioned>(ptr: *mut T, size: usize) -> Result<()> {
    if ptr.is_null() {
        return argument("the options are null");
    }
    if size < T::V1_SIZE || size > u32::MAX as usize {
        return argument(format!(
            "struct_size {size} is less than {}: is the header newer than its library?",
            T::V1_SIZE
        ));
    }
    let ours = size_of::<T>();
    let value = T::defaults();
    let bytes = ptr.cast::<u8>();
    // SAFETY: `size` bytes are writable at `ptr` by the caller's contract; `value` is ours.
    unsafe {
        std::ptr::copy_nonoverlapping((&raw const value).cast::<u8>(), bytes, size.min(ours));
        if size > ours {
            std::ptr::write_bytes(bytes.add(ours), 0, size - ours);
        }
        bytes.cast::<u32>().write_unaligned(size as u32);
    }
    Ok(())
}

/// Write an output structure to a caller's, up to the caller's `struct_size`, and set that
/// to the bytes written.
///
/// # Safety
/// A non-null `out` must point to at least its own `struct_size` writable bytes.
pub(crate) unsafe fn write_versioned<T: Versioned>(
    out: *mut T,
    value: T,
    what: &str,
) -> Result<()> {
    if out.is_null() {
        return argument(format!("{what} is null"));
    }
    // SAFETY: the structure begins with a u32, readable by the caller's contract.
    let size = unsafe { out.cast::<u32>().read_unaligned() } as usize;
    if size < T::V1_SIZE {
        return argument(format!(
            "{what}: struct_size {size} is less than {}; set it to sizeof",
            T::V1_SIZE
        ));
    }
    let n = size.min(size_of::<T>());
    // SAFETY: `n` bytes are writable at `out`, readable from `value`, and do not overlap.
    unsafe {
        std::ptr::copy_nonoverlapping((&raw const value).cast::<u8>(), out.cast::<u8>(), n);
        out.cast::<u32>().write_unaligned(n as u32);
    }
    Ok(())
}

/// Box a value as an opaque handle.
pub(crate) fn into_handle<T>(value: T) -> *mut T {
    Box::into_raw(Box::new(value))
}

/// Free a handle made by [`into_handle`].
///
/// # Safety
/// `ptr` is null or a handle from [`into_handle`] not yet freed.
pub(crate) unsafe fn free_handle<T>(ptr: *mut T) {
    if !ptr.is_null() {
        // SAFETY: made by Box::into_raw and not yet freed, by the caller's contract.
        drop(unsafe { Box::from_raw(ptr) });
    }
}

/// The library's version, `MAJOR.MINOR.PATCH`, as a static NUL-terminated string.
#[unsafe(no_mangle)]
pub extern "C" fn ej2k_version() -> *const c_char {
    concat!(env!("CARGO_PKG_VERSION"), "\0").as_ptr().cast()
}

/// The ABI version the library implements.
#[unsafe(no_mangle)]
pub extern "C" fn ej2k_abi_version() -> u32 {
    EMUELLA_J2K_ABI_VERSION
}

/// A static name for a status code.
#[unsafe(no_mangle)]
pub extern "C" fn ej2k_status_name(status: ej2k_status) -> *const c_char {
    let name: &'static std::ffi::CStr = match status {
        EJ2K_OK => c"EJ2K_OK",
        EJ2K_ERR_ARGUMENT => c"EJ2K_ERR_ARGUMENT",
        EJ2K_ERR_TRUNCATED => c"EJ2K_ERR_TRUNCATED",
        EJ2K_ERR_CORRUPT => c"EJ2K_ERR_CORRUPT",
        EJ2K_ERR_UNSUPPORTED => c"EJ2K_ERR_UNSUPPORTED",
        EJ2K_ERR_LIMIT => c"EJ2K_ERR_LIMIT",
        EJ2K_ERR_REQUEST => c"EJ2K_ERR_REQUEST",
        EJ2K_ERR_STOPPED => c"EJ2K_ERR_STOPPED",
        EJ2K_ERR_INTERNAL => c"EJ2K_ERR_INTERNAL",
        _ => c"(unknown status)",
    };
    name.as_ptr()
}

/// The message of the last failing call on this thread, or an empty string after a success.
/// It stays valid until the next call into this library on the thread, other than this
/// function, [`ej2k_status_name`], [`ej2k_version`] and [`ej2k_abi_version`].
#[unsafe(no_mangle)]
pub extern "C" fn ej2k_last_error() -> *const c_char {
    LAST_ERROR
        .try_with(|slot| slot.borrow().as_ref().map(|m| m.as_ptr()))
        .ok()
        .flatten()
        .unwrap_or(c"".as_ptr())
}

/// Bytes the library made: an encoded codestream or file.
pub struct ej2k_buffer {
    pub(crate) bytes: Vec<u8>,
}

/// The buffer's bytes and their count, valid until [`ej2k_buffer_free`].
///
/// # Safety
/// `buffer` is null or a live buffer; `data` and `size` are null or writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ej2k_buffer_get(
    buffer: *const ej2k_buffer,
    data: *mut *const u8,
    size: *mut usize,
) -> ej2k_status {
    guard(|| {
        // SAFETY: the caller's contract.
        let buffer = unsafe { as_ref(buffer, "buffer") }?;
        if data.is_null() || size.is_null() {
            return argument("data or size is null");
        }
        // SAFETY: both checked non-null; writable by the caller's contract.
        unsafe {
            put(data, buffer.bytes.as_ptr(), "data")?;
            put(size, buffer.bytes.len(), "size")
        }
    })
}

/// Free a buffer; null is ignored.
///
/// # Safety
/// `buffer` is null or a buffer from this library not yet freed.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ej2k_buffer_free(buffer: *mut ej2k_buffer) {
    // SAFETY: the caller's contract.
    guard_free(|| unsafe { free_handle(buffer) });
}

/// A flag another thread raises to stop a decode in progress.
pub struct ej2k_stop {
    pub(crate) flag: AtomicBool,
}

/// A new stop flag, lowered.
///
/// # Safety
/// `out` is null or writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ej2k_stop_new(out: *mut *mut ej2k_stop) -> ej2k_status {
    guard(|| {
        if out.is_null() {
            return argument("out is null");
        }
        let stop = into_handle(ej2k_stop {
            flag: AtomicBool::new(false),
        });
        // SAFETY: checked non-null; writable by the caller's contract.
        unsafe { put(out, stop, "out") }
    })
}

/// Raise a stop flag: decodes using it end soon with `EJ2K_ERR_STOPPED`.
///
/// # Safety
/// `stop` is null or a live stop flag.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ej2k_stop_raise(stop: *const ej2k_stop) -> ej2k_status {
    guard(|| {
        // SAFETY: the caller's contract.
        unsafe { as_ref(stop, "stop") }?
            .flag
            .store(true, Ordering::Relaxed);
        Ok(())
    })
}

/// Lower a stop flag again.
///
/// # Safety
/// `stop` is null or a live stop flag.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ej2k_stop_reset(stop: *const ej2k_stop) -> ej2k_status {
    guard(|| {
        // SAFETY: the caller's contract.
        unsafe { as_ref(stop, "stop") }?
            .flag
            .store(false, Ordering::Relaxed);
        Ok(())
    })
}

/// Free a stop flag; null is ignored.
///
/// # Safety
/// `stop` is null or a stop flag from this library, not yet freed and used by no decode.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ej2k_stop_free(stop: *mut ej2k_stop) {
    // SAFETY: the caller's contract.
    guard_free(|| unsafe { free_handle(stop) });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_panic_becomes_a_status() {
        let status = guard(|| panic!("on purpose"));
        assert_eq!(status, EJ2K_ERR_INTERNAL);
        // SAFETY: the library's NUL-terminated message.
        let message = unsafe { std::ffi::CStr::from_ptr(ej2k_last_error()) };
        assert_eq!(message.to_str(), Ok("internal error: on purpose"));
        assert_eq!(guard(|| Ok(())), EJ2K_OK);
        // SAFETY: as above.
        assert!(unsafe { std::ffi::CStr::from_ptr(ej2k_last_error()) }.is_empty());
    }
}
