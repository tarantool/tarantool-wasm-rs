#!/usr/bin/env bash
# Build a Go or JS fixture in its own directory. Pass compiler flags after the language.
set -euo pipefail

tarawasm() { "$python" -m tarawasm.cli --non-interactive "$@"; }

case "$1" in
    go)
        python=${TWR_GO_PYTHON:-python3}
        tarawasm bind --execution local -- --versioned
        ;;
    js)
        python=${TWR_JS_PYTHON:-python3}
        tarawasm clean
        tarawasm bind --execution local
        ;;
    *) echo "Unsupported fixture language: $1" >&2; exit 1 ;;
esac
shift

if (( $# )); then
    tarawasm build --execution local -- "$@"
else
    tarawasm build --execution local
fi
tarawasm strip --execution local sdk.wasm
mv sdk.strip.wasm sdk.wasm
wasm-tools validate sdk.wasm
