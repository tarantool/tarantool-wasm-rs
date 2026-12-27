# Developing the Tarantool Wasm runtime

## Build from source

On [Linux or macOS](platform-support.md), install Git, Rust 1.97 or newer
with Cargo, a C compiler, `pkg-config` and OpenSSL 3 development headers.
Install Tarantool to load the module and run the Lua tests.

Use `libssl-dev` on Debian 12 or Ubuntu 22.04 and `openssl@3` on macOS.
If Homebrew has multiple versions, run
`export OPENSSL_DIR="$(brew --prefix openssl@3)"` before building.
The [Python SSL port](../guests/python/ports/ssl/README.md#runtime-dependency)
uses the headers at build time and loads OpenSSL on the first SSL operation.

The default [`just` recipe](../justfile) initializes the WASI TLS submodule,
configures `wkg` to fetch `tarantool:tarantool` from GHCR, fetches WIT
dependencies into `wit/deps/` and builds the debug module. To keep the registry
settings separate from `~/.config/wasm-pkg/config.toml`, set `WKG_CONFIG_FILE`
to another path before running `just`.

```sh
git clone https://github.com/tarantool/tarantool-wasm-rs.git
cd tarantool-wasm-rs
cargo install just
just install-wkg
just
tarantool -e "assert(require('wasm').load)"
```

After changing Rust code, run `just build` for debug or `just build-release`
for release. Both recipes install the library in the repository so
`require('wasm')` works from its root.

| Platform | Cargo output under `target/debug/` or `target/release/` | Installed module |
| --- | --- | --- |
| Linux | `libtarantool_wasm_rs.so` | `.rocks/lib/tarantool/wasm.so` |
| macOS | `libtarantool_wasm_rs.dylib` | `.rocks/lib/tarantool/wasm.dylib` |

Use `just install-module debug` or `just install-module release` to switch
between existing builds. Rerun `just` after changing WIT dependencies.

## Running tests

Run the Rust unit tests from the repository root.

```sh
cargo test --locked --workspace --lib
```

The Lua suite builds guest components from source. Install Python 3.11 or
newer with `venv` and pip, Docker with Linux amd64 support and the Tarantool
CLI `tt` to install `luatest`. The first build downloads the guest toolchains.

```sh
cargo install wasm-tools --version 1.261.0 --locked
python3 -m venv target/fixtures-venv
. target/fixtures-venv/bin/activate
python3 -m pip install -r test/fixtures/requirements.txt
just install-luatest
```

Reactivate the virtual environment in each new shell. Rebuild the runtime
after editing Rust code because `just test` rebuilds only the test components.

| Command | Coverage |
| --- | --- |
| `just test` | Core Lua suite |
| `just test test/lualib/values_test.lua` | One test file |
| `TWR_TEST_ABI=1 just test` | Core suite plus value conversion and resource tests with Go, JavaScript and Python |

On macOS, run one test file at a time as in the
[macOS workflow](../.github/workflows/macos.yml). Unloading all fixtures
in a single process can hang.

See [Lua test components](../test/fixtures/README.md) to build individual
fixtures, add a guest or check WIT contracts without Docker.

## Before submitting changes

Run the tests and check Rust formatting and warnings. The
[lint workflow](../.github/workflows/lint.yml) also checks the runtime
with default features disabled.

```sh
cargo fmt --all -- --check
cargo clippy --locked --workspace --all-targets --all-features -- -D warnings
luacheck test
```

On Ubuntu, `lua-check` provides `luacheck`. Keep Lua test lines within 80
characters. Name files `<subject>_test.lua` under `test/bindings/` or
`test/lualib/` and use `t.group()` to derive the group name from the path.
Use `luatest.server` and `server:grep_log()` to check logs in the test's own
server.

## Finding the implementation

Start at [`src/lib.rs`](../src/lib.rs) to trace how Tarantool registers
the [Lua API](lua_api.md). Follow a call through the relevant layer below.

| Task | Start here |
| --- | --- |
| Handle Lua arguments, proxies and calls | [`src/lua/`](../src/lua/) |
| Change component loading, execution or shutdown | [`src/runtime/tarantool_wasm/`](../src/runtime/tarantool_wasm/) and [component execution](wasm_component.md) |
| Convert WIT and MessagePack values | [`convert.rs`](../src/runtime/convert.rs) and [type mapping](wit_to_lua_types.md) |
| Implement a host interface | [`wit/host.wit`](../wit/host.wit), [`wit/adder.wit`](../wit/adder.wit) and [`src/bindings/`](../src/bindings/) |
| Schedule Tarantool operations on the transaction thread | [`executor.rs`](../src/runtime/executor.rs), [`tx.rs`](../src/runtime/tx.rs) and [thread safety](thread-safety.md) |
| Instrument runtime behavior | [`metrics.rs`](../src/runtime/metrics.rs) and [runtime metrics](runtime_metrics.md) |
