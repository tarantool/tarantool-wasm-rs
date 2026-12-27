#!/usr/bin/env bash
set -euo pipefail

all_sdks=(rust csharp go js python)
if (( $# == 0 )); then
    set -- "${all_sdks[@]}"
fi
root=$(cd -- "$(dirname -- "$0")/../.." && pwd -P)
cd "$root"
logs="$root/target/sdk-logs"
export PATH="$root/.rocks/bin:$PATH"
export LUA_CPATH="$root/.rocks/lib/tarantool/?.dylib;$root/.rocks/lib/tarantool/?.so;${LUA_CPATH:-;}"
export TWR_RUST_COMPONENT="$root/guests/rust/tests/component/target/wasm32-wasip2/release/rust_sdk_test.wasm"
export TWR_CSHARP_COMPONENTS="$root/guests/csharp/dist/components"
export TWR_SSL_CONFORMANCE_REPORT="$logs/ssl-conformance-guest.json"

# Artifact uploads can succeed with only a subset of a glob's matches.
selected=' '
for language in "$@"; do
    if [[ "$selected" == *" $language "* ]]; then
        echo "Duplicate SDK: $language" >&2
        exit 1
    fi
    selected+="$language "
    case "$language" in
        rust) files=("$TWR_RUST_COMPONENT") ;;
        csharp) files=("$TWR_CSHARP_COMPONENTS"/{base,alternate}.wasm) ;;
        go) files=(guests/go/tests/components/{base,extras,probes}/sdk.wasm
                   guests/go/tests/components/{base,probes}/direct.wasm) ;;
        js) files=(guests/js/tests/components/{base,extras}/sdk.wasm
                   guests/js/tests/components/{builtins,sockets,node-net,node-zlib}/fresh.wasm
                   guests/js/tests/components/builtins/fresh-http.wasm) ;;
        python) files=(guests/python/interpreter/adder.wasm
                       guests/python/tests/components/{stdlib_smoke/stdlib,tarantool/tarantool,https_smoke/client,ssl_conformance/conformance}.wasm) ;;
        *) echo "Unknown SDK: $language" >&2; exit 1 ;;
    esac
    for file in "${files[@]}"; do
        if [[ ! -s "$file" ]]; then
            echo "Missing SDK component: $file" >&2
            exit 1
        fi
    done
done

timeout_cmd=timeout
if [[ $(uname -s) == Darwin ]]; then
    timeout_cmd=gtimeout
fi
command -v "$timeout_cmd" >/dev/null || { echo "Install GNU coreutils for $timeout_cmd" >&2; exit 1; }
command -v luatest >/dev/null || { echo "Run just install-luatest first" >&2; exit 1; }

work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
mkdir -p "$logs"
echo "SDK logs: $logs"
status=0
run_test() {
    local name=$1
    shift
    echo "Running $name" >&2
    if ! "$@"; then
        echo "$name failed" >&2
        status=1
    fi
}

# Each box.cfg() must start without snapshots or WAL from a previous suite.
run_lua() {
    local name=$1 file=$2 timeout=${3:-300}
    local dir="$work/$name"
    mkdir "$dir"
    ln -s "$root/guests" "$root/test" "$root/.rocks" "$root/target" "$dir/"
    pushd "$dir" >/dev/null
    # luatest clears VARDIR on startup, including other runs' files in /tmp/t.
    VARDIR="$PWD/var" run_test "$name" "$timeout_cmd" --kill-after=10s "${timeout}s" \
        luatest -v -l "$logs/$name.log" "$file"
    popd >/dev/null
}

for language in "$@"; do
    case "$language" in
        rust) run_lua rust guests/rust/tests/sdk_test.lua ;;
        csharp) run_lua csharp guests/csharp/tests/integration/sdk_test.lua ;;
        go|js)
            run_lua "$language" "guests/$language/tests/integration/sdk_test.lua"
            run_lua "$language-capabilities" "guests/$language/tests/integration/capabilities_test.lua"
            ;;
        python)
            export PYTHON="${PYTHON:-python3}"
            # Lua suites launch Python from their own temporary directories.
            if [[ $PYTHON == */* && $PYTHON != /* ]]; then
                PYTHON="$root/$PYTHON"
            fi
            if [[ $(uname -s) == Linux ]]; then
                run_test append "$PYTHON" guests/python/tests/integration/check_append.py
            fi
            for suite in bio socket asyncio; do
                run_test "ssl-$suite" "$PYTHON" "guests/python/tests/integration/ssl_${suite}_cases.py" \
                    guests/python/tests/fixtures/ssl
            done
            run_test native-portable "$PYTHON" guests/python/tests/conformance/generate.py \
                > "$logs/ssl-conformance-native.json"
            run_test native-full "$PYTHON" guests/python/tests/conformance/native.py \
                > "$logs/ssl-conformance-native-full.json"
            for file in guests/python/tests/integration/*_test.lua; do
                run_lua "python-$(basename "$file" .lua)" "$file"
            done
            "$PYTHON" test/fixtures/build.py counter
            run_lua interpreter test/lualib/interpreter_api_test.lua
            ;;
    esac
done

if (( $# == ${#all_sdks[@]} )); then
    run_lua compatibility guests/tests/compatibility_test.lua 900
fi
exit "$status"
