# Compose WebAssembly components

Use `wasm.compose(components[, opts])` to connect a component's imports to
another component's exports in memory. Lua receives a regular module ID
and sees only the exports of the node named `root`.

This API is [unreleased](../CHANGELOG.md#unreleased). Use a
[source build](developer_guide.md#build-from-source) that includes it.

## Share a counter between two interfaces

The [provider](../test/fixtures/wat/composition-counter.wat) exports a
counter. The [consumer](../test/fixtures/wat/composition-branch.wat)
imports it and forwards calls from two interfaces to the same counter.
The relevant WIT declarations are shown below.

```wit
package test:composition@1.0.0;

interface counter { next: func() -> u32; }
interface left { next: func() -> u32; }
interface right { next: func() -> u32; }

world provider { export counter; }
world consumer {
    import counter;
    export left;
    export right;
}
```

With Python 3.11+ and `wasm-tools` installed, run
`just fixtures composition-branch composition-counter` from the repository
root. Run this Lua example there too.

```lua
local wasm = require('wasm')
local dir = 'target/test-fixtures/dist/'
local module = wasm.compose({
    root = {
        path = dir .. 'composition-branch.wasm',
        imports = {['test:composition/counter@1.0.0'] = 'counter'},
    },
    counter = {path = dir .. 'composition-counter.wasm'},
})

local app = wasm.bind(module)
assert(app['test:composition/left@1.0.0'].next() == 1)
assert(app['test:composition/right@1.0.0'].next() == 2)
wasm.drop(module)
```

The second call returns `2` because the [bound proxy](wasm_component.md#bound-exports)
retains the whole graph. Each `wasm.call` and each batch item starts a
fresh graph. Within an instance, consumers that reference the same node
share its state. Give the same file two node names for separate instances.

## Connect imports

Each node needs a `path` to a regular binary component file. Its optional
`imports` table maps interface names to provider node names. The interface
name must match both the import and export exactly, including the version.
The host resolves remaining imports, including Tarantool and WASI.
Dependencies can import from other nodes. Every node must be reachable
from `root` and cycles are rejected.

All nodes share host permissions and fuel. Only compose components you
trust with those permissions. The [load options](lua_api.md#load-options)
apply to the graph, except that `interpreter = true` and `precompiled = true`
are unsupported. The memory limit applies to each linear memory separately.

## Types and resources

WIT `use` declarations follow interface bindings. For example, a consumer
that declares `use storage.{item as stored-item};` only needs a binding
for `storage`. It receives the provider's `item` under its local alias.
Other providers can define unrelated types with the same name.

The first matching type declaration exported by `root` determines a
[resource handle's](wit_to_lua_types.md#resources) name and methods.
If it defines `read`, you can call `item:read()` even when another interface
returned the handle. Methods exported only by dependencies stay private.

## Reloading and implementation details

Call `wasm.compose` again after changing a dependency. Existing IDs and
sessions keep the previous code. The loader resolves relative paths
against the working directory before yielding and reads each canonical
path once. The cache compares node names, paths, bindings, fuel mode and
the exact bytes of every input.

For a single node the loader uses the original binary. For multiple nodes
the [encoder](../src/runtime/tarantool_wasm/composition.rs) uses `wac-graph`
to embed each distinct file once and instantiate it once per node. It
exports the root instance, exposes types needed by public signatures in
an auxiliary interface and re-exports `wasi:cli/run` for command execution.
The runtime resolves Lua calls relative to the root instance. A user
interface named `root` works in either case.

WAC merges implicit host imports by name. Components that import distinct
WASI types under the same local name can fail to compose. Wasmtime validates
the composed binary before caching it. Some valid binaries cannot round-trip
through `wasm-tools component wit`.
