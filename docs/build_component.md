# Build a component and call it from Lua

A WebAssembly Interface Types (WIT) file declares the functions a component
imports and exports. The Lua caller uses the exported names and types
regardless of the implementation language.

Build the [statistics library](#statistics-library) from the quick start
with JavaScript and npm, or try a [Python calculator](#python-calculator)
with a single export and no database dependencies. Both examples use
[tarawasm](https://github.com/mandesero/tarawasm) 0.5.0. Start each example
in its own empty directory.

## Statistics library

The component reads a tuple by ID from `samples` and uses
[`simple-statistics`](https://www.npmjs.com/package/simple-statistics) to
compute the median of its second field. The tuple stays inside Tarantool.
Only the ID and result pass between Lua and the component.

### Prepare the SDK

Select the JavaScript toolchain in tarawasm and install npm. Download
`tarantool-wasm-0.2.0-sdk.tar.gz` from the
[v0.2.0 release](https://github.com/tarantool/tarantool-wasm-rs/releases/tag/v0.2.0)
into the project directory. It contains the [JavaScript SDK](../guests/js/README.md)
and the WIT dependencies. Use the runtime from the same release.

```sh
tar -xzf tarantool-wasm-0.2.0-sdk.tar.gz
mkdir wit
cp -R tarantool-wasm-0.2.0-sdk/wit/js/deps wit/
```

For a runtime built from source, run `just js-sdk` in the same checkout.
Use its `guests/js/wit/deps` and `guests/js/dist/twr-js-sdk-0.2.0.tgz` in
place of the release files and set the WIT import below to
`tarantool:tarantool/guest@0.4.0`.

Save the following as `wit/stats.wit`. The `include` brings in Tarantool
operations. The `option` return type lets Lua receive `nil` if the tuple
is missing or its array is empty.

```wit
package example:stats@0.1.0;

world stats {
    include tarantool:tarantool/guest@0.3.0;
    export median: func(id: u32) -> option<f64>;
}
```

Generate the project and install the two libraries.

```sh
tarawasm init --lang js --wit ./wit --world stats .
tarawasm bind
npm install ./tarantool-wasm-0.2.0-sdk/packages/js/twr-js-sdk-0.2.0.tgz simple-statistics@7.8.8
```

### Implement the export

Replace the generated `main.js` with this code. The SDK returns tuples as
JavaScript arrays, so `row[1]` holds the measurements.

```javascript
import {box} from 'twr-js-sdk';
import {median as computeMedian} from 'simple-statistics';

export function median(id) {
    const row = box.space('samples').get(id);
    return row && row[1].length ? computeMedian(row[1]) : undefined;
}
```

Run `tarawasm build` to bundle the libraries into `dist/stats.wasm`.
The Tarantool host does not need Node.js or npm. Copy the component
into the directory containing the [native module](platform-support.md)
and [call it from Lua](../README.md#call-the-component-from-lua).

## Python calculator

Select the Python toolchain in tarawasm. Create `wit/calculator.wit`
with one function that takes two signed 32-bit integers and returns
their sum.

```wit
package example:calculator@0.1.0;

world calculator {
    export add: func(a: s32, b: s32) -> s32;
}
```

Initialize the project in the current directory and generate Python bindings.

```sh
tarawasm init --lang python --wit ./wit --world calculator .
tarawasm bind
```

### Implement and build

Replace the generated `main.py` with the implementation of the WIT export.

```python
import wit


@wit.guest
class Calculator(wit.WorldExports):
    def add(self, a: int, b: int) -> int:
        return a + b
```

Run `tarawasm build` in the project directory. The output is
`dist/calculator.wasm`.

### Call the export

Place `wasm.so` or `wasm.dylib` in the project directory and save the
following code as `demo.lua` there.

```lua
local wasm = require('wasm')
local module = wasm.load('dist/calculator.wasm')
print(wasm.call(module, 'add', 20, 22))
wasm.drop(module)
```

Run the script from that directory. It prints `42`.

```sh
LUA_CPATH='./?.so;./?.dylib;;' tarantool demo.lua
```

Each `wasm.call` starts a fresh instance. To keep state across calls, use
[a bound proxy or session](wasm_component.md#bound-exports).

To add database operations, follow the [Python SDK setup](../guests/python/sdk/README.md#component-setup)
and include the same Tarantool interfaces as the statistics example.
