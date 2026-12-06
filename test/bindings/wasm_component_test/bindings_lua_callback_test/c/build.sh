#!/bin/sh
set -eu

script_dir=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)
repo_dir=$(CDPATH= cd -- "$script_dir/../../../../.." && pwd)
output=${1:-"$script_dir/command.wasm"}
image=${WASM_C_BUILDER_IMAGE:-ghcr.io/mandesero/tt-wasm-builder-c@sha256:2c6422f8d8e11ff72d1f78fa117c0bd2064a4185f819970acf9b4fcb9f1ad31a}
build_dir=$(mktemp -d "${TMPDIR:-/tmp}/tarantool-callback-command.XXXXXX")
trap 'rm -rf -- "$build_dir"' EXIT HUP INT TERM

mkdir -p "$build_dir/wit/deps"
cp "$script_dir/../python/wit/adder.wit" "$script_dir/command.wit" "$build_dir/wit/"
cp "$repo_dir/wit/deps/tarantool-tarantool-0.2.0.wasm" \
    "$repo_dir/wit/deps/wasi-cli-0.2.12.wasm" "$build_dir/wit/deps/"
cp "$script_dir/component.c" "$build_dir/"

docker run --rm --network none --user "$(id -u):$(id -g)" \
    -v "$build_dir:/build" -w /build --entrypoint sh "$image" -eu -c '
    wit-bindgen c --world callback-command --out-dir bindings wit
    clang --target=wasm32-wasip2 -mexec-model=reactor -O2 -Wall -Wextra -Werror \
        component.c bindings/callback_command.c bindings/callback_command_component_type.o \
        -o unstripped.wasm
    wasm-tools strip --all unstripped.wasm -o command.wasm
    wasm-tools validate command.wasm
'

cp "$build_dir/command.wasm" "$output"
