use crate::bindings::error::map_tarantool_error;
use crate::bindings::handles::OwnedTuple;
use crate::bindings::helpers::{debug_assert_tx_thread, validate_array};
use crate::bindings::tarantool::tarantool::database;
use crate::bindings::tarantool::tarantool::types::{BoxError, BoxTuple, Index, Space};
use crate::ffi;
use crate::runtime::tarantool_wasm::SyncWasmStates;

use tarantool::index::{Index as TarantoolIndex, IndexId};
use tarantool::space::{Space as TarantoolSpace, SpaceId};
use tarantool::tuple::RawBytes;

pub(super) fn lookup_result<T>(found: Option<T>) -> Result<Option<T>, BoxError> {
    match found {
        Some(value) => Ok(Some(value)),
        None => match tarantool::error::BoxError::maybe_last() {
            Ok(()) => Ok(None),
            Err(err) => Err(BoxError::from(&err)),
        },
    }
}

impl database::Host for SyncWasmStates {
    async fn schema_version(&mut self) -> u32 {
        self.executor()
            .execute(|| {
                debug_assert_tx_thread();
                unsafe { ffi::r#box::box_schema_version() }
            })
            .await
    }

    async fn space_by_name(&mut self, name: String) -> Result<Option<Space>, BoxError> {
        self.executor()
            .execute(move || {
                debug_assert_tx_thread();
                tarantool::error::clear_error();
                let found = TarantoolSpace::find(&name).map(|space| Space { id: space.id() });
                lookup_result(found)
            })
            .await
    }

    async fn index_by_name(
        &mut self,
        space: Space,
        name: String,
    ) -> Result<Option<Index>, BoxError> {
        self.executor()
            .execute(move || {
                debug_assert_tx_thread();
                let spc = unsafe { TarantoolSpace::from_id_unchecked(space.id as SpaceId) };
                tarantool::error::clear_error();
                let found = spc.index(&name).map(|index| Index {
                    id: index.id(),
                    space_id: space.id,
                });
                lookup_result(found)
            })
            .await
    }

    async fn insert(&mut self, space: Space, tup: Vec<u8>) -> Result<BoxTuple, BoxError> {
        let tup = validate_array(tup)?;

        let tuple = self
            .executor()
            .execute(move || {
                debug_assert_tx_thread();
                let spc = unsafe { TarantoolSpace::from_id_unchecked(space.id as SpaceId) };

                spc.insert(RawBytes::new(tup.on_tx()?))
                    .map(OwnedTuple::from)
                    .map_err(map_tarantool_error)
            })
            .await?;
        self.register_tuple(tuple)
    }

    async fn update(
        &mut self,
        index: Index,
        key: Vec<u8>,
        ops: Vec<u8>,
    ) -> Result<Option<BoxTuple>, BoxError> {
        let key = validate_array(key)?;
        let ops = validate_array(ops)?;

        let tuple = self
            .executor()
            .execute(move || {
                debug_assert_tx_thread();
                let ind = unsafe {
                    TarantoolIndex::from_ids_unchecked(
                        index.space_id as SpaceId,
                        index.id as IndexId,
                    )
                };

                unsafe { ind.update_raw(key.on_tx()?, ops.on_tx()?) }
                    .map(|tuple| tuple.map(OwnedTuple::from))
                    .map_err(map_tarantool_error)
            })
            .await?;
        tuple.map(|tuple| self.register_tuple(tuple)).transpose()
    }

    async fn replace(&mut self, space: Space, tup: Vec<u8>) -> Result<BoxTuple, BoxError> {
        let tup = validate_array(tup)?;

        let tuple = self
            .executor()
            .execute(move || {
                debug_assert_tx_thread();
                let spc = unsafe { TarantoolSpace::from_id_unchecked(space.id as SpaceId) };

                spc.replace(RawBytes::new(tup.on_tx()?))
                    .map(OwnedTuple::from)
                    .map_err(map_tarantool_error)
            })
            .await?;
        self.register_tuple(tuple)
    }

    async fn upsert(&mut self, index: Index, key: Vec<u8>, ops: Vec<u8>) -> Result<(), BoxError> {
        let key = validate_array(key)?;
        let ops = validate_array(ops)?;

        self.executor()
            .execute(move || {
                debug_assert_tx_thread();
                let ind = unsafe {
                    TarantoolIndex::from_ids_unchecked(
                        index.space_id as SpaceId,
                        index.id as IndexId,
                    )
                };

                unsafe { ind.upsert_raw(key.on_tx()?, ops.on_tx()?) }.map_err(map_tarantool_error)
            })
            .await
    }

    async fn delete(&mut self, index: Index, key: Vec<u8>) -> Result<Option<BoxTuple>, BoxError> {
        let key = validate_array(key)?;

        let tuple = self
            .executor()
            .execute(move || {
                debug_assert_tx_thread();
                let ind = unsafe {
                    TarantoolIndex::from_ids_unchecked(
                        index.space_id as SpaceId,
                        index.id as IndexId,
                    )
                };

                ind.delete(RawBytes::new(key.on_tx()?))
                    .map(|tuple| tuple.map(OwnedTuple::from))
                    .map_err(map_tarantool_error)
            })
            .await?;
        tuple.map(|tuple| self.register_tuple(tuple)).transpose()
    }

    async fn truncate(&mut self, space: Space) -> Result<(), BoxError> {
        self.executor()
            .execute(move || {
                debug_assert_tx_thread();
                let spc = unsafe { TarantoolSpace::from_id_unchecked(space.id as SpaceId) };

                spc.truncate().map_err(map_tarantool_error)
            })
            .await
    }
}
