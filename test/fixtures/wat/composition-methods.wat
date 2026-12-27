(component
  (type $sig (instance
    (export "item" (type $item (sub resource)))
    (export "make" (func (param "value" u32) (result (own $item))))
    (export "[method]item.read"
      (func (param "self" (borrow $item)) (result u32)))))
  (import "test:composition/items@1.0.0" (instance $items (type $sig)))
  (import "test:composition/other@1.0.0" (instance $other (type $sig)))
  (import "wasi:io/poll@0.2.6" (instance $poll
    (export "pollable" (type (sub resource)))))
  (alias export $poll "pollable" (type $pollable))
  (alias export $items "item" (type $item))
  (export $thing "thing" (type $item))
  (type $box (record (field "thing" (own $thing))))
  (export "boxed" (type $box))
  (export "[constructor]thing" (func $items "make")
    (func (param "value" u32) (result (own $thing))))
  (export "[static]thing.create" (func $items "make")
    (func (param "value" u32) (result (own $thing))))
  (export "[method]thing.read" (func $items "[method]item.read")
    (func (param "self" (borrow $thing)) (result u32)))
  ;; This signature keeps a resource from the host alongside the guest exports.
  (core module $m (func (export "probe") (param i32)))
  (core instance $i (instantiate $m))
  (func (export "probe") (param "p" (borrow $pollable))
    (canon lift (core func $i "probe")))
  ;; The original item type is named after its first use in a flat function.
  (export "make" (func $items "make"))
  (export "public" (instance $items))
  (export "other" (func $other "make")))
