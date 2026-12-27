(component
  (type $branch (instance (export "next" (func (result u32)))))
  (import "test:composition/left@1.0.0" (instance $left (type $branch)))
  (import "test:composition/right@1.0.0" (instance $right (type $branch)))
  (core func $left (canon lower (func $left "next")))
  (core func $right (canon lower (func $right "next")))
  (core module $m
    (import "branches" "left" (func $left (result i32)))
    (import "branches" "right" (func $right (result i32)))
    (func (export "run") (result i32) call $left i32.const 1 i32.ne)
    (func (export "left") (result i32) call $left)
    (func (export "right") (result i32) call $right))
  (core instance $i (instantiate $m (with "branches" (instance
    (export "left" (func $left)) (export "right" (func $right))))))
  (func (export "left") (result u32) (canon lift (core func $i "left")))
  (func (export "right") (result u32) (canon lift (core func $i "right")))
  (func $run (result (result)) (canon lift (core func $i "run")))
  (instance $cli (export "run" (func $run)))
  (export "wasi:cli/run@0.2.12" (instance $cli)))
