mod exports;
mod types;

use std::{
    collections::{btree_map::Entry, BTreeMap, HashSet},
    path::PathBuf,
};

use anyhow::{bail, ensure, Context, Result};
use wac_graph::{
    types::{ItemKind, Package},
    CompositionGraph, EncodeOptions, NodeId, PackageId,
};
use wasmparser::{Validator, WasmFeatures};

pub(crate) type Composition = BTreeMap<String, ComponentSpec>;

#[derive(Clone, Debug, Eq, PartialEq, Hash)]
pub(crate) struct ComponentSpec {
    pub(crate) path: PathBuf,
    pub(crate) imports: BTreeMap<String, String>,
}

pub(super) fn validate(graph: &Composition) -> Result<()> {
    let root = graph
        .get("root")
        .context("missing composition node `root`")?;
    // Keep the DFS stack on the heap. Lua controls the depth of the graph.
    let mut stack = vec![("root", root.imports.iter())];
    let mut active = HashSet::from(["root"]);
    let mut done = HashSet::new();
    while let Some((consumer, imports)) = stack.last_mut() {
        let Some((interface, provider)) = imports.next() else {
            active.remove(*consumer);
            done.insert(*consumer);
            stack.pop();
            continue;
        };
        if done.contains(provider.as_str()) {
            continue;
        }
        let spec = graph.get(provider).with_context(|| {
            format!("node `{consumer}` imports `{interface}` from unknown node `{provider}`")
        })?;
        ensure!(
            active.insert(provider.as_str()),
            "composition cycle: node `{consumer}` imports `{interface}` from `{provider}`"
        );
        stack.push((provider, spec.imports.iter()));
    }
    // Even an unused instance could run a start function during instantiation.
    if let Some(name) = graph.keys().find(|name| !done.contains(name.as_str())) {
        bail!("composition node `{name}` is unreachable from `root`");
    }
    Ok(())
}

pub(super) type Sources = BTreeMap<PathBuf, Vec<u8>>;

fn bind(
    graph: &mut CompositionGraph,
    consumer: NodeId,
    import: &str,
    provider: NodeId,
    export: &str,
) -> Result<NodeId> {
    let alias = graph.alias_instance_export(provider, export)?;
    graph.set_instantiation_argument(consumer, import, alias)?;
    Ok(alias)
}

pub(super) fn compose(graph: &Composition, sources: &Sources) -> Result<Vec<u8>> {
    let mut wac = CompositionGraph::new();
    let mut packages = BTreeMap::new();
    let mut nodes = BTreeMap::new();
    for (name, spec) in graph {
        // Two nodes can share the same code but have different imports and state.
        let (package, _) = match packages.entry(&spec.path) {
            Entry::Occupied(entry) => entry.into_mut(),
            Entry::Vacant(entry) => {
                let path = spec.path.display();
                let source = &sources[&spec.path];
                let package = Package::from_bytes(name, None, source.as_slice(), wac.types_mut())
                    .with_context(|| format!("invalid component `{name}` at `{path}`"))?;
                let imports = &wac.types()[package.ty()].imports;
                let bindings = if imports
                    .values()
                    .any(|kind| matches!(kind, ItemKind::Type(_)))
                {
                    types::imports(source).with_context(|| format!("component `{name}`"))?
                } else {
                    BTreeMap::new()
                };
                entry.insert((wac.register_package(package)?, bindings))
            }
        };
        nodes.insert(name.as_str(), wac.instantiate(*package));
    }

    // Only wire explicit edges. Remaining imports are resolved by the host linker.
    for (name, spec) in graph {
        let consumer = nodes[name.as_str()];
        let (package, bindings) = &packages[&spec.path];
        for (interface, provider) in &spec.imports {
            match wac.types()[wac[*package].ty()].imports.get(interface) {
                Some(ItemKind::Instance(_)) => {}
                Some(_) => bail!("import `{interface}` of node `{name}` is not an interface"),
                None => bail!("node `{name}` does not import `{interface}`"),
            }
            let instance = bind(
                &mut wac,
                consumer,
                interface,
                nodes[provider.as_str()],
                interface,
            )
            .with_context(|| {
                format!("cannot bind import `{interface}` of node `{name}` to `{provider}`")
            })?;
            // WAC merges unbound imports by name. Each WIT `use` must instead
            // refer to the type of this specific provider instance.
            if let Some(types) = bindings.get(interface.as_str()) {
                for &(local, source) in types {
                    bind(&mut wac, consumer, local, instance, source).with_context(|| {
                        format!(
                            "cannot bind type `{local}` of node `{name}` to \
                             `{interface}.{source}` of `{provider}`"
                        )
                    })?;
                }
            }
        }
    }

    let root = &graph["root"];
    encode(wac, nodes["root"], packages[&root.path].0)
}

fn encode(mut graph: CompositionGraph, root: NodeId, package: PackageId) -> Result<Vec<u8>> {
    let world = &graph.types()[graph[package].ty()];
    let is_type = |item: &ItemKind| matches!(item, ItemKind::Type(_));
    let providers: Vec<_> = graph
        .get_instantiation_arguments(root)
        .filter_map(|(name, node)| match world.imports[name] {
            ItemKind::Instance(id) if graph.types()[id].exports.values().any(is_type) => Some(node),
            _ => None,
        })
        .collect();

    if providers.is_empty() && !world.exports.keys().any(|name| exports::is_command(name)) {
        graph.export(root, "root")?;
        return graph
            .encode(EncodeOptions::default())
            .context("failed to encode composition");
    }

    // WAC orders and numbers nodes during encoding. Mark the actual argument
    // instances, so two nodes using one package keep distinct resource types.
    graph.set_node_name(root, "root");
    for &provider in &providers {
        graph.set_node_name(provider, "provider");
    }
    // Run WAC's validator here to retain the resolved types for the encoder.
    let mut bytes = graph
        .encode(EncodeOptions {
            validate: false,
            ..Default::default()
        })
        .context("failed to encode composition")?;
    let shape = Validator::new_with_features(WasmFeatures::all())
        .validate_all(&bytes)
        .context("invalid composition graph")?;
    let (root, inputs) = types::instance_indices(&bytes)?;
    ensure!(
        inputs.len() == providers.len(),
        "missing composition provider"
    );
    exports::append(&mut bytes, &shape, root, &inputs);
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn deep_chain_and_back_edge() {
        let mut graph = Composition::new();
        let mut name = String::from("root");
        for index in 0..10_000 {
            let next = index.to_string();
            graph.insert(
                name,
                ComponentSpec {
                    path: "branch.wasm".into(),
                    imports: BTreeMap::from([("child".into(), next.clone())]),
                },
            );
            name = next;
        }
        graph.insert(
            name.clone(),
            ComponentSpec {
                path: "leaf.wasm".into(),
                imports: BTreeMap::new(),
            },
        );
        validate(&graph).unwrap();

        let leaf = graph.get_mut(&name).unwrap();
        leaf.imports.insert("child".into(), "root".into());
        assert!(validate(&graph).unwrap_err().to_string().contains("cycle"));
    }
}
