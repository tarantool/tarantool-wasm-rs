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

pub(crate) struct SessionCallResult {
    pub(crate) value: Result<RmpvValue>,
    pub(crate) consumed: Vec<u64>,
}

pub(crate) struct SessionBatchResult {
    pub(crate) values: Result<Vec<RmpvValue>>,
    pub(crate) consumed: Vec<u64>,
}

#[derive(Clone)]
struct ResourceDescriptor {
    ty: ResourceType,
    interface: Option<String>,
    name: String,
}

pub(super) struct SessionResources {
    next_id: u64,
    values: HashMap<u64, ResourceAny>,
    descriptors: Vec<ResourceDescriptor>,
}

impl SessionResources {
    pub(super) fn new(
        engine: &Engine,
        component: &Component,
        instance: &Instance,
        store: &mut Store<SyncWasmStates>,
    ) -> Self {
        Self::new_with_next_id(engine, component, instance, store, 1)
    }

    pub(super) fn new_with_next_id(
        engine: &Engine,
        component: &Component,
        instance: &Instance,
        store: &mut Store<SyncWasmStates>,
        next_id: u64,
    ) -> Self {
        let mut descriptors = Vec::new();
        let component_ty = component.component_type();
        let mut discovery = ResourceDiscovery {
            engine,
            component,
            instance,
            store,
            out: &mut descriptors,
        };
        for (name, item) in component_ty.exports(engine) {
            let index = component.get_export_index(None, name);
            discovery.collect_item(item.ty, index, None, name);
        }
        Self {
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
        let resource = match expected {
            Type::Own(_) => {
                let resource = self
                    .values
                    .remove(&handle.id)
                    .ok_or_else(|| anyhow!("resource #{} is no longer available", handle.id))?;
                consumed.push((handle.id, resource));
                resource
            }
            Type::Borrow(_) => *self
                .values
                .get(&handle.id)
                .ok_or_else(|| anyhow!("resource #{} is no longer available", handle.id))?,
            _ => unreachable!(),
        };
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
    ) -> Result<()> {
        let resource = self
            .values
            .remove(&id)
            .ok_or_else(|| anyhow!("resource #{id} is no longer available"))?;
        resource
            .resource_drop_async(store)
            .await
            .map_err(Into::into)
    }

    pub(super) async fn discard_outputs(&mut self, store: &mut Store<impl Send>, first: u64) {
        // The worker runs the batch exclusively. Every new ID belongs to a
        // result Lua will never receive, including resources nested in values.
        for id in first..self.next_id {
            // Attempt every destructor and preserve the original batch error.
            let _ = self.drop_resource(store, id).await;
        }
    }

    pub(super) async fn drop_all(&mut self, store: &mut Store<SyncWasmStates>) -> Result<()> {
        let resources = self.values.drain().map(|(_, resource)| resource);
        let mut first_error = None;
        for resource in resources {
            if let Err(err) = resource.resource_drop_async(&mut *store).await {
                if first_error.is_none() {
                    first_error = Some(err);
                }
            }
        }
        match first_error {
            Some(err) => Err(err.into()),
            None => Ok(()),
        }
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
                self.collect_instance(&nested, parent, &nested_namespace);
            }
            _ => {}
        }
    }

    fn collect_instance(
        &mut self,
        instance_ty: &ComponentInstance,
        parent: ComponentExportIndex,
        namespace: &str,
    ) {
        for (name, item) in instance_ty.exports(self.engine) {
            let index = self.component.get_export_index(Some(&parent), name);
            match item.ty {
                ComponentItem::Resource(_) => {
                    if let Some(ty) =
                        index.and_then(|index| self.instance.get_resource(&mut *self.store, index))
                    {
                        self.out.push(ResourceDescriptor {
                            ty,
                            interface: Some(namespace.to_string()),
                            name: name.to_string(),
                        });
                    }
                }
                ComponentItem::ComponentInstance(nested) => {
                    let Some(parent) = index else {
                        continue;
                    };
                    self.collect_instance(&nested, parent, &format!("{namespace}/{name}"));
                }
                _ => {}
            }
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
    fn failed_batch_discards_only_new_resources_without_reusing_ids() -> Result<()> {
        let mut store = Store::new(&Engine::default(), ());
        let mut resources = SessionResources {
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
        rt.block_on(resources.discard_outputs(&mut store, first_output));
        assert_eq!(resources.next_id(), first_output + 2);
        assert_eq!(resources.values.len(), 1);
        rt.block_on(resources.drop_resource(&mut store, previous))?;
        Ok(())
    }
}
