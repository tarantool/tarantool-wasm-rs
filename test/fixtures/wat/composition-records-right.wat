(component
  (import "test:composition/ids@1.0.0" (instance $ids
    (type $r (record (field "id" u64)))
    (export "other" (type (eq $r)))))
  (alias export $ids "other" (type $other))
  ;; Equivalent to "use ids.{other as value}".
  (import "value" (type $value (eq $other)))
  (core module $m (func (export "next") (result i32) i32.const 20))
  (core instance $i (instantiate $m))
  (func $next (result u32) (canon lift (core func $i "next")))
  (instance $branch (export "next" (func $next)))
  (export "test:composition/right@1.0.0" (instance $branch)))
