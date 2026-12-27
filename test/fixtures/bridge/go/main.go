package main

import (
	"encoding/json"
	bridge "example.org/fixtures/bridge/internal/example/bridge/go-bridge"
	bt "example.org/fixtures/bridge/internal/tarantool/tarantool/box-tuple"
	"example.org/fixtures/bridge/internal/tarantool/tarantool/database"
	"example.org/fixtures/bridge/internal/tarantool/tarantool/msgpack"
	"example.org/fixtures/bridge/internal/tarantool/tarantool/types"
	"go.bytecodealliance.org/cm"
)

type Space = types.Space
type BoxError = types.BoxError
type BoxTuple = types.BoxTuple
type MsgpackValue = types.MsgpackValue
type BoxErrorShape = bridge.BoxErrorShape
type MsgpackResult = cm.Result[BoxErrorShape, MsgpackValue, BoxError]

func convertResult[FromShape, ToShape, Value, Err any](
	result cm.Result[FromShape, Value, Err],
) cm.Result[ToShape, Value, Err] {
	if result.IsErr() {
		return cm.Err[cm.Result[ToShape, Value, Err], ToShape, Value, Err](*result.Err())
	}
	return cm.OK[cm.Result[ToShape, Value, Err], ToShape, Value, Err](*result.OK())
}

func init() {
	bridge.Exports.TIterTestAll = iteratorResult
	bridge.Exports.TNew = func(data MsgpackValue) cm.Result[BoxErrorShape, BoxTuple, BoxError] {
		return convertResult[bt.BoxErrorShape, BoxErrorShape, BoxTuple, BoxError](bt.New(data))
	}
	bridge.Exports.TRetain = bt.Retain
	bridge.Exports.TRelease = bt.Release
	bridge.Exports.TToBytes = func(t BoxTuple) MsgpackResult {
		return convertResult[bt.BoxErrorShape, BoxErrorShape, MsgpackValue, BoxError](bt.ToBytes(t))
	}
	bridge.Exports.TSpaceByName = func(name string) cm.Result[BoxErrorShape, cm.Option[Space], BoxError] {
		return convertResult[database.BoxErrorShape, BoxErrorShape, cm.Option[Space], BoxError](database.SpaceByName(name))
	}
}

func main() {}

func iteratorResult(t BoxTuple) MsgpackResult {
	created := bt.IteratorNew(t)
	if created.IsErr() {
		return cm.Err[MsgpackResult, BoxErrorShape, MsgpackValue, BoxError](*created.Err())
	}
	iterator := *created.OK()
	defer iterator.ResourceDrop()

	result := make([][]any, 0, bt.FieldCount(t)+2)
	appendField := func(prefix []any, field MsgpackValue) *BoxError {
		decoded := msgpack.ToJSON(field)
		if decoded.IsErr() {
			return decoded.Err()
		}
		result = append(result, append(prefix, json.RawMessage(*decoded.OK())))
		return nil
	}

	for {
		position := iterator.Position()
		next := iterator.Next()
		if next.IsErr() {
			return cm.Err[MsgpackResult, BoxErrorShape, MsgpackValue, BoxError](*next.Err())
		}
		field := next.OK().Some()
		if field == nil {
			break
		}
		if err := appendField([]any{position}, *field); err != nil {
			return cm.Err[MsgpackResult, BoxErrorShape, MsgpackValue, BoxError](*err)
		}
	}

	iterator.Rewind()
	rewindPosition := iterator.Position()
	rewind := iterator.Next()
	if rewind.IsErr() {
		return cm.Err[MsgpackResult, BoxErrorShape, MsgpackValue, BoxError](*rewind.Err())
	}
	if field := rewind.OK().Some(); field != nil {
		if err := appendField([]any{"rewind", rewindPosition}, *field); err != nil {
			return cm.Err[MsgpackResult, BoxErrorShape, MsgpackValue, BoxError](*err)
		}
	}

	seek := iterator.Seek(1)
	if seek.IsErr() {
		return cm.Err[MsgpackResult, BoxErrorShape, MsgpackValue, BoxError](*seek.Err())
	}
	if field := seek.OK().Some(); field != nil {
		if err := appendField([]any{"seek", iterator.Position()}, *field); err != nil {
			return cm.Err[MsgpackResult, BoxErrorShape, MsgpackValue, BoxError](*err)
		}
	}

	encoded, err := json.Marshal(result)
	if err != nil {
		panic(err)
	}
	return convertResult[msgpack.BoxErrorShape, BoxErrorShape, MsgpackValue, BoxError](
		msgpack.FromJSON(string(encoded)),
	)
}
