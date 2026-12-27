(component
  (import "test:composition/items@1.0.0" (instance $items
    (export "item" (type $item (sub resource)))
    (export "make" (func (param "value" u32) (result (own $item))))
    (export "[method]item.read"
      (func (param "self" (borrow $item)) (result u32)))))
  (alias export $items "item" (type $item))
  (import "item" (type $public (eq $item)))
  (core func $make (canon lower (func $items "make")))
  (core func $read (canon lower (func $items "[method]item.read")))
  (core func $drop (canon resource.drop $public))
  (core module $m
    (import "items" "make" (func $make (param i32) (result i32)))
    (import "items" "read" (func $read (param i32) (result i32)))
    (import "items" "drop" (func $drop (param i32)))
    (func (export "run") (result i32) (local $item i32)
      i32.const 42 call $make local.tee $item
      call $read i32.const 42 i32.ne
      local.get $item call $drop))
  (core instance $i (instantiate $m (with "items" (instance
    (export "make" (func $make)) (export "read" (func $read))
    (export "drop" (func $drop))))))
  (func $run (result (result)) (canon lift (core func $i "run")))
  ;; Re-exporting this interface also requires the provider's item type.
  (instance $cli (export "run" (func $run)) (export "make" (func $items "make")))
  (export "wasi:cli/run@0.2.12" (instance $cli)))
