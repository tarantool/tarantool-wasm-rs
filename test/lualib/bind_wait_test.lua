local fio = require('fio')
local popen = require('popen')
local t = require('luatest')

package.path = './test/?.lua;' .. package.path
local utils = require('utils')

local g = t.group('bind_wait')
local child_path = fio.pathjoin(utils.get_test_dir(), 'lualib', 'bind_wait_child.lua')

local function run_case(case)
    -- Each child starts with an empty tx_user pool, including on a test rerun.
    local env = os.environ()
    env.LUA_PATH = package.path
    env.LUA_CPATH = package.cpath
    local child = assert(popen.new({arg[-1], child_path, case}, {
        env = env,
        stderr = popen.opts.PIPE,
    }))
    local status, err = child:wait({timeout = 120})
    local stderr = child:read({stderr = true, timeout = 0}) or ''
    child:close()
    t.assert(status, err or stderr)
    t.assert_equals(status.state, 'exited', stderr)
    t.assert_equals(status.exit_code, 0, stderr)
end

g.test_nested_calls_with_one_tx_user_fiber = function()
    run_case('nested_calls')
end

g.test_completion_does_not_wake_next_wait = function()
    run_case('next_wait')
end
