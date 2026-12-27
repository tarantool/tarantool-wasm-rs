local t = require('luatest')
local wasm = require('wasm')

package.path = './test/?.lua;' .. package.path
local utils = require('utils')
local g = t.group('bindings_timezone_test')

g.test_timezone_is_utc = function()
    local path = utils.fixture('timezone')
    local m = wasm.load(path)
    for _, seconds in ipairs({0, 1719792000}) do
        t.assert_equals(wasm.call(m, 'offset', seconds), 0)
        t.assert_equals(wasm.call(m, 'display', seconds), {
            ['utc-offset'] = 0,
            name = 'UTC',
            ['in-daylight-saving-time'] = false,
        })
    end
    wasm.drop(m)
end
