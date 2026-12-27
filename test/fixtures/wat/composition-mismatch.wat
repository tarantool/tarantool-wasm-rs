(component
  (core module $m (func (export "next") (result i64) i64.const 1))
  (core instance $i (instantiate $m))
  (func $next (result u64) (canon lift (core func $i "next")))
  (instance $wrong (export "next" (func $next)))
  (export "test:composition/counter@1.0.0" (instance $wrong)))
