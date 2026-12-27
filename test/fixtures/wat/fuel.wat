;; Rebuild with wasm-tools parse fuel.wat -o fuel.wasm
(component
   (core module $dropmod
      (func (export "drop") (param i32) (local $n i32)
         i32.const 32 local.set $n
         loop $l
            local.get $n i32.const 1 i32.sub local.tee $n br_if $l
         end))
   (core instance $d (instantiate $dropmod))
   (type $t (resource (rep i32) (dtor (core func $d "drop"))))
   (export $e "thing" (type $t))
   (core func $new (canon resource.new $t))
   (core module $m
      (import "r" "new" (func $new (param i32) (result i32)))
      (func (export "mk") (result i32) i32.const 0 call $new)
      (func (export "echo") (param i32 i64) (result i64) local.get 1)
      (func (export "read") (result i32) i32.const 3))
   (core instance $i (instantiate $m (with "r" (instance (export "new" (func $new))))))
   (func $mk (result (own $e)) (canon lift (core func $i "mk")))
   (func $read (result u32) (canon lift (core func $i "read")))
   (func $echo (param "self" (borrow $e)) (param "value" u64) (result u64)
      (canon lift (core func $i "echo")))
   (export "[method]thing.echo" (func $echo))
   (export "mk" (func $mk))
   (export "read" (func $read))
)
