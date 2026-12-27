use std::sync::RwLock;
use std::time::Instant;

use anyhow::{anyhow, Result};
use hashbrown::{Equivalent, HashMap};
use rmpv::Value as RmpvValue;
use wasmtime::{
    component::{
        types::{ComponentExtern, ComponentInstance, ComponentItem, Type},
        Component, ComponentExportIndex, Instance, ResourceAny, Val,
    },
    AsContext, Store,
};

use crate::runtime::convert::{to_component_val, val_to_rmpv};
use crate::runtime::metrics;

use super::{
    instantiate_with_call_chain, store::StoreIo, CallJob, ExportCacheKey, ModuleExecution,
    SyncWasmStates,
};
use super::{
    resources::{to_session_val, SessionCallResult},
    SessionResources,
};

#[derive(Hash)]
struct ExportCacheKeyRef<'a> {
    interface: Option<&'a str>,
    func: &'a str,
}

impl Equivalent<ExportCacheKey> for ExportCacheKeyRef<'_> {
    fn equivalent(&self, key: &ExportCacheKey) -> bool {
        self.interface == key.interface.as_deref() && self.func == key.func
    }
}

#[derive(Default)]
pub(super) struct CallScratch {
    param_types: Vec<Type>,
    result_types: Vec<Type>,
    wasm_args: Vec<Val>,
    results: Vec<Val>,
}

impl CallScratch {
    fn clear(&mut self) {
        self.param_types.clear();
        self.result_types.clear();
        self.wasm_args.clear();
        self.results.clear();
    }

    fn lower_args(
        &mut self,
        args: &[RmpvValue],
        mut lower: impl FnMut(&Type, &RmpvValue) -> Result<Val>,
    ) -> Result<()> {
        self.wasm_args.reserve(args.len());
        for (ty, arg) in self.param_types.iter().zip(args) {
            self.wasm_args.push(lower(ty, arg)?);
        }
        Ok(())
    }
}

#[derive(Default)]
pub(super) struct ExportCache {
    pub(super) root: Option<(ComponentInstance, ComponentExportIndex)>,
    indices: RwLock<HashMap<ExportCacheKey, ComponentExportIndex>>,
}

// Walk actual export names rather than hashing every slash-delimited prefix
// of a potentially long selector. WIT interface names can contain slashes.
fn nested_interface<'a>(
    component: &Component,
    parent: Option<&ComponentExportIndex>,
    name: &str,
    exports: impl Iterator<Item = (&'a str, ComponentExtern<'a>)>,
) -> Option<ComponentExportIndex> {
    let (prefix, item) = exports
        .filter(|(key, _)| {
            name.strip_prefix(key)
                .is_some_and(|rest| rest.starts_with('/'))
        })
        .max_by_key(|(key, _)| key.len())?;
    let ComponentItem::ComponentInstance(child) = item.ty else {
        return None;
    };
    let index = component.get_export_index(parent, prefix)?;
    let rest = &name[prefix.len() + 1..];
    component.get_export_index(Some(&index), rest).or_else(|| {
        nested_interface(
            component,
            Some(&index),
            rest,
            child.exports(component.engine()),
        )
    })
}

impl ModuleExecution {
    pub(super) fn resolve_call_export_index(&self, job: &CallJob) -> Result<ComponentExportIndex> {
        let component = self.instance_pre.component();
        let export_cache = &self.export_cache.indices;
        let borrowed_key = ExportCacheKeyRef {
            interface: job.interface.as_deref(),
            func: &job.func,
        };
        if let Some(index) = export_cache.read().unwrap().get(&borrowed_key).copied() {
            metrics::observe_export_cache_hit();
            return Ok(index);
        }
        metrics::observe_export_cache_miss();

        let parent = self.export_cache.root.as_ref().map(|(_, index)| index);
        let resolved = if let Some(interface_name) = job.interface.as_deref() {
            let interface_index = component
                .get_export_index(parent, interface_name)
                .or_else(|| match &self.export_cache.root {
                    Some((root, _)) => nested_interface(
                        component,
                        parent,
                        interface_name,
                        root.exports(component.engine()),
                    ),
                    None => nested_interface(
                        component,
                        None,
                        interface_name,
                        component.component_type().exports(component.engine()),
                    ),
                })
                .ok_or_else(|| anyhow!("interface export `{}` not found", interface_name))?;

            component
                .get_export_index(Some(&interface_index), &job.func)
                .ok_or_else(|| {
                    anyhow!(
                        "function `{}` not found in interface `{}`",
                        job.func,
                        interface_name
                    )
                })?
        } else {
            component
                .get_export_index(parent, &job.func)
                .ok_or_else(|| anyhow!("function `{}` not found at top level", job.func))?
        };

        let key = job.cache_key();
        let mut cache = export_cache.write().unwrap();
        Ok(*cache.entry(key).or_insert(resolved))
    }
}

