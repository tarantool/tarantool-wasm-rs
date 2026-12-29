# Lua test components

[Build the runtime](../../docs/developer_guide.md#build-from-source) and
[install the test tools](../../docs/developer_guide.md#running-tests) first.
The default `just` recipe fetches the host WIT dependencies into `wit/deps`.
On the first build, tarawasm downloads the Docker images for the selected
languages. Go modules and Python dependencies also need network access.

| Command | Components |
| --- | --- |
| `just test` | Build and run the core suite |
| `TWR_TEST_ABI=1 just test` | Also run `values` and `bridge` with Go, JavaScript and Python |
| `just fixtures values-c bridge-c` | Build two components without running Lua |
| `just fixtures values` | Build all implementations of a world |
| `just fixtures wat` | Build the WAT files with wasm-tools |
| `python3 test/fixtures/build.py --check-wit` | Check source contracts without Docker |

For a focused run, build the components used by the test and call luatest
directly. For example, the interpreter tests only need the counter fixture.

```sh
just fixtures counter
.rocks/bin/luatest test/lualib/interpreter_api_test.lua
```

## Adding a test

Use WAT for small components that exercise the runtime directly. Put the file
in `wat/` and load it with `utils.fixture('name')` in Lua. The builder uses
the file stem as the name.

For a guest that needs generated bindings, put the contract in
`<name>/world.wit` and source files in `<name>/<language>/`. Prefer C for
binding tests. Keep language-specific tests where the runtime or the
generated bindings affect behavior. Load a guest with
`utils.fixture('name-c')`. The shared world is named `<name>`. A language
directory can add a WIT file defining `<language>-<name>`, for example
`values/go/go.wit` adds the WASI imports required by TinyGo.

## Updating dependencies

After changing the host contract, run `just` again. Update versioned imports
in the fixture worlds and run `python3 test/fixtures/build.py --check-wit`.
The builder checks the prepared Tarantool files against the current
`third-party/tarantool-wit/wit` sources, including uncommitted changes.
It checks WASI package digests against `wkg.lock`, uses the local TLS override
and compares interface names, versions and directions with the host world.
The WAT fixtures in
`NO_WIT` in `build.py` have exports that WIT cannot express. The builder
skips the WIT check for those fixtures but still validates the components.
The Preview 1 command must export `wasi:cli/run@0.2.3` to match its adapter.
Adapters may also add older WASI imports during compilation.

Update `requirements.txt` and the image digests in `images.json` together
when upgrading tarawasm. Run the builder tests with
`python3 -m unittest discover -s test/fixtures`.

## Build output

The builder copies inputs into temporary projects under `target/test-fixtures`.
It records input and output hashes in `stamps/` and publishes validated
components in `dist/`. Rerunning a build reuses unchanged components without
starting Docker. Each build removes cached components whose sources have
disappeared and keeps components outside the selected group. CI restores
the most recent cache for the selected matrix and builds it once on Linux.
Debug runs the full matrix. Distribution and macOS jobs run the core suite
with the same artifacts.
