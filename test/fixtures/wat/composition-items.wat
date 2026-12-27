(component
  (import "tarantool:tarantool/metrics@0.3.0" (instance $metrics
    (export "uptime" (func (result f64)))))
  (component $provider
    (import "uptime" (func $uptime (result f64)))
    (core func $uptime (canon lower (func $uptime)))
    (type $item (resource (rep i32)))
    (export $public "item" (type $item))
    (core func $new (canon resource.new $item))
    (core module $m
      (import "imports" "uptime" (func $uptime (result f64)))
      (import "imports" "new" (func $new (param i32) (result i32)))
      (func (export "make") (param i32) (result i32)
        call $uptime f64.const 0 f64.lt if unreachable end
        local.get 0 call $new)
      ;; A borrow in the defining component lowers to the representation.
      (func (export "read") (param i32) (result i32) local.get 0))
    (core instance $i (instantiate $m (with "imports" (instance
      (export "uptime" (func $uptime))
      (export "new" (func $new))))))
    (func (export "make") (param "value" u32) (result (own $public))
      (canon lift (core func $i "make")))
    (func (export "[method]item.read") (param "self" (borrow $public)) (result u32)
      (canon lift (core func $i "read"))))
  (instance $items (instantiate $provider (with "uptime" (func $metrics "uptime"))))
  (export "test:composition/items@1.0.0" (instance $items))
  (instance $other (instantiate $provider (with "uptime" (func $metrics "uptime"))))
  (export "test:composition/other@1.0.0" (instance $other)))
