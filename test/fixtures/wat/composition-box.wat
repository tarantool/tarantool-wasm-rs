(component
  (type $sig (instance
    (export "item" (type $item (sub resource)))
    (export "make" (func (param "value" u32) (result (own $item))))
    (export "[method]item.read" (func (param "self" (borrow $item)) (result u32)))))
  (import "test:composition/items@1.0.0" (instance $items (type $sig)))
  (import "test:composition/other@1.0.0" (instance $other (type $sig)))
  (import "types" (instance $nested (type $sig)))
  (alias export $other "item" (type $item))
  (type $box (record (field "thing" (own $item))))
  (instance $api
    (export "boxed" (type $box))
    (export "make" (func $nested "make")))
  (export "api" (instance $api))
  (export "make" (func $items "make"))
  (export "read" (func $items "[method]item.read"))
  (export "other" (func $other "make")))
