;; Rebuild with wasm-tools parse start.wat -o start.wasm
(component
 (core module $m
  (memory 1)
  (func $start
   (loop $l (br $l)))
  (start $start))
 (core instance $i (instantiate $m)))
