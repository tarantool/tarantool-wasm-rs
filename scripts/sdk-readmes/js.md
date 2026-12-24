# JavaScript SDK

Package: `twr-js-sdk` npm archive. Matching WIT: `../../wit/js/`.

Dependencies:

- Node.js 24+ and npm.
- Jco 1.44.0, ComponentizeJS 0.25.1 and its preview2-shim 0.29.0.
- wasm-tools 1.261.0 for component stripping and validation.
- `tarantool:tarantool@0.3.0` and optional
  `docs:adder/lua-callback@0.1.3` / `docs:adder/zlib@0.1.3` (supplied WIT).

The SDK has no external runtime npm dependencies. TypeScript declarations are
included; TypeScript is only needed when compiling your own TypeScript sources.

For `node:net`, bundle with Jco, keep clocks enabled and use a Tarantool Wasm
host that provides the optional WASI `network-error-code` function.

Installation and build instructions:
[tarawasm](https://github.com/mandesero/tarawasm).
