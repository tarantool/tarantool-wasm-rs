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

The default [`just` recipe](../justfile) initializes the Tarantool WIT and
WASI TLS submodules, prepares `wit/deps/` and builds the debug module.
[`wkg.toml`](../wkg.toml) points to both source directories. The remaining
WASI packages come from the registry with digests pinned in `wkg.lock`.
Set `WKG_CONFIG_FILE` before running `just` to use a separate configuration
file instead of `~/.config/wasm-pkg/config.toml`.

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

## Developing Tarantool interfaces

Start a branch in the submodule and edit `third-party/tarantool-wit/wit/`.
The first checkout uses the commit recorded in this repository. Subsequent
builds keep the selected branch and read uncommitted edits.

```sh
just wit-fetch
git -C third-party/tarantool-wit switch -c new-interface
```

For a new import in the `guest` world, bump the WIT package minor version
once per development cycle, for example from `0.3.0` to `0.4.0`. Set `@since`
on new declarations to the new version and keep existing annotations.
Update the imports in [the host world](../wit/host.wit), fixtures and SDKs
adopting the change. After implementing the host bindings,
run `just` and `python3 test/fixtures/build.py --check-wit`. Use `just wit-fetch`
to refresh the prepared files without compiling Rust.

SDK builds use Python 3 to select the dependency. For example, `just sdk-wit js`
prepares JavaScript WIT only and `just js-sdk` also builds the package. When
the imported version matches the submodule, a temporary `wkg.toml` points to
its sources. The SDK's own manifest and lock stay portable. Other versions
come from GHCR. An SDK that still imports an older release needs a compatible
host to run. Use `TWR_WIT_SOURCE=registry just js-sdk` to test the published
contract explicitly. Applications that fetch WIT from the registry need a
published package for the version they import.

Before sharing a change, make the WIT commit available from the submodule's
remote and record its commit ID in this repository. After switching runtime
branches, use `git submodule update --init third-party/tarantool-wit` to
return to the recorded revision when you have saved your local work.

### Preparing a release

Follow `third-party/tarantool-wit/RELEASING.md` to publish the WIT package.
Record its tagged commit in the runtime. For each SDK, interpreter or
test project whose imports changed, run `wkg fetch --type wasm` in the
directory containing its `wkg.toml` after `just patch-wkg-config`. Commit
the updated locks. Run the following checks with Python 3.11+, `wasm-tools`
and `wkg` before tagging the runtime.

```sh
git -C third-party/tarantool-wit fetch --tags origin
just wit-verify-release
```

On runtime release tags, CI builds SDKs with registry dependencies. Before
packaging, it checks the submodule commit against the WIT tag, compares the
decoded package from GHCR with the sources and verifies the version and
digest in each Tarantool dependency lock.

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
