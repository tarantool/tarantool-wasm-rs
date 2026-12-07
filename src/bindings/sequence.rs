use crate::bindings::error::handle_tarantool_error;
use crate::bindings::helpers::debug_assert_tx_thread;
use crate::bindings::tarantool::tarantool::sequence;
use crate::bindings::tarantool::tarantool::types::{BoxError, Sequence};
use crate::ffi;
use crate::runtime::tarantool_wasm::SyncWasmStates;

impl sequence::Host for SyncWasmStates {
    async fn sequence_by_name(&mut self, name: String) -> Result<Option<Sequence>, BoxError> {
        self.executor()
            .execute(move || {
                debug_assert_tx_thread();
                tarantool::error::clear_error();
                // Mirror tarantool::sequence::Sequence::find (the crates.io type
                // keeps its id private, so resolve via the _sequence space's
                // "name" index directly).
                let space: tarantool::space::Space = tarantool::space::SystemSpace::Sequence.into();
                let name_idx = space.index("name").unwrap();
                match name_idx.get(&(name.as_str(),)) {
                    Ok(Some(row)) => match row.field::<u32>(0) {
                        Ok(Some(id)) => Ok(Some(Sequence { id })),
                        _ => Err(handle_tarantool_error()),
                    },
                    Ok(None) => Ok(None),
                    Err(_) => Err(handle_tarantool_error()),
                }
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
