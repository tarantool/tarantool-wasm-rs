# tarantool-wasm documentation

The [quick start](../README.md#quick-start) calls a statistics library
from Lua. [Build the component](build_component.md#statistics-library)
or [run a prebuilt component](lua_callbacks.md#lua-registry-api) with
only Tarantool and the native module.

## Using the runtime

| I want to… | Guide |
| --- | --- |
| Install the native library or check system requirements | [Platforms and installation](platform-support.md) |
| Choose between isolated calls, sessions, interpreters and commands | [Component execution](wasm_component.md) |
| Look up a function, restrict access or limit memory and fuel | [Lua API and configuration](lua_api.md) |
| Pass records, handle errors or work with resource handles | [WIT types in Lua](wit_to_lua_types.md) |
| Call a Lua function from guest code | [Lua callbacks](lua_callbacks.md) |
| Connect components written and built separately | [Component composition](composition.md) |
| Stream binary data to and from a command | [Standard I/O pipes](pipes.md) |
| Measure latency, cache hits, traps and memory use | [Runtime metrics](runtime_metrics.md) |

## Guest SDKs

A guest is the code running inside a WebAssembly component. These SDKs
wrap the [Tarantool interfaces](https://github.com/mandesero/tarantool-wit)
(`tarantool:tarantool@0.4.0`) and support Tarantool MessagePack types.
Use the SDK archive from the [release](https://github.com/tarantool/tarantool-wasm-rs/releases/latest)
or build a package from the repository root with `just` and `wkg`.

| SDK | Language features | Build package |
| --- | --- | --- |
| [Python](../guests/python/README.md) | [Database API](../guests/python/sdk/README.md), standard library ports and SSL | `just python-sdk` |
| [JavaScript](../guests/js/README.md) | Lua callbacks and TypeScript declarations | `just js-sdk` |
| [Go](../guests/go/README.md) | Lua callbacks and WASI networking for TinyGo | `just go-sdk` |
| [Rust](../guests/rust/README.md) | Serde, owned tuples and streaming scans | `just rust-sdk` |
| [C#](../guests/csharp/README.md) (experimental) | Synchronous database API and owned tuples | `just csharp-sdk` |

Each SDK guide covers its toolchain and tests. C# requires a Linux amd64
build environment. For C/C++, generate bindings from WIT with
[tarawasm](https://github.com/mandesero/tarawasm).

## Developing the runtime

The [developer guide](developer_guide.md) covers the source build, tests
and repository layout. Read the [thread-safety rules](thread-safety.md)
before changing how workers access Tarantool. Check the
[changelog](../CHANGELOG.md) for differences between this branch and releases.
