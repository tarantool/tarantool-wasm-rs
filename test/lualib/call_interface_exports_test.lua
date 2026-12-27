local t = require('luatest')
local wasm = require('wasm')

package.path = "./test/?.lua;" .. package.path
local utils = require('utils')

local g = t.group("call_interface_exports")

g.test_get_component_exports = function()
    local path = utils.fixture('values-c')
    local m = wasm.load(path)

    local res = wasm.batch(m, {
        {"t-bool", true},
        {"docs:adder/nums@0.1.0::t-bool", true},
        {"docs:adder/nums@0.1.0::t-u64", 1234567890},
        {"docs:adder/nums@0.1.0::t-f64", 3.1415},
    })
    t.assert_equals(res, {true, false, 1234567890 / 2, 3.1415 / 2})
end

g.test_nested_exports = function()
    local path = utils.fixture('nested')
    local module = wasm.load(path)
    local exports, bound = wasm.exports(module), wasm.bind(module)
    t.assert(exports.wasimath.get)
    t.assert_equals(bound.wasimath.get(), 42)
    t.assert(exports["outer/inner"].get)
    t.assert_equals(wasm.call(module, "outer/inner::get"), 42)
    t.assert_equals(bound["outer/inner"].get(), 42)
    t.assert(wasm.drop(module))
end
