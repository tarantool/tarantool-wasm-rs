set positional-arguments

# Keep wkg and the registry setup script on the same config path on both OSes.
export WKG_CONFIG_FILE := env("WKG_CONFIG_FILE", env("HOME") / ".config/wasm-pkg/config.toml")

wkg_fetch := "wkg wit fetch --type wasm"
wkg_build := "wkg wit build"
add_registry_patch := "./scripts/add_tarantool_registry.sh"

csharp_image := env("TWR_CSHARP_IMAGE", "tarawasm:csharp-sdk")
csharp_run := 'docker run --rm --pull=never --platform linux/amd64 -v "' + justfile_directory() + ':/work" -w /work/guests/csharp "' + csharp_image + '"'
csharp_bindgen := "/opt/tarawasm-csharp/packages/bytecodealliance.componentize.dotnet.witbindgen/0.8.0-preview00011/tools/linux-x64/wit-bindgen"

git_submodule_update_wasi_tls := "git submodule update --init --recursive --jobs 8 third-party/wasi-tls"

all: wit-fetch
    sh -c 'if [ "${RELEASE:-}" = "1" ]; then just build-release; else just build; fi'

submodule-wasi-tls:
    sh -c "{{ git_submodule_update_wasi_tls }}"

# Keep the developer's branch and uncommitted edits on subsequent builds.
submodule-tarantool-wit:
    test -e third-party/tarantool-wit/.git || git submodule update --init third-party/tarantool-wit

install-wkg:
    sh -c "if ! command -v wkg > /dev/null; then cargo install wkg --locked; fi"

patch-wkg-config:
    sh -c "{{ add_registry_patch }}"

wit-setup: submodule-wasi-tls submodule-tarantool-wit
    test -f "$WKG_CONFIG_FILE" || wkg config --config "$WKG_CONFIG_FILE" --default-registry wasi.dev

wit-fetch: wit-setup
    sh -c "{{ wkg_fetch }}"

wit-build: wit-setup
    sh -c "{{ wkg_build }}"

build: && (install-module "debug")
    cargo build

build-release: && (install-module "release")
    cargo build --release

# Language SDK artifacts. Test commands are documented in each SDK's README.
python-sdk: patch-wkg-config
    #!/usr/bin/env bash
    set -euo pipefail
    cd guests/python
    rm -rf wit/deps
    {{ wkg_fetch }}
    export SOURCE_DATE_EPOCH="${SOURCE_DATE_EPOCH:-946684800}"
    task_python="${PYTHON:-python3}"
    task_tools=$(mktemp -d)
    trap 'rm -rf "$task_tools"' EXIT

    "$task_python" -m pip install --disable-pip-version-check --target "$task_tools" setuptools==80.9.0 wheel==0.45.1
    PYTHONPATH="$task_tools" "$task_python" -m pip wheel --disable-pip-version-check --no-build-isolation --no-deps -w dist .

rust-sdk: patch-wkg-config
    rm -rf guests/rust/wit/deps
    cd guests/rust && {{ wkg_fetch }}
    cargo build --locked --manifest-path guests/rust/Cargo.toml
    cargo package --locked --allow-dirty --manifest-path guests/rust/Cargo.toml

csharp-sdk: patch-wkg-config
    rm -rf guests/csharp/wit/deps guests/csharp/src/obj/bindings
    cd guests/csharp && {{ wkg_fetch }}
    {{ csharp_run }} {{ csharp_bindgen }} c-sharp wit --world tarantool-sdk --runtime native-aot --with-wit-results --internal --out-dir src/obj/bindings
    {{ csharp_run }} dotnet pack src/Tarantool.Wasm.csproj -c Release -o dist

js-sdk: patch-wkg-config
    rm -rf guests/js/wit/deps
    cd guests/js && {{ wkg_fetch }}
    mkdir -p guests/js/dist
    wasm-tools component wit guests/js/wit/deps/tarantool-tarantool-0.3.0.wasm > guests/js/dist/released-tarantool.wit
    cd guests/js && npm pack --ignore-scripts --pack-destination dist

