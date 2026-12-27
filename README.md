# tarantool-wasm

Run Python, JavaScript, Go, Rust, C/C++ or C# (experimental) inside
Tarantool. Your code can use the database API directly to read and write
data, query indexes, advance sequences and inspect the current session.

The native `wasm` module embeds Wasmtime so you can call
[WebAssembly components](https://component-model.bytecodealliance.org/)
from Lua, regardless of the language they were written in.

## Quick start

### Write a component

This JavaScript component reads a tuple from the `samples` space by ID.
The second field holds an array of measurements. The component uses
`simple-statistics` to calculate their median.

```javascript
import {box} from 'twr-js-sdk';
import {median as computeMedian} from 'simple-statistics';

export function median(id) {
    const row = box.space('samples').get(id);
    return row && row[1].length ? computeMedian(row[1]) : undefined;
}
```

Follow the [component build guide](docs/build_component.md#statistics-library)
to package this `main.js` and its dependencies as `dist/stats.wasm`.

### Call the component from Lua

[Install the native module](docs/platform-support.md) for Tarantool 3.6 or
later in an empty directory. Copy `dist/stats.wasm` there and save the
following script as `demo.lua`. Lua writes the measurements to the space
and passes only the tuple ID to `median`.

```lua
box.cfg{}
local wasm = require('wasm')
local samples = box.schema.space.create('samples', {if_not_exists = true})
samples:create_index('primary', {if_not_exists = true})
samples:replace{1, {12, 7, 42, 9, 15}}

local stats = wasm.load('stats.wasm')
print(wasm.call(stats, 'median', 1))
wasm.drop(stats)
os.exit()
```

Run the script in that directory. It prints `12` and exits.

```sh
LUA_CPATH='./?.so;./?.dylib;;' tarantool demo.lua
```

Use trusted components. They inherit the process environment, standard
streams and network access by default. Review the
[permissions and limits](docs/lua_api.md#load-options) for your application.

## Next steps

Choose a [guest SDK](docs/README.md#guest-sdks) to build your own component
or [try a prebuilt component](docs/lua_callbacks.md#lua-registry-api)
that calls back into Lua.

[Documentation](docs/README.md) · [Lua API](docs/lua_api.md) ·
[Build from source](docs/developer_guide.md#build-from-source) ·
[Changelog](CHANGELOG.md)
