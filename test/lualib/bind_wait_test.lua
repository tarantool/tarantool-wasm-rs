local t = require('luatest')
local utils = require('test.utils')

local g = t.group()

-- Start each case with an empty tx_user pool, including on a test rerun.
local function run_case(case)
    utils.run_child('lualib/bind_wait_child.lua', 120, case)
end

g.test_nested_calls_with_one_tx_user_fiber = function()
    run_case('nested_calls')
end

g.test_completion_does_not_wake_next_wait = function()
    run_case('next_wait')
end