fn values_to_rmpv(
    scratch: &CallScratch,
    mut lift_resource: impl FnMut(ResourceAny) -> Result<RmpvValue>,
) -> Result<RmpvValue> {
    match scratch.results.as_slice() {
        [] => Ok(RmpvValue::Nil),
        [value] => val_to_rmpv(&scratch.result_types[0], value, &mut lift_resource),
        many => many
            .iter()
            .zip(&scratch.result_types)
            .map(|(value, ty)| val_to_rmpv(ty, value, &mut lift_resource))
            .collect::<Result<_>>()
            .map(RmpvValue::Array),
    }
}

pub(super) enum CallMode<'a> {
    Plain,
    Session {
        resources: &'a mut SessionResources,
        consumed: &'a mut Vec<u64>,
    },
}

impl CallMode<'_> {
    fn lower_arguments(&mut self, args: &[RmpvValue], scratch: &mut CallScratch) -> Result<()> {
        match self {
            Self::Plain => scratch
                .lower_args(args, to_component_val)
                .inspect_err(|_| metrics::observe_conversion_error("arguments")),
            Self::Session {
                resources,
                consumed,
            } => {
                let mut taken = Vec::new();
                if let Err(err) = scratch.lower_args(args, |ty, arg| {
                    to_session_val(ty, arg, resources, &mut taken)
                }) {
                    resources.restore(taken);
                    metrics::observe_conversion_error("resource_arguments");
                    return Err(err);
                }
                // Only lowering can roll back ownership. A later trap or
                // lifting error must still invalidate transferred handles.
                consumed.extend(taken.into_iter().map(|(id, _)| id));
                Ok(())
            }
        }
    }

    fn lift_results(self, scratch: &CallScratch) -> Result<RmpvValue> {
        match self {
            Self::Plain => values_to_rmpv(scratch, |resource| {
                Err(anyhow!("Unsupported Val: Resource({resource:?})"))
            })
            .inspect_err(|_| metrics::observe_conversion_error("results")),
            Self::Session { resources, .. } => {
                values_to_rmpv(scratch, |resource| Ok(resources.lift(resource)))
                    .inspect_err(|_| metrics::observe_conversion_error("resource_results"))
            }
        }
    }
}

// A trapping host import can unwind the guest with a Wasm backtrace but no trap code.
pub(super) fn guest_trapped(err: &anyhow::Error) -> bool {
    err.is::<wasmtime::Trap>() || err.is::<wasmtime::WasmBacktrace>()
}

pub(super) async fn invoke_guest<T>(
    store: &mut Store<SyncWasmStates>,
    invoke: impl AsyncFnOnce(&mut Store<SyncWasmStates>) -> wasmtime::Result<T>,
) -> Result<T> {
    let fuel_before = store.get_fuel().ok();
    let started = Instant::now();
    let result = invoke(store).await;
    metrics::observe_guest_execution(started.elapsed());
    metrics::observe_fuel(fuel_before, store.get_fuel().ok());
    if let Err(err) = &result {
        metrics::observe_trap(err);
    }
    result.map_err(Into::into)
}

impl ModuleExecution {
    pub(super) async fn execute_stateless(
        &self,
        job: &CallJob,
        scratch: &mut CallScratch,
        cancelled: &dyn Fn() -> bool,
    ) -> Result<RmpvValue> {
        if cancelled() {
            return Err(anyhow!("stateless call cancelled"));
        }
        let mut store = self.init_store(StoreIo::Files(cancelled))?;
        let started = Instant::now();
        let instance =
            instantiate_with_call_chain(&mut store, &self.instance_pre, job.call_chain.clone())
                .await;
        metrics::observe_instantiation(started.elapsed());
        self.execute_on_instance(&mut store, &instance?, CallMode::Plain, job, scratch)
            .await
    }

    pub(super) async fn execute_session_call(
        &self,
        store: &mut Store<SyncWasmStates>,
        instance: &Instance,
        resources: &mut SessionResources,
        job: &CallJob,
        scratch: &mut CallScratch,
    ) -> SessionCallResult {
        let mut consumed = Vec::new();
        let value = self
            .execute_on_instance(
                store,
                instance,
                CallMode::Session {
                    resources,
                    consumed: &mut consumed,
                },
                job,
                scratch,
            )
            .await;
        SessionCallResult::new(value, consumed)
    }

