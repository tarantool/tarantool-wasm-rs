local fio = require('fio')
local popen = require('popen')
local t = require('luatest')

package.path = './test/?.lua;' .. package.path
local utils = require('utils')

local g = t.group('bindings_reentrancy_test', {
    {interpreter = false},
    {interpreter = true},
})
local child_path = fio.pathjoin(utils.get_test_dir(), 'tarantool_bindings',
    'wasm_component_test', 'bindings_reentrancy_test', 'child.lua')

g.after_each(function(cg)
    if cg.child then cg.child:close() end
    if cg.workdir then fio.rmtree(cg.workdir) end
end)

g.test_reentry_from_on_replace_is_rejected = function(cg)
    cg.workdir = fio.tempdir()
    local env = os.environ()
    env.LUA_PATH = package.path
    env.LUA_CPATH = package.cpath
    local mode = cg.params.interpreter and 'interpreter' or 'regular'
    local child, err = popen.new({arg[-1], child_path, cg.workdir, mode}, {
        env = env,
        stderr = popen.opts.PIPE,
    })
    t.assert(child, err)
    cg.child = child

    -- Bound the test even if the trigger and the WASM worker wait on each other.
    local status, wait_err = child:wait({timeout = 30})
    local stderr = child:read({stderr = true, timeout = 0}) or ''
    t.assert(status, ('reentry test child did not exit (%s)\n%s'):format(tostring(wait_err), stderr))
    t.assert_equals(status.state, 'exited', stderr)
    t.assert_equals(status.exit_code, 0, stderr)
end
