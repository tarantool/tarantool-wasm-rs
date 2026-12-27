local fio = require('fio')
local popen = require('popen')
local t = require('luatest')
local utils = require('test.utils')
local cases = t.helpers.matrix({
    engine = {'memtx', 'vinyl'},
    scenario = {'semantics', 'pool', 'shutdown', 'run'},
})
table.insert(cases, {engine = 'memtx', scenario = 'non_mvcc'})
table.insert(cases, {engine = 'memtx', scenario = 'space_lookup_conflict'})
table.insert(cases, {engine = 'vinyl', scenario = 'iterator_error'})
for _, engine in ipairs({'memtx', 'vinyl'}) do
    table.insert(cases, {engine = engine, scenario = 'cancel_isolated'})
end
for _, scenario in ipairs({'cancel_streams', 'cancel_race', 'shutdown_cpu'}) do
    table.insert(cases, {engine = 'memtx', scenario = scenario})
end
local g = t.group(nil, cases)

g.after_each(function(cg)
    if cg.child then
        cg.child:close()
    end
    if cg.workdir then
        fio.rmtree(cg.workdir)
    end
end)

g.test_txn_survives_pipe_round_trips = function(cg)
    if cg.params.scenario == 'iterator_error' then
        t.tarantool.skip_if_not_debug()
    end
    local child_script = fio.abspath('test/bindings/pipe_txn_child.lua')
    cg.workdir = fio.tempdir()
    local env = utils.child_env()
    env.WASM_TXN_WORKDIR = cg.workdir
    env.WASM_TXN_SCENARIO = cg.params.scenario
    env.WASM_TXN_ENGINE = cg.params.engine
    local child, err = popen.new({arg[-1], child_script}, {
        env = env,
        stdout = popen.opts.PIPE,
        stderr = popen.opts.PIPE,
    })
    t.assert(child, err)
    cg.child = child

    -- Allow component compilation, but bound even a complete TX deadlock.
    local out, read_err = child:read({timeout = 180})
    local status, wait_err = child:wait({timeout = 10})
    local stderr = child:read({stderr = true, timeout = 0}) or ''
    if out ~= 'ok\n' then
        local path = fio.pathjoin(cg.workdir, 'tarantool.log')
        local log = fio.path.exists(path) and utils.read_file(path) or ''
        t.assert_equals(out, 'ok\n', tostring(read_err) .. stderr .. log)
    end
    t.assert(status, tostring(wait_err) .. '; ' .. stderr)
    t.assert_equals(status.state, 'exited')
    t.assert_equals(status.exit_code, 0, stderr)
end
