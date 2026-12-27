(component
  (import "test:composition/records@1.0.0" (instance $records
    (type $n (record (field "n" u32)))
    (export "inner" (type $inner (eq $n)))
    (type $outer (record (field "items" (list (option $inner)))))
    (export "value" (type (eq $outer)))))
  (alias export $records "value" (type $outer))
  (import "value" (type $public (eq $outer)))
  (core module $m
    (memory (export "memory") 1)
    ;; Each call allocates one list and returns its pointer and length.
    (func (export "alloc") (param i32 i32 i32 i32) (result i32) i32.const 32)
    (func (export "echo") (param i32 i32) (result i32)
      i32.const 0 local.get 0 i32.store
      i32.const 4 local.get 1 i32.store
      i32.const 0)
    (func (export "next") (result i32) i32.const 10))
  (core instance $i (instantiate $m))
  (func (export "direct") (param "arg" $outer) (result $outer)
    (canon lift (core func $i "echo") (memory (core memory $i "memory"))
      (realloc (core func $i "alloc"))))
  (func (export "alias") (param "arg" $public) (result $public)
    (canon lift (core func $i "echo") (memory (core memory $i "memory"))
      (realloc (core func $i "alloc"))))
  (func $next (result u32) (canon lift (core func $i "next")))
  (export "TYPES" (func $next))
  (instance $branch (export "next" (func $next)))
  (export "test:composition/left@1.0.0" (instance $branch)))
