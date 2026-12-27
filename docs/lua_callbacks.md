# Call Lua from a component

Register a Lua function by name so guest code can call it without leaving
the Tarantool process. The function runs on Tarantool's transaction (TX)
thread. Each call passes one MessagePack value and returns one value.

## Lua registry API

To try a callback without building a component, put the
[native library](platform-support.md) and the prebuilt
[Python interpreter](../guests/python/interpreter/adder.wasm) in an empty
directory. Keep the name `adder.wasm` and save this script as `demo.lua`.

This script registers a Lua callback, calls it from Python and checks the
result in Lua. The [Python SDK](../guests/python/sdk/README.md#lua-callbacks)
handles MessagePack encoding and releases the handler when the `with`
block ends.

```lua
local wasm = require('wasm')
local python = wasm.load('adder.wasm', {interpreter = true})
wasm.register_callback('normalize-user', function(user)
    return {id = user.id, name = string.upper(user.name)}
end, {timeout_ms = 100})

wasm.interpreter_exec(python, [[
from twr_python_sdk import tarantool as box

def normalize(user):
    with box.lua_callback("normalize-user") as handler:
        return handler(user)
]])

local user = wasm.interpreter_call(python, 'normalize', {id = 1, name = 'alice'})
assert(user.name == 'ALICE')
wasm.unregister_callback('normalize-user')
wasm.drop(python)
```

Run the script from that directory. It exits silently when the assertion
passes. Use trusted code because [interpreter mode](wasm_component.md#shared-interpreter-mode)
shares globals across callers.

```sh
LUA_CPATH='./?.so;./?.dylib;;' tarantool demo.lua
```

Registering the same name replaces the closure. Existing handlers resolve
the new closure on their next call. Set `timeout_ms` to a positive integer
to limit each invocation. By default there is no timeout.

`wasm.unregister_callback(name)` returns whether an entry existed.
Open handlers survive removal, but calls fail with `is not registered`
until the name is registered again. Releasing a handler leaves the Lua
registration intact.

## WIT contract

For a [custom component](build_component.md), import
`docs:adder/lua-callback@0.1.3` in the WIT world. The
[host contract](../wit/host.wit) defines a handler resource that stores
a name. The Lua closure stays in Tarantool's registry.

```wit
interface lua-callback {
  resource handler {
    call: func(payload: list<u8>) -> result<list<u8>, string>;
  }

  open: func(name: string) -> result<handler, string>;
}
```

`open` creates a resource without requiring the Lua closure to be registered
yet. This permits a long-lived component to prepare its handler resources
before Tarantool installs or replaces the corresponding functions. An empty
name and resource-table failures are returned through the WIT `result`.

See the [Python guest](../test/fixtures/callback/python/main.py) for an
example that opens, calls and releases a handler using generated bindings.

## Instance and registry lifetimes

Resource handles are local to a Wasmtime `Store` and cannot cross component
instances. Two components can call the same Lua closure by opening
separate handlers with the same name. Both resolve the same registry entry.

```text
component A / handler("normalize-user") ─┐
                                        ├─ Lua registry entry ─ closure
component B / handler("normalize-user") ─┘
```

Sessions and shared interpreters can retain handler resources alongside their
other guest state. A one-shot `wasm.call` can create and use a resource during
that invocation, but the instance and resource disappear when the call
returns. A long-running `wasm.run` component can open resources from its event
loop and observes later registrations and replacements through the same
lookup-on-call behavior.

## Execution flow

Opening and dropping a handler only mutate the worker's Wasmtime resource
table. Calling it resolves the resource to a name, forwards owned bytes to the
Tarantool TX thread, and accesses Lua there.

```mermaid
sequenceDiagram
    participant Guest as Guest component
    participant Store as Wasmtime Store
    participant TX as Tarantool TX thread
    participant Lua as Lua registry and closure

    Guest->>Store: lua-callback.open(name)
    Store-->>Guest: handler resource
    Guest->>Store: handler.call(MessagePack input)
    Store->>Store: resolve resource to callback name
    Store->>TX: Dispatch callback to the selected TX fiber
    TX->>Lua: lookup current closure and invoke
    Lua->>Lua: resume coroutine until final return
    Lua-->>TX: Lua result
    TX-->>Store: MessagePack result or error
    Store-->>Guest: WIT result
    Guest->>Store: drop handler
```

Registration, replacement, and removal run on the TX thread. Each invocation
looks up the current registration before running. When a callback yields,
another callback can run on its own TX fiber and Lua stack.

## Yielding and cancellation

Each invocation runs on a private Lua stack on the selected Tarantool fiber.
When the guest has an open transaction, the callback runs on the transaction's
owner fiber, so its database operations participate in the same transaction.
`coroutine.yield()` suspends the callback coroutine, and the runtime resumes it
with no arguments until it returns its final value. The guest receives the
final value.

`fiber.yield()` and `fiber.sleep()` suspend the Tarantool fiber that executes
the TX callback. Other Tarantool fibers continue to run while the Wasm worker
waits for the handler result. This preserves the Lua fiber stack and resumes
the same callback after the yield.

The runtime checks `timeout_ms`, shutdown state, and guest-call cancellation
after every coroutine resume and from a Lua instruction hook. The hook
interrupts CPU-bound Lua code, including an infinite loop. Cancellation is
cooperative. During a native call or a long `fiber.sleep()`, checks resume
only when control returns to Lua.

## Reentrant component calls

A callback may call a different idle component instance. The runtime carries
the active instance chain through nested calls and associates it with the
current Tarantool fiber. Calling an instance already present in that chain
returns `reentrant WASM call rejected` before a command is queued.

This rejects direct recursion such as `A -> Lua -> A` and cycles such as
`A -> Lua -> B -> Lua -> A`. A callback also cannot wait for a worker that
is waiting for another callback. This prevents two independent callbacks
from blocking each other during `close_session`, `drop`, and `join`. The
same check precedes cancellation in `wasm.cancel` and `process:close()`,
which also wait for the worker to finish. Pipe reads and writes can proceed
when the buffer allows immediate progress. The runtime rejects a callback
that would have to wait for its own guest to read or write.
Top-level calls from other fibers can still queue work for a busy session
or interpreter. During a callback, stateless `wasm.call` and `wasm.batch`
require an idle worker, even when a child fiber submits the call. If the
pool has no idle workers, the call fails immediately.

## Execution constraints

Handler calls remain synchronous from the guest's perspective. A callback
without `timeout_ms` can wait indefinitely, and slow Lua or native work still
delays the waiting guest. The timeout measures wall-clock time but is enforced
at cooperative boundaries. It cannot preempt arbitrary native code.

Callback names share one process-wide namespace. Any component linked
to this interface can open any non-empty name. Treat all registered
callbacks as accessible to every such component.

See the [callback tests](../test/bindings/lua_callback_test.lua) for
examples of replacement, invalid payloads, timeouts and reentrant calls.
