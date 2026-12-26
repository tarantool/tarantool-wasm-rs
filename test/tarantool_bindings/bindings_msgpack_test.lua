local t = require('luatest')
local wasm = require('wasm')
local fio = require('fio')
local json = require('json')

package.path = "./test/?.lua;" .. package.path
local utils = require('utils')

local dec = utils.dec
local enc = utils.enc

local test_group = "bindings_msgpack_test"

local g = t.group(
    test_group,
    t.helpers.matrix({
        data = {{1, 2, 3}, {a = 1, b = 2}, {1, {a = 2}}}
    })
)

local path =
    fio.pathjoin(utils.get_test_dir(), "tarantool_bindings",
                 "wasm_component_test",  test_group, "python", "adder.wasm")
local m = wasm.load(path)

local invalid = t.group('bindings_msgpack_invalid')

invalid.test_rejects_non_finite_numbers = function()
    for _, data in ipairs({
        {0xca, 0x7f, 0xc0, 0, 0}, -- float32 NaN
        {0x91, 0xcb, 0xff, 0xf0, 0, 0, 0, 0, 0, 0}, -- [-infinity]
        {0x81, 0xa1, 0x61, 0xca, 0x7f, 0x80, 0, 0}, -- {a = +infinity}
    }) do
        local result = wasm.call(m, 't-decode', data)
        t.assert_equals(result[1], false)
        t.assert_equals(result[2].code, box.error.ILLEGAL_PARAMS)
        t.assert_str_contains(result[2].message, 'non-finite')
    end
end

g.test_encode_decode = function(cg)
    local tup = cg.params.data

    local expected = enc(tup)

    local json_str = json.encode(tup)
    local json_bytes = { string.byte(json_str, 1, #json_str) }
    local res = wasm.call(m, "t-encode", json_bytes)
    t.assert(res[1])
    local actual = res[2]
    t.assert_equals(actual, expected)

    res = wasm.call(m, "t-decode", expected)
    t.assert(res[1])
    local decoded_bytes = res[2]
    json_str = string.char(unpack(decoded_bytes))
    t.assert_equals(json.decode(json_str), tup)
end
