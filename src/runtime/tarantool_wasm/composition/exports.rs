use std::collections::{HashMap, HashSet};
use wasm_encoder::{
    Alias, ComponentAliasSection, ComponentExportKind as Kind, ComponentExportSection,
    ComponentInstanceSection, ComponentSection,
};
use wasmparser::{
    component_types::{
        ComponentAnyTypeId as Id, ComponentDefinedType as Defined, ComponentEntityType as Entity,
        ComponentValType,
    },
    types::Types,
};

// A public function may refer to a type named only by a now-private import.
// Keep the validator's exact type identities, including distinct resource aliases.
#[derive(Default)]
struct Dependencies {
    seen: HashSet<Id>,
    named: Vec<Id>,
}

impl Dependencies {
    fn entity(&mut self, types: &Types, entity: Entity) {
        match entity {
            Entity::Func(id) => {
                let func = &types[id];
                for ty in func.params.iter().map(|(_, v)| v).chain(&func.result) {
                    self.value(types, *ty);
                }
            }
            Entity::Value(v) => self.value(types, v),
            Entity::Instance(id) => {
                for item in types[id].exports.values() {
                    self.entity(types, item.ty);
                }
            }
            Entity::Type {
                created,
                referenced,
            } => {
                self.seen.insert(created);
                // Exporting a type only requires its fields to have names.
                if let Id::Defined(id) = referenced {
                    self.children(types, &types[id]);
                }
            }
            Entity::Module(_) | Entity::Component(_) => {}
        }
    }

    fn value(&mut self, types: &Types, ty: ComponentValType) {
        let ComponentValType::Type(id) = ty else {
            return;
        };
        if self.seen.insert(id.into()) {
            self.children(types, &types[id]);
            if matches!(
                types[id],
                Defined::Record(_) | Defined::Variant(_) | Defined::Enum(_) | Defined::Flags(_)
            ) {
                self.named.push(id.into());
            }
        }
    }

    fn children(&mut self, types: &Types, ty: &Defined) {
        use Defined::*;
        let mut visit = |v: &ComponentValType| self.value(types, *v);
        match ty {
            Record(r) => r.fields.values().for_each(visit),
            Variant(v) => v
                .cases
                .values()
                .filter_map(|c| c.ty.as_ref())
                .for_each(visit),
            Tuple(t) => t.types.iter().for_each(visit),
            List { element: ty, .. } | FixedLengthList { element: ty, .. } | Option { ty, .. } => {
                visit(ty)
            }
            Map { key, value, .. } => {
                visit(key);
                visit(value);
            }
            Result { ok, err, .. } => ok.iter().chain(err).for_each(visit),
            Future { ty, .. } | Stream { ty, .. } => ty.iter().for_each(visit),
            Own(id) | Borrow(id) => {
                if self.seen.insert((*id).into()) {
                    self.named.push((*id).into());
                }
            }
            Primitive(_) | Flags(_) | Enum(_) => {}
        }
    }
}

fn unique(names: &mut HashSet<String>, base: &str) -> String {
    let mut name = base.to_string();
    while !names.insert(name.to_ascii_lowercase()) {
        name.push('1');
    }
    name
}

pub(super) fn is_command(name: &str) -> bool {
    name == "wasi:cli/run" || name.starts_with("wasi:cli/run@")
}

pub(super) fn append(bytes: &mut Vec<u8>, types: &Types, root: u32, providers: &[u32]) {
    let shape = types.as_ref();
    let exports = &types[shape.component_instance_at(root)].exports;
    let mut sources = HashMap::new();
    for &instance in providers {
        for (name, item) in &types[shape.component_instance_at(instance)].exports {
            if let Entity::Type { created, .. } = item.ty {
                sources.insert(created, (instance, name.as_str()));
            }
        }
    }

    let mut aliases = ComponentAliasSection::new();
    let mut instances = ComponentInstanceSection::new();
    let mut wrapper = ComponentExportSection::new();
    let mut namespaces = exports
        .keys()
        .map(|name| name.to_ascii_lowercase())
        .collect();
    let mut deps = Dependencies::default();

    // Give interfaces, named types and standalone functions separate namespaces.
    // A repeated resource name only needs a suffix within its own group.
    let order = |ty| match ty {
        Entity::Instance(_) => 0,
        Entity::Type { .. } => 1,
        _ => 2,
    };
    for group in 0..=3 {
        if sources.is_empty() {
            break;
        }
        // A function or record can precede the interface that names its type.
        // Check the original order last so these aliases cannot rename private
        // resources in the groups above.
        let original_order = group == 3;
        if original_order {
            deps.seen.clear();
        }
        for item in exports.values() {
            if original_order || order(item.ty) == group {
                deps.entity(types, item.ty);
            }
        }
        let mut visible = Vec::new();
        let mut names = HashSet::new();
        for id in deps.named.drain(..) {
            let Some((instance, name)) = sources.remove(&id) else {
                continue;
            };
            let index = shape.component_type_count() + aliases.len();
            visible.push((unique(&mut names, name), Kind::Type, index));
            aliases.alias(Alias::InstanceExport {
                instance,
                kind: Kind::Type,
                name,
            });
        }
        if !visible.is_empty() {
            let index = shape.component_instance_count() + instances.len();
            let name = unique(&mut namespaces, "types");
            wrapper.export(name, Kind::Instance, index, None);
            instances.export_items(visible);
        }
    }
    if !instances.is_empty() {
        aliases.append_to_component(bytes);
        instances.append_to_component(bytes);
    }

    // Keeping the root intact preserves its type identities and method signatures.
    wrapper.export("root", Kind::Instance, root, None);

    // Wasmtime's command bindings look for wasi:cli/run at component scope.
    // Its interface may depend on types declared above.
    let mut commands = ComponentAliasSection::new();
    for (name, item) in exports {
        if is_command(name) && matches!(item.ty, Entity::Instance(_)) {
            let index = shape.component_instance_count() + instances.len() + commands.len();
            wrapper.export(name.as_str(), Kind::Instance, index, None);
            commands.alias(Alias::InstanceExport {
                instance: root,
                kind: Kind::Instance,
                name,
            });
        }
    }
    if !commands.is_empty() {
        commands.append_to_component(bytes);
    }
    wrapper.append_to_component(bytes);
}
