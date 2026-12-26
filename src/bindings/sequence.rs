use crate::bindings::database::lookup_result;
use crate::bindings::error::{handle_tarantool_error, map_tarantool_error};
use crate::bindings::helpers::{debug_assert_tx_thread, illegal_params, unknown_error};
use crate::bindings::tarantool::tarantool::sequence;
use crate::bindings::tarantool::tarantool::types::{
    BoxError, Sequence, SequenceBinding, SequenceInfo, Space,
};
use crate::ffi;
use crate::runtime::tarantool_wasm::SyncWasmStates;

use serde::de::IgnoredAny;
use tarantool::error::TarantoolErrorCode;
use tarantool::space::{Space as TarantoolSpace, SystemSpace};

impl sequence::Host for SyncWasmStates {
    async fn sequence_by_name(&mut self, name: String) -> Result<Option<Sequence>, BoxError> {
        self.executor()
            .execute(move || {
                debug_assert_tx_thread();
                tarantool::error::clear_error();
                let view: TarantoolSpace = SystemSpace::VSequence.into();
                let index = lookup_result(view.index("name"))?.ok_or_else(|| {
                    BoxError::new(
                        TarantoolErrorCode::NoSuchIndexName as u32,
                        "Missing _vsequence.name index",
                    )
                })?;
                let Some(row) = index.get(&(name,)).map_err(map_tarantool_error)? else {
                    return Ok(None);
                };
                let id = row
                    .field(0)
                    .map_err(|_| unknown_error("Invalid _vsequence ID"))?
                    .ok_or_else(|| unknown_error("Missing _vsequence ID"))?;
                Ok(Some(Sequence { id }))
            })
            .await
    }

    async fn info(&mut self, seq: Sequence) -> Result<SequenceInfo, BoxError> {
        self.executor()
            .execute(move || {
                debug_assert_tx_thread();
                let view: TarantoolSpace = SystemSpace::VSequence.into();
                let row = view
                    .get(&(seq.id,))
                    .map_err(map_tarantool_error)?
                    .ok_or_else(|| {
                        BoxError::new(
                            TarantoolErrorCode::NoSuchSequence as u32,
                            format!("Sequence '{}' does not exist", seq.id),
                        )
                    })?;
                let (id, _, name, step, min, max, start, cache, cycle) = row
                    .decode::<(u32, IgnoredAny, String, i64, i64, i64, i64, i64, bool)>()
                    .map_err(|_| unknown_error("Invalid _vsequence tuple"))?;
                Ok(SequenceInfo {
                    id,
                    name,
                    start,
                    step,
                    min,
                    max,
                    cache: u64::try_from(cache)
                        .map_err(|_| illegal_params("Sequence cache cannot be negative"))?,
                    cycle,
                })
            })
            .await
    }

    async fn sequence_for_space(&mut self, sp: Space) -> Result<Option<SequenceBinding>, BoxError> {
        self.executor()
            .execute(move || {
                debug_assert_tx_thread();
                tarantool::error::clear_error();
                // The Rust crate has no SystemSpace variant for this view.
                let view =
                    lookup_result(TarantoolSpace::find("_vspace_sequence"))?.ok_or_else(|| {
                        BoxError::new(
                            TarantoolErrorCode::NoSuchSpace as u32,
                            "Missing _vspace_sequence view",
                        )
                    })?;
                let Some(row) = view.get(&(sp.id,)).map_err(map_tarantool_error)? else {
                    // Only an existing space can have an absent binding.
                    let spaces: TarantoolSpace = SystemSpace::VSpace.into();
                    if spaces
                        .get(&(sp.id,))
                        .map_err(map_tarantool_error)?
                        .is_none()
                    {
                        return Err(BoxError::new(
                            TarantoolErrorCode::NoSuchSpace as u32,
                            format!("Space '{}' does not exist", sp.id),
                        ));
                    }
                    return Ok(None);
                };
                let (_, id, _, field_no, path): (IgnoredAny, u32, IgnoredAny, u32, String) = row
                    .decode()
                    .map_err(|_| unknown_error("Invalid _vspace_sequence tuple"))?;
                Ok(Some(SequenceBinding {
                    seq: Sequence { id },
                    field_no,
                    path: (!path.is_empty()).then_some(path),
                }))
            })
            .await
    }

    async fn next(&mut self, seq: Sequence) -> Result<i64, BoxError> {
        self.executor()
            .execute(move || {
                debug_assert_tx_thread();
                let mut res: i64 = 0;
                let rc = unsafe { ffi::r#box::box_sequence_next(seq.id, &mut res) };

                match rc {
                    0 => Ok(res),
                    _ => Err(handle_tarantool_error()),
                }
            })
            .await
    }

    async fn current(&mut self, seq: Sequence) -> Result<i64, BoxError> {
        self.executor()
            .execute(move || {
                debug_assert_tx_thread();
                let mut res: i64 = 0;
                let rc = unsafe { ffi::r#box::box_sequence_current(seq.id, &mut res) };
                match rc {
                    0 => Ok(res),
                    _ => Err(handle_tarantool_error()),
                }
            })
            .await
    }

    async fn set(&mut self, seq: Sequence, value: i64) -> Result<(), BoxError> {
        self.executor()
            .execute(move || {
                debug_assert_tx_thread();
                let rc = unsafe { ffi::r#box::box_sequence_set(seq.id, value) };

                match rc {
                    0 => Ok(()),
                    _ => Err(handle_tarantool_error()),
                }
            })
            .await
    }

    async fn reset(&mut self, seq: Sequence) -> Result<(), BoxError> {
        self.executor()
            .execute(move || {
                debug_assert_tx_thread();
                let rc = unsafe { ffi::r#box::box_sequence_reset(seq.id) };

                match rc {
                    0 => Ok(()),
                    _ => Err(handle_tarantool_error()),
                }
            })
            .await
    }
}
