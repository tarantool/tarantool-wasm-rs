local t = require('luatest')
local wasm = require('wasm')
local ffi = require('ffi')

package.path = "./test/?.lua;" .. package.path
local utils = require('utils')

local g = t.group('export_test', t.helpers.matrix({lang = utils.fixture_languages()}))

g.before_all(function(cg)
    cg.m = wasm.load(utils.fixture('values-' .. cg.params.lang))
end)

-- boolean
g.test_bool_true = function(cg)
    local res = wasm.call(cg.m, "t-bool", true)
    t.assert_equals(res, true)
end

g.test_bool_false = function(cg)
    local res = wasm.call(cg.m, "t-bool", false)
    t.assert_equals(res, false)
end

-- signed integers
g.test_s8 = function(cg)
    for _, value in ipairs({-128, 127}) do
        t.assert_equals(wasm.call(cg.m, "t-s8", value), value)
    end
end

g.test_s16 = function(cg)
    for _, value in ipairs({-32768, 32767}) do
        t.assert_equals(wasm.call(cg.m, "t-s16", value), value)
    end
end

g.test_s32 = function(cg)
    for _, value in ipairs({-2147483648, 2147483647}) do
        t.assert_equals(wasm.call(cg.m, "t-s32", value), value)
    end
end

g.test_s64 = function(cg)
    local value = 9007199254740991
    t.assert_equals(wasm.call(cg.m, "t-s64", value), value)
end

g.test_s64_negative = function(cg)
    t.skip_if(
        cg.params.lang == "js",
        "componentize-js traps when lowering a negative s64 result"
    )
    local value = -9007199254740991
    t.assert_equals(wasm.call(cg.m, "t-s64", value), value)
end

-- unsigned integers
g.test_u8 = function(cg)
    for _, value in ipairs({0, 255}) do
        t.assert_equals(wasm.call(cg.m, "t-u8", value), value)
    end
end

g.test_u16 = function(cg)
    for _, value in ipairs({0, 65535}) do
        t.assert_equals(wasm.call(cg.m, "t-u16", value), value)
    end
end

g.test_u32 = function(cg)
    for _, value in ipairs({0, 2147483647}) do
        t.assert_equals(wasm.call(cg.m, "t-u32", value), value)
    end
end

g.test_u32_high_bit = function(cg)
    t.skip_if(
        cg.params.lang == "js",
        "componentize-js corrupts u32 results with the high bit set"
    )
    for _, value in ipairs({2147483648, 4294967295}) do
        t.assert_equals(wasm.call(cg.m, "t-u32", value), value)
    end
end

g.test_u64 = function(cg)
    for _, value in ipairs({0, 9007199254740991, ffi.cast('uint64_t', -1)}) do
        t.assert_equals(wasm.call(cg.m, "t-u64", value), value)
    end
end

-- floats
g.test_f32 = function(cg)
    local res = wasm.call(cg.m, "t-f32", 3.14)
    t.assert_almost_equals(res, 3.14, 1e-6)
end

g.test_f64 = function(cg)
    local res = wasm.call(cg.m, "t-f64", 2.718281828459)
    t.assert_almost_equals(res, 2.718281828459, 1e-12)
end

-- char
g.test_char = function(cg)
    local res = wasm.call(cg.m, "t-char", "a")
    t.assert_equals(res, "a")
end

-- string
g.test_string = function(cg)
    local res = wasm.call(cg.m, "t-string", "test_string")
    t.assert_equals(res, "test_string")
end

-- list<string>
g.test_list_empty = function(cg)
    local res = wasm.call(cg.m, "t-list", {})
    t.assert_equals(res, {})
end

g.test_list_not_empty = function(cg)
    local res = wasm.call(cg.m, "t-list", {"s1", "s2", "s3"})
    t.assert_equals(res, {"s1", "s2", "s3"})
end

-- option<u8>
g.test_option_none = function(cg)
    t.assert_equals(wasm.call(cg.m, "t-option", nil), nil)
end

g.test_option_not_none = function(cg)
    t.assert_equals(wasm.call(cg.m, "t-option", 0), 0)
    t.assert_equals(wasm.call(cg.m, "t-option", 255), 255)
end

-- result<bool, string>
g.test_result_ok = function(cg)
    t.assert_equals(wasm.call(cg.m, "t-result", true), {true, true})
end

g.test_result_error = function(cg)
    t.assert_equals(wasm.call(cg.m, "t-result", false), {false, "error"})
end

-- tuple
g.test_tuple = function(cg)
    local res = wasm.call(cg.m, "t-tuple", {false, 3.14, "tuple"})
    t.assert_equals(res, {false, "tuple"})
end

-- record
g.test_record = function(cg)
    local res = wasm.call(cg.m, "t-record", {x = 1, y = "2"})
    t.assert_equals(res, {x = 1, y = "2"})
end

-- variant
g.test_variant_none = function(cg)
    local res = wasm.call(cg.m, "t-variant", {none = true})
    t.assert_equals(res, {})
end

g.test_variant_bool = function(cg)
    local res = wasm.call(cg.m, "t-variant", {any = true})
    t.assert_equals(res, {any = true})
end

g.test_variant_list = function(cg)
    local res = wasm.call(cg.m, "t-variant", { restricted = {"s1", "s2"} })
    t.assert_equals(res, {restricted = {"s1", "s2"}})
end

-- enum
g.test_enum = function(cg)
    local res

    res = wasm.call(cg.m, "t-enum", "red")
    t.assert_equals(res, "red")

    res = wasm.call(cg.m, "t-enum", "black")
    t.assert_equals(res, "black")

    res = wasm.call(cg.m, "t-enum", "navy-blue")
    t.assert_equals(res, "navy-blue")
end

-- flags
g.test_flags = function(cg)
    local res

    res = wasm.call(cg.m, "t-flags", {})
    t.assert_equals(res, {})

    res = wasm.call(cg.m, "t-flags", { "get", "put"})
    t.assert_equals(res, { "get", "put" })
end