go-sdk: patch-wkg-config
    #!/usr/bin/env bash
    set -euo pipefail
    cd guests/go
    rm -rf wit/deps
    {{ wkg_fetch }}
    mkdir -p dist
    wasm-tools component wit wit/deps/tarantool-tarantool-0.3.0.wasm > dist/released-tarantool.wit
    go build ./...

    task_stage=$(mktemp -d)
    trap 'rm -rf "$task_stage"' EXIT
    task_module="$task_stage/twr-go-sdk-0.2.0"
    mkdir -p "$task_module/wit"

    cp ./*.go go.mod go.sum README.md sdk-manifest.json wkg.toml wkg.lock ../../LICENSE "$task_module/"
    cp -R bindings codec luacallback network raw "$task_module/"
    cp wit/*.wit "$task_module/wit/"
    cp -R wit/runtime "$task_module/wit/"
    COPYFILE_DISABLE=1 tar --no-xattrs --exclude='*_test.go' -czf dist/twr-go-sdk-0.2.0.tar.gz -C "$task_stage" twr-go-sdk-0.2.0

# Build test components for an already packaged SDK.
sdk-components language:
    #!/usr/bin/env bash
    set -euo pipefail
    case "$1" in
        rust)
            cargo build --locked --manifest-path guests/rust/tests/component/Cargo.toml --target wasm32-wasip2 --release
            component=guests/rust/tests/component/target/wasm32-wasip2/release/rust_sdk_test.wasm
            wasm-tools strip "$component" -o "$component.stripped"
            mv "$component.stripped" "$component"
            wasm-tools validate "$component"
            ;;
        python)
            docker run --rm --pull=missing --platform linux/amd64 \
                -v "$PWD:/workspace" -w /workspace \
                --entrypoint /bin/bash "${TWR_PYTHON_IMAGE:?Set TWR_PYTHON_IMAGE to the Python SDK image}" \
                guests/python/tests/build-components.sh
            ;;
        go|js|csharp)
            bash "guests/$1/tests/build-components.sh"
            if [[ "$1" == js ]]; then
                bash guests/js/tests/build-capability-probes.sh
            fi
            ;;
        *) echo "Unknown SDK: $1" >&2; exit 1 ;;
    esac

# Assemble prebuilt artifacts.
package-sdk:
    python3 scripts/package_release.py sdk

package-runtime module platform:
    python3 scripts/package_release.py runtime --module "{{ module }}" --platform "{{ platform }}"

# Install the native library built for the selected Cargo profile.
install-module profile="debug":
    #!/usr/bin/env sh
    set -eu
    case "$1" in
        debug|release) profile="$1" ;;
        *) echo "Unsupported profile: $1" >&2; exit 1 ;;
    esac
    case "$(uname -s)" in
        Darwin) extension=dylib ;;
        Linux) extension=so ;;
        *) echo "Unsupported platform: $(uname -s)" >&2; exit 1 ;;
    esac
    target_dir="${CARGO_TARGET_DIR:-target}"
    if [ -n "${CARGO_BUILD_TARGET:-}" ]; then
        target_dir="$target_dir/$CARGO_BUILD_TARGET"
    fi
    mkdir -p .rocks/lib/tarantool
    # Replace the inode atomically: overwriting a mapped dylib can leave macOS
    # with cached code-signing pages and kill the next loader with SIGKILL.
    module_tmp=".rocks/lib/tarantool/.wasm-$profile.$$.$extension"
    trap 'rm -f "$module_tmp"' 0
    cp "$target_dir/$profile/libtarantool_wasm_rs.$extension" "$module_tmp"
    mv -f "$module_tmp" ".rocks/lib/tarantool/wasm.$extension"

install-luatest:
    if ! command -v luatest > /dev/null; then \
        tt rocks install luatest; \
    else \
        echo "luatest already installed"; \
    fi

# Reuse the WIT dependencies prepared by the default build.
fixtures *targets:
    python3 test/fixtures/build.py "$@"

test *args: (fixtures (if env("TWR_TEST_ABI", "0") == "1" { "all" } else { "core" }))
    PATH="$PWD/.rocks/bin:$PATH" luatest -v "$@"

# Test prebuilt SDKs (rust, csharp, go, js, python). Defaults to all SDKs and compatibility.
test-sdk *languages:
    @bash guests/tests/test-runtime.sh "$@"
