local fio = require('fio')
local t = require('luatest')
local utils = require('test.utils')

local g = t.group()

local function run_case(case)
    utils.run_child('bindings/lua_callback_child.lua', 60, case, fio.tempdir())
end

g.test_overlapping_callbacks_return_their_own_results = function()
    run_case('overlap')
end

g.test_callback_deadline_survives_a_fiber_yield = function()
    run_case('timeout')
end

g.test_cancel_while_lua_callback_is_pending = function()
    run_case('cancel')
end

g.test_callback_runs_in_guest_transaction = function()
    run_case('transaction')
end
