local t = require('luatest')
local wasm = require('wasm')
local fiber = require('fiber')
local utils = require('test.utils')

local g = t.group()
local wasm_path = utils.fixture('command-c')

g.before_each(function(cg)
    cg.module = wasm.load(wasm_path, {
        inherit_env = false,
        env = {PIPE_ECHO = '1'},
        inherit_stdin = false,
        inherit_stdout = false,
        inherit_stderr = false,
    })
end)

g.after_each(function(cg)
    if cg.process ~= nil then
        pcall(cg.process.close, cg.process, {timeout_ms = 5000})
    end
    if cg.module ~= nil then
        pcall(wasm.drop, cg.module)
    end
end)

g.test_write_after_guest_exit_reports_closed_reader = function(cg)
    cg.process = wasm.pipe.spawn(cg.module, {
        inherit_env = false,
        env = {EXIT_CODE = '0'},
    }, {capacity = 1})
    t.assert(cg.process:join({timeout_ms = 5000}))
    t.assert_not(cg.process:is_alive())
    t.assert_error_msg_contains(
        'pipe reader is closed',
        cg.process.write,
        cg.process,
        'x',
        {timeout_ms = 1000}
    )
end

g.test_join_preserves_binary_output_and_eof = function(cg)
    cg.process = wasm.pipe.spawn(cg.module, nil, {capacity = 64})
    local payload = 'left\0right\255'
    t.assert(cg.process:write(payload, {timeout_ms = 1000}))
    t.assert(cg.process:close_stdin())
    t.assert(cg.process:join({timeout_ms = 5000}))
    local data, eof = cg.process:read({max_bytes = 64, timeout_ms = 1000})
    t.assert_equals(data, payload)
    t.assert_not(eof)
    data, eof = cg.process:read({max_bytes = 64, timeout_ms = 1000})
    t.assert_equals(data, '')
    t.assert(eof)
end

g.test_uncontended_io_needs_no_fiber_channel = function(cg)
    local process = wasm.pipe.spawn(cg.module)
    cg.process = process
    local channel, count = fiber.channel, 0
    fiber.channel = function(...)
        count = count + 1
        return channel(...)
    end
    local ok, err = pcall(function()
        local data = string.rep('x', 4096)
        local opts = {timeout_ms = 5000}
        t.assert(process:write(data, opts))
        t.assert_equals(process:read(opts), data)
        t.assert(process:write(data, opts))
        t.assert_equals({process:read_any(opts)}, {'stdout', data, false})
    end)
    fiber.channel = channel
    t.assert(ok, tostring(err))
    t.assert_equals(count, 0)
end

g.test_queued_readers_keep_order_after_cancellation = function(cg)
    local process = wasm.pipe.spawn(cg.module)
    cg.process = process
    local opts = {max_bytes = 1, timeout_ms = 5000}
    local function reader()
        local f = fiber.create(process.read, process, opts)
        f:set_joinable(true)
        return f
    end
    local first, second, third = reader(), reader(), reader()
    first:cancel()
    t.assert_not(first:join(5))
    t.assert(process:write('abc'))
    t.assert(process:close_stdin())
    t.assert_equals({second:join(5)}, {true, 'a', false})
    t.assert_equals({third:join(5)}, {true, 'b', false})
    t.assert_equals(process:read(opts), 'c')
end

g.test_concurrent_round_trips_are_isolated = function(cg)
    local workers = {}
    local timeout = {timeout_ms = 5000}
    for i = 1, 8 do
        workers[i] = fiber.new(function(id)
            for cycle = 1, 8 do
                local process = wasm.pipe.spawn(cg.module, nil, {capacity = 64})
                local payload = ('%d-%d'):format(id, cycle)
                t.assert(process:write(payload, timeout))
                t.assert(process:close_stdin())
                t.assert_equals(process:read(timeout), payload)
                t.assert(process:join(timeout))
                t.assert(process:close(timeout))
            end
        end, i)
        workers[i]:set_joinable(true)
    end
    for _, worker in ipairs(workers) do
        local ok, err = worker:join(30)
        t.assert(ok, tostring(err))
    end
end

g.test_cancelled_read_any_releases_both_streams = function(cg)
    local process = wasm.pipe.spawn(cg.module)
    cg.process = process
    local reader = fiber.create(process.read_any, process)
    reader:set_joinable(true)
    t.assert_error_msg_contains(
        'invalid pipe stream',
        process.read,
        process,
        {stream = false}
    )
    t.assert_error_msg_contains(
        'timed out',
        process.read,
        process,
        {timeout_ms = 10}
    )
    reader:cancel()
    t.assert_not(reader:join(1))

    t.assert(process:write('after cancel'))
    t.assert(process:close_stdin())
    t.assert_equals(process:read({timeout_ms = 1000}), 'after cancel')
    local _, eof = process:read({stream = 'stderr', timeout_ms = 1000})
    t.assert(eof)
end

g.test_atomic_write_timeout = function(cg)
    wasm.drop(cg.module)
    cg.module = wasm.load(wasm_path, {
        inherit_env = false,
        env = {PIPE_ECHO = '1', PIPE_DELAY = '1'},
        inherit_stdin = false,
        inherit_stdout = false,
        inherit_stderr = false,
    })
    cg.process = wasm.pipe.spawn(cg.module, nil, {capacity = 4})
    t.assert(cg.process:write('abcd', {timeout_ms = 1000}))
    local ok, err =
        pcall(cg.process.write, cg.process, 'ef', {timeout_ms = 20})
    t.assert_not(ok)
    t.assert_str_contains(tostring(err), 'timed out')
    t.assert(cg.process:close_stdin())
    local data = cg.process:read({max_bytes = 8, timeout_ms = 1000})
    t.assert_equals(data, 'abcd')
