use wasmtime::component::types::{ComponentExtern, ComponentFunc, ComponentItem};

use super::{lifecycle, Engine, HashMap, ModuleExecution, Result};

type ExportMap = HashMap<String, Vec<(String, ComponentFunc)>>;

/// Keep signatures unformatted until Lua explicitly requests them with wasm.exports.
pub(crate) fn tt_wasm_export_names(module_uid: &str) -> Result<ExportMap> {
    lifecycle::ensure_running()?;
    let execution = ModuleExecution::get(module_uid, None)?;
    let engine = execution.instance_pre.engine();
    let mut out = HashMap::new();
    if let Some((root, _)) = &execution.export_cache.root {
        collect_exports(engine, String::new(), root.exports(engine), &mut out);
    } else {
        let ty = execution.instance_pre.component().component_type();
        collect_exports(engine, String::new(), ty.exports(engine), &mut out);
    }
    Ok(out)
}

fn collect_exports<'a>(
    engine: &Engine,
    namespace: String,
    items: impl Iterator<Item = (&'a str, ComponentExtern<'a>)>,
    out: &mut ExportMap,
) {
    let mut functions = Vec::new();
    for (name, item) in items {
        match item.ty {
            ComponentItem::ComponentFunc(func) => functions.push((name.to_owned(), func)),
            ComponentItem::ComponentInstance(instance) => {
                let nested = if namespace.is_empty() {
                    // Hide the internal setup interface and WASI support at the root.
                    if name == "exports" || name.starts_with("wasi:") {
                        continue;
                    }
                    name.to_owned()
                } else {
                    format!("{namespace}/{name}")
                };
                collect_exports(engine, nested, instance.exports(engine), out);
            }
            _ => {}
        }
    }
    if !functions.is_empty() {
        out.insert(namespace, functions);
    }
}
