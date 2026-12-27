# Stream data to and from a WASI command

Use `wasm.pipe.spawn` when Lua needs to write to a command's stdin or read
its stdout and stderr. Each call starts a fresh `wasi:cli/run` instance
with three bounded binary queues. For a command that only needs a
completion result, use [wasm.run](wasm_component.md#background-commands).

## Send a request and drain both outputs

After [setting up the tests](developer_guide.md#running-tests), run
`just fixtures command-c` in the repository root. The
[example command](../test/fixtures/command/c/component.c) echoes stdin
to both outputs when the two environment variables below are set.

```lua
local wasm = require('wasm')
local module = wasm.load('target/test-fixtures/dist/command-c.wasm', {
    inherit_env = false,
    env = {PIPE_ECHO = '1', PIPE_STDERR = '1'},
})
local process = wasm.pipe.spawn(module, nil, {capacity = 64 * 1024})
local request = 'left\0right'
local output = {stdout = {}, stderr = {}}
local opts = {timeout_ms = 5000}

process:write(request, opts)
process:close_stdin()
while true do
    local stream, data, eof = process:read_any(opts)
    if stream == nil then
        assert(eof)
        break
    end
    table.insert(output[stream], data)
end

process:join(opts)
process:close(opts)
wasm.drop(module)
assert(table.concat(output.stdout) == request)
assert(table.concat(output.stderr) == request)
```

Close stdin when the request is complete so the guest can see EOF.
**Drain both outputs before joining.** A guest blocked on a full output
queue cannot exit. For a long exchange, read concurrently with writes
so neither side waits for the other to free space.

## Configure the process

`wasm.pipe.spawn(module[, opts[, pipe_opts]])` yields during startup.
Cancelling the waiting fiber requests cancellation of the new worker.
Pass `nil` for `opts` to keep the [load configuration](lua_api.md#load-options).
Pipes replace the configured standard streams. A replacement configuration
must omit `stdin`, `stdout`, `stderr` and the corresponding `inherit_*` fields.

`pipe_opts.capacity` sets the size of each queue in bytes. It defaults to
64 KiB and accepts 1 byte through 16 MiB. Each guest output handle can
also buffer up to 8 KiB for WASI write permits.

## Process methods

Methods that wait accept an optional table with a positive `timeout_ms`.
A timeout raises a Lua error. Reads return arbitrary chunks, so buffer
them according to your protocol. The optional `max_bytes` read limit
has the same default and range as `capacity`.

| Method | Behavior |
| --- | --- |
| `process:write(data[, opts])` | Enqueue one string of at most `capacity` bytes atomically. A timeout accepts zero bytes. |
| `process:close_stdin()` | Signal EOF after the guest drains the input. |
| `process:read([opts])` | Return `data, eof` for `opts.stream` (`'stdout'` by default or `'stderr'`). |
| `process:read_any([opts])` | Return `stream, data, eof`. A nil stream means both outputs reached EOF. |
| `process:is_alive()` | Check whether the command is still active. |
| `process:join([opts])` | Wait for the result. Leave stdin open and buffered output readable. |
| `process:cancel()` | Request termination, close stdin and preserve queued output. |
| `process:close([opts])` | Cancel, wait for completion and release the endpoints, discarding unread output. |

Each output reports EOF only after its queue drains. While another fiber
waits on one stream, `read_any` can still read the other.

## Cancellation and cleanup

A timed-out join can be retried. Repeated joins preserve the result.
A join raises `canceled` if cancellation won the race with completion.
A guest failure remains a guest error. Use `join` to check the result
before `close`. Garbage collection requests cleanup without waiting.

[Command cancellation](wasm_component.md#workers-and-shutdown) interrupts
CPU-bound Wasm at epoch checkpoints. Other commands and sessions continue.
A blocking host call, native code or OS scheduling can delay termination.
Use a separate process watchdog if you need a strict deadline.

The worker drops its store and transaction owner handle before publishing
completion. The owner fiber then rolls back any unfinished
[guest transaction](wasm_component.md#guest-transactions) on Tarantool's
transaction thread.
