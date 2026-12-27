local t = require('luatest')
local wasm = require('wasm')
local utils = require('test.utils')

local g = t.group()

g.test_get_component_exports = function()
    local path = utils.fixture('values-c')
    local m = wasm.load(path)
    local exports = wasm.exports(m)

    local function signature(param, result)
        return {params = {{'x', param}}, result = {result or param}}
    end

    local expected = {
        ['t-char'] = signature('char'),
        ['t-enum'] = signature('enum(red | black | navy-blue)'),
        ['t-flags'] = signature('flags(get, post, put, delete)'),
        ['t-list'] = signature('list<string>'),
        ['t-option'] = signature('option<u8>'),
        ['t-record'] = signature('record{x: u64, y: string}'),
        ['t-result'] = signature('bool', 'result<bool, string>'),
        ['t-string'] = signature('string'),
        ['t-tuple'] = signature(
            'tuple<bool, f32, string>',
            'tuple<bool, string>'
        ),
        ['t-variant'] = signature(
            'variant(none | any(bool) | restricted(list<string>))'
        ),
    }

    -- The interface and the root export the same numeric functions.
    local nums = {}
    expected['docs:adder/nums@0.1.0'] = nums
    for _, name in ipairs({
        'bool', 'f32', 'f64',
        's8', 's16', 's32', 's64',
        'u8', 'u16', 'u32', 'u64',
    }) do
        nums['t-' .. name] = signature(name)
        expected['t-' .. name] = signature(name)
    end
    t.assert_equals(exports, expected)
    wasm.drop(m)
end

g.test_call_interface_exports = function()
    local path = utils.fixture('values-c')
    local m = wasm.load(path)

    local res = wasm.batch(m, {
        {'t-bool', true},
        {'docs:adder/nums@0.1.0::t-bool', true},
        {'docs:adder/nums@0.1.0::t-u64', 1234567890},
        {'docs:adder/nums@0.1.0::t-f64', 3.1415},
    })
    t.assert_equals(res, {true, false, 1234567890 / 2, 3.1415 / 2})
    wasm.drop(m)
end

g.test_nested_exports = function()
    local path = utils.fixture('nested')
    local module = wasm.load(path)
    local exports, bound = wasm.exports(module), wasm.bind(module)
    t.assert(exports.wasimath.get)
    t.assert_equals(bound.wasimath.get(), 42)
    t.assert(exports['outer/inner'].get)
    t.assert_equals(wasm.call(module, 'outer/inner::get'), 42)
    t.assert_equals(bound['outer/inner'].get(), 42)
    t.assert(wasm.drop(module))
end
