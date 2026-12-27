use super::*;

use wasmtime::component::{
    types::{ComponentInstance, ComponentItem},
    ResourceAny, ResourceType, Type, Val,
};

const RESOURCE_EXT_TAG: i8 = 42;

#[derive(Debug)]
pub(crate) struct ResourceHandle {
    pub(crate) id: u64,
    pub(crate) owned: bool,
    pub(crate) interface: Option<String>,
    pub(crate) resource: String,
}

pub(crate) struct SessionCallResult<T = RmpvValue> {
    pub(crate) value: Result<T>,
    consumed: Vec<u64>,
}

pub(super) type SessionBatchResult = SessionCallResult<Vec<RmpvValue>>;

impl<T> SessionCallResult<T> {
    pub(super) fn new(value: Result<T>, mut consumed: Vec<u64>) -> Self {
        // Sort on the worker so TX can check ownership without scanning the batch per handle.
        consumed.sort_unstable();
        Self { value, consumed }
    }

    pub(crate) fn was_consumed(&self, id: u64) -> bool {
        self.consumed.binary_search(&id).is_ok()
    }
}

#[derive(Clone)]
struct ResourceDescriptor {
    ty: ResourceType,
    interface: Option<String>,
    name: String,
}

pub(super) struct SessionResources {
    fuel: Option<u64>,
    next_id: u64,
    values: HashMap<u64, ResourceAny>,
    descriptors: Vec<ResourceDescriptor>,
}

impl SessionResources {
    pub(super) fn new(
        execution: &ModuleExecution,
        instance: &Instance,
        store: &mut Store<SyncWasmStates>,
        next_id: u64,
    ) -> Self {
        let engine = execution.instance_pre.engine();
        let component = execution.instance_pre.component();
        let mut descriptors = Vec::new();
        let component_ty = component.component_type();
        let mut discovery = ResourceDiscovery {
            engine,
            component,
            instance,
            store,
            out: &mut descriptors,
        };
        let root = &execution.export_cache.root;
        if let Some((ty, parent)) = root {
            // lift picks the first matching descriptor. Prefer public aliases over
            // the wrapper's type-only exports so resource methods resolve in Lua.
            discovery.collect_instance(ty, *parent, None);
        }
        for (name, item) in component_ty.exports(engine) {
            if root.is_some() && !name.starts_with("types") {
                continue;
            }
            let index = component.get_export_index(None, name);
            discovery.collect_item(item.ty, index, None, name);
        }
        Self {
            fuel: execution.fuel,
            next_id,
            values: HashMap::new(),
            descriptors,
        }
    }

    pub(super) fn next_id(&self) -> u64 {
        self.next_id
    }

    fn lower(
        &mut self,
        expected: &Type,
        value: &RmpvValue,
        consumed: &mut Vec<(u64, ResourceAny)>,
    ) -> Result<Val> {
        let handle = decode_resource_handle(value)?;
        let (Type::Own(ty) | Type::Borrow(ty)) = expected else {
            unreachable!()
        };
        let std::collections::hash_map::Entry::Occupied(entry) = self.values.entry(handle.id)
        else {
            return Err(anyhow!("resource #{} is no longer available", handle.id));
        };
        // Reject mismatched types before taking ownership. Wasmtime's
        // validation would run after argument rollback is no longer possible.
        let resource = *entry.get();
        if resource.ty() != *ty {
            return Err(anyhow!("resource #{} has the wrong WIT type", handle.id));
        }
        if matches!(expected, Type::Own(_)) {
            consumed.push(entry.remove_entry());
        }
        Ok(Val::Resource(resource))
    }

    pub(super) fn lift(&mut self, resource: ResourceAny) -> RmpvValue {
        let id = self.next_id;
        self.next_id += 1;
        let descriptor = self
            .descriptors
            .iter()
            .find(|descriptor| descriptor.ty == resource.ty());
        let (interface, name) = match descriptor {
            Some(descriptor) => (descriptor.interface.clone(), descriptor.name.clone()),
            None => (None, "resource".to_string()),
        };
        self.values.insert(id, resource);
        encode_resource_handle(id, resource.owned(), interface.as_deref(), &name)
    }

    pub(super) fn restore(&mut self, consumed: Vec<(u64, ResourceAny)>) {
        self.values.extend(consumed);
    }

    pub(super) async fn drop_resource(
        &mut self,
        store: &mut Store<impl Send>,
        id: u64,
    ) -> Result<bool> {
        // A previously queued call may have consumed this ID before Lua
        // received its result and marked the handle as transferred.
        let Some(resource) = self.values.remove(&id) else {
            return Ok(false);
        };
        drop_resources(store, self.fuel, [resource]).await?;
        Ok(true)
    }

    pub(super) async fn discard_outputs(
        &mut self,
        store: &mut Store<impl Send>,
        first: u64,
    ) -> Result<()> {
        // The worker runs the batch exclusively. Only its new handles are unreachable.
        let outputs = (first..self.next_id).filter_map(|id| self.values.remove(&id));
        drop_resources(store, self.fuel, outputs).await
    }

