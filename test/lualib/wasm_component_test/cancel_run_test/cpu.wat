;; Rebuild with wasm-tools parse cpu.wat -o cpu.wasm
(component
 (core module $m
  (func (export "spin") (result i32)
   (loop $l (br $l))
   unreachable))
 (core instance $i (instantiate $m))
 (type $r (result))
 (type $f (func (result $r)))
 (func $spin (type $f) (canon lift (core func $i "spin")))
 (instance $p (export "run" (func $spin)))
 (export "wasi:cli/run@0.2.12" (instance $p)))
