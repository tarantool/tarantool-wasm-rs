# Lua API

Load the [native library](platform-support.md) with `local wasm = require('wasm')`.
All functions below belong to `wasm`. Brackets mark optional arguments.
See [component execution](wasm_component.md) for examples and help choosing
how long to keep guest state.

## Modules

A module ID is a string identifying loaded code and its default configuration.

| Function | Result and behavior |
| --- | --- |
| `load(path[, opts])` | Return a module ID. Loading yields even on a [cache hit](wasm_component.md#compilation-cache). |
| `compose(components[, opts])` | Return a module ID for the root of a [component graph](composition.md). Unavailable in v0.2.0. |
| `precompile(input, output[, opts])` | Write a [native artifact](wasm_component.md#precompiled-components) and return `true`. |
| `exports(module)` | Return a table of export names and signatures, grouped by interface. Each function has a `params` array of name/type pairs and a `result` array of types. |
| `drop(module)` | Release the ID and close its sessions. Return `true` on success. |

## Calls and sessions

Use the export name or `interface::function` as the selector. For a batch,
pass an array of calls such as `{{'add', 1, 2}, {'add', 3, 4}}`. Lua values
follow the [WIT type mapping](wit_to_lua_types.md).

| Function | Result and behavior |
| --- | --- |
| `call(module, selector, ...)` | Call the export on a fresh instance and return its result. |
| `batch(module, calls)` | Return results in order, with a fresh instance per call. |
| `bind(module)` | Return a [proxy](wasm_component.md#bound-exports) backed by a managed session or the shared interpreter. |
| `open_session(module[, opts])` | Return a session ID for a new instance. |
| `session_call(session, selector, ...)` | Call an export on the session instance and return its result. |
| `session_batch(session, calls)` | Return results in order from the same session instance. |
| `close_session(session)` | Release the session and its resources. Return `true` on success. |
| `interpreter_exec(module, source)` | Execute source in a [shared interpreter](wasm_component.md#shared-interpreter-mode) and return `true`. |
| `interpreter_call(module, name, ...)` | Call a named interpreter function and return its decoded MessagePack result. |

## Commands, callbacks and metrics

[Background commands](wasm_component.md#background-commands) export
`wasi:cli/run`. Use the returned handle to wait for completion or cancel.

| Function | Result and behavior |
| --- | --- |
| `run(module[, opts])` | Start a command and return a join handle. |
| `join(handle)` | Wait for the command and return `true` on success. |
| `cancel(handle)` | Request cancellation and return `true` on success. If another fiber is waiting, that fiber collects the result. |
| `pipe.spawn(module[, opts[, pipe_opts]])` | Start a command and return a [process with binary streams](pipes.md). |
| `register_callback(name, fn[, options])` | Register or replace a [Lua callback](lua_callbacks.md) and return `true`. Set `options.timeout_ms` to limit each invocation. |
| `unregister_callback(name)` | Return `true` if a callback was removed, `false` if the name was absent. |
| `stats()` | Return a [process-wide metrics snapshot](runtime_metrics.md). |

## Load options

By default, the guest inherits Tarantool's environment, standard streams
and network access. This example restricts those defaults and sets a
memory and fuel budget for the [calculator](build_component.md#python-calculator).

```lua
local wasm = require('wasm')
local module = wasm.load('dist/calculator.wasm', {
    inherit_env = false,
    inherit_stdin = false,
    inherit_stdout = false,
    inherit_stderr = false,
    inherit_network = false,
    allow_ip_name_lookup = false,
    allow_tcp = false,
    allow_udp = false,
    memory_limit = 128 * 1024 * 1024,
    max_instructions = 10000000,
})
print(wasm.call(module, 'add', 20, 22))
wasm.drop(module)
```

Omitting `opts` from `run`, `open_session` or `pipe.spawn` keeps the load
configuration. Supplying a table **replaces the entire configuration**.
For example, `{args = {'server'}}` restores the defaults for permissions
and limits. To set a fuel limit in an override, enable fuel at load time too.

### Environment and files

| Option | Default | Effect |
| --- | --- | --- |
| `inherit_env` | `true` | Pass the host process environment. |
| `env` | Empty | Set additional string pairs, e.g. `{APP_MODE = 'test'}`. |
| `inherit_args` | `false` | Pass the host process arguments. |
| `args` | Empty | Append an array of strings to the arguments. |
| `inherit_stdin`, `inherit_stdout`, `inherit_stderr` | `true` | Inherit each stream independently. |
| `stdin`, `stdout`, `stderr` | Unset | Redirect a stream to a file path. A path takes precedence over inheritance. |
| `preopened_dirs` | Empty | Expose directories to the guest, e.g. `{{'./data', '/input', perms = 'ro'}}`. |

Directory entries give the host path first and the guest path second.
Use `'ro'` for read-only access. Omitting `perms` grants read-write access
(`'rw'`). Invalid field types, unknown permissions and inaccessible paths
raise Lua errors when the runtime parses or applies the configuration.

### Networking

These options configure WASI sockets. The separate `wasi:http` interface
uses its own request handler. Socket restrictions do not limit outgoing
requests through that interface.

| Option | Default | Effect |
| --- | --- | --- |
| `inherit_network` | `true` | Allow use of the host network. |
| `allow_ip_name_lookup` | `true` | Allow DNS lookups. |
| `allow_tcp`, `allow_udp` | `true` | Enable TCP and UDP sockets independently. |
| `allowed_ips` | Empty | Restrict socket addresses to listed IPs, e.g. `{'127.0.0.1'}`. |
| `allowed_ports` | Empty | Restrict socket ports to listed numbers, e.g. `{8080}`. |

An empty list imposes no restriction. When both lists are set, the address
and port must each match. The runtime permits implicit binds to an
unspecified address with port zero when network inheritance is enabled.

### Execution and limits

| Option | Default | Effect |
| --- | --- | --- |
| `memory_limit` | Unset | Cap each linear memory in bytes. [Engine limits](wasm_component.md#engine-limits) always apply. |
| `max_instructions` | Unset | Set a Wasmtime fuel budget. Fuel approximates the instruction count. |
| `interpreter` | `false` | Share an interpreter instance by canonical path. |
| `precompiled` | `false` | Load a native artifact produced by `precompile`. Use only trusted binaries. |

Sessions and interpreters get a fresh fuel budget for each call,
including each item in a session batch.
