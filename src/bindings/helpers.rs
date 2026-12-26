use crate::bindings::tarantool::tarantool::types::BoxError;
use crate::bindings::types::{check_extensions, validate_msgpack_array, validate_msgpack_map};
use crate::ffi::msgpack;

use std::mem::MaybeUninit;
use tarantool::error::TarantoolErrorCode;

/// Assert that a Tarantool API requiring TX state is called from the TX thread.
///
/// The check is enabled in debug builds, including the regular CI test build.
#[inline]
pub fn debug_assert_tx_thread() {
    crate::runtime::tarantool_wasm::debug_assert_tx_thread();
}

/// Restores Tarantool's fiber-local box region when a C API returns data
/// allocated there.
pub struct BoxRegionGuard {
    savepoint: usize,
}

impl BoxRegionGuard {
    pub fn new() -> Self {
        debug_assert_tx_thread();
        Self {
            savepoint: unsafe { crate::ffi::r#box::box_region_used() },
        }
    }
}

impl Default for BoxRegionGuard {
    fn default() -> Self {
        Self::new()
    }
}

impl Drop for BoxRegionGuard {
    fn drop(&mut self) {
        debug_assert_tx_thread();
        unsafe { crate::ffi::r#box::box_region_truncate(self.savepoint) };
    }
}

pub fn illegal_params(message: impl Into<String>) -> BoxError {
    BoxError::new(TarantoolErrorCode::IllegalParams as u32, message)
}

pub fn unknown_error(message: impl Into<String>) -> BoxError {
    BoxError::new(TarantoolErrorCode::Unknown as u32, message)
}

pub fn state_lock_poisoned() -> BoxError {
    unknown_error("state lock poisoned")
}

pub(super) struct TupleData {
    data: Vec<u8>,
    has_extensions: bool,
}

pub(super) fn validate_array(data: Vec<u8>) -> Result<TupleData, BoxError> {
    let has_extensions = validate_msgpack_array(&data).map_err(illegal_params)?;
    Ok(TupleData {
        data,
        has_extensions,
    })
}

impl TupleData {
    pub(super) fn on_tx(&self) -> Result<&[u8], BoxError> {
        debug_assert_tx_thread();
        if self.has_extensions {
            check_extensions(&self.data, validate_extension).map_err(illegal_params)?;
        }
        Ok(&self.data)
    }
}

// Key validation checks the type tag, but native comparators also assume
// that unpacking the payload succeeds. Only check database inputs here.
fn validate_extension(marker: u8, tag: u8, bytes: &[u8]) -> Result<(), &'static str> {
    let mut ptr = bytes.as_ptr().cast();
    let len = bytes.len() as u32;
    match tag {
        1 => {
            let mut dec = MaybeUninit::uninit();
            if unsafe { msgpack::box_decimal_mp_decode_data(dec.as_mut_ptr(), &mut ptr, len) }
                .is_null()
            {
                return Err("Invalid decimal extension");
            }
        }
        // mp_compare_uuid skips exactly two bytes (fixext16 and the tag).
        2 if marker != 0xd8 => return Err("Invalid UUID extension"),
        4 => {
            let mut date = MaybeUninit::uninit();
            if unsafe { msgpack::tnt_datetime_unpack(&mut ptr, len, date.as_mut_ptr()) }.is_null() {
                return Err("Invalid datetime extension");
            }
        }
        // MP_COMPRESSION is internal. Positive field tags index a 32-bit mask.
        5 | 32..=127 => return Err("Unsupported Tarantool extension type"),
        _ => {}
    }
    Ok(())
}

pub fn validate_map(data: &[u8]) -> Result<(), BoxError> {
    validate_msgpack_map(data).map_err(illegal_params)
}
