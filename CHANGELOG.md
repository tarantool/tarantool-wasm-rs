# Changelog

## Unreleased

### Compatibility

The runtime and SDKs now use `tarantool:tarantool@0.4.0`. Components that
import version 0.3.0 of these interfaces no longer load. Update their WIT
imports and rebuild them with the matching SDK.

`wasm.load` yields even on cache hits. Load components before starting a
transaction that cannot survive a yield. On macOS, `wasm.load` now
rejects component file paths ending in `/` or `/.`.

Calls reject integers outside the declared WIT range. Session calls now
reject unexpected payloads for unit variants. Pass `{none = true}` for a
case named `none`. Lua receives integers of magnitude `2^53` or greater
as LuaJIT cdata, even inside tables.

During host calls on the TX thread, `wasm.call` and `wasm.batch` fail
immediately in any fiber if all workers are busy.

If another fiber is waiting in `wasm.join`, `wasm.cancel` returns `true`
immediately and leaves the result to that fiber.

The bindings reject the reserved MessagePack marker `0xc1`. Lua callbacks
require exactly one MessagePack value. `msgpack.to-json` rejects NaN and
infinities instead of converting them to `null`.

Database operations now reject malformed decimal, UUID and datetime
extensions in MessagePack input. Encode UUIDs with `fixext16`.

Tuple validation, comparison and key extraction reject multikey paths.
Comparisons also reject incompatible tuples and array or map key parts.
`box-tuple.compare` traps on these errors.

When generating guest bindings from the repository's `wit/` directory,
select the `adder` world explicitly. The package now also contains
`host-bindings`. The `adder` world now imports `wasi:clocks/timezone`
through `wasi:cli/command`.

### New features

`index.get-bytes` reads and copies a tuple in one TX job. The Python and
JavaScript SDKs use it for `get`. The Go SDK uses it for `Index.Get` and
`Space.Get`. Go tests that inject a `bindings.Caller` should handle
`index.GetBytes` and return the encoded row or `nil` for a missing key.

`index.get-many-bytes` reads up to 32 keys from one index in a single
TX job. Python exposes `get_many` and JavaScript exposes `getMany` on
spaces and indexes. Results preserve input order, misses and duplicates.

`wasm.compose(components[, opts])` links independently built Wasm
components by WIT interface and returns a module exposing the exports
of the `root` node.

Components can import `wasi:clocks/timezone`. Guests see UTC regardless
of the server's local time zone.

### Fixes

`wasm.load` now accepts components that import the WASI HTTP
`send-informational` method. Calling it still traps in Wasmtime 51.0.1.

`wasm.load` now reports errors when Wasmtime fails to register host
interfaces.

Concurrent loads with `interpreter = true` respect request order and
share one instance per canonical path. Equivalent IPv6 spellings in
`allowed_ips` now match across loads.

`wasm.drop` no longer leaks sessions opened concurrently or hangs when
another fiber calls a saved interpreter proxy. Dropping the last handle
interrupts interpreter recovery.

Concurrent session and interpreter starts return results to the right
fiber. Lua callbacks reject waits that could deadlock.

On argument errors, `wasm.session_batch` consumes only resources already
transferred to the guest. Each resource destructor gets its own
instruction budget.

Interpreter recovery invalidates old resource handles. After a session
closes or traps, `is_alive()` and `drop()` return `false` for its
resources.

Cancelling a fiber skips queued `wasm.call` jobs and remaining
`wasm.batch` items. Cancellation also interrupts session and interpreter
initialization.

`wasm.run` and `wasm.pipe.spawn` yield during startup. Cancelling the
waiting fiber requests cancellation of the command.
`wasm.stats().current.runs` stops counting detached commands when they
finish.

Writes to guest stdin now report a closed pipe after the guest exits.
`read_any` can drain one stream while another fiber reads the other.
Named pipes no longer block unrelated component loads.

`wasm.call` and `wasm.bind` resolve nested exports such as
`outer/inner::get`. `wasm.exports` and `wasm.bind` now expose interfaces
such as `wasimath`.

Index iterators now report read errors instead of silently ending a scan.

`box-tuple.new` returns a Tarantool error if tuple creation fails.

Guests now receive the original Tarantool error type in `error-type`.

Cancelling a database call no longer leaks or prematurely releases
tuples, tuple formats or key definitions.

Fixed a possible crash when cancelling a guest during an index or tuple
iterator operation.

### Performance

Wasmtime engines initialize on demand. Stateless workers start in
parallel.

Repeated loads reuse the cache comparison buffer and default settings.
On Linux, the loader avoids a redundant open for symlinks. `wasm.bind`
skips formatting export signatures.

`wasm.drop` uses less memory when closing sessions and skips task
allocation when no workers need to stop. Uncontended pipe operations
avoid allocating fiber channels.

## 0.2.0

### Compatibility

The runtime and SDKs now use `tarantool:tarantool@0.3.0`. Components that
import version 0.2.0 of these interfaces no longer load.

The Python SDK now uses componentize-py 0.26.0 with CPython 3.15.2.
The toolchain maps socket errors correctly, so the SDK no longer exports
`twr_python_sdk.patch_socket_errors`.

Building the native runtime requires Rust 1.97 or later.

### New features

Guests can look up sequences by name, read their metadata, and find the
sequence attached to a space's primary index.

JavaScript components can open TCP connections via `node:net` and WASI
sockets, subject to the host's network permissions.

### Fixes

Concurrent `wasm.bind` calls now return results to the correct caller.
Lua callbacks can yield concurrently. Calls that reenter an active
instance in the same call chain now fail instead of deadlocking.

Fixed spurious DNS timeouts after component calls. If a fiber is cancelled
during `wasm.join`, another fiber can retry the call.

Pipe operations now respect timeouts while waiting for a stream.
Buffered stdout and stderr remain readable after `join` until `close`.
