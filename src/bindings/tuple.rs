use crate::bindings::error::handle_tarantool_error;
use crate::bindings::handles::{NativeTupleFormat, OwnedTuple};
use crate::bindings::helpers::{
    batch_limit, debug_assert_tx_thread, illegal_params, state_lock_poisoned, unknown_error,
    validate_array,
};
use crate::bindings::tarantool::tarantool::box_tuple;
use crate::bindings::tarantool::tarantool::types::{
    BoxError, BoxTuple, KeyDef, TupleField, TupleFormat,
};
use crate::bindings::types::msgpack_value_len;
use crate::bindings::TupleIteratorImpl;
use crate::ffi;
use crate::runtime::tarantool_wasm::SyncWasmStates;
use crate::runtime::tx::run_on_tx_detached;

use tarantool::tuple::Tuple;
use wasmtime::component::Resource;

/// # Safety
/// Call on TX with a live tuple reference held until the copy completes.
pub(super) unsafe fn copy_tuple_bytes(
    ptr: *mut ffi::types::BoxTupleT,
    max_size: usize,
) -> Result<Vec<u8>, BoxError> {
    debug_assert_tx_thread();
    let size = unsafe { ffi::tuple::box_tuple_bsize(ptr) };
    if size > max_size {
        return Err(batch_limit("Batch result exceeds 1 MiB"));
    }
    let mut buf = Vec::with_capacity(size);
    let actual_size = unsafe { ffi::tuple::box_tuple_to_buf(ptr, buf.as_mut_ptr() as _, size) };
    if actual_size < 0 {
        return Err(handle_tarantool_error());
    }
    // The tuple is immutable, so box_tuple_bsize covers the entire copy.
    unsafe { buf.set_len(actual_size as usize) };
    Ok(buf)
}

fn copy_msgpack_value(tuple: u64, field: *const u8) -> Result<Vec<u8>, BoxError> {
    let mut size = 0;
    let data = unsafe { ffi::tuple::box_tuple_data(tuple as *mut _, &mut size) };
    if data.is_null() {
        return Err(unknown_error("tuple data pointer is null"));
    }

    let start = data as usize;
    let end = start
        .checked_add(size)
        .ok_or_else(|| unknown_error("tuple data range overflow"))?;
    let field_start = field as usize;
    if field_start < start || field_start >= end {
        return Err(unknown_error("tuple field points outside tuple data"));
    }

    let remaining = unsafe { std::slice::from_raw_parts(field, end - field_start) };
    let len = msgpack_value_len(remaining)
        .map_err(|err| unknown_error(format!("invalid tuple field MessagePack: {err}")))?;
    Ok(remaining[..len].to_vec())
}

impl box_tuple::Host for SyncWasmStates {
    async fn new(&mut self, data: Vec<u8>) -> Result<BoxTuple, BoxError> {
        let data = validate_array(data)?;
        let tuple = self
            .executor()
            .execute(move || {
                debug_assert_tx_thread();
                let data = data.on_tx()?;
                let range = data.as_ptr_range();
                // Tuple::from_slice assumes that box_tuple_new never returns null.
                let ptr = unsafe {
                    tarantool::ffi::tarantool::box_tuple_new(
                        tarantool::ffi::tarantool::box_tuple_format_default(),
                        range.start.cast(),
                        range.end.cast(),
                    )
                };
                Tuple::try_from_ptr(ptr)
                    .map(OwnedTuple::from)
                    .ok_or_else(handle_tarantool_error)
            })
            .await?;
        self.register_tuple(tuple)
    }

    async fn retain(&mut self, t: BoxTuple) -> wasmtime::Result<()> {
        self.retain_tuple_handle(t)
            .map_err(|err| wasmtime::Error::msg(err.message))
    }

    async fn release(&mut self, t: BoxTuple) -> wasmtime::Result<()> {
        if let Some(tuple) = self
            .release_tuple_handle(t)
            .map_err(|err| wasmtime::Error::msg(err.message))?
        {
            self.executor().execute(move || drop(tuple)).await;
        }
        Ok(())
    }

    async fn field_count(&mut self, t: BoxTuple) -> wasmtime::Result<u32> {
        let ptr = self
            .tuple_ptr(t)
            .map_err(|err| wasmtime::Error::msg(err.message))?;
        Ok(self
            .executor()
            .execute(move || {
                debug_assert_tx_thread();
                unsafe { ffi::tuple::box_tuple_field_count(ptr as *mut _) }
            })
            .await)
    }

    async fn byte_size(&mut self, t: BoxTuple) -> wasmtime::Result<u64> {
        let ptr = self
            .tuple_ptr(t)
            .map_err(|err| wasmtime::Error::msg(err.message))?;
        Ok(self
            .executor()
            .execute(move || {
                debug_assert_tx_thread();
                unsafe { ffi::tuple::box_tuple_bsize(ptr as *mut _) as u64 }
            })
            .await)
    }

