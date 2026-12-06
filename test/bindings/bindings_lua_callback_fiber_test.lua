local fio = require('fio')
local popen = require('popen')
local t = require('luatest')

package.path = './test/?.lua;' .. package.path
local utils = require('utils')

local g = t.group('bindings_lua_callback_fiber_test')
local child_path = fio.pathjoin(utils.get_test_dir(), 'bindings',
    'wasm_component_test', 'bindings_lua_callback_test', 'child.lua')

g.after_each(function(cg)
    if cg.child then cg.child:close() end
    if cg.workdir then fio.rmtree(cg.workdir) end
end)

local function run_case(cg, case)
    cg.workdir = fio.tempdir()
    local env = os.environ()
    env.LUA_PATH = package.path
    env.LUA_CPATH = package.cpath
    local child, err = popen.new({arg[-1], child_path, case, cg.workdir}, {
        env = env,
        stderr = popen.opts.PIPE,
    })
    t.assert(child, err)
    cg.child = child

    local status, wait_err = child:wait({timeout = 60})
    local stderr = child:read({stderr = true, timeout = 0}) or ''
    t.assert(status, ('Lua callback child did not exit (%s)\n%s'):format(tostring(wait_err), stderr))
    t.assert_equals(status.state, 'exited', stderr)
    t.assert_equals(status.exit_code, 0, stderr)
end

g.test_overlapping_callbacks_return_their_own_results = function(cg)
    run_case(cg, 'overlap')
end

g.test_callback_deadline_survives_a_fiber_yield = function(cg)
    run_case(cg, 'timeout')
end

g.test_cancel_while_lua_callback_is_pending = function(cg)
    run_case(cg, 'cancel')
end

g.test_callback_runs_in_guest_transaction = function(cg)
    run_case(cg, 'transaction')
end
