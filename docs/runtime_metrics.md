# Runtime metrics

`wasm.stats()` returns a process-wide snapshot. Calling it does not pause
workers, instantiate a component, or reset counters.

## Reading a snapshot

To measure average guest execution time, take two snapshots and divide
the change in total time by the number of calls during that interval.
This example uses the [calculator](build_component.md#python-calculator). In a busy server,
the interval includes calls from other fibers too.

```lua
local wasm = require('wasm')

local module = wasm.load('dist/calculator.wasm')
local before = wasm.stats()
assert(wasm.call(module, 'add', 20, 22) == 42)
local after = wasm.stats()
wasm.drop(module)

local calls = after.guest_execution.count -
              before.guest_execution.count
local elapsed_ns = after.guest_execution.total_ns -
                   before.guest_execution.total_ns

if calls > 0 then
    print(('average guest time: %.0f ns'):format(elapsed_ns / calls))
end
```

All counters and latency values are cumulative from the time the native
`wasm` module is loaded. Durations use nanoseconds. A duration group has
`count`, `total_ns` and `max_ns` fields. The runtime reads them independently,
so a concurrent call may finish between two reads.

## Snapshot schema

Each timing group below has the same three fields. For example,
`wasm.stats().guest_execution.max_ns` is the longest observed guest call.

| Timing group | What it measures |
| --- | --- |
| `compilation` | Compilation or native artifact deserialization and `instantiate_pre` preparation. Includes explicit precompilation. Cache hits add no sample. |
| `worker_start` | Dispatch to the start of a stateless job, including queue time. |
| `runtime_setup` | Creation of a Tokio runtime per stateless worker, session or shared interpreter. |
| `store_setup` | Wasmtime store setup for those workers. |
| `instantiation` | Instance creation, including command instances and pool slot initialization. Slot release is outside this measurement. |
| `argument_lowering` | Conversion of arguments to component values, including resource handles. |
| `guest_execution` | Execution of an exported function or `wasi:cli/run`. |
| `result_lifting` | Conversion of component results back to runtime values. |
| `worker_wait` | Dispatch to consumption of the worker result on the Tarantool thread. |
| `tx_wait` | Submission to the transaction thread until the closure starts. Direct execution on that thread adds no sample. |
| `lua_callback` | Registry lookup, MessagePack conversion, coroutine resumes and response encoding. |

**Do not add the timing groups together.** `worker_wait` overlaps queueing,
setup, instantiation, conversion and guest execution. In a stateless batch,
`worker_start` and `worker_wait` count one job. Store setup, instantiation,
conversion and guest execution count each call separately.

Persistent workers reuse their runtime, store and instance across calls.
`wasm.interpreter_call` passes MessagePack directly and skips the argument
and result conversion timers.

## Counters and gauges

`fuel.executions` counts guest calls for which fuel was enabled and readable
before and after execution. `fuel.consumed` is the sum of the before/after
fuel deltas, including calls that end in a trap.

`current.modules`, `current.sessions`, `current.runs`, and
`current.interpreters` are gauges read from the runtime registries. The run count
includes [pipe processes](pipes.md). A `wasm.run` entry stays registered
until the worker has finished and its handle has been consumed or collected.
Multiple module IDs sharing an interpreter count as one interpreter.

`cache.components` tracks prepared-component lookups and `cache.exports`
tracks WIT export lookups. Each has `hits` and `misses` counters. A source
change at the same path is a component cache miss.

`traps` and `conversion_errors` each have a `total` counter and a `by_kind`
table. For example, use `stats.traps.by_kind.out_of_fuel or 0` to count fuel
exhaustion errors.

Trap kinds include `out_of_fuel`, `interrupt`, `memory_out_of_bounds`,
`stack_overflow`, `unreachable`, `numeric`, `invalid_reference`,
`component_reentrancy`, `async_deadlock`, `host`, and `other`. Only observed
guest execution failures are classified. Conversion errors are grouped by
where they occurred (`arguments`, `results`, `resource_arguments`,
`resource_results`, `callback_request` or `callback_response`). A kind is
absent from `by_kind` until its first error.

`memory.current_bytes` is the sum of allowed linear-memory allocations owned
by active Wasmtime stores. Failed growth attempts are rolled back.
`memory.peak_bytes` is the largest observed process-wide current value and
does not decrease when a store is dropped. Both values cover WebAssembly
linear memory only. They exclude native code, runtime bookkeeping, tables,
virtual address reservations and pages retained by idle allocator slots.
Measure process RSS separately.