end

g.test_read_any_skips_busy_stderr = function(cg)
    local process = wasm.pipe.spawn(cg.module, nil, {capacity = 4})
    cg.process = process
    local done = fiber.channel(1)
    fiber.create(function()
        done:put({
            pcall(
                process.read,
                process,
                {stream = 'stderr', timeout_ms = 5000}
            ),
        })
    end)
    -- EOF on stderr depends on draining the full stdout queue.
    assert(process:write('abcd', {timeout_ms = 1000}))
    assert(process:write('efgh', {timeout_ms = 1000}))
    assert(process:close_stdin())
    t.assert_equals(
        {process:read_any({timeout_ms = 1000})},
        {'stdout', 'abcd', false}
    )
    t.assert_equals(process:read({timeout_ms = 1000}), 'efgh')
    t.assert_equals(done:get(1), {true, '', true})
    t.assert(process:join({timeout_ms = 1000}))
end

g.test_cancel_pipe_spawn_before_publication = function(cg)
    local before = wasm.stats().current.runs
    local done = fiber.channel(1)
    local worker = fiber.create(function()
        done:put({pcall(wasm.pipe.spawn, cg.module)})
    end)
    t.assert(done:is_empty(), 'pipe.spawn did not yield during startup')
    worker:cancel()
    local ok, err = unpack(assert(done:get(2)))
    t.assert_not(ok)
    t.assert_str_contains(tostring(err), 'cancel')
    t.assert_equals(wasm.stats().current.runs, before)
end

g.test_read_any_drains_both_outputs = function(cg)
    wasm.drop(cg.module)
    cg.module = wasm.load(wasm_path, {
        inherit_env = false,
        env = {PIPE_ECHO = '1', PIPE_STDERR = '1'},
        inherit_stdin = false,
        inherit_stdout = false,
        inherit_stderr = false,
    })
    cg.process = wasm.pipe.spawn(cg.module, nil, {capacity = 16})
    t.assert(cg.process:write('both', {timeout_ms = 1000}))
    t.assert(cg.process:close_stdin())
    local values = {stdout = '', stderr = ''}
    while true do
        local stream, data, eof =
            cg.process:read_any({max_bytes = 16, timeout_ms = 1000})
        if stream == nil then
            t.assert(eof)
            break
        end
        values[stream] = values[stream] .. data
    end
    t.assert_equals(values, {stdout = 'both', stderr = 'both'})
end

g.test_static_stdio_override_is_rejected = function(cg)
    local ok, err =
        pcall(wasm.pipe.spawn, cg.module, {inherit_stdout = false})
    t.assert_not(ok)
    t.assert_str_contains(tostring(err), 'must not set `inherit_stdout`')
end

g.test_join_timeout_then_cancel_is_cached = function(cg)
    wasm.drop(cg.module)
    cg.module = wasm.load(wasm_path, {
        inherit_env = false,
        env = {PIPE_ECHO = '1', PIPE_DELAY = '1'},
        inherit_stdin = false,
        inherit_stdout = false,
        inherit_stderr = false,
    })
    cg.process = wasm.pipe.spawn(cg.module, nil, {capacity = 64})
    local ok, err = pcall(cg.process.join, cg.process, {timeout_ms = 20})
    t.assert_not(ok)
    t.assert_str_contains(tostring(err), 'timed out')
    t.assert(cg.process:is_alive())
    t.assert(cg.process:cancel())
    ok, err = pcall(cg.process.join, cg.process, {timeout_ms = 5000})
    t.assert_not(ok)
    t.assert_str_contains(tostring(err), 'canceled')
    local again_ok, again_err =
        pcall(cg.process.join, cg.process, {timeout_ms = 100})
    t.assert_not(again_ok)
    t.assert_str_contains(tostring(again_err), 'canceled')
end

g.test_module_drop_does_not_stop_pipe = function(cg)
    cg.process = wasm.pipe.spawn(cg.module, nil, {capacity = 64})
    t.assert(wasm.drop(cg.module))
    cg.module = nil
    t.assert(cg.process:write('alive', {timeout_ms = 1000}))
    t.assert(cg.process:close_stdin())
    local data = cg.process:read({max_bytes = 64, timeout_ms = 1000})
    t.assert_equals(data, 'alive')
    t.assert(cg.process:join({timeout_ms = 5000}))
end

g.test_close_is_idempotent = function(cg)
    cg.process = wasm.pipe.spawn(cg.module, nil, {capacity = 64})
    t.assert(cg.process:close({timeout_ms = 5000}))
    t.assert(cg.process:close({timeout_ms = 5000}))
    t.assert_not(cg.process:is_alive())
end

g.test_is_alive_tracks_worker_before_join = function(cg)
    cg.process = wasm.pipe.spawn(cg.module, nil, {capacity = 64})
    t.assert(cg.process:close_stdin())
    while true do
        local stream = cg.process:read_any({max_bytes = 64, timeout_ms = 1000})
        if stream == nil then
            break
        end
    end
    local deadline = fiber.time() + 2
    while cg.process:is_alive() and fiber.time() < deadline do
        fiber.sleep(0.001)
    end
    t.assert_not(cg.process:is_alive())
    t.assert(cg.process:join({timeout_ms = 1000}))
end
