use crate::bindings::database::lookup_result;
use crate::bindings::error::map_tarantool_error;
use crate::bindings::handles::OwnedTuple;
use crate::bindings::helpers::{
    debug_assert_tx_thread, unknown_error, validate_array, validate_extensions,
};
use crate::bindings::tarantool::tarantool::index;
use crate::bindings::tarantool::tarantool::types::{BoxError, BoxTuple, Index, IteratorType};
use crate::bindings::tuple::copy_tuple_bytes;
use crate::bindings::types::{convert_iterator_type, validate_batch};
use crate::bindings::IndexIteratorImpl;
use crate::runtime::tarantool_wasm::SyncWasmStates;
use crate::runtime::tx::run_on_tx_detached;

use tarantool::index::{Index as TarantoolIndex, IndexId};
use tarantool::space::SpaceId;
use tarantool::tuple::RawBytes;
use wasmtime::component::Resource;

fn native_index(index: Index) -> TarantoolIndex {
    unsafe { TarantoolIndex::from_ids_unchecked(index.space_id as SpaceId, index.id as IndexId) }
}

fn get_tuple_bytes(
    index: &TarantoolIndex,
    key: &[u8],
    max_size: usize,
) -> Result<Option<Vec<u8>>, BoxError> {
    let tuple = index.get(RawBytes::new(key)).map_err(map_tarantool_error)?;
    tuple
        .map(|tuple| unsafe { copy_tuple_bytes(tuple.as_ptr().cast(), max_size) })
        .transpose()
}

impl index::Host for SyncWasmStates {
    async fn tuple_count(&mut self, index: Index) -> Result<u64, BoxError> {
        self.executor()
            .execute(move || {
                debug_assert_tx_thread();
                native_index(index)
                    .len()
                    .map(|len| len as u64)
                    .map_err(map_tarantool_error)
            })
            .await
    }

    async fn memory_size(&mut self, index: Index) -> Result<u64, BoxError> {
        self.executor()
            .execute(move || {
                debug_assert_tx_thread();
                native_index(index)
                    .bsize()
                    .map(|size| size as u64)
                    .map_err(map_tarantool_error)
            })
            .await
    }

    async fn random(&mut self, index: Index, rnd: u32) -> Result<Option<BoxTuple>, BoxError> {
        let tuple = self
            .executor()
            .execute(move || {
                debug_assert_tx_thread();
                native_index(index)
                    .random(rnd)
                    .map(|tuple| tuple.map(OwnedTuple::from))
                    .map_err(map_tarantool_error)
            })
            .await?;
        tuple.map(|tuple| self.register_tuple(tuple)).transpose()
    }

    async fn get(&mut self, index: Index, key: Vec<u8>) -> Result<Option<BoxTuple>, BoxError> {
        let key = validate_array(key)?;
        let tuple = self
            .executor()
            .execute(move || {
                debug_assert_tx_thread();
                native_index(index)
                    .get(RawBytes::new(key.on_tx()?))
                    .map(|tuple| tuple.map(OwnedTuple::from))
                    .map_err(map_tarantool_error)
            })
            .await?;
        tuple.map(|tuple| self.register_tuple(tuple)).transpose()
    }

    async fn get_bytes(&mut self, index: Index, key: Vec<u8>) -> Result<Option<Vec<u8>>, BoxError> {
        let key = validate_array(key)?;
        self.executor()
            .execute(move || {
                debug_assert_tx_thread();
                get_tuple_bytes(&native_index(index), key.on_tx()?, usize::MAX)
            })
            .await
    }

    async fn get_many_bytes(
        &mut self,
        index: Index,
        keys: Vec<u8>,
    ) -> Result<Vec<Option<Vec<u8>>>, BoxError> {
        let batch = validate_batch(&keys)?;
        if batch.is_empty() {
            return Ok(Vec::new());
        }
        self.executor()
            .execute(move || {
                debug_assert_tx_thread();
                let index = native_index(index);
                let mut remaining = 1024 * 1024;
                let mut rows = Vec::with_capacity(batch.len());
                for item in batch {
                    let key = &keys[item.range];
                    if item.has_extensions {
                        validate_extensions(key)?;
                    }
                    let row = get_tuple_bytes(&index, key, remaining)?;
                    if let Some(bytes) = &row {
                        remaining -= bytes.len();
                    }
                    rows.push(row);
                }
                Ok(rows)
            })
            .await
    }

