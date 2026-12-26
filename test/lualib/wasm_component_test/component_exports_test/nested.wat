;; Rebuild with wasm-tools parse nested.wat -o nested.wasm
(component
 (core module $m (func (export "get") (result i32) i32.const 42))
 (core instance $i (instantiate $m))
 (func $get (result u32) (canon lift (core func $i "get")))
 (instance $inner (export "get" (func $get)))
 (instance $outer (export "inner" (instance $inner)))
 (export "outer" (instance $outer))
 (export "wasimath" (instance $inner))
)
