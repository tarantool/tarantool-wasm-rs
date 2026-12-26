# Mapping WIT Types to Lua

This document describes how WIT interface types are mapped to Lua values when using `wasm` library.

Reference: [WIT Type System Specification](https://component-model.bytecodealliance.org/design/wit.html)

| WIT Type                  | Lua Representation             | Notes                                          |
| ------------------------- | -------------------------------| ---------------------------------------------- |
| `bool`                    | `true` / `false`               | Boolean literal                                |
| `s8`, `s16`, `s32`, `u8`, `u16`, `u32` | `number` | Exact integers |
| `s64`, `u64` | `number` or LuaJIT integer cdata | See [Integer ranges](#integer-ranges) |
| `f32`, `f64`              | `number`                       | Floating point values                          |
| `char`                    | `string` (1-character)         | UTF-8 single character                         |
| `string`                  | `string`                       | UTF-8 string                                   |
| `list`                    | `table` (array)                | Homogeneous list                               |
| `option`                  | `T` or `nil`                   | `nil` represents `none`                        |
| `result`                  | `{true, ok}` or `{false, err}` | Errors may raise exceptions depending on guest |
| `tuple`                   | `table` (array)                | Fixed-length array                             |
| `record`                  | `table` (map)                  | Key-value table                                |
| `variant`                 | `table` (single key-value)     | E.g., `{ some = 42 }`                          |
| `enum`                    | `string`                       | One of the enum names                          |
| `flags`                   | `table` (array of strings)     | E.g., `{ "get", "put" }`                       |
| `own<resource>`           | `wasm.resource` userdata       | Owned handle; may be consumed or explicitly dropped |
| `borrow<resource>`        | `wasm.resource` userdata       | Borrowed for the duration of a session call    |

---

## Examples

All examples demonstrate arguments to WIT functions defined in the component.

### Type: `bool`

```wit
t-bool: func(x: bool);
```

```lua
component:t_bool(true)
component:t_bool(false)
-- Any non-boolean input (including strings, numbers, etc.) is interpreted as `false`.
-- Only `true` is preserved as `true`; all other values convert to `false`.
component:t_bool(-3)      -- `x` interpreted as false
component:t_bool("yes")   -- `x` interpreted as false
```

### Integer ranges

The host checks signed and unsigned integer arguments against the range of
the declared WIT type before calling the guest. For example, passing `256`
to a `u8` parameter raises an error. The same check applies to integers
inside lists, records, and other compound values.

The host returns integers from `-(2^53 - 1)` through `2^53 - 1` as Lua
numbers. Outside this range it returns LuaJIT cdata to preserve all bits.
Negative values use `int64_t` and positive values use `uint64_t`. Pass large
arguments as cdata too, for example `9007199254740993ULL`. A Lua number may
already have lost precision before the call.

### Types: `s8`, `s16`, `s32`, `s64`

```wit
t-s8: func(x: s8);
t-s16: func(x: s16);
t-s32: func(x: s32);
t-s64: func(x: s64);
```

```lua
component:t_s8(-128)
component:t_s16(-12345)
component:t_s32(-100000)
component:t_s64(-123456789012345)
```

> JS components may not support precise `s64`/`u64` round-tripping due to `Number` limitations.

### Type: `u8`, `u16`, `u32`, `u64`

```wit
t-u8: func(x: u8);
t-u16: func(x: u16);
t-u32: func(x: u32);
t-u64: func(x: u64);
```

```lua
component:t_u8(255)
component:t_u16(65535)
component:t_u32(4294967295)
component:t_u64(123456789012345)
component:t_u64(require('ffi').cast('uint64_t', -1)) -- u64::MAX
```

### Type: `f32`, `f64`

```wit
t-f32: func(x: f32);
t-f64: func(x: f64);
```

```lua
component:t_f32(3.14)
component:t_f64(2.718281828459045)
```

### Type: `char`

```wit
t-char: func(x: char);
```

```lua
component:t_char("a")
component:t_char("z")
```

### Type: `string`

```wit
t-string: func(x: string);
```

```lua
component:t_string("hello")
component:t_string("Lua + WASM")
```

### Type: `list<T>`

```wit
t-list: func(x: list<string>);
```

```lua
component:t_list({})
component:t_list({"a", "b", "c"})
```

### Type: `option<T>`

```wit
t-option: func(x: option<u8>);
```

```lua
-- Some guest languages (like C) may return 0 to represent None/nil.
component:t_option(nil)
component:t_option(42)
```

### Type: `result<T, E>`

```wit
t-result: func() -> result<u8, string>;
```

```lua
local ok, res = unpack(component:t_result())
if ok then
  -- res has type u8
  print("Success:", res)
else
  -- res has type string
  print("Error:", res)
end
```

> `wasm.call` supports `result<T, E>` only as a return type.
> `wasm.session_call` also accepts it as an argument. Pass `{true, value}`
> for the success case or `{false, err}` for the error case.

> **Notes**:
> Also it's important to understand that the behavior of `result<T, E>` in WebAssembly
> components can vary significantly depending on the source language used to implement the component.
> Some languages raise exceptions natively (like Python), while others return errors as structured
> values (like C). This affects how the Tarantool host receives and handles these results.
> Always use `pcall(m:t_result(...))` or wrap calls in a helper if you're unsure whether the component
> may raise exceptions. Use direct pattern matching only when you're confident the backend uses safe
> return-based error handling.

### Type: `tuple<T1, T2, ...>`

```wit
t-tuple: func(x: tuple<bool, string>) -> tuple<bool, string>;
```

```lua
component:t_tuple({true, "abc"})
```

### Type: `record`

```wit
record r {
  x: u32,
  y: string,
}

t-record: func(x: r);
```

```lua
component:t_record({x = 1, y = "value"})
```

### Type: `variant`

```wit
variant v {
  none,
  any(bool),
  restricted(list<string>),
}

t-variant: func(x: v);
```

```lua
component:t_variant({none = true})
component:t_variant({any = true})
component:t_variant({restricted = {"a", "b"}})
```

For a payload-less case, pass `{ none = true }`. Both `wasm.call` and
`wasm.session_call` reject payloads such as `{ none = 42 }`. The current return
conversion produces an empty table (`{}`), because Lua tables cannot retain a
key whose value is `nil`.

### Type: `enum`

```wit
enum e {
  red,
  green,
  blue,
}

t-enum: func(x: e);
```

```lua
component:t_enum("red")
component:t_enum("blue")
```

### Type: `flags`

```wit
flags f {
  read,
  write,
  execute,
}

t-flags: func(x: f) -> f;
```

```lua
component:t_flags({})
component:t_flags({"read", "execute"})
```

### Resources

WIT resources require a persistent component instance. For a regular module,
`wasm.bind(module)` opens and owns a session automatically. For a module
loaded with `interpreter = true`, it routes calls to the existing shared
interpreter instance. The explicit `open_session`, `session_call`, and
`session_batch` APIs use the same resource representation. The one-shot
`call` and `batch` APIs do not support resource handles.

```wit
resource counter {
  constructor(initial: u32);
  get: func() -> u32;
  add: func(delta: u32) -> u32;
  sum: static func(first: borrow<counter>, second: borrow<counter>) -> u32;
}

consume: func(value: counter) -> u32;
```

```lua
local module = wasm.load('./counters.wasm')
local component = wasm.bind(module)
local counters = component['example:counters/api@0.1.0']

local first = counters.counter.new(20)
local second = counters.counter.new(22)

assert(first:get() == 20)
assert(first:add(2) == 22)
assert(counters.counter.sum(first, second) == 44)

-- `consume` takes own<counter>; `first` is invalid after this call.
assert(counters.consume(first) == 22)

-- Explicit cleanup is deterministic. Remaining live resources are also
-- released when their component instance closes.
second:drop()
wasm.drop(module)
```

The userdata methods `type()` and `owned()` expose local handle metadata.
`is_alive()` checks ownership and whether the instance is still available.
`drop()` returns `true` when it releases a live handle. Both methods return
`false` after explicit release, ownership transfer, session close or a session
trap. A shared interpreter invalidates its handles on a trap or when its last
module identifier is dropped. Lua garbage collection schedules a fallback drop.
Call `drop()` explicitly when release timing matters.

Resources are instance-affine. Passing a handle to a function bound to another
component instance raises an error before entering the component. Proxies for
module identifiers that share one interpreter instance may exchange handles.
Passing a handle as `own<T>` transfers ownership to the guest; a subsequent
use reports that the resource is no longer available. `borrow<T>` calls leave
the handle in the instance resource table. Reinstantiating an interpreter
after a WASM trap invalidates all handles from the previous instance.

Resources may appear inside lists, maps, options, tuples, records, variants,
and results. The conversion walks those values recursively and preserves the
same instance and ownership checks for nested handles.

Imported host resources, including Tarantool iterators and WASI resources,
continue to use Wasmtime's host resource table. Their TX-thread constraints are
described in [thread-safety.md](thread-safety.md).

See: [WIT Spec - Resource](https://component-model.bytecodealliance.org/design/wit.html#resources)