    pub(super) async fn drop_all(&mut self, store: &mut Store<impl Send>) -> Result<()> {
        let resources = self.values.drain().map(|(_, resource)| resource);
        drop_resources(store, self.fuel, resources).await
    }
}

async fn drop_resources(
    store: &mut Store<impl Send>,
    fuel: Option<u64>,
    resources: impl IntoIterator<Item = ResourceAny>,
) -> Result<()> {
    let mut first_error = None;
    for resource in resources {
        // Each destructor is a guest call with its own instruction budget.
        if let Some(limit) = fuel {
            store.set_fuel(limit)?;
        }
        if let Err(err) = resource.resource_drop_async(&mut *store).await {
            first_error.get_or_insert(err);
        }
    }
    match first_error {
        Some(err) => Err(err.into()),
        None => Ok(()),
    }
}

struct ResourceDiscovery<'a> {
    engine: &'a Engine,
    component: &'a Component,
    instance: &'a Instance,
    store: &'a mut Store<SyncWasmStates>,
    out: &'a mut Vec<ResourceDescriptor>,
}

impl ResourceDiscovery<'_> {
    fn collect_item(
        &mut self,
        item: ComponentItem,
        index: Option<ComponentExportIndex>,
        namespace: Option<&str>,
        name: &str,
    ) {
        match item {
            ComponentItem::Resource(_) => {
                if let Some(ty) =
                    index.and_then(|index| self.instance.get_resource(&mut *self.store, index))
                {
                    self.out.push(ResourceDescriptor {
                        ty,
                        interface: namespace.map(str::to_string),
                        name: name.to_string(),
                    });
                }
            }
            ComponentItem::ComponentInstance(nested) => {
                let Some(parent) = index else {
                    return;
                };
                let nested_namespace = match namespace {
                    Some(namespace) => format!("{namespace}/{name}"),
                    None => name.to_string(),
                };
                self.collect_instance(&nested, parent, Some(&nested_namespace));
            }
            _ => {}
        }
    }

    fn collect_instance(
        &mut self,
        instance_ty: &ComponentInstance,
        parent: ComponentExportIndex,
        namespace: Option<&str>,
    ) {
        for (name, item) in instance_ty.exports(self.engine) {
            let index = self.component.get_export_index(Some(&parent), name);
            self.collect_item(item.ty, index, namespace, name);
        }
    }
}

pub(super) fn to_session_val(
    ty: &Type,
    value: &RmpvValue,
    resources: &mut SessionResources,
    consumed: &mut Vec<(u64, ResourceAny)>,
) -> Result<Val> {
    crate::runtime::convert::to_component_val_with(
        ty,
        value,
        Some(&mut |ty, value| resources.lower(ty, value, consumed)),
    )
}

fn encode_resource_handle(
    id: u64,
    owned: bool,
    interface: Option<&str>,
    resource: &str,
) -> RmpvValue {
    let interface = interface.unwrap_or_default().as_bytes();
    let resource = resource.as_bytes();
    let mut bytes = Vec::with_capacity(13 + interface.len() + resource.len());
    bytes.extend_from_slice(&id.to_le_bytes());
    bytes.push(u8::from(owned));
    bytes.extend_from_slice(&(interface.len() as u16).to_le_bytes());
    bytes.extend_from_slice(interface);
    bytes.extend_from_slice(&(resource.len() as u16).to_le_bytes());
    bytes.extend_from_slice(resource);
    RmpvValue::Ext(RESOURCE_EXT_TAG, bytes)
}

pub(crate) fn encode_resource_argument(id: u64) -> RmpvValue {
    encode_resource_handle(id, true, None, "")
}

