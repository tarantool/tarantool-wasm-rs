(component
  (import "test:composition/items@1.0.0" (instance $items
    (export "item" (type $item (sub resource)))
    (export "make" (func (param "value" u32) (result (own $item))))
    (export "[method]item.read"
      (func (param "self" (borrow $item)) (result u32)))))
  ;; The factory uses item before the public interface declares its methods.
  (instance $factory (export "make" (func $items "make")))
  (export "root" (instance $factory))
  (export "types" (instance $items)))
