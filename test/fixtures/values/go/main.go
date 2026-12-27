package main

import (
	wrapper "example.org/fixtures/values/internal/example/values/go-values"
	adder "example.org/fixtures/values/internal/example/values/values"
	"go.bytecodealliance.org/cm"
)

func main() {}

func init() {

	wrapper.Exports.TBool = func(x bool) bool {
		return x
	}

	wrapper.Exports.TS8 = func(x int8) int8 {
		return x
	}

	wrapper.Exports.TS16 = func(x int16) int16 {
		return x
	}

	wrapper.Exports.TS32 = func(x int32) int32 {
		return x
	}

	wrapper.Exports.TS64 = func(x int64) int64 {
		return x
	}

	wrapper.Exports.TU8 = func(x uint8) uint8 {
		return x
	}

	wrapper.Exports.TU16 = func(x uint16) uint16 {
		return x
	}

	wrapper.Exports.TU32 = func(x uint32) uint32 {
		return x
	}

	wrapper.Exports.TU64 = func(x uint64) uint64 {
		return x
	}

	wrapper.Exports.TF32 = func(x float32) float32 {
		return x
	}

	wrapper.Exports.TF64 = func(x float64) float64 {
		return x
	}

	wrapper.Exports.TChar = func(x rune) rune {
		return x
	}

	wrapper.Exports.TString = func(x string) string {
		return x
	}

	wrapper.Exports.TList = func(x cm.List[string]) cm.List[string] {
		return x
	}

	wrapper.Exports.TOption = func(x cm.Option[uint8]) cm.Option[uint8] {
		return x
	}

	wrapper.Exports.TResult = func(x bool) cm.Result[string, bool, string] {
		if x {
			return cm.OK[cm.Result[string, bool, string], string, bool, string](x)
		} else {
			return cm.Err[cm.Result[string, bool, string], string, bool, string]("error")
		}
	}

	wrapper.Exports.TTuple = func(x cm.Tuple3[bool, float32, string]) cm.Tuple[bool, string] {
		return cm.Tuple[bool, string]{F0: x.F0, F1: x.F2}
	}

	wrapper.Exports.TRecord = func(x adder.R) adder.R {
		return x
	}

	wrapper.Exports.TVariant = func(x adder.V) adder.V {
		return x
	}

	wrapper.Exports.TEnum = func(x adder.E) adder.E {
		return x
	}

	wrapper.Exports.TFlags = func(x adder.F) adder.F {
		return x
	}
}