    pub(super) async fn execute_on_instance(
        &self,
        store: &mut Store<SyncWasmStates>,
        instance: &Instance,
        mut mode: CallMode<'_>,
        job: &CallJob,
        scratch: &mut CallScratch,
    ) -> Result<RmpvValue> {
        // Keep early returns inside the block so all paths release the call
        // chain and clear the reusable buffers before the next job.
        let result = async {
            let state = store.data_mut();
            state.set_caller_session_id(job.caller_session_id);
            state.enter_call(job.call_chain.clone())?;
            let func_index = self.resolve_call_export_index(job)?;

            let export = instance
                .get_func(&mut *store, func_index)
                .ok_or_else(|| anyhow!("function export `{}` not found", job.func))?;

            let export_ty = export.ty(store.as_context());
            scratch
                .param_types
                .extend(export_ty.params().map(|(_, ty)| ty));
            let param_count = scratch.param_types.len();

            if job.args.len() != param_count {
                return Err(anyhow!(
                    "argument count mismatch for `{}`: expected {}, got {}",
                    job.func,
                    param_count,
                    job.args.len()
                ));
            }

            let lowering_started = Instant::now();
            let args = mode.lower_arguments(&job.args, scratch);
            metrics::observe_argument_lowering(lowering_started.elapsed());
            args?;

            scratch.result_types.extend(export_ty.results());
            scratch
                .results
                .resize(scratch.result_types.len(), Val::Bool(false));

            invoke_guest(store, async |store| {
                export
                    .call_async(store, &scratch.wasm_args, &mut scratch.results)
                    .await
            })
            .await?;

            let lifting_started = Instant::now();
            let result = mode.lift_results(scratch);
            metrics::observe_result_lifting(lifting_started.elapsed());
            result
        }
        .await;
        store.data_mut().leave_call();
        scratch.clear();
        result
    }
}

#[cfg(test)]
mod tests {
    use super::{values_to_rmpv, CallScratch, ExportCacheKey, ExportCacheKeyRef, RmpvValue};
    use hashbrown::HashMap;
    use wasmtime::component::{types::Type, Val};

    #[test]
    fn result_shape_depends_on_export_arity() {
        let mut scratch = CallScratch::default();
        let lift = |scratch: &CallScratch| values_to_rmpv(scratch, |_| unreachable!()).unwrap();
        assert_eq!(lift(&scratch), RmpvValue::Nil);

        scratch.result_types.push(Type::S8);
        scratch.results.push(Val::S8(-1));
        assert_eq!(lift(&scratch), RmpvValue::from(-1));

        scratch.result_types.push(Type::Bool);
        scratch.results.push(Val::Bool(true));
        assert_eq!(
            lift(&scratch),
            RmpvValue::Array(vec![(-1).into(), true.into()])
        );
    }

    #[test]
    fn call_scratch_clear_preserves_buffer_capacity() {
        let mut scratch = CallScratch::default();
        scratch.param_types.reserve(2);
        scratch.result_types.reserve(2);
        scratch.param_types.push(Type::Bool);
        scratch.result_types.push(Type::U32);
        scratch.wasm_args.reserve(4);
        scratch.results.resize(3, Val::Bool(false));
        scratch.wasm_args.push(Val::Bool(true));
        let param_types_capacity = scratch.param_types.capacity();
        let result_types_capacity = scratch.result_types.capacity();
        let args_capacity = scratch.wasm_args.capacity();
        let results_capacity = scratch.results.capacity();

        scratch.clear();

        assert!(scratch.param_types.is_empty());
        assert!(scratch.result_types.is_empty());
        assert!(scratch.wasm_args.is_empty());
        assert!(scratch.results.is_empty());
        assert_eq!(scratch.param_types.capacity(), param_types_capacity);
        assert_eq!(scratch.result_types.capacity(), result_types_capacity);
        assert_eq!(scratch.wasm_args.capacity(), args_capacity);
        assert_eq!(scratch.results.capacity(), results_capacity);
    }

    #[test]
    fn borrowed_export_keys_match_owned_cache_entries() {
        let mut cache = HashMap::new();
        cache.insert(
            ExportCacheKey {
                interface: None,
                func: "echo".to_string(),
            },
            1_u32,
        );
        cache.insert(
            ExportCacheKey {
                interface: Some("example:first/api@1.0.0".to_string()),
                func: "echo".to_string(),
            },
            2_u32,
        );
        cache.insert(
            ExportCacheKey {
                interface: Some("example:second/api@1.0.0".to_string()),
                func: "echo".to_string(),
            },
            3_u32,
        );

        assert_eq!(
            cache.get(&ExportCacheKeyRef {
                interface: None,
                func: "echo",
            }),
            Some(&1)
        );
        assert_eq!(
            cache.get(&ExportCacheKeyRef {
                interface: Some("example:first/api@1.0.0"),
                func: "echo",
            }),
            Some(&2)
        );
        assert_eq!(
            cache.get(&ExportCacheKeyRef {
                interface: Some("example:second/api@1.0.0"),
                func: "echo",
            }),
            Some(&3)
        );
        assert_eq!(
            cache.get(&ExportCacheKeyRef {
                interface: Some("example:missing/api@1.0.0"),
                func: "echo",
            }),
            None
        );
    }
}
