(component
  (core module $m
    (memory 1)
    (func (export "foo") (local $n i32)
      i32.const 20000000 local.set $n
      loop $l
        local.get $n i32.const 1 i32.sub local.tee $n br_if $l
      end)
    (func (export "bar")
      i32.const 256 memory.grow i32.const -1 i32.eq
      if unreachable end))
  (core instance $i (instantiate $m))
  (func (export "foo") (canon lift (core func $i "foo")))
  (func (export "bar") (canon lift (core func $i "bar"))))
