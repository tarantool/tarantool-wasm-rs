use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc,
};

use mlua::prelude::*;
use rmpv::Value as RmpvValue;

use super::session::instance_call;
use super::task::{self, OnCancel};
use crate::runtime::{
    convert::{from_rmpv_with_ext, to_rmpv_with_userdata},
    tarantool_wasm::{
        resources::{decode_resource_handle, encode_resource_argument, SessionCallResult},
        start_wasm_instance_drop_resource, tt_wasm_close_instance_detached,
        tt_wasm_instance_drop_resource_detached, WasmInstanceTarget,
    },
};

pub(crate) struct InstanceLease {
    target: WasmInstanceTarget,
    close_on_drop: bool,
}

impl InstanceLease {
    pub(crate) fn owned(target: WasmInstanceTarget) -> Arc<Self> {
        Arc::new(Self {
            target,
            close_on_drop: true,
        })
    }

    pub(crate) fn borrowed(target: WasmInstanceTarget) -> Arc<Self> {
        Arc::new(Self {
            target,
            close_on_drop: false,
        })
    }

    pub(crate) fn target(&self) -> &WasmInstanceTarget {
        &self.target
    }
}

impl Drop for InstanceLease {
    fn drop(&mut self) {
        if self.close_on_drop {
            tt_wasm_close_instance_detached(&self.target);
        }
    }
}

struct ResourceState {
    instance: Arc<InstanceLease>,
    id: u64,
    owned: bool,
    interface: Option<String>,
    resource: String,
    alive: AtomicBool,
}

impl ResourceState {
    fn is_alive(&self) -> bool {
        self.alive.load(Ordering::Acquire) && self.instance.target().resource_is_current(self.id)
    }
}

impl Drop for ResourceState {
    fn drop(&mut self) {
        if *self.alive.get_mut() {
            tt_wasm_instance_drop_resource_detached(self.instance.target(), self.id);
        }
    }
}

#[derive(Clone)]
pub(crate) struct LuaWasmResource(Arc<ResourceState>);

impl LuaWasmResource {
    async fn drop_explicit(&self) -> LuaResult<bool> {
        if !self.0.is_alive() {
            return Ok(false);
        }
        // Dispatch and invalidate on TX before yielding. A rejected dispatch
        // leaves ownership intact, but a failed destructor cannot restore it.
        let result = start_wasm_instance_drop_resource(self.0.instance.target(), self.0.id)
            .map_err(mlua::Error::external)?;
        self.0.alive.store(false, Ordering::Release);
        result.recv().await.map_err(mlua::Error::external)
    }

    fn encode(&self, instance: &InstanceLease) -> LuaResult<RmpvValue> {
        if !self.0.instance.target().same_instance(instance.target()) {
            return Err(LuaError::runtime(
                "WIT resource belongs to a different WASM instance",
            ));
        }
        if !self.0.alive.load(Ordering::Acquire) {
            return Err(LuaError::runtime("WIT resource has been dropped"));
        }
        // Dispatch checks the session once per batch. Only an interpreter can
        // replace its store while retaining the same instance identity.
        if matches!(instance.target(), WasmInstanceTarget::Interpreter(_))
            && !instance.target().resource_is_current(self.0.id)
        {
            return Err(LuaError::runtime(format!(
                "resource #{} is no longer available",
                self.0.id
            )));
        }
        Ok(encode_resource_argument(self.0.id))
    }

    async fn method_call(
        self,
        lua: Lua,
        method: String,
        args: LuaMultiValue,
    ) -> LuaResult<LuaValue> {
        let mut iter = args.into_iter();
        let _self = iter.next();
        let mut values = vec![self.encode(&self.0.instance)?];
        let mut used = vec![self.clone()];
        for value in iter {
            values.push(to_rmpv_with_instance_tracking(
                &lua,
                &value,
                self.0.instance.as_ref(),
                &mut used,
            )?);
        }
        instance_call(
            &lua,
            Arc::clone(&self.0.instance),
            self.0.interface.clone(),
            format!("[method]{}.{}", self.0.resource, method),
            values,
            used,
        )
        .await
    }
}

const DROP_KEY: &str = "wasm.resource_drop";

pub(super) fn register_drop(lua: &Lua) -> LuaResult<()> {
    let drop_resource = task::wrap(
        lua,
        OnCancel::Finish,
        |_, value: LuaAnyUserData| async move {
            let resource = value.borrow::<LuaWasmResource>()?.clone();
            resource.drop_explicit().await
        },
    )?;
    lua.set_named_registry_value(DROP_KEY, drop_resource)
}

impl LuaUserData for LuaWasmResource {
    fn add_methods<M: LuaUserDataMethods<Self>>(methods: &mut M) {
        methods.add_method("owned", |_, this, ()| Ok(this.0.owned));
        methods.add_method("type", |_, this, ()| Ok(this.0.resource.clone()));
        methods.add_method("is_alive", |_, this, ()| Ok(this.0.is_alive()));
        methods.add_meta_method(LuaMetaMethod::Index, |lua, this, method: String| {
            if method == "drop" {
                return lua.named_registry_value(DROP_KEY);
            }
            let resource = this.clone();
            task::wrap(lua, OnCancel::Finish, move |lua, args| {
                resource.clone().method_call(lua, method.clone(), args)
            })
        });
        methods.add_meta_method(LuaMetaMethod::ToString, |_, this, ()| {
            let state = if this.0.is_alive() {
                "alive"
            } else {
                "dropped"
            };
            Ok(format!(
                "wasm.resource<{}>#{} ({state})",
                this.0.resource, this.0.id
            ))
        });
    }
}

pub(crate) fn to_rmpv_with_instance_tracking(
    lua: &Lua,
    value: &LuaValue,
    instance: &InstanceLease,
    used: &mut Vec<LuaWasmResource>,
) -> LuaResult<RmpvValue> {
    to_rmpv_with_userdata(lua, value, &mut |userdata| {
        if !userdata.is::<LuaWasmResource>() {
            return Ok(None);
        }
        let resource = userdata.borrow::<LuaWasmResource>()?.clone();
        let encoded = resource.encode(instance)?;
        used.push(resource);
        Ok(Some(encoded))
    })
}

pub(super) fn mark_consumed<T>(resources: &[LuaWasmResource], result: &SessionCallResult<T>) {
    for resource in resources {
        if result.was_consumed(resource.0.id) {
            resource.0.alive.store(false, Ordering::Release);
        }
    }
}

pub(super) fn from_rmpv_with_instance(
    lua: &Lua,
    value: &RmpvValue,
    instance: &Arc<InstanceLease>,
) -> LuaResult<LuaValue> {
    from_rmpv_with_ext(lua, value, &|value| {
        let handle = match decode_resource_handle(value) {
            Ok(handle) if !handle.resource.is_empty() => handle,
            _ => return Ok(None),
        };
        let resource = LuaWasmResource(Arc::new(ResourceState {
            instance: Arc::clone(instance),
            id: handle.id,
            owned: handle.owned,
            interface: handle.interface,
            resource: handle.resource,
            alive: AtomicBool::new(true),
        }));
        Ok(Some(LuaValue::UserData(lua.create_userdata(resource)?)))
    })
}
