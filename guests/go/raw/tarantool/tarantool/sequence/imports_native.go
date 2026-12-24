//go:build !wasm && !tinygo.wasm

// Host imports are unavailable outside Wasm; use test bindings.
package sequence

import (
	"go.bytecodealliance.org/cm"
)

func wasmimport_SequenceByName(name0 *uint8, name1 uint32, result *cm.Result[BoxErrorShape, cm.Option[Sequence], BoxError]) {
	panic("Tarantool host imports require Wasm")
}
func wasmimport_Info(seq0 uint32, result *cm.Result[SequenceInfoShape, SequenceInfo, BoxError]) {
	panic("Tarantool host imports require Wasm")
}
func wasmimport_SequenceForSpace(sp0 uint32, result *cm.Result[BoxErrorShape, cm.Option[SequenceBinding], BoxError]) {
	panic("Tarantool host imports require Wasm")
}
func wasmimport_Next(seq0 uint32, result *cm.Result[BoxErrorShape, int64, BoxError]) {
	panic("Tarantool host imports require Wasm")
}
func wasmimport_Current(seq0 uint32, result *cm.Result[BoxErrorShape, int64, BoxError]) {
	panic("Tarantool host imports require Wasm")
}
func wasmimport_Set(seq0 uint32, value0 uint64, result *cm.Result[BoxError, struct{}, BoxError]) {
	panic("Tarantool host imports require Wasm")
}
func wasmimport_Reset(seq0 uint32, result *cm.Result[BoxError, struct{}, BoxError]) {
	panic("Tarantool host imports require Wasm")
}
