#!/usr/bin/env bash
# Current capability audit, separate from the SDK's supported interfaces.
set -euo pipefail
task_repo_root=$(cd -- "$(dirname -- "$0")/../../.." && pwd)
task_sdk_root="$task_repo_root/guests/js"
mkdir -p "$task_sdk_root/dist"
cd "$task_sdk_root/tests/components/builtins"
bash "$task_repo_root/guests/tests/build-component.sh" js
mv sdk.wasm fresh.wasm
bash "$task_repo_root/guests/tests/build-component.sh" js --enable http
mv sdk.wasm fresh-http.wasm
# Use the SDK lockfile for direct Jco builds. The global tarawasm compiler
# can resolve a different WASI adapter through ComponentizeJS.
task_jco="$task_sdk_root/node_modules/.bin/jco"
cd "$task_sdk_root/tests/components/sockets"
wkg fetch --type wasm
"$task_jco" componentize main.js --wit wit --world-name probe -o fresh.wasm --disable all --enable stdio
wasm-tools strip fresh.wasm -o probe.tmp
mv probe.tmp fresh.wasm
wasm-tools validate fresh.wasm
# Jco adds Node adapter WIT dependencies. Work in temporary copies so the
# audit never rewrites checked-in contracts or relies on generated leftovers.
task_tmp=$(mktemp -d)
trap 'rm -rf -- "$task_tmp"' EXIT
for task_name in node-zlib node-net; do
    task_dir="$task_tmp/$task_name"
    mkdir -p "$task_dir/wit"
    cp "$task_sdk_root/tests/components/$task_name/main.js" "$task_dir/main.js"
    cp "$task_sdk_root/tests/components/$task_name/wit/world.wit" "$task_dir/wit/world.wit"
    cd "$task_dir"
    rm -f "$task_sdk_root/tests/components/$task_name/fresh.wasm"
    task_log="$task_sdk_root/dist/$task_name-build.log"
    task_features=(stdio)
    # The node:net adapter uses setTimeout to schedule socket events.
    if [[ "$task_name" == node-net ]]; then task_features+=(clocks); fi
    "$task_jco" componentize main.js --bundle --wit wit --world-name probe \
        -o fresh.wasm --disable all --enable "${task_features[@]}" > "$task_log" 2>&1 || {
        cat "$task_log" >&2
        exit 1
    }
    wasm-tools strip fresh.wasm -o "$task_sdk_root/tests/components/$task_name/fresh.wasm"
    wasm-tools validate "$task_sdk_root/tests/components/$task_name/fresh.wasm"
done
