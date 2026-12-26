local fio = require('fio')
local popen = require('popen')
local t = require('luatest')

package.path = './test/?.lua;' .. package.path
local utils = require('utils')
local child_path = fio.pathjoin(utils.get_test_dir(), 'lualib', 'lifecycle_wait_child.lua')

local g = t.group('lifecycle_wait', t.helpers.matrix({
    case = {'cached_load', 'stream_load', 'callback_pool', 'callback_pending',
            'stats', 'concurrent_load', 'different_paths', 'failed_startup',
            'different_config', 'close_session', 'drop', 'drop_interpreter', 'reload_interpreter',
            'drop_during_open', 'cancel_drop', 'drop_with_saved_proxy', 'concurrent_sessions',
            'mixed_startup', 'load_config_snapshot', 'cancel_startup', 'cancel_stateless', 'cancel_cpu',
            'crossing_callbacks', 'run_startup', 'join_from_callback', 'detached_run',
            'cancel_initialization', 'drop_during_recovery', 'stale_interpreter', 'callback_child'},
}))

-- A blocked TX thread cannot run a timeout fiber in the same process.
g.test_completes = function(cg)
    local env = os.environ()
    env.LUA_PATH = package.path
    env.LUA_CPATH = package.cpath
    local child = assert(popen.new({arg[-1], child_path, cg.params.case}, {
        env = env,
        stderr = popen.opts.PIPE,
    }))
    -- The interpreter callback fixture includes the Python runtime.
    local timeout = cg.params.case:match('_interpreter$') and 120 or 30
    local status, err = child:wait({timeout = timeout})
    local stderr = child:read({stderr = true, timeout = 0}) or ''
    child:close()
    t.assert(status, ('child did not exit (%s)\n%s'):format(tostring(err), stderr))
    t.assert_equals(status.state, 'exited', stderr)
    t.assert_equals(status.exit_code, 0, stderr)
end
