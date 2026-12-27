(component
  (import "test:composition/counter@1.0.0" (instance $counter
    (export "next" (func (result u32)))))
  (core func $next (canon lower (func $counter "next")))
  (core module $m
    (import "counter" "next" (func $next (result i32)))
    ;; Each branch has its own memory for per-memory limit checks.
    (memory 1)
    (func (export "next") (result i32) call $next))
  (core instance $i (instantiate $m
    (with "counter" (instance (export "next" (func $next))))))
  (func $forward (result u32) (canon lift (core func $i "next")))
  (instance $branch (export "next" (func $forward)))
  (export "test:composition/left@1.0.0" (instance $branch))
  (export "test:composition/right@1.0.0" (instance $branch)))
