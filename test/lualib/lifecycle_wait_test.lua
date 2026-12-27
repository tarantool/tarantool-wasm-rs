local t = require('luatest')
local utils = require('test.utils')

local g = t.group(nil, t.helpers.matrix({
    case = {
        'cached_load',
        'stream_load',
        'callback_pool',
        'callback_pending',
        'stats',
        'concurrent_load',
        'different_paths',
        'failed_startup',
        'different_config',
        'close_session',
        'drop',
        'drop_interpreter',
        'reload_interpreter',
        'drop_during_open',
        'cancel_drop',
        'drop_with_saved_proxy',
        'concurrent_sessions',
        'mixed_startup',
        'load_config_snapshot',
        'cancel_startup',
        'cancel_stateless',
        'cancel_cpu',
        'crossing_callbacks',
        'run_startup',
        'join_from_callback',
        'detached_run',
        'cancel_initialization',
        'drop_during_recovery',
        'stale_interpreter',
        'callback_child',
    },
}))

g.test_completes = function(cg)
    -- The interpreter callback fixture includes the Python runtime.
    local case = cg.params.case
    local timeout = case:match('_interpreter$') and 120 or 30
    utils.run_child('lualib/lifecycle_wait_child.lua', timeout, case)
end
