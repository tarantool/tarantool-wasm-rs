local fio = require('fio')
local popen = require('popen')
local t = require('luatest')

package.path = './test/?.lua;' .. package.path
local utils = require('utils')

local test_group = 'bindings_reentrancy_test'

local g = t.group(test_group)

g.after_each(function(cg)
    if cg.child ~= nil then
        cg.child:close()
        cg.child = nil
    end
end)

-- Regression test: a host call made by the guest that synchronously triggers a
-- Lua trigger re-entering the same instance must fail with a clean
-- "reentrant WASM call" error. Host-call tasks run on the TX thread / the
-- transaction fiber, not on the fiber that entered the guest, so without the
-- call chain being installed around them the re-entrancy check used to see an
-- empty chain and the nested call deadlocked the instance.
--
-- The scenario runs in a child process: on the buggy runtime nothing in-process
-- can time out, so the parent enforces the wall-clock bound and fails fast.
g.test_reentrant_call_from_trigger_is_rejected = function(cg)
    local root = fio.abspath(fio.pathjoin(utils.get_test_dir(), '..'))
    local child_script = fio.pathjoin(
        utils.get_test_dir(),
        'tarantool_bindings',
        'wasm_component_test',
        'bindings_reentrancy_test',
        'child.lua'
    )

    local env = os.environ()
    env.WASM_REPO = root
    env.LUA_PATH = package.path
    env.LUA_CPATH = package.cpath

    local child, err = popen.new({ arg[-1], child_script }, {
        env = env,
        stdin = popen.opts.PIPE,
        stdout = popen.opts.PIPE,
        stderr = popen.opts.PIPE,
    })
    t.assert(child, err)
    cg.child = child

    local out, read_err = child:read({ timeout = 120 })
    if out == nil then
        local stderr = child:read({ stderr = true, timeout = 0 }) or ''
        t.fail(('child did not finish (re-entrancy deadlock?): %s; stderr: %s'):format(
            read_err, stderr
        ))
    end
    if out ~= 'ok\n' then
        local stderr = child:read({ stderr = true, timeout = 0 }) or ''
        t.fail(('unexpected child output: %q; stderr: %s'):format(out, stderr))
    end

    local status, wait_err = child:wait({ timeout = 30 })
    if status == nil then
        t.fail(('child did not exit: %s'):format(wait_err))
    end
    t.assert_equals(status.state, 'exited')
    t.assert_equals(status.exit_code, 0)
end
