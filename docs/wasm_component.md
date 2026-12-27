# Running WebAssembly components

Choose a Lua API based on how long the guest should keep its state. Loading a
component prepares its code for reuse. The instance owns the guest's memory,
globals and [WIT resources](wit_to_lua_types.md#resources).

| What you need | Lua API | Instance lifetime |
| --- | --- | --- |
| Call an export once | [`wasm.call`](#isolated-calls) | One call |
| Dispatch several independent calls together | [`wasm.batch`](#isolated-calls) | One fresh instance per item |
| Call exports as Lua functions and keep resources | [`wasm.bind`](#bound-exports) | One managed session per proxy for a regular module |
| Control when state is released or batch stateful calls | [`wasm.open_session`](#explicit-sessions) | Until the session closes or traps |
| Share an interpreter across clients | [`interpreter = true`](#shared-interpreter-mode) | One instance per canonical path, replaced on a trap |
| Run a WASI command in the background | [`wasm.run`](#background-commands) | One command |
| Stream data to and from a command | [`wasm.pipe.spawn`](pipes.md) | One command with bounded pipes |

After [building the runtime](developer_guide.md#build-from-source), run
the examples from the repository root. For the first three sections,
use Python 3.11+ and `wasm-tools` to build two example components with
`just fixtures counter nested`. The
[counter](../test/fixtures/wat/counter.wat) starts at zero and increments
its value each time you call `t-func`.

## Isolated calls

Use `wasm.call` for independent requests. To run several calls
in order on one worker, pass an array of calls to `wasm.batch`. Each item
starts with the export name followed by its arguments.

```lua
local wasm = require('wasm')
local module = wasm.load('target/test-fixtures/dist/counter.wasm')

assert(wasm.call(module, 't-func') == 1)
local values = wasm.batch(module, {{'t-func'}, {'t-func'}})
assert(values[1] == 1 and values[2] == 1)
wasm.drop(module)
```

Both results are `1` because each invocation gets a fresh Wasmtime store and
instance. External effects such as database writes persist. If the waiting
Lua fiber is cancelled, the worker skips queued jobs and remaining batch
items. A call already in progress can finish.

## Bound exports

Use `wasm.bind` to get a Lua table of functions. Each binding of a regular
module opens its own session, so repeated calls through the same proxy
share state. You can also bind the root exports of a
[composition](composition.md).

```lua
local wasm = require('wasm')
local module = wasm.load('target/test-fixtures/dist/counter.wasm')
local counter = wasm.bind(module)

assert(counter['t-func']() == 1)
assert(counter['t-func']() == 2)
wasm.drop(module)
```

For an interface export, use `<interface>::<function>` with `wasm.call` or
look up the interface by its full name on the proxy. Keep version suffixes
such as `docs:adder/nums@0.1.0`. Use `wasm.exports` to inspect the names
and signatures. Nested interfaces use a slash between names.

```lua
local wasm = require('wasm')
local module = wasm.load('target/test-fixtures/dist/nested.wasm')
local bound = wasm.bind(module)

assert(wasm.exports(module)['outer/inner'].get)
assert(wasm.call(module, 'outer/inner::get') == 42)
assert(bound['outer/inner'].get() == 42)
wasm.drop(module)
```

The managed session closes when the last reference from a proxy, bound
function or resource is released. You still own the module. Calling
`wasm.drop(module)` closes all its sessions, including managed ones.

## Explicit sessions

Use `wasm.open_session` to set [session options](lua_api.md#load-options), group calls
with `wasm.session_batch` or release one instance while keeping the module.
Each session has a dedicated worker that runs calls sequentially.

```lua
local wasm = require('wasm')
local module = wasm.load('target/test-fixtures/dist/counter.wasm')
local session = wasm.open_session(module)

assert(wasm.session_call(session, 't-func') == 1)
local values = wasm.session_batch(session, {{'t-func'}, {'t-func'}})
assert(values[1] == 2 and values[2] == 3)
wasm.close_session(session)
wasm.drop(module)
```

A guest trap ends the session and invalidates its resources. Close the
handle and open a new session to continue. An argument error in a batch
leaves the session usable. The worker releases resources created for
results that Lua will never receive. Each destructor gets its own fuel
budget. If cleanup traps, the error includes both failures and the session
becomes unusable.

## Shared interpreter mode

Load a component with `interpreter = true` to share a single instance
across module IDs and Tarantool clients using the same canonical path.
Every client sees the same globals. A long call delays everyone else.

The [Python interpreter](../guests/python/interpreter/README.md) in this
repository exports `exec` and `call`. You can run this example without building
test components. The module helpers and the bound proxy use the same instance.

```lua
local wasm = require('wasm')
local python = wasm.load('guests/python/interpreter/adder.wasm', {
    interpreter = true,
    memory_limit = 512 * 1024 * 1024,
    max_instructions = 5 * 1000 * 1000 * 1000,
})

wasm.interpreter_exec(python, [[
counter = 0
def next_value():
    global counter
    counter += 1
    return counter
]])

assert(wasm.interpreter_call(python, 'next_value') == 1)
local bound = wasm.bind(python)
assert(bound.interpreter_call('next_value') == 2)
bound.interpreter_exec('counter = 10')
assert(wasm.interpreter_call(python, 'next_value') == 11)
wasm.drop(python)
```

`interpreter_call` encodes the arguments as a MessagePack array, calls
`call(func, args_msgpack)` and decodes the returned bytes. Use bound WIT
exports for resource handles. Proxies sharing the instance can exchange
these handles.

Another load with `interpreter = true` must supply the same configuration,
including the order of IP addresses and ports. An ordinary Python exception
preserves state. A Wasm trap, including fuel exhaustion, replaces the
instance and invalidates its resources. Dropping the last module ID closes
the worker, interrupts pending recovery and disables existing proxies.
Loading the path again starts a new interpreter.

Only execute trusted source. WASI inherits the host environment, standard
streams and network access by default. Review
[permissions and limits](lua_api.md#load-options) before running your application.

## Background commands

Use `wasm.run` for components that export `wasi:cli/run`. The command runs
on its own OS thread. [Install the test tools](developer_guide.md#running-tests)
and build this example with `just fixtures command-c`.
The [command](../test/fixtures/command/c/component.c) prints `2` and exits.

```lua
local wasm = require('wasm')
local module = wasm.load('target/test-fixtures/dist/command-c.wasm', {
    inherit_env = false,
})
local handle = wasm.run(module)
-- Other Tarantool work can run here.
assert(wasm.join(handle))
wasm.drop(module)
```

The calling fiber yields while the worker prepares the store and reads
redirected input. Once the worker publishes its cancellation handle,
`wasm.run` returns. Keep the handle to wait for completion with
`wasm.join(handle)` or request termination with `wasm.cancel(handle)`.
Garbage collection leaves a running command active.

Both operations normally wait for the worker and consume the handle.
If another fiber is already waiting, `wasm.cancel` requests cancellation
and returns `true` immediately. The original waiter receives the result
and consumes the handle. Concurrent joins and reuse of a consumed handle
raise a Lua error.

### Guest transactions

Only `wasm.run` and [`wasm.pipe.spawn`](pipes.md) allow the guest to begin a
Tarantool transaction. A dedicated Tarantool fiber executes the transaction's
host calls while the guest stays on its worker. **Memtx transactions that
access data require `memtx_use_mvcc_engine = true`** because the fiber yields
between calls. Guest exit, cancellation or a trap triggers rollback of an
unfinished transaction. See [transaction ownership](thread-safety.md#tx-thread-only-operations).

## Compilation cache

Load components before starting a transaction that cannot survive a fiber
yield. Even a cache hit for a regular `wasm.load` yields. A loader thread
processes regular files sequentially and compares their contents in chunks.
Separate threads read streams so a named pipe waiting for a writer cannot
block unrelated loads.

The runtime caches up to 32 compiled components and evicts the oldest entry
when full. A hit requires the same canonical path, fuel mode, precompiled
mode and exact bytes. The cached Wasmtime `InstancePre` also saves linker
work across calls, sessions, interpreters and commands.

Wasmtime's disk cache can save compilation across Tarantool restarts. If
initialization fails, the runtime logs a warning and continues with the
in-memory cache. Check [runtime metrics](runtime_metrics.md) to see cache
activity and compilation time.

### Precompiled components

To skip compilation at load time, precompile a component once and distribute
the resulting native artifact. **Only load trusted artifacts.** They contain
executable code specific to the platform, Wasmtime version and engine settings.
If you use fuel, set `max_instructions` in both calls.

```lua
local wasm = require('wasm')
local artifact = 'target/counter.cwasm'
wasm.precompile('target/test-fixtures/dist/counter.wasm', artifact)
local module = wasm.load(artifact, {precompiled = true})
assert(wasm.call(module, 't-func') == 1)
wasm.drop(module)
```

## Engine limits

Wasmtime maintains separate pools for regular and fuel-enabled components.
All execution modes using the same engine share its pools. Dropping a store
returns its slots. Pool exhaustion or a component exceeding a structural
limit causes instantiation to fail.

| Limit | 64-bit targets | 32-bit targets |
| --- | --- | --- |
| Slots per pool for component instances, core instances, memories, tables, async stacks and GC heaps | 1,000 | 100 |
| Metadata per component instance or core instance | 1 MiB | 1 MiB |
| Linear memories and tables per core module | 1 of each | 1 of each |
| Elements per table | 20,000 | 20,000 |
| Size per linear memory | 4 GiB | 10 MiB |

These bounds apply even when you omit `memory_limit`. A lower limit caps
committed memory for each linear memory and leaves the allocator's virtual
address reservation unchanged.

Components that import WASI HTTP `informational-outbound-responses` can load,
but calling `response-outparam.send-informational` traps in Wasmtime 51.0.1.
Send only the final HTTP response.

## Workers and shutdown

The first isolated call or batch starts 2 to 32 workers based on available
parallelism. Each worker reuses its OS thread and Tokio runtime and can
queue 32 jobs. A call skips workers already in its call chain and fails if
all eligible queues are full. While the Tarantool transaction (TX) thread
runs any guest's host call, even unrelated fibers need an idle worker for
isolated calls. This prevents deadlocks during callbacks and triggers.

Cancelling a fiber waiting for `open_session`, `bind` or a new interpreter
interrupts guest initialization at the next epoch checkpoint. Cancelling
the fiber during `wasm.run` startup also requests cancellation of the new
worker. Startup checks cover waiting for named pipe peers and reading input.
After startup, writes to redirected files can block.

Command cancellation aborts the Tokio task and advances the engine epoch
immediately, then every 2 ms while the task is active. The cancelled store
traps at its next checkpoint. Other stores renew their deadlines. Blocking
host calls, native code and OS scheduling can delay cancellation.

At [shutdown](thread-safety.md#shutdown), the runtime rejects new work and
queued jobs, interrupts both engines, drains remaining TX callbacks and
joins all workers.
