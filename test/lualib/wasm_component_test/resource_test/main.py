import traceback

import msgpack

from wit import Err, guest
from wit.exports.test.resources_v0_1 import counters
from counters import Counter, add_to_latest, latest_value

_globals = {
    "__builtins__": __builtins__,
    "add_to_latest": add_to_latest,
    "latest_value": latest_value,
}


@counters.guest
class Counters:
    counter = Counter

    def peek(self, value: Counter) -> int:
        return value.get()

    def consume(self, value: Counter) -> int:
        return value.get()

    def consume_with_delta(self, value: Counter, delta: int) -> int:
        return value.get() + delta

    def pair(self, first: int, second: int):
        return (Counter(first), Counter(second))


@guest
class WitWorld:
    def exec(self, code: str):
        try:
            exec(code, _globals, _globals)
        except Exception as error:
            message = "".join(
                traceback.format_exception_only(type(error), error)
            ).strip()
            raise Err(message) from None

    def call(self, func: str, args_msgpack: bytes) -> bytes:
        try:
            args = msgpack.unpackb(args_msgpack, raw=False)
            if not isinstance(args, list):
                raise ValueError("args payload must be list")
            result = _globals[func](*args)
            return msgpack.packb(result, use_bin_type=True)
        except Exception as error:
            message = "".join(
                traceback.format_exception_only(type(error), error)
            ).strip()
            raise Err(message) from None