pub(crate) fn decode_resource_handle(value: &RmpvValue) -> Result<ResourceHandle> {
    let RmpvValue::Ext(tag, bytes) = value else {
        return Err(anyhow!("expected WIT resource"));
    };
    if *tag != RESOURCE_EXT_TAG || bytes.len() < 13 {
        return Err(anyhow!("expected WIT resource"));
    }
    let id = u64::from_le_bytes(bytes[0..8].try_into().unwrap());
    let owned = bytes[8] != 0;
    let interface_len = u16::from_le_bytes(bytes[9..11].try_into().unwrap()) as usize;
    let interface_end = 11 + interface_len;
    if bytes.len() < interface_end + 2 {
        return Err(anyhow!("invalid WIT resource handle"));
    }
    let resource_len =
        u16::from_le_bytes(bytes[interface_end..interface_end + 2].try_into().unwrap()) as usize;
    let resource_end = interface_end + 2 + resource_len;
    if bytes.len() != resource_end {
        return Err(anyhow!("invalid WIT resource handle"));
    }
    let interface = std::str::from_utf8(&bytes[11..interface_end])?;
    let resource = std::str::from_utf8(&bytes[interface_end + 2..resource_end])?;
    Ok(ResourceHandle {
        id,
        owned,
        interface: (!interface.is_empty()).then(|| interface.to_string()),
        resource: resource.to_string(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use wasmtime::component::Resource;

    #[test]
    fn failed_calls_report_consumed_ids_in_any_argument_order() {
        let result = SessionBatchResult::new(Err(anyhow!("trap")), vec![7, 1, 5, 3]);
        for id in 0..=8 {
            assert_eq!(result.was_consumed(id), id % 2 == 1);
        }
    }

    #[test]
    fn handle_round_trips_with_or_without_an_interface() -> Result<()> {
        for (id, owned, interface, name) in [
            (u64::MAX, false, Some("pkg:例/interface"), "счётчик"),
            (1, true, None, ""),
        ] {
            let value = encode_resource_handle(id, owned, interface, name);
            let handle = decode_resource_handle(&value)?;
            assert_eq!((handle.id, handle.owned), (id, owned));
            assert_eq!(handle.interface.as_deref(), interface);
            assert_eq!(handle.resource, name);
        }
        Ok(())
    }

    #[test]
    fn rejects_truncated_and_malformed_handles() {
        let RmpvValue::Ext(tag, mut bytes) =
            encode_resource_handle(1, true, Some("api"), "counter")
        else {
            unreachable!()
        };
        for len in 0..bytes.len() {
            assert!(decode_resource_handle(&RmpvValue::Ext(tag, bytes[..len].to_vec())).is_err());
        }
        assert!(decode_resource_handle(&RmpvValue::Ext(tag + 1, bytes.clone())).is_err());
        bytes.push(0);
        assert!(decode_resource_handle(&RmpvValue::Ext(tag, bytes.clone())).is_err());
        bytes.pop();
        bytes[11] = 0xff;
        assert!(decode_resource_handle(&RmpvValue::Ext(tag, bytes)).is_err());
    }

    #[test]
    fn only_a_matching_owner_consumes_a_resource_and_rollback_restores_it() -> Result<()> {
        let mut store = Store::new(&Engine::default(), ());
        let resource = ResourceAny::try_from_resource(Resource::<()>::new_own(7), &mut store)?;
        let mut resources = SessionResources {
            fuel: None,
            next_id: 1,
            values: HashMap::new(),
            descriptors: Vec::new(),
        };
        let handle = resources.lift(resource);
        let mut taken = Vec::new();
        let wrong = Type::Own(ResourceType::host::<u8>());
        assert!(resources.lower(&wrong, &handle, &mut taken).is_err());
        resources.lower(&Type::Borrow(resource.ty()), &handle, &mut taken)?;
        assert!(taken.is_empty());
        let own = Type::Own(resource.ty());
        resources.lower(&own, &handle, &mut taken)?;
        assert!(resources.lower(&own, &handle, &mut taken).is_err());
        assert_eq!(taken.len(), 1);
        resources.restore(taken);
        let rt = Builder::new_current_thread().build()?;
        assert!(rt.block_on(resources.drop_resource(&mut store, 1))?);
        assert!(!rt.block_on(resources.drop_resource(&mut store, 1))?);
        Ok(())
    }

    #[test]
    fn every_destructor_gets_a_fresh_fuel_budget() -> Result<()> {
        let engine = Engine::new(wasmtime::Config::new().consume_fuel(true))?;
        let component = Component::new(
            &engine,
            include_bytes!("../../../test/fixtures/wat/fuel.wat"),
        )?;
        let mut store = Store::new(&engine, ());
        store.set_fuel(1000)?;
        Builder::new_current_thread().build()?.block_on(async {
            let instance = Linker::new(&engine)
                .instantiate_async(&mut store, &component)
                .await?;
            let mk = instance.get_typed_func::<(), (ResourceAny,)>(&mut store, "mk")?;
            let mut resources = Vec::new();
            for _ in 0..7 {
                resources.push(mk.call_async(&mut store, ()).await?.0);
            }
            store.set_fuel(0)?;
            drop_resources(&mut store, Some(1000), resources).await
        })
    }

    #[test]
    fn failed_batch_discards_only_new_resources_without_reusing_ids() -> Result<()> {
        let mut store = Store::new(&Engine::default(), ());
        let mut resources = SessionResources {
            fuel: None,
            next_id: 1,
            values: HashMap::new(),
            descriptors: Vec::new(),
        };
        let mut resource =
            |rep| ResourceAny::try_from_resource(Resource::<()>::new_own(rep), &mut store);
        let previous = decode_resource_handle(&resources.lift(resource(1)?))?.id;
        let first_output = resources.next_id();
        resources.lift(resource(2)?);
        resources.lift(resource(3)?);

        let rt = Builder::new_current_thread().build()?;
        rt.block_on(resources.discard_outputs(&mut store, first_output))?;
        assert_eq!(resources.next_id(), first_output + 2);
        assert_eq!(resources.values.len(), 1);
        assert!(rt.block_on(resources.drop_resource(&mut store, previous))?);
        Ok(())
    }
}
