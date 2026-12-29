"""Portable MessagePack with Tarantool value conversions and opaque unknowns."""

from msgpack.fallback import Packer, unpackb
from msgpack.ext import ExtType, Timestamp
from ._extensions import encode, decode


def pack(value):
    return Packer(use_bin_type=True, default=encode).pack(value)


def unpack(value, *, raw_extensions=False):
    return unpackb(
        bytes(value),
        raw=False,
        strict_map_key=False,
        ext_hook=ExtType if raw_extensions else decode,
    )


def array(value):
    if not isinstance(value, (tuple, list)):
        raise TypeError("expected a tuple or list")
    return pack(value)


def _key_array(value):
    return isinstance(value, (tuple, list)) and not isinstance(
        value, (ExtType, Timestamp)
    )


def _key_parts(value):
    return value if _key_array(value) else (value,)


def key(value):
    return pack(_key_parts(value))


def keys(values):
    if not _key_array(values):
        raise TypeError("keys must be a tuple or list")
    return pack([_key_parts(value) for value in values])


def operations(value, *, tuple_api=False):
    if not isinstance(value, (tuple, list)):
        raise TypeError("operations must be a tuple or list")
    result = []
    for operation in value:
        if not isinstance(operation, (tuple, list)) or len(operation) < 2:
            raise ValueError("each operation must contain an operator and field")
        item = list(operation)
        # The runtime's box_tuple_update/upsert C APIs are one-based; the
        # database APIs pass index_base=0. Public Python field numbers are 0-based.
        if tuple_api and isinstance(item[1], int) and item[1] >= 0:
            item[1] += 1
        result.append(item)
    return pack(result)
