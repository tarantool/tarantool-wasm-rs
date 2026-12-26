use std::collections::{hash_map::Entry, HashMap};
use std::sync::Arc;

use crate::bindings::helpers::{state_lock_poisoned, unknown_error};
use crate::bindings::key_def::NativeKeyDef;
use crate::bindings::tarantool::tarantool::types::{BoxError, BoxTuple, KeyDef, TupleFormat};
use crate::ffi;
use crate::runtime::tarantool_wasm::SyncWasmStates;
use crate::runtime::tx::run_on_tx_detached;

/// Cancellation can drop a reply before its native reference reaches the table.
pub(super) struct OwnedTuple(u64);

impl From<tarantool::tuple::Tuple> for OwnedTuple {
    fn from(tuple: tarantool::tuple::Tuple) -> Self {
        let ptr = tuple.as_ptr() as u64;
        std::mem::forget(tuple);
        Self(ptr)
    }
}

impl Drop for OwnedTuple {
    fn drop(&mut self) {
        let ptr = self.0;
        run_on_tx_detached(move || unsafe { ffi::tuple::box_tuple_unref(ptr as *mut _) });
    }
}

pub(super) struct NativeTupleFormat {
    pub(super) ptr: u64,
    pub(super) owned: bool,
}

impl Drop for NativeTupleFormat {
    fn drop(&mut self) {
        if self.owned {
            let ptr = self.ptr;
            run_on_tx_detached(move || unsafe {
                ffi::tuple::box_tuple_format_unref(ptr as *mut _)
            });
        }
    }
}

// Guest aliases share one native owner until the last guest release.
struct RefCounted<T> {
    value: T,
    refs: u64,
}

pub(crate) struct NativeHandles {
    next: u64,
    tuples: HashMap<u64, RefCounted<OwnedTuple>>,
    key_defs: HashMap<u64, NativeKeyDef>,
    tuple_formats: HashMap<u64, RefCounted<NativeTupleFormat>>,
}

impl NativeHandles {
    pub(crate) fn new() -> Self {
        Self {
            next: 1,
            tuples: HashMap::new(),
            key_defs: HashMap::new(),
            tuple_formats: HashMap::new(),
        }
    }

    fn next_handle(&mut self) -> Result<u64, BoxError> {
        let handle = self.next;
        self.next = self
            .next
            .checked_add(1)
            .ok_or_else(|| unknown_error("native handle space exhausted"))?;
        Ok(handle)
    }
}

fn retain_ref_counted<T>(
    entries: &mut HashMap<u64, RefCounted<T>>,
    kind: &'static str,
    handle: u64,
) -> Result<(), BoxError> {
    let entry = entries
        .get_mut(&handle)
        .ok_or_else(|| invalid_handle(kind, handle))?;
    entry.refs = entry
        .refs
        .checked_add(1)
        .ok_or_else(|| unknown_error(format!("{kind} reference count overflow")))?;
    Ok(())
}

fn release_ref_counted<T>(
    entries: &mut HashMap<u64, RefCounted<T>>,
    kind: &'static str,
    handle: u64,
) -> Result<Option<T>, BoxError> {
    let Entry::Occupied(mut entry) = entries.entry(handle) else {
        return Err(invalid_handle(kind, handle));
    };
    entry.get_mut().refs -= 1;
    Ok((entry.get().refs == 0).then(|| entry.remove().value))
}

fn invalid_handle(kind: &str, handle: u64) -> BoxError {
    unknown_error(format!("invalid or stale {kind} handle {handle}"))
}

impl Drop for NativeHandles {
    fn drop(&mut self) {
        if self.tuples.is_empty() && self.key_defs.is_empty() && self.tuple_formats.is_empty() {
            return;
        }
        // Batch cleanup into one TX submission, even for large abandoned stores.
        let tuples = std::mem::take(&mut self.tuples);
        let key_defs = std::mem::take(&mut self.key_defs);
        let formats = std::mem::take(&mut self.tuple_formats);
        run_on_tx_detached(move || drop((tuples, key_defs, formats)));
    }
}

impl SyncWasmStates {
    fn handles_mut(&mut self) -> Result<&mut NativeHandles, BoxError> {
        let state = self.state.get_mut().map_err(|_| state_lock_poisoned())?;
        // Host calls are serialized. The TX job releases its reference before replying.
        Arc::get_mut(&mut state.handles)
            .ok_or_else(|| unknown_error("native handles are still in use by TX"))
    }

    pub(super) fn key_def(&mut self, key_def: KeyDef) -> Result<&NativeKeyDef, BoxError> {
        self.handles_mut()?
            .key_defs
            .get(&key_def.handle)
            .ok_or_else(|| invalid_handle("key-def", key_def.handle))
    }

    pub(super) fn key_def_ptr(&mut self, key_def: KeyDef) -> Result<u64, BoxError> {
        Ok(self.key_def(key_def)?.ptr)
    }

    pub(super) fn release_key_def_handle(
        &mut self,
        key_def: KeyDef,
    ) -> Result<NativeKeyDef, BoxError> {
        self.handles_mut()?
            .key_defs
            .remove(&key_def.handle)
            .ok_or_else(|| invalid_handle("key-def", key_def.handle))
    }

