# Developer Guide

This document explains the internal structure of the project, the main APIs and the recommended workflow for contributors.

## Repository structure

- `src/` – Rust sources of the Tarantool WASM library.
- `src/bindings/` – implementation of the `tarantool:tarantool` WIT interfaces.
- `src/runtime/` – runtime helpers such as the executor and TX thread integration.
- `docs/` – documentation. The user facing `wasm_component.md` and this guide live here.
- `test/` – Lua tests executed via `luatest`.
- `scripts/` – helper scripts used by `just` tasks.
- `third-party/` – git submodules with WASI TLS.
- `wit/host.wit` – the `host-bindings` world for Tarantool, Lua callbacks and zlib.
- `wit/adder.wit` – the `adder` world combines `host-bindings` with WASI imports and guest exports.
- `justfile` – automation tasks for building the project and running tests.
- `wkg.toml` / `wkg.lock` – configuration for the `wkg` package manager used to fetch WIT dependencies.

## Internal APIs

The library exposes a Lua module named `wasm` which is built from `src/lib.rs`. The module provides several functions:

- `load(path[, opts]) -> string` – load a WASM component from file and return a module identifier. Optional `opts`
  configures the WASI context for subsequent runs.
- [`compose(components[, opts]) -> string`](../README.md#compose-independently-built-components) – link named components and register their root as a regular module.
- `precompile(input, output[, opts]) -> bool` – create a native component using
  the runtime's exact Wasmtime configuration.
- `run(uid[, opts]) -> join_handle` – run a component using the `wasi:cli/run` entry point in a background
  thread. When present, `opts` replaces the complete configuration passed to `load`; it is not merged field by field.
- `cancel(handle) -> bool` – request cancellation of a task started with `run`. Wait for the
  worker to finish unless another fiber already owns the wait. In that case, return `true` immediately.
- `join(handle)` – wait for completion of a module started with `run`.
- `call(uid, func, ...) -> any` – call an exported function synchronously. Arguments and results are encoded with MessagePack.
- `batch(uid, calls) -> table` – execute multiple exports sequentially inside one worker thread. Each item gets a new
  store and component instance; use a session when guest state must persist between calls.
- `interpreter_exec(uid, code) -> bool` – execute source in shared interpreter mode.
- `interpreter_call(uid, func, ...) -> any` – call a function in shared interpreter mode.
- `open_session(uid[, opts]) -> string` – open a long-lived session with a persistent component instance. As with `run`, `opts` replaces the complete load configuration.
- `session_call(session, func, ...) -> any` – call an export using an opened session.
- `session_batch(session, calls) -> table` – execute multiple calls sequentially in the same session.
- `close_session(session) -> bool` – close a previously opened session.
- `exports(uid) -> table` – return a map of exported function names to their parameter and result types.
- `bind(uid) -> table` – return a Lua proxy for the component's root,
  interface, and resource exports. Regular modules use a managed session;
  interpreter modules use their existing shared instance and additionally
  expose `interpreter_exec(code)` and `interpreter_call(func, ...)` on the
  proxy.
- `drop(uid) -> bool` – unload a module and free associated resources.
- `stats() -> table` – return process-wide runtime counters, latency
  aggregates, object gauges, error classifications, cache activity, fuel use,
  and linear-memory observations.

`opts` is a table configuring the WASI environment:

- `inherit_env` (default: `true`) – pass the host environment variables to the module.
- `env`(default: none) – table of additional environment variables to set.
- `inherit_args` (default: `false`) – append the host process arguments.
- `args` – array of arguments to pass to the module.
- `inherit_stdin` (default: `true`) – forward the host's standard input stream.
- `inherit_stdout` (default: `true`) – forward the host's standard output stream.
- `inherit_stderr` (default: `true`) – forward the host's standard error stream.
- `stdin` (default: none) – path to a file used as the module's standard input.
- `stdout` (default: none) – path to a file where the module's standard output is written.
- `stderr` (default: none) – path to a file where the module's standard error is written.
- `inherit_network` (default: `true`) – allow the module to access host networking.
- `allow_ip_name_lookup` (default: `true`) – enable DNS lookups.
- `allow_tcp` / `allow_udp` (default: `true`) – enable TCP/UDP sockets.
- `memory_limit` (default: none) – maximum size of each WebAssembly linear memory in bytes, subject to the engine-level pooling bound described below.
- `max_instructions` (default: none) – maximum fuel (approximate instruction count) the module may consume.
- `interpreter` (default: `false`) – enable shared interpreter singleton mode for the module path.
- `precompiled` (default: `false`) – deserialize a trusted native artifact
  produced by `wasm.precompile`. Never enable this for untrusted input.
- `allowed_ips` (default: none) – array of IP addresses permitted for network access.
- `allowed_ports` (default: none) – array of TCP/UDP ports permitted for network access.
- `preopened_dirs` (default: none) – array of `{ host_path, guest_path, perms = "ro" | "rw" }` tables exposing directories to the module. The host and guest paths are positional entries.
  - `perms` is optional and can be `"ro"` (read-only) or `"rw"` (read-write, default).

Defaults are applied only when a field is absent. Invalid field types, malformed IP addresses, unknown permission values,
and inaccessible stream or preopened-directory paths are rejected with a Lua error.

The Wasmtime pooling allocator adds fixed engine-level limits independently of
the per-module options above. Each core module may define at most one linear
memory and one table, a table may contain at most 20,000 elements, component
and core-instance metadata are each limited to 1 MiB, and a linear memory is
limited to 4 GiB on 64-bit targets or 10 MiB on 32-bit targets. Omitting
`memory_limit` removes the lower per-store limit but does not remove these
allocator bounds. Components exceeding a bound fail during instantiation.

Providing `stdin`, `stdout`, or `stderr` overrides the respective `inherit_*` option and redirects the module's streams to files.

Fuel support is selected when the component is loaded. To use `max_instructions`
in `run` or `open_session` overrides, load the component with
`max_instructions` set as well; otherwise the call is rejected.

Shared interpreters are keyed by canonical component path, not by Tarantool
session. Their state is therefore visible to every client using the same path.
Ordinary guest errors preserve the instance; the worker reinstantiates the
component only after a WASM trap, discarding its state and invalidating its
resource handles. `bind` sends static WIT export and resource operations
through the same interpreter worker; `interpreter_call` remains a
MessagePack-only interface. See
`python-interpreter/README.md` for the pinned toolchain and command used to
rebuild the Python fixture.

### Component composition

The Lua binding copies the graph and resolves relative paths against the
working directory before yielding. The loader validates the graph and
reads each distinct canonical path once. The in-memory cache compares the
node names, paths, interface bindings, fuel mode and exact bytes of every
input. A hit reuses the prepared component. To pick up a changed dependency,
call `wasm.compose` again. Existing module IDs and sessions retain the
previous code.

On a miss, `tarantool_wasm/composition.rs` uses `wac-graph` to embed each
distinct file once and instantiate it once per node. The loader follows
aliases in the input components to bind each dependent type to the same
provider instance as its interface. This preserves resource identity and
keeps unrelated types with the same local name separate. For interfaces
resolved by the host, WAC still merges implicit imports by name. Two
components that import different WASI types under the same local name
can therefore fail to compose.

For a graph with multiple nodes, the encoder exports the entire `root`
instance to preserve its signatures and type identities. If a public
signature needs a type from a private dependency, the encoder first
exports that type in an auxiliary interface without functions. It also
re-exports `wasi:cli/run` at the top level under its original name so
Wasmtime's `CommandPre` can find it.

The loader prepares one Wasmtime `InstancePre` for the graph. For a
multi-node graph, `ModuleExecution` resolves calls and lists Lua exports
relative to the `root` instance. A single-node graph uses the original
binary, just like `wasm.load`. Both paths allow a user interface named
`root`. Sessions register public resources in export order before any
auxiliary types. The first matching resource descriptor determines the
handle's name and methods.

Wasmtime validates the completed binary before the loader caches it.
Some valid components cannot round-trip through `wasm-tools component wit`.

### Precompiled components

Wasmtime's persistent compilation cache is enabled for ordinary `.wasm`
components when its directory is available. If cache initialization fails
(for example, the service user's home directory cannot be created), the runtime
logs a warning and continues without the disk cache. For the lowest startup
latency, precompile once and load the native artifact explicitly:

```lua
wasm.precompile('python.wasm', 'python.cwasm')
local python = wasm.load('python.cwasm', { precompiled = true })
```

If fuel is required, pass `max_instructions` to both calls. Precompiled
artifacts are platform- and Wasmtime-version-specific and contain native
executable code, so they must be distributed as trusted binaries.

The heavy lifting happens in `src/runtime/`:

- `tarantool_wasm.rs` – façade that exposes the runtime API and records the Tarantool TX thread.
- `tarantool_wasm/registry.rs` – loaded-module registry and compiled component cache.
- `tarantool_wasm/store.rs` – WASI configuration and `Store` construction.
- `tarantool_wasm/execution.rs` – one-shot calls, batches, and background runs.
- `tarantool_wasm/session.rs` – persistent component sessions and their workers.
- `tarantool_wasm/interpreter.rs` – shared interpreter lifecycle and command workers.
- `tarantool_wasm/shutdown.rs` – deterministic shutdown of sessions, interpreters, and background runs.
- `wasm_fiber.rs` – tiny wrapper around a Tokio runtime running inside a separate OS thread. It allows yielding execution back to the Tarantool transaction thread.
- `executor.rs` – abstraction over task execution. Depending on the state it either runs tasks directly or forwards them to the TX thread via `tx_push`/`tx_flush`.
- `convert.rs` – utilities to convert between Wasmtime component values, MessagePack and Lua values.
- `metrics.rs` – lock-free counters and latency aggregates, plus classified
  trap and conversion-error snapshots.
- `lifecycle.rs` – process-wide `Running` → `Stopping` → `Stopped` state and active worker accounting.
- `tx.rs` – schedules callbacks on the Tarantool transaction thread. During shutdown, callbacks from existing workers are diverted to an in-process queue drained by TX.

Bindings under `src/bindings/` provide the implementation of WIT interfaces for database access (`database`, `msgpack`, `txn`, etc.) and utility modules (`zlib`). They rely heavily on the `tarantool` Rust crate and FFI definitions from `src/ffi.rs`.

## Setting up the environment

1. Install Rust 1.94 or newer, as declared by `rust-version` in `Cargo.toml`.
2. Install `wkg` and `just` if they are not available:

   ```sh
   cargo install just
   just install-wkg
   ```

3. Fetch submodules, patch the `wkg` config and build everything:

   ```sh
   just
   ```

4. The resulting shared library appears in `target/debug/libtarantool_wasm_rs.so`.
   Put it where Tarantool's module loader used by the tests expects it:

   ```sh
   mkdir -p .rocks/lib/tarantool
   cp target/debug/libtarantool_wasm_rs.so .rocks/lib/tarantool/wasm.so
   ```

## Running tests

Follow the [test setup instructions](../README.md#development-and-testing)
to install `luatest` with `tt` and prepare the fixture toolchains.
Run the tests with Tarantool and the freshly built module in `.rocks`.

```sh
just test
TWR_TEST_ABI=1 just test
```

The first command runs the core suite. The second also checks value conversion
and the Tarantool resource bridge with Go, JavaScript and Python guests.
See [Lua test components](../test/fixtures/README.md) for selective builds,
WIT updates and caching.

Use `luacheck test` to check the Lua tests, including the 80-character
line limit. On Ubuntu, install the `lua-check` package. Name test files
`<subject>_test.lua` under `test/bindings` or `test/lualib` and use
`t.group()` to derive the group name from the path. For example,
`just test test/bindings/session_test.lua` runs the `bindings.session`
group. Tests that inspect server logs use `luatest.server` and
`server:grep_log()` so they can run without a shared log file.

## Contribution guidelines

- Format Rust code with `cargo fmt -- --check` before committing.
- Ensure `just test` passes locally.
