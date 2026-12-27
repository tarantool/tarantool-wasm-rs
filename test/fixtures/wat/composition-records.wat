(component
  (type $inner (record (field "n" u32)))
  (type $outer (record (field "items" (list (option $inner)))))
  (instance $a (export "inner" (type $inner)) (export "value" (type $outer)))
  (export "test:composition/records@1.0.0" (instance $a))
  (type $other (record (field "id" u64)))
  (instance $b (export "other" (type $other)))
  (export "test:composition/ids@1.0.0" (instance $b)))