    pub(super) fn register_key_def(&mut self, value: NativeKeyDef) -> Result<KeyDef, BoxError> {
        let handles = self.handles_mut()?;
        let handle = handles.next_handle()?;
        handles.key_defs.insert(handle, value);
        Ok(KeyDef { handle })
    }

    pub(super) fn register_tuple(&mut self, value: OwnedTuple) -> Result<BoxTuple, BoxError> {
        let handles = self.handles_mut()?;
        let handle = handles.next_handle()?;
        handles.tuples.insert(handle, RefCounted { value, refs: 1 });
        Ok(BoxTuple { handle })
    }

    pub(super) fn tuple_ptr(&mut self, tuple: BoxTuple) -> Result<u64, BoxError> {
        self.handles_mut()?
            .tuples
            .get(&tuple.handle)
            .map(|entry| entry.value.0)
            .ok_or_else(|| invalid_handle("box-tuple", tuple.handle))
    }

    pub(super) fn retain_tuple_handle(&mut self, tuple: BoxTuple) -> Result<(), BoxError> {
        retain_ref_counted(&mut self.handles_mut()?.tuples, "box-tuple", tuple.handle)
    }

    pub(super) fn release_tuple_handle(
        &mut self,
        tuple: BoxTuple,
    ) -> Result<Option<OwnedTuple>, BoxError> {
        release_ref_counted(&mut self.handles_mut()?.tuples, "box-tuple", tuple.handle)
    }

    pub(super) fn register_tuple_format(
        &mut self,
        value: NativeTupleFormat,
    ) -> Result<TupleFormat, BoxError> {
        let handles = self.handles_mut()?;
        let handle = handles.next_handle()?;
        handles
            .tuple_formats
            .insert(handle, RefCounted { value, refs: 1 });
        Ok(TupleFormat { handle })
    }

    pub(super) fn tuple_format_ptr(&mut self, tuple_format: TupleFormat) -> Result<u64, BoxError> {
        self.handles_mut()?
            .tuple_formats
            .get(&tuple_format.handle)
            .map(|entry| entry.value.ptr)
            .ok_or_else(|| invalid_handle("tuple-format", tuple_format.handle))
    }

    pub(super) fn retain_tuple_format_handle(
        &mut self,
        tuple_format: TupleFormat,
    ) -> Result<(), BoxError> {
        retain_ref_counted(
            &mut self.handles_mut()?.tuple_formats,
            "tuple-format",
            tuple_format.handle,
        )
    }

    pub(super) fn release_tuple_format_handle(
        &mut self,
        tuple_format: TupleFormat,
    ) -> Result<Option<NativeTupleFormat>, BoxError> {
        release_ref_counted(
            &mut self.handles_mut()?.tuple_formats,
            "tuple-format",
            tuple_format.handle,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::{release_ref_counted, retain_ref_counted, RefCounted};
    use std::collections::HashMap;
    use std::rc::Rc;

    #[test]
    fn removes_ref_counted_handle_only_after_last_release() {
        let value = Rc::new(0x70);
        let mut entries = HashMap::from([(
            7,
            RefCounted {
                value: value.clone(),
                refs: 1,
            },
        )]);
        retain_ref_counted(&mut entries, "box-tuple", 7).unwrap();
        assert_eq!(Rc::strong_count(&value), 2);
        assert_eq!(
            release_ref_counted(&mut entries, "box-tuple", 7).unwrap(),
            None
        );
        assert_eq!(entries[&7].refs, 1);
        let last = release_ref_counted(&mut entries, "box-tuple", 7)
            .unwrap()
            .unwrap();
        assert!(Rc::ptr_eq(&value, &last));
        drop(last);
        assert_eq!(Rc::strong_count(&value), 1);
        assert!(release_ref_counted(&mut entries, "box-tuple", 7).is_err());
        assert!(retain_ref_counted(&mut entries, "box-tuple", 7).is_err());
        assert!(entries.is_empty());
    }

    #[test]
    fn tuple_format_references_preserve_native_ownership() {
        for owned in [false, true] {
            let mut entries = HashMap::from([(
                1,
                RefCounted {
                    value: (42, owned),
                    refs: 1,
                },
            )]);
            retain_ref_counted(&mut entries, "tuple-format", 1).unwrap();
            assert_eq!(entries[&1].refs, 2);
            assert_eq!(
                release_ref_counted(&mut entries, "tuple-format", 1).unwrap(),
                None
            );
            assert_eq!(entries[&1].refs, 1);
            assert_eq!(
                release_ref_counted(&mut entries, "tuple-format", 1).unwrap(),
                Some((42, owned))
            );
            assert!(entries.is_empty());
        }
    }

    #[test]
    fn retain_overflow_leaves_the_count_unchanged() {
        let mut entries = HashMap::from([(
            1,
            RefCounted {
                value: 42,
                refs: u64::MAX,
            },
        )]);
        assert!(retain_ref_counted(&mut entries, "box-tuple", 1).is_err());
        assert_eq!(entries[&1].refs, u64::MAX);
    }
}
