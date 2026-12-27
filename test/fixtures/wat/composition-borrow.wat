(component
  (import "test:composition/items@1.0.0" (instance $items
    (export "item" (type $item (sub resource)))
    (export "make" (func (param "value" u32) (result (own $item))))
    (export "[method]item.read"
      (func (param "self" (borrow $item)) (result u32)))))
  (alias export $items "item" (type $item))
  (import "renamed" (type $public (eq $item)))
  (export "make" (func $items "make")
    (func (param "value" u32) (result (own $public))))
  (export "read" (func $items "[method]item.read")
    (func (param "self" (borrow $public)) (result u32))))
