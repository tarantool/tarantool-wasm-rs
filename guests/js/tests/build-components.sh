#!/usr/bin/env bash
set -euo pipefail
task_repo_root=$(cd -- "$(dirname -- "$0")/../../.." && pwd)
task_sdk_root="$task_repo_root/guests/js"
bash "$task_repo_root/scripts/add_tarantool_registry.sh"
# Prepare fixtures from the actual archive. No SDK source imports in JS guests.
for task_fixture in base extras; do
    task_dir="$task_sdk_root/tests/components/$task_fixture"
    if [[ "$task_fixture" == extras ]]; then
        mkdir -p "$task_dir/wit/deps/adder"
        cp "$task_sdk_root/wit/runtime/host.wit" "$task_dir/wit/deps/adder/host.wit"
    fi
    cd "$task_dir"
    npm install --ignore-scripts --no-audit --no-fund --no-package-lock --no-save "$task_sdk_root/dist/twr-js-sdk-0.2.0.tgz"
    node --input-type=module -e '
        const resolved = import.meta.resolve("twr-js-sdk");
        const root = new URL("./node_modules/twr-js-sdk/", import.meta.url);
        if (!resolved.startsWith(root.href)) {
            throw new Error("Fixture must import the installed archive: " + resolved);
        }
    '
    if [[ "$task_fixture" != extras ]]; then
        python3 "$task_repo_root/scripts/prepare_wit.py" .
    fi
done
for task_fixture in base extras; do
    cd "$task_sdk_root/tests/components/$task_fixture"
    bash "$task_repo_root/guests/tests/build-component.sh" js
    wasm-tools component wit sdk.wasm > "$task_sdk_root/dist/$task_fixture.component.wit"
done
if grep -Eq "docs:adder/|wasi:tls" "$task_sdk_root/dist/base.component.wit"; then
    echo "Base SDK component imports an optional runtime interface" >&2; exit 1
fi
