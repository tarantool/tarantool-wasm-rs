# Mapping WIT types to Lua

The [Lua API](lua_api.md) converts arguments and results according to
the component's [WIT interface](https://component-model.bytecodealliance.org/design/wit.html).
Use `wasm.exports(module)` to look up the parameter and result types.
Bound proxies preserve WIT names, so call a function named `t-bool`
with `component['t-bool'](true)`.

| WIT type | Lua value | Example or constraint |
| --- | --- | --- |
| `bool` | Boolean | Only `true` becomes true. Non-boolean inputs convert to false. |
| `s8`, `s16`, `s32`, `u8`, `u16`, `u32` | Integer-valued number | Must fit the declared type |
| `s64`, `u64` | Number or LuaJIT integer cdata | See [integer ranges](#integer-ranges) |
| `f32`, `f64` | Number | `3.14` |
| `char` | One Unicode scalar value in a UTF-8 string | `'λ'` |
| `string` | UTF-8 string | `'samples'` |
| `list<T>` | Array | `{'a', 'b'}` |
| `tuple<T, U>` | Array with the declared length and element order | `{true, 'a'}` |
| `record` | Table keyed by field name | `{x = 1, y = 'a'}`. Optional fields can be omitted. |
| `option<T>` | Value of type `T` or `nil` | `nil` represents absence. Zero is a value. |
| `result<T, E>` | Status and payload | `{true, value}` or `{false, err}` |
| `variant` | Table keyed by case name | `{restricted = {'a', 'b'}}` |
| `enum` | Case name | `'navy-blue'` |
| `flags` | Array of names | `{'get', 'put'}` |
| `own<T>`, `borrow<T>` | [Resource userdata](#resources) | Requires a persistent instance |

## Integer ranges

The range checks and large integer handling below are
[changes since v0.2.0](../CHANGELOG.md#unreleased). Use a
[source build](developer_guide.md#build-from-source) for these examples.

The host checks each integer against its WIT type, including inside nested
values. Passing `256` to a `u8` parameter raises an error before the guest runs.

Lua receives integers from `-(2^53 - 1)` through `2^53 - 1` as numbers. Larger
magnitudes use `int64_t` for negative values and `uint64_t` for positive ones.
Pass large arguments as cdata too, for example `9007199254740993ULL`.
A Lua number or a JavaScript `Number` can already have lost precision.

## Results and variants

A WIT error result is a normal return value. A conversion error or a trap
raises a Lua error. Use `pcall` to handle these separately. This example
uses the [values component](../test/fixtures/values/world.wit). After
[setting up the tests](developer_guide.md#running-tests), run
`just fixtures values-c` from the repository root.

```lua
local wasm = require('wasm')
local module = wasm.load('target/test-fixtures/dist/values-c.wasm')
local ok, result = pcall(wasm.call, module, 't-result', false)
assert(ok and result[1] == false and result[2] == 'error')

local valid, err = pcall(wasm.call, module, 't-u8', 256)
assert(not valid and tostring(err):find('out of range'))
wasm.drop(module)
```

For a `result` argument, use a [session](wasm_component.md#explicit-sessions)
or a bound proxy. Isolated calls and batches can only return results of
this type.

For a variant case without a payload, pass `{none = true}` if the case
is named `none`. Both isolated and session calls reject `{none = 42}`.
On return, the current conversion produces `{}` because Lua removes
table entries whose value is `nil`. The case name is lost.

## Resources

A resource belongs to the instance that created it. Use
[`wasm.bind`](wasm_component.md#bound-exports) or an explicit session
to keep the instance alive. Isolated calls and batches cannot exchange
resource handles.

Build the [counter component](../test/fixtures/resources/world.wit)
with `just fixtures resources-python`. Constructors and static functions
are grouped under the resource name. Call methods on the handle with
Lua's `:` syntax.

```lua
local wasm = require('wasm')
local module = wasm.load('target/test-fixtures/dist/resources-python.wasm')
local component = wasm.bind(module)
local counters = component['test:resources/counters@0.1.0']

local first = counters.counter.new(20)
local second = counters.counter.new(22)
assert(first:add(2) == 22)
assert(counters.counter.sum(first, second) == 44)
assert(counters.consume(first) == 22)
assert(not first:is_alive())
assert(second:drop())
wasm.drop(module)
```

`sum` borrows both handles (`borrow<counter>`), so both remain usable.
`consume` takes ownership (`own<counter>`), invalidating the first handle.
The same rules apply inside compound values. Proxies backed by the same
[shared interpreter](wasm_component.md#shared-interpreter-mode) can
exchange handles. Passing a handle to another instance raises an error.

`handle:type()` and `handle:owned()` report local handle metadata.
`handle:is_alive()` checks ownership and instance availability.
`handle:drop()` returns `true` when it releases a live resource. Both
`is_alive()` and `drop()` return `false` after release, ownership transfer,
session closure or a trap. Use explicit cleanup when timing matters.
Lua garbage collection schedules a fallback drop.

Host resources such as Tarantool iterators follow the
[transaction thread rules](thread-safety.md).