    async fn min(&mut self, index: Index, key: Vec<u8>) -> Result<Option<BoxTuple>, BoxError> {
        let key = validate_array(key)?;
        let tuple = self
            .executor()
            .execute(move || {
                debug_assert_tx_thread();
                native_index(index)
                    .min(RawBytes::new(key.on_tx()?))
                    .map(|tuple| tuple.map(OwnedTuple::from))
                    .map_err(map_tarantool_error)
            })
            .await?;
        tuple.map(|tuple| self.register_tuple(tuple)).transpose()
    }

    async fn max(&mut self, index: Index, key: Vec<u8>) -> Result<Option<BoxTuple>, BoxError> {
        let key = validate_array(key)?;
        let tuple = self
            .executor()
            .execute(move || {
                debug_assert_tx_thread();
                native_index(index)
                    .max(RawBytes::new(key.on_tx()?))
                    .map(|tuple| tuple.map(OwnedTuple::from))
                    .map_err(map_tarantool_error)
            })
            .await?;
        tuple.map(|tuple| self.register_tuple(tuple)).transpose()
    }

    async fn count(
        &mut self,
        index: Index,
        mode: IteratorType,
        key: Vec<u8>,
    ) -> Result<u64, BoxError> {
        let key = validate_array(key)?;
        let mode = convert_iterator_type(mode)?;
        self.executor()
            .execute(move || {
                debug_assert_tx_thread();
                native_index(index)
                    .count(mode, RawBytes::new(key.on_tx()?))
                    .map(|count| count as u64)
                    .map_err(map_tarantool_error)
            })
            .await
    }
}

// SAFETY: the iterator is only transported as an opaque value. Every
// operation, including destruction, is dispatched to the TX thread.
unsafe impl Send for IndexIteratorImpl {}

impl Drop for IndexIteratorImpl {
    fn drop(&mut self) {
        let Some(inner) = self.inner.take() else {
            return;
        };
        let pending = IndexIteratorImpl { inner: Some(inner) };
        run_on_tx_detached(move || {
            debug_assert_tx_thread();
            let mut pending = pending;
            drop(pending.inner.take());
        });
    }
}

impl IndexIteratorImpl {
    fn next_tuple(&mut self) -> Result<Option<OwnedTuple>, BoxError> {
        debug_assert_tx_thread();
        let iter = self
            .inner
            .as_mut()
            .ok_or_else(|| unknown_error("index iterator is no longer available"))?;
        // tarantool::IndexIterator reports both EOF and errors as None.
        // Only diagnostics from this next() call can distinguish them.
        tarantool::error::clear_error();
        lookup_result(iter.next()).map(|tuple| tuple.map(OwnedTuple::from))
    }
}

impl index::HostIterator for SyncWasmStates {
    async fn new(
        &mut self,
        index: Index,
        mode: IteratorType,
        key: Vec<u8>,
    ) -> Result<Resource<IndexIteratorImpl>, BoxError> {
        let key = validate_array(key)?;
        let mode = convert_iterator_type(mode)?;
        let iter = self
            .executor()
            .execute(move || {
                debug_assert_tx_thread();
                native_index(index)
                    .select(mode, RawBytes::new(key.on_tx()?))
                    .map(|inner| IndexIteratorImpl { inner: Some(inner) })
                    .map_err(map_tarantool_error)
            })
            .await?;

        self.state
            .get_mut()
            .unwrap_or_else(|poison| poison.into_inner())
            .table
            .push(iter)
            .map_err(|err| unknown_error(format!("resource table error: {err}")))
    }

    async fn next(
        &mut self,
        self_: Resource<index::Iterator>,
    ) -> Result<Option<BoxTuple>, BoxError> {
        let tuple = self
            .with_iterator(&self_, IndexIteratorImpl::next_tuple)
            .await??;
        tuple.map(|tuple| self.register_tuple(tuple)).transpose()
    }

    async fn drop(&mut self, self_: Resource<index::Iterator>) -> Result<(), wasmtime::Error> {
        let iter = self
            .state
            .get_mut()
            .unwrap_or_else(|poison| poison.into_inner())
            .table
            .delete(self_)?;
        self.executor()
            .execute(move || {
                debug_assert_tx_thread();
                drop(iter);
            })
            .await;
        Ok(())
    }
}
