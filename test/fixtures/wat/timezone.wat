;; Rebuild with wasm-tools parse timezone.wat -o timezone.wasm
(component
  (import "wasi:clocks/timezone@0.2.12" (instance $timezone
    (type $dt (record (field "seconds" u64) (field "nanoseconds" u32)))
    (export "datetime" (type $datetime (eq $dt)))
    (type $info (record (field "utc-offset" s32) (field "name" string)
                        (field "in-daylight-saving-time" bool)))
    (export "timezone-display" (type $display (eq $info)))
    (export "display" (func (param "when" $datetime) (result $display)))
    (export "utc-offset" (func (param "when" $datetime) (result s32)))))
  (core module $storage
    (memory (export "memory") 1)
    ;; One allocation for the returned time zone name per call.
    (func (export "realloc") (param i32 i32 i32 i32) (result i32) i32.const 64))
  (core instance $mem (instantiate $storage))
  (core func $display (canon lower (func $timezone "display")
    (memory (core memory $mem "memory")) (realloc (core func $mem "realloc"))))
  (core func $offset (canon lower (func $timezone "utc-offset")))
  (core module $guest
    (import "tz" "display" (func $display (param i64 i32 i32)))
    (import "tz" "offset" (func $offset (param i64 i32) (result i32)))
    (func (export "display") (param i64) (result i32)
      local.get 0 i32.const 0 i32.const 0 call $display i32.const 0)
    (func (export "offset") (param i64) (result i32)
      local.get 0 i32.const 0 call $offset))
  (core instance $g (instantiate $guest (with "tz" (instance
    (export "display" (func $display)) (export "offset" (func $offset))))))
  (alias export $timezone "timezone-display" (type $result))
  (func (export "display") (param "seconds" u64) (result $result)
    (canon lift (core func $g "display") (memory (core memory $mem "memory"))))
  (func (export "offset") (param "seconds" u64) (result s32)
    (canon lift (core func $g "offset"))))