    async fn to_bytes(&mut self, t: BoxTuple) -> Result<Vec<u8>, BoxError> {
        let ptr = self.tuple_ptr(t)?;
        self.executor()
            .execute(move || unsafe { copy_tuple_bytes(ptr as *mut _, usize::MAX) })
            .await
    }

    async fn format(&mut self, t: BoxTuple) -> wasmtime::Result<TupleFormat> {
        let tuple_ptr = self
            .tuple_ptr(t)
            .map_err(|err| wasmtime::Error::msg(err.message))?;
        let format = self
            .executor()
            .execute(move || {
                debug_assert_tx_thread();
                let ptr = unsafe { ffi::tuple::box_tuple_format(tuple_ptr as *mut _) };
                unsafe { ffi::tuple::box_tuple_format_ref(ptr) };
                NativeTupleFormat {
                    ptr: ptr as u64,
                    owned: true,
                }
            })
            .await;
        self.register_tuple_format(format)
            .map_err(|err| wasmtime::Error::msg(err.message))
    }

    async fn field(&mut self, t: BoxTuple, idx: u32) -> Result<Option<TupleField>, BoxError> {
        let ptr = self.tuple_ptr(t)?;
        self.executor()
            .execute(move || {
                debug_assert_tx_thread();
                let field = unsafe { ffi::tuple::box_tuple_field(ptr as *mut _, idx) };
                if field.is_null() {
                    Ok(None)
                } else {
                    copy_msgpack_value(ptr, field).map(Some)
                }
            })
            .await
    }

    async fn field_by_path(
        &mut self,
        t: BoxTuple,
        path: String,
    ) -> Result<Option<TupleField>, BoxError> {
        let ptr = self.tuple_ptr(t)?;
        self.executor()
            .execute(move || {
                debug_assert_tx_thread();
                let c_path = std::ffi::CString::new(path.as_str())
                    .map_err(|_| illegal_params("invalid tuple field path"))?;
                let field = unsafe {
                    ffi::tuple::box_tuple_field_by_path(
                        ptr as *mut _,
                        c_path.as_ptr(),
                        path.len() as u32,
                        0,
                    )
                };
                if field.is_null() {
                    Ok(None)
                } else {
                    copy_msgpack_value(ptr, field).map(Some)
                }
            })
            .await
    }

    async fn update(&mut self, t: BoxTuple, expr: Vec<u8>) -> Result<BoxTuple, BoxError> {
        let expr = validate_array(expr)?;
        let tuple = self.tuple_ptr(t)?;
        let tuple = self
            .executor()
            .execute(move || {
                debug_assert_tx_thread();
                let expr = expr.on_tx()?;
                let ptr = unsafe {
                    ffi::tuple::box_tuple_update(
                        tuple as *mut _,
                        expr.as_ptr(),
                        expr.as_ptr().add(expr.len()),
                    )
                };
                Tuple::try_from_ptr(ptr.cast())
                    .map(OwnedTuple::from)
                    .ok_or_else(handle_tarantool_error)
            })
            .await?;
        self.register_tuple(tuple)
    }

    async fn upsert(&mut self, t: BoxTuple, expr: Vec<u8>) -> Result<BoxTuple, BoxError> {
        let expr = validate_array(expr)?;
        let tuple = self.tuple_ptr(t)?;
        let tuple = self
            .executor()
            .execute(move || {
                debug_assert_tx_thread();
                let expr = expr.on_tx()?;
                let ptr = unsafe {
                    ffi::tuple::box_tuple_upsert(
                        tuple as *mut _,
                        expr.as_ptr(),
                        expr.as_ptr().add(expr.len()),
                    )
                };
                Tuple::try_from_ptr(ptr.cast())
                    .map(OwnedTuple::from)
                    .ok_or_else(handle_tarantool_error)
            })
            .await?;
        self.register_tuple(tuple)
    }

    async fn validate(&mut self, t: BoxTuple, format: TupleFormat) -> Result<(), BoxError> {
        let tuple = self.tuple_ptr(t)?;
        let format = self.tuple_format_ptr(format)?;
        self.executor()
            .execute(move || {
                debug_assert_tx_thread();
                let rc =
                    unsafe { ffi::tuple::box_tuple_validate(tuple as *mut _, format as *mut _) };
                if rc == 0 {
                    Ok(())
                } else {
                    Err(handle_tarantool_error())
                }
            })
            .await
    }

