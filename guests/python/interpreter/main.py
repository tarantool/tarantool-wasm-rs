import twr_python_sdk
twr_python_sdk.install()
from twr_python_sdk import tarantool
from twr_python_sdk.tarantool._extensions import encode as _encode_tarantool_value
from wit import Err, guest

# Freeze stdlib HTTP clients and asyncio's TLS transport into the component.
import http.client
import http.cookiejar
import http.cookies
import urllib.request
import asyncio.sslproto


import json
import base64
import binascii
import struct
import array

import re

import datetime
import time
import uuid

import collections
import functools
import itertools
import operator
import enum

import traceback

import typing
import dataclasses

import math
import hashlib
import hmac
import logging
import threading
import queue
import weakref
import mimetypes
import random
import zlib
import zipfile  # requests.utils imports it when the guest first loads requests.
import unicodedata
import importlib
import encodings
import pkgutil
# Requests/charset-normalizer select text codecs dynamically at runtime.
# Freeze all portable text modules, including native multibyte codecs and
# codecs without aliases such as utf_8_sig.
for _codec in pkgutil.iter_modules(encodings.__path__):
    if _codec.name not in {"mbcs", "oem", "undefined", "aliases"} and not _codec.name.endswith("_codec"):
        importlib.import_module("encodings." + _codec.name)
del _codec

from twr_python_sdk import freeze_packages
# Compile package sources into the snapshot; execute their imports at runtime.
freeze_packages("urllib3", "requests", "certifi", "idna", "charset_normalizer")

import importlib.metadata
import importlib.resources._adapters
import msgpack

_globals = {
    "__builtins__": __builtins__,
}

def _default_for_msgpack(obj):
    if isinstance(obj, datetime.datetime):
        if obj.tzinfo is None:
            obj = obj.replace(tzinfo=datetime.timezone.utc)
        return msgpack.Timestamp.from_datetime(obj)
    return _encode_tarantool_value(obj)


@guest
class WitWorld:
    def exec(self, code: str):
        try:
            exec(code, _globals, _globals)
        except Exception as error:
            message = "".join(traceback.format_exception_only(type(error), error)).strip()
            raise Err(message) from None

    # componentize-py maps WIT list<u8> to Python bytes.
    def call(self, func: str, args_msgpack: bytes) -> bytes:
        try:
            args = tarantool.msgpack.unpack(args_msgpack)
            if not isinstance(args, list):
                raise ValueError("args payload must be list")

            fn = _globals[func]
            result = fn(*args)
            return msgpack.packb(
                result,
                use_bin_type=True,
                default=_default_for_msgpack,
                datetime=True,
            )
        except Exception as error:
            message = "".join(traceback.format_exception_only(type(error), error)).strip()
            raise Err(message) from None
