import json

from wit.imports.tarantool.tarantool_v0_4 import box_tuple, database, msgpack

import wit


@wit.guest
class Bridge(wit.WorldExports):
    def t_space_by_name(self, name):
        return database.space_by_name(name)

    def t_new(self, data):
        return box_tuple.new(data)

    def t_retain(self, t):
        box_tuple.retain(t)

    def t_release(self, t):
        box_tuple.release(t)

    def t_to_bytes(self, t):
        return box_tuple.to_bytes(t)

    def t_iter_test_all(self, t) -> bytes:
        result = []
        with box_tuple.Iterator.new(t) as iterator:
            while True:
                position = iterator.position()
                value = iterator.next()
                if value is None:
                    break
                result.append([position, json.loads(msgpack.to_json(value))])

            iterator.rewind()
            rewind_position = iterator.position()
            rewind_value = iterator.next()
            result.append(["rewind", rewind_position, json.loads(msgpack.to_json(rewind_value))])

            seek_value = iterator.seek(1)
            result.append(["seek", iterator.position(), json.loads(msgpack.to_json(seek_value))])

        return msgpack.from_json(json.dumps(result))