    async fn compare(
        &mut self,
        key_def: KeyDef,
        left: BoxTuple,
        right: BoxTuple,
    ) -> wasmtime::Result<i32> {
        let trap = |err: BoxError| wasmtime::Error::msg(err.message);
        let key_def = self
            .key_def(key_def)
            .map_err(trap)?
            .comparable_ptr()
            .map_err(trap)?;
        let left = self.tuple_ptr(left).map_err(trap)?;
        let right = self.tuple_ptr(right).map_err(trap)?;
        self.executor()
            .execute(move || {
                super::key_def::validate_tuple_on_tx(key_def, left).map_err(trap)?;
                super::key_def::validate_tuple_on_tx(key_def, right).map_err(trap)?;
                Ok(unsafe {
                    ffi::tuple::box_tuple_compare(
                        left as *mut _,
                        right as *mut _,
                        key_def as *mut _,
                    )
                })
            })
            .await
    }

    async fn compare_with_key(
        &mut self,
        tuple: BoxTuple,
        key: Vec<u8>,
        key_def: KeyDef,
    ) -> Result<i32, BoxError> {
        let key = validate_array(key)?;
        let tuple = self.tuple_ptr(tuple)?;
        let key_def = self.key_def(key_def)?.comparable_ptr()?;
        self.executor()
            .execute(move || {
                super::key_def::validate_tuple_on_tx(key_def, tuple)?;
                let key = key.on_tx()?;
                let mut key_size = 0;
                let rc = unsafe {
                    ffi::tuple::box_key_def_validate_key(
                        key_def as *const _,
                        key.as_ptr() as *const _,
                        &mut key_size,
                    )
                };
                if rc != 0 {
                    return Err(handle_tarantool_error());
                }
                Ok(unsafe {
                    ffi::tuple::box_tuple_compare_with_key(
                        tuple as *mut _,
                        key.as_ptr() as *const _,
                        key_def as *mut _,
                    )
                })
            })
            .await
    }
}

// SAFETY: native tuple iterators are only accessed and destroyed on the TX
// thread. The wrapper only transports their addresses between executors.
unsafe impl Send for TupleIteratorImpl {}

impl Drop for TupleIteratorImpl {
    fn drop(&mut self) {
        if self.iter.is_null() {
            return;
        }
        let iter = self.iter as usize;
        run_on_tx_detached(move || unsafe {
            ffi::tuple::box_tuple_iterator_free(iter as *mut _);
        });
    }
}

impl box_tuple::HostIterator for SyncWasmStates {
    async fn new(&mut self, tuple: BoxTuple) -> Result<Resource<TupleIteratorImpl>, BoxError> {
        let tuple = self.tuple_ptr(tuple)?;
        let iterator = self
            .executor()
            .execute(move || {
                debug_assert_tx_thread();
                // box_tuple_iterator holds its own tuple reference until iterator_free.
                let iter = unsafe { ffi::tuple::box_tuple_iterator(tuple as *mut _) };
                if iter.is_null() {
                    return Err(handle_tarantool_error());
                }
                Ok(TupleIteratorImpl {
                    iter,
                    tuple: tuple as *mut _,
                })
            })
            .await?;
        self.state
            .get_mut()
            .map_err(|_| state_lock_poisoned())?
            .table
            .push(iterator)
            .map_err(|err| unknown_error(err.to_string()))
    }

    async fn position(&mut self, self_: Resource<box_tuple::Iterator>) -> wasmtime::Result<u32> {
        self.with_iterator(&self_, |it| unsafe {
            ffi::tuple::box_tuple_position(it.iter)
        })
        .await
        .map_err(|err| wasmtime::Error::msg(err.message))
    }

    async fn rewind(&mut self, self_: Resource<box_tuple::Iterator>) -> wasmtime::Result<()> {
        self.with_iterator(&self_, |it| unsafe {
            ffi::tuple::box_tuple_rewind(it.iter)
        })
        .await
        .map_err(|err| wasmtime::Error::msg(err.message))
    }

    async fn seek(
        &mut self,
        self_: Resource<box_tuple::Iterator>,
        pos: u32,
    ) -> Result<Option<TupleField>, BoxError> {
        self.with_iterator(&self_, move |it| {
            let field = unsafe { ffi::tuple::box_tuple_seek(it.iter, pos) };
            if field.is_null() {
                Ok(None)
            } else {
                copy_msgpack_value(it.tuple as u64, field.cast()).map(Some)
            }
        })
        .await?
    }

    async fn next(
        &mut self,
        self_: Resource<box_tuple::Iterator>,
    ) -> Result<Option<TupleField>, BoxError> {
        self.with_iterator(&self_, |it| {
            let field = unsafe { ffi::tuple::box_tuple_next(it.iter) };
            if field.is_null() {
                Ok(None)
            } else {
                copy_msgpack_value(it.tuple as u64, field.cast()).map(Some)
            }
        })
        .await?
    }

    async fn drop(&mut self, self_: Resource<box_tuple::Iterator>) -> wasmtime::Result<()> {
        let iter = self
            .state
            .get_mut()
            .map_err(|_| wasmtime::Error::msg("state lock poisoned"))?
            .table
            .delete(self_)?;
        self.executor().execute(move || drop(iter)).await;
        Ok(())
    }
}
