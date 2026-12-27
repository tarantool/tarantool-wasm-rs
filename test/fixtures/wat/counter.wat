(component
  (core module $m
    (global $count (mut i32) (i32.const 0))
    (func (export "next") (result i32)
      global.get $count i32.const 1 i32.add global.set $count global.get $count))
  (core instance $i (instantiate $m))
  (func (export "t-func") (result u32) (canon lift (core func $i "next"))))
