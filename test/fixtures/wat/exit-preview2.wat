;; Preview 2 preserves the exit code, unlike the Preview 1 command adapter.
(component
  (import "wasi:cli/exit@0.2.12" (instance $exit
    (export "exit-with-code" (func (param "status-code" u8)))))
  (alias export $exit "exit-with-code" (func $exit-code))
  (core func $exit-code (canon lower (func $exit-code)))
  (core module $m
    (import "host" "exit" (func $exit (param i32)))
    (func (export "run") (result i32)
      i32.const 7 call $exit unreachable))
  (core instance $i (instantiate $m
    (with "host" (instance (export "exit" (func $exit-code))))))
  (func $run (result (result)) (canon lift (core func $i "run")))
  (instance $cli (export "run" (func $run)))
  (export "wasi:cli/run@0.2.12" (instance $cli)))
