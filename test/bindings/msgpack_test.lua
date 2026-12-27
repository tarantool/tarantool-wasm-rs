local t = require('luatest')
local wasm = require('wasm')
local json = require('json')
local utils = require('test.utils')

local enc = utils.enc

local g = t.group(nil, t.helpers.matrix({
    data = {{1, 2, 3}, {a = 1, b = 2}, {1, {a = 2}}},
}))

local edges = t.group('bindings.msgpack_edges')

for _, group in ipairs({g, edges}) do
    group.before_all(function(cg)
        cg.m = wasm.load(utils.fixture('msgpack-c'))
    end)

    group.after_all(function(cg)
        wasm.drop(cg.m)
    end)
end

edges.test_empty_array = function(cg)
    local json_bytes = {string.byte('[]', 1, 2)}
    local result = wasm.call(cg.m, 't-encode', json_bytes)
    t.assert_equals(result, {true, {0x90}})
end

edges.test_rejects_non_finite_numbers = function(cg)
    for _, data in ipairs({
        {0xca, 0x7f, 0xc0, 0, 0}, -- float32 NaN
        {0x91, 0xcb, 0xff, 0xf0, 0, 0, 0, 0, 0, 0}, -- [-infinity]
        {0x81, 0xa1, 0x61, 0xca, 0x7f, 0x80, 0, 0}, -- {a = +infinity}
    }) do
        local result = wasm.call(cg.m, 't-decode', data)
        t.assert_equals(result[1], false)
        t.assert_equals(result[2].code, box.error.ILLEGAL_PARAMS)
        t.assert_str_contains(result[2].message, 'non-finite')
    end
end

g.test_encode_decode = function(cg)
    local tup = cg.params.data

    local expected = enc(tup)

    local json_str = json.encode(tup)
    local json_bytes = {string.byte(json_str, 1, #json_str)}
    local res = wasm.call(cg.m, 't-encode', json_bytes)
    t.assert(res[1])
    local actual = res[2]
    t.assert_equals(actual, expected)

    res = wasm.call(cg.m, 't-decode', expected)
    t.assert(res[1])
    local decoded_bytes = res[2]
    json_str = string.char(unpack(decoded_bytes))
    t.assert_equals(json.decode(json_str), tup)
end
