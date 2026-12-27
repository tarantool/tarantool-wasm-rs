local fio = require('fio')
local t = require('luatest')
local utils = require('test.utils')

local g = t.group(nil, {
    {interpreter = false},
    {interpreter = true},
})

g.test_reentry_from_on_replace_is_rejected = function(cg)
    local mode = cg.params.interpreter and 'interpreter' or 'regular'
    utils.run_child('bindings/reentrancy_child.lua', 30, fio.tempdir(), mode)
end
