local fiber = require('fiber')
local fio = require('fio')
local wasm = require('wasm')
local utils = require('utils')

local dir = utils.get_test_dir()
local callbacks = fio.pathjoin(dir, 'bindings', 'wasm_component_test', 'bindings_lua_callback_test')
local path = fio.pathjoin(dir, 'lualib', 'wasm_component_test', 'export_test',
    'c', 'adder.component.wasm')

local function start_load(opts, filename)
    local done = fiber.channel(1)
    -- fiber.create returns at the first yield, while load waits for the worker.
    fiber.create(function()
        done:put({pcall(wasm.load, filename or path, opts)})
    end)
    assert(done:is_empty(), 'load did not yield during startup')
    return done
end

local function cached_load()
    local first_load = start_load({})
    local cwd = fio.cwd()
    assert(fio.chdir(fio.dirname(path)))
    local relative = start_load({}, fio.basename(path))
    assert(fio.chdir(cwd))
    local loaded, first = unpack(assert(first_load:get(5)))
    assert(loaded, tostring(first))
    local success, module = unpack(assert(relative:get(5)))
    assert(success and wasm.drop(module), tostring(module))

    for _, opts in ipairs({{}, {interpreter = true}}) do
        for _, invalid in ipairs({'', path .. '.missing', path .. '/.', path .. '/'}) do
            local ok, err = unpack(assert(start_load(opts, invalid):get(5)))
            assert(not ok and tostring(err):find('failed to canonicalize', 1, true), tostring(err))
        end
    end

    local hits = wasm.stats().cache.components.hits
    local done = start_load({})
    assert(wasm.stats().current.modules == 1)
    local ok, second = unpack(assert(done:get(5)))
    assert(ok and second ~= first, tostring(second))
    assert(wasm.stats().cache.components.hits == hits + 1)
    assert(wasm.drop(first) and wasm.drop(second))
end

local function stream_load()
    local ffi = require('ffi')
    ffi.cdef('int mkfifo(const char *pathname, unsigned int mode);')
    local tmp = fio.tempdir()
    local fifo = fio.pathjoin(tmp, 'component')
    local alias = fio.pathjoin(tmp, 'alias')
    assert(fio.symlink(fifo, alias))
    local file = assert(io.open(path, 'rb'))
    local bytes = file:read('*a')
    file:close()
    assert(wasm.drop(wasm.load(path)))
    local done = fiber.channel(1)
    for _, cancel in ipairs({false, true}) do
        assert(ffi.C.mkfifo(fifo, 384) == 0)
        local reader = fiber.create(function()
            done:put({pcall(wasm.load, cancel and fifo or alias)})
        end)
        local writer = assert(fio.open(fifo, {'O_WRONLY'}))
        -- Once connected the writer can unlink the FIFO. The loader must
        -- keep reading from the same descriptor.
        assert(fio.unlink(fifo))
        -- A reader waiting for bytes must not prevent an unrelated cache hit.
        local ok, module = unpack(assert(start_load({}):get(3)))
        assert(ok and wasm.drop(module))
        if cancel then
            reader:cancel()
        else
            assert(writer:write(bytes))
            writer:close()
        end
        local loaded, result = unpack(assert(done:get(5)))
        if cancel then
            assert(not loaded and tostring(result):find('cancel', 1, true), tostring(result))
            writer:close()
        else
            assert(loaded and wasm.drop(result), tostring(result))
        end
    end
    fio.rmtree(tmp)
end

local function startup(case)
    local opts = {interpreter = true}
    if case == 'failed_startup' then opts.memory_limit = 1 end
    local yield, sleep = fiber.yield, fiber.sleep
    if case == 'different_config' or case == 'failed_startup' then
        -- Hold the first load at its first yield until the second fiber
        -- has received its resolved path, regardless of loader speed.
        local waits = wasm.stats().worker_wait.count
        local function wait_for_second()
            fiber.yield, fiber.sleep = yield, sleep
            repeat yield() until wasm.stats().worker_wait.count > waits
        end
        fiber.yield, fiber.sleep = wait_for_second, wait_for_second
    end
    local done = start_load(opts)
    assert(fiber.yield == yield, 'first load missed the scheduling barrier')
    if case == 'stats' then
        assert(wasm.stats().current.interpreters == 0)
        local result = assert(done:get(5), 'load did not finish')
        assert(result[1], tostring(result[2]))
        assert(wasm.stats().current.interpreters == 1)
        assert(wasm.drop(result[2]))
        return
    end
    -- Distinct spellings of one file must share the same startup reservation.
    local second_path = fio.dirname(path) .. '/./' .. fio.basename(path)
    if case == 'different_paths' then
        second_path = fio.pathjoin(dir, 'lualib', 'wasm_component_test',
            'cancel_run_test', 'adder.component.wasm')
    end
    local ok, second = pcall(wasm.load, second_path, {
        interpreter = true, inherit_env = case ~= 'different_config',
    })
    local result = assert(done:get(5), 'first load did not finish')
    if case == 'different_config' then
        assert(not ok and tostring(second):find('different config', 1, true), tostring(second))
        assert(result[1] and wasm.drop(result[2]))
        return
    end
    assert(ok and type(second) == 'string', tostring(second))
    assert(wasm.stats().current.interpreters == (case == 'different_paths' and 2 or 1))
    if case == 'failed_startup' then
        assert(not result[1] and tostring(result[2]):find('memory'), tostring(result[2]))
    else
        assert(result[1] and type(result[2]) == 'string', tostring(result[2]))
        assert(result[2] ~= second)
        assert(wasm.bind(result[2])['t-u8'](42) == 42)
        assert(wasm.drop(result[2]))
        assert(wasm.stats().current.interpreters == 1)
    end
    if case ~= 'different_paths' then
        assert(wasm.bind(second)['t-u8'](42) == 42)
    end
    assert(wasm.drop(second))
    assert(wasm.stats().current.interpreters == 0)
end

local function drop_during_open()
    local module = wasm.load(path)
    local done = fiber.channel(1)
    fiber.create(function()
        done:put({pcall(wasm.open_session, module)})
    end)
    assert(done:is_empty(), 'open_session did not yield during startup')
    assert(wasm.drop(module))
    local replacement = wasm.load(path)
    local result = assert(done:get(5), 'open_session did not finish')
    assert(not result[1] and tostring(result[2]):find('not found', 1, true), tostring(result[2]))
    assert(wasm.stats().current.sessions == 0)

    local session = wasm.open_session(replacement)
    assert(wasm.session_call(session, 't-u8', 42) == 42)
    assert(wasm.close_session(session))
    assert(wasm.drop(replacement))
end

local function assert_rejected(operation, target)
    local ok, err = pcall(operation, target)
    assert(not ok and tostring(err):find('reentrant WASM call rejected', 1, true), tostring(err))
end

local function close_from_callback(case)
    local module = wasm.load(fio.pathjoin(callbacks, 'c', 'command.wasm'))
    local session = wasm.open_session(module)
    local other = wasm.open_session(module)
    local run = 'wasi:cli/run@0.2.12::run'
    local rejected = false
    wasm.register_callback('command-handler', function()
        assert_rejected(wasm[case], case == 'drop' and module or session)
        assert(wasm.close_session(other))
        rejected = true
        return true
    end)
    assert(wasm.session_call(session, run)[1])
    assert(rejected)
    -- Rejection must leave both registry entries intact.
    wasm.register_callback('command-handler', function() return true end)
    assert(wasm.session_call(session, run)[1])
    assert(wasm.close_session(session))
    assert(wasm.drop(module))
    wasm.unregister_callback('command-handler')
end

local function reload_interpreter()
    local component = fio.pathjoin(dir, '..', 'guests', 'python', 'interpreter', 'adder.wasm')
    local old = wasm.load(component, {interpreter = true})
    assert(wasm.interpreter_exec(old, [[
from twr_python_sdk import tarantool as box
def invoke():
    with box.lua_callback('reenter') as callback:
        return callback('x')
]]))
    local entered, proceed, done = fiber.channel(1), fiber.channel(1), fiber.channel(2)
    local replacement
    wasm.register_callback('reenter', function()
        entered:put(true)
        assert(proceed:get(10))
        return wasm.interpreter_exec(replacement, 'x = 42')
    end)
    fiber.create(function() done:put({pcall(wasm.interpreter_call, old, 'invoke')}) end)
    assert(entered:get(5))
    -- The old worker is still in the callback when its path becomes reusable.
    fiber.create(function() done:put({pcall(wasm.drop, old)}) end)
    replacement = wasm.load(component, {interpreter = true})
    proceed:put(true)
    for _ = 1, 2 do
        local result = assert(done:get(5), 'reload blocked on the old interpreter')
        assert(result[1] and result[2], tostring(result[2]))
    end
    assert(wasm.drop(replacement))
    wasm.unregister_callback('reenter')
end

local function drop_interpreter()
    local component = fio.pathjoin(callbacks, 'python', 'adder.wasm')
    local module = wasm.load(component, {interpreter = true})
    local alias = wasm.load(component, {interpreter = true})
    local bound = wasm.bind(module)
    wasm.register_callback('drop-handler', function()
        -- Only dropping the last reference waits for the active worker.
        assert(wasm.drop(alias))
        assert_rejected(wasm.drop, module)
        return true
    end)
    local result = bound.invoke('drop-handler', utils.enc({}))
    assert(result[1], result[2])
    assert(wasm.drop(module))
    assert(wasm.stats().current.interpreters == 0)
    wasm.unregister_callback('drop-handler')
end

local function cancel_drop()
    local module = wasm.load(fio.pathjoin(callbacks, 'c', 'command.wasm'))
    local session = wasm.open_session(module)
    local entered, release = fiber.channel(1), fiber.channel(1)
    local called, dropped = fiber.channel(1), fiber.channel(1)
    wasm.register_callback('command-handler', function()
        entered:put(true)
        return assert(release:get(5))
    end)
    fiber.create(function()
        called:put(wasm.session_call(session, 'wasi:cli/run@0.2.12::run')[1])
    end)
    assert(entered:get(5))
    local waits = wasm.stats().worker_wait.count
    local closer = fiber.create(function() dropped:put({pcall(wasm.drop, module)}) end)
    assert(dropped:is_empty() and wasm.stats().current.sessions == 0)
    closer:cancel()
    local ok, err = unpack(assert(dropped:get(5)))
    assert(not ok and tostring(err):find('cancel', 1, true), tostring(err))
    release:put(true)
    assert(called:get(5))
    -- Both the outstanding call and the detached join must finish.
    while wasm.stats().worker_wait.count < waits + 2 do fiber.sleep(0.001) end
    wasm.unregister_callback('command-handler')
end

local function drop_with_saved_proxy()
    local module = wasm.load(path, {interpreter = true})
    local proxy = wasm.bind(module)
    assert(proxy['t-u8'](42) == 42)
    local done = fiber.channel(1)
    fiber.create(function()
        done:put({pcall(wasm.drop, module)})
    end)
    assert(done:is_empty(), 'drop did not yield while closing the interpreter')

    -- Close has been sent. A call queued behind it may itself yield, so use
    -- separate fibers to keep calling the proxy while drop joins the worker.
    local attempts = 16
    local calls = fiber.channel(attempts)
    local started = 0
    while done:is_empty() and started < attempts do
        started = started + 1
        fiber.create(function()
            calls:put({pcall(proxy['t-u8'], 42)})
        end)
        fiber.sleep(0)
    end
    local result = assert(done:get(5), 'drop did not finish')
    assert(result[1] and result[2] == true, tostring(result[2]))
    for _ = 1, started do
        local call = assert(calls:get(5), 'saved proxy call did not finish')
        assert(not call[1], 'saved proxy call succeeded after Close')
    end
    local ok, err = pcall(proxy['t-u8'], 42)
    assert(not ok and tostring(err):find('worker is no longer available', 1, true), tostring(err))
    assert(wasm.stats().current.interpreters == 0)
end

local function crossing_callbacks()
    local module = wasm.load(fio.pathjoin(callbacks, 'c', 'command.wasm'))
    local a, b = wasm.open_session(module), wasm.open_session(module)
    local entered, proceed, done = fiber.channel(2), fiber.channel(2), fiber.channel(2)
    local other = b
    wasm.register_callback('command-handler', function()
        local target = other
        entered:put(true)
        assert(proceed:get(5))
        assert_rejected(wasm.close_session, target)
        entered:put(true)
        assert(proceed:get(5))
        return true
    end)
    for _, session in ipairs({a, b}) do
        fiber.create(function()
            done:put({pcall(wasm.session_call, session, 'wasi:cli/run@0.2.12::run')})
        end)
        assert(entered:get(5))
        other = a
    end
    -- Keep both callbacks active until both close attempts return.
    for _ = 1, 2 do proceed:put(true) end
    for _ = 1, 2 do assert(entered:get(5), 'crossing callbacks blocked') end
    for _ = 1, 2 do proceed:put(true) end
    for _ = 1, 2 do
        local ok, result = unpack(assert(done:get(5)))
        assert(ok and result[1], tostring(result))
    end
    assert(wasm.stats().current.sessions == 2)
    assert(wasm.drop(module))
    wasm.unregister_callback('command-handler')
end

local function join_from_callback()
    local module = wasm.load(fio.pathjoin(callbacks, 'c', 'command.wasm'))
    local ready = fiber.channel(1)
    for _, pipe in ipairs({false, true}) do
        local checked = fiber.channel(1)
        wasm.register_callback('command-handler', function()
            local handle = assert(ready:get(5))
            if pipe then
                assert_rejected(handle.read, handle)
                assert_rejected(handle.read_any, handle)
                assert(handle:write('a'))
                assert_rejected(function() handle:write('b') end)
                assert_rejected(handle.join, handle)
                assert_rejected(handle.close, handle)
            else
                assert_rejected(wasm.join, handle)
                assert_rejected(wasm.cancel, handle)
            end
            checked:put(true)
            return true
        end)
        local handle = pipe and wasm.pipe.spawn(module, nil, {capacity = 1}) or wasm.run(module)
        ready:put(handle)
        assert(checked:get(5), 'callback waited for its own worker')
        if pipe then
            assert(handle:join())
        else
            assert(wasm.join(handle))
        end
    end
    wasm.unregister_callback('command-handler')
    assert(wasm.drop(module))
end

local function run_startup()
    local tmp = fio.tempdir()
    box.cfg({wal_mode = 'none', memtx_dir = tmp, wal_dir = tmp, vinyl_dir = tmp, log_level = 3})
    box.ctl.set_on_shutdown_timeout(10)
    local module = wasm.load(fio.pathjoin(callbacks, 'c', 'command.wasm'))
    wasm.register_callback('command-handler', function() return true end)
    local ffi = require('ffi')
    ffi.cdef('int mkfifo(const char *pathname, unsigned int mode);')
    for index, stream in ipairs({'stdin', 'stdin', 'stdout', 'stderr'}) do
        local fifo = fio.pathjoin(tmp, stream .. index)
        assert(ffi.C.mkfifo(fifo, 384) == 0)
        local cancel = index > 1
        local result = fiber.channel(1)
        local worker = fiber.create(function()
            result:put({pcall(wasm.run, module, {[stream] = fifo})})
        end)
        if cancel then
            -- No peer will arrive. The worker must not hold up shutdown.
            fiber.sleep(0.03)
            worker:cancel()
        else
            -- The worker waits for this writer. Blocking TX here would deadlock.
            local writer = assert(fio.open(fifo, {'O_WRONLY'}))
            writer:close()
        end
        local ok, handle = unpack(assert(result:get(5)))
        if cancel then
            assert(not ok and tostring(handle):find('cancel', 1, true), tostring(handle))
        else
            assert(ok, handle)
            assert(wasm.join(handle))
        end
        assert(wasm.stats().current.runs == 0)
    end
    fio.rmtree(tmp)
    assert(wasm.drop(module))
    wasm.unregister_callback('command-handler')
end

local function concurrent_sessions()
    local modules = {wasm.load(path), wasm.load(path)}
    local done = fiber.channel(10)
    for i = 1, 10 do
        local module = modules[1 + i % 2]
        fiber.create(function() done:put({module, pcall(wasm.open_session, module)}) end)
    end
    local sessions = {}
    for _ = 1, 10 do
        local module, ok, session = unpack(assert(done:get(5)))
        assert(ok and type(session) == 'string' and session ~= module, tostring(session))
        assert(not sessions[session], 'duplicate session')
        sessions[session] = module
    end
    assert(wasm.stats().current.sessions == 10)
    assert(wasm.drop(modules[1]))
    for session, module in pairs(sessions) do
        local ok, value = pcall(wasm.session_call, session, 't-u8', 42)
        if module == modules[1] then
            assert(not ok and tostring(value):find('not found', 1, true))
        else
            assert(ok and value == 42)
        end
    end
    assert(wasm.drop(modules[2]))
    assert(wasm.stats().current.sessions == 0)
end

local function mixed_startup()
    local module = wasm.load(path)
    local loaded = start_load({interpreter = true})
    local opened, bound = fiber.channel(1), fiber.channel(1)
    fiber.create(function() opened:put({pcall(wasm.open_session, module)}) end)
    fiber.create(function() bound:put({pcall(wasm.bind, module)}) end)
    local interpreter = assert(loaded:get(5))
    local session = assert(opened:get(5))
    local proxy = assert(bound:get(5))
    assert(interpreter[1] and type(interpreter[2]) == 'string', tostring(interpreter[2]))
    assert(session[1] and wasm.session_call(session[2], 't-u8', 42) == 42)
    assert(proxy[1] and proxy[2]['t-u8'](43) == 43)
    assert(wasm.drop(module))
    assert(wasm.drop(interpreter[2]))
end

local function load_config_snapshot()
    local first = start_load({interpreter = true})
    local opts = {interpreter = true}
    local second = start_load(opts)
    opts.interpreter = false
    local a, b = assert(first:get(5)), assert(second:get(5))
    assert(a[1] and b[1])
    assert(type(wasm.bind(b[2]).interpreter_call) == 'function')
    assert(wasm.drop(a[2]))
    assert(wasm.stats().current.interpreters == 1)
    assert(wasm.drop(b[2]))
end

local function start_pool()
    local module = wasm.load(fio.pathjoin(callbacks, 'c', 'command.wasm'))
    local run = 'wasi:cli/run@0.2.12::run'
    -- An empty batch starts the pool without invoking the guest.
    local before = wasm.stats().runtime_setup.count
    wasm.batch(module, {})
    local count = wasm.stats().runtime_setup.count - before
    assert(count > 0)
    return module, run, count
end

local function callback_pool(early)
    local module, run, count = start_pool()
    local proceed, done = fiber.channel(count), fiber.channel(count)
    local entered = 0
    wasm.register_callback('command-handler', function()
        entered = entered + 1
        -- Submit from either the first callback to enter TX or the last.
        if entered == (early and 1 or count) then
            local child = fiber.channel(1)
            fiber.create(function()
                for _, call in ipairs({{wasm.call, run}, {wasm.batch, {{run}}}}) do
                    child:put({pcall(call[1], module, call[2])})
                end
            end)
            for _ = 1, 2 do
                local ok, err = unpack(assert(child:get(3)))
                assert(not ok and tostring(err):find('no idle stateless', 1, true), tostring(err))
            end
            for _ = 2, count do proceed:put(true) end
        else
            assert(proceed:get(5))
        end
        return true
    end)
    for _ = 1, count do
        fiber.create(function() done:put({pcall(wasm.call, module, run)}) end)
    end
    for _ = 1, count do
        local ok, result = unpack(assert(done:get(5)))
        assert(ok and result[1], tostring(result))
    end
    wasm.batch(module, {})
    wasm.unregister_callback('command-handler')
    assert(wasm.drop(module))
end

local function cancel_stateless()
    local module, run, count = start_pool()
    local entered, proceed = fiber.channel(count), fiber.channel(count)
    local returned = fiber.channel(count)
    local done = fiber.channel(count + 2)
    local calls = 0
    wasm.register_callback('command-handler', function()
        calls = calls + 1
        if calls <= count then
            entered:put(true)
            assert(proceed:get(5))
            returned:put(true)
        end
        return true
    end)
    local workers = {}
    local function start(fn, args)
        table.insert(workers, fiber.create(function()
            done:put({pcall(fn, module, args)})
        end))
    end
    for _ = 1, count do start(wasm.batch, {{run}, {run}}) end
    -- Queue both jobs before yielding TX to the callbacks.
    start(wasm.call, run)
    start(wasm.batch, {{run}})
    for _ = 1, count do assert(entered:get(5)) end
    for _, worker in ipairs(workers) do worker:cancel() end
    for _ = 1, #workers do
        local ok, err = unpack(assert(done:get(5)))
        assert(not ok and tostring(err):find('cancel', 1, true), tostring(err))
    end
    for _ = 1, count do proceed:put(true) end
    for _ = 1, count do assert(returned:get(5)) end
    -- Round-robin dispatch puts a barrier behind each worker's cancelled jobs.
    for _ = 1, count do wasm.batch(module, {}) end
    assert(calls == count, ('expected %d callbacks, got %d'):format(count, calls))
    wasm.unregister_callback('command-handler')
    assert(wasm.drop(module))
end

local function cancel_startup()
    local module = wasm.load(path)
    for _, start in ipairs({
        function() return wasm.open_session(module) end,
        function() return wasm.bind(module) end,
        function() return wasm.load(path) end,
        function() return wasm.load(path, {interpreter = true}) end,
    }) do
        local done = fiber.channel(1)
        local worker = fiber.create(function() done:put({pcall(start)}) end)
        worker:cancel()
        local ok, err = unpack(assert(done:get(5)))
        assert(not ok and tostring(err):find('cancel', 1, true), tostring(err))
    end
    local current = wasm.stats().current
    assert(current.sessions == 0 and current.modules == 1 and current.interpreters == 0)
    assert(wasm.drop(wasm.load(path, {interpreter = true})))
    assert(wasm.drop(module))
end

local function cancel_cpu()
    local ffi = require('ffi')
    local module = wasm.load(fio.pathjoin(dir, 'lualib', 'wasm_component_test',
        'cancel_run_test', 'cpu.wasm'))
    local before = wasm.stats().instantiation.count
    local process = wasm.pipe.spawn(module)
    while wasm.stats().instantiation.count == before do fiber.sleep(0.001) end
    -- The guest never yields. Deny creation of the epoch ticker only in
    -- this child process. Other platforms still exercise CPU cancellation.
    if ffi.os == 'Linux' and (ffi.arch == 'x64' or ffi.arch == 'arm64') then
        ffi.cdef[[
            struct test_rlimit { unsigned long cur, max; };
            int getrlimit(int, struct test_rlimit *);
            int setrlimit(int, const struct test_rlimit *);
        ]]
        local nproc = 6 -- RLIMIT_NPROC
        local limit = ffi.new('struct test_rlimit[1]')
        assert(ffi.C.getrlimit(nproc, limit) == 0)
        local saved = limit[0].cur
        limit[0].cur = 0
        assert(ffi.C.setrlimit(nproc, limit) == 0)
        assert(process:cancel())
        limit[0].cur = saved
        assert(ffi.C.setrlimit(nproc, limit) == 0)
    else
        assert(process:cancel())
    end
    local ok, err = pcall(process.join, process, {timeout_ms = 1000})
    assert(not ok and tostring(err):find('canceled', 1, true), tostring(err))
    assert(process:close())
    assert(wasm.drop(module))
end

local function detached_run()
    local module = wasm.load(fio.pathjoin(callbacks, 'c', 'command.wasm'))
    local entered, proceed = fiber.channel(1), fiber.channel(1)
    wasm.register_callback('command-handler', function()
        entered:put(true)
        return assert(proceed:get(5))
    end)
    wasm.run(module)
    assert(entered:get(5))
    collectgarbage('collect')
    assert(wasm.stats().current.runs == 1, 'GC unregistered a running command')
    proceed:put(true)
    local deadline = fiber.clock() + 3
    while wasm.stats().current.runs > 0 and fiber.clock() < deadline do fiber.sleep(0.001) end
    assert(wasm.stats().current.runs == 0, 'finished command retained after GC')

    -- The opposite ordering must preserve the result until Lua releases it.
    local before = wasm.stats().guest_execution.count
    local handle = wasm.run(module)
    assert(entered:get(5))
    proceed:put(true)
    while wasm.stats().guest_execution.count == before do fiber.sleep(0.001) end
    assert(handle and wasm.stats().current.runs == 1)
    handle = nil
    collectgarbage('collect')
    while wasm.stats().current.runs > 0 do fiber.sleep(0.001) end
    wasm.unregister_callback('command-handler')
    assert(wasm.drop(module))
end

local function cancel_initialization()
    local component = fio.pathjoin(dir, 'lualib', 'wasm_component_test', 'cancel_run_test', 'start.wasm')
    local module = wasm.load(component)
    for _, start in ipairs({
        function() return wasm.open_session(module) end,
        function() return wasm.bind(module) end,
        function() return wasm.load(component, {interpreter = true}) end,
    }) do
        local before = wasm.stats().memory.current_bytes
        local done = fiber.channel(1)
        local worker = fiber.create(function() done:put({pcall(start)}) end)
        -- The start function spins forever after allocating linear memory.
        while wasm.stats().memory.current_bytes == before do fiber.sleep(0.001) end
        worker:cancel()
        local ok, err = unpack(assert(done:get(5)))
        assert(not ok and tostring(err):find('cancel', 1, true), tostring(err))
        local deadline = fiber.clock() + 3
        while wasm.stats().memory.current_bytes > before and fiber.clock() < deadline do
            fiber.sleep(0.001)
        end
        assert(wasm.stats().memory.current_bytes == before, 'cancelled store still running')
    end
    assert(wasm.drop(module))
end

local function drop_during_recovery()
    local ffi = require('ffi')
    ffi.cdef('int mkfifo(const char *pathname, unsigned int mode);')
    local tmp = fio.tempdir()
    local fifo = fio.pathjoin(tmp, 'input')
    assert(ffi.C.mkfifo(fifo, 384) == 0)
    local component = fio.pathjoin(dir, 'lualib', 'wasm_component_test', 'resource_test', 'fuel.wasm')
    local done = fiber.channel(1)
    fiber.create(function()
        done:put(wasm.load(component, {interpreter = true, stdin = fifo, max_instructions = 100}))
    end)
    assert(fio.open(fifo, {'O_WRONLY'})):close()
    local module = assert(done:get(5))
    local proxy = wasm.bind(module)
    local first, other = proxy.mk(), proxy.mk()
    fiber.create(function() done:put({pcall(first.drop, first)}) end)
    while other:is_alive() do fiber.sleep(0.001) end
    -- Recovery has no second writer. Dropping the last alias must interrupt it.
    assert(wasm.drop(module))
    local ok, err = unpack(assert(done:get(5)))
    assert(not ok and tostring(err):find('error while executing at wasm', 1, true), tostring(err))
    fio.rmtree(tmp)
end

local function stale_interpreter()
    local component = fio.pathjoin(callbacks, 'python', 'adder.wasm')
    local module = wasm.load(component, {interpreter = true})
    local proxy = wasm.bind(module)
    local session = wasm.open_session(module)
    local entered, proceed, done = fiber.channel(1), fiber.channel(1), fiber.channel(2)
    wasm.register_callback('hold', function()
        entered:put(true)
        return assert(proceed:get(5))
    end)
    fiber.create(function()
        done:put({pcall(wasm.session_call, session, 'invoke', 'hold', utils.enc({}))})
    end)
    assert(entered:get(5))
    fiber.create(function() done:put({pcall(wasm.drop, module)}) end)
    assert(wasm.stats().current.interpreters == 0 and done:is_empty())
    local ok, err = pcall(proxy.invoke, 'unused', utils.enc({}))
    proceed:put(true)
    assert(not ok and tostring(err):find('worker is no longer available', 1, true), tostring(err))
    for _ = 1, 2 do assert(assert(done:get(5))[1]) end
    wasm.unregister_callback('hold')
end

local function callback_child()
    local command = wasm.load(fio.pathjoin(callbacks, 'c', 'command.wasm'))
    local module = wasm.load(path)
    local before = wasm.stats().runtime_setup.count
    wasm.batch(module, {})
    local count = wasm.stats().runtime_setup.count - before
    assert(count >= 2)
    local done = fiber.channel(1)
    wasm.register_callback('command-handler', function()
        fiber.create(function()
            -- A child fiber has no inherited call chain. Wrap the pool cursor.
            for i = 1, count do assert(wasm.call(module, 't-u8', i) == i) end
            done:put(true)
        end)
        return assert(done:get(3), 'child queued on the worker waiting for this callback')
    end)
    assert(wasm.call(command, 'wasi:cli/run@0.2.12::run')[1])
    wasm.unregister_callback('command-handler')
    assert(wasm.drop(module))
    assert(wasm.drop(command))
end

if arg[1] == 'callback_pool' or arg[1] == 'callback_pending' then
    callback_pool(arg[1] == 'callback_pending')
elseif arg[1] == 'stream_load' then
    stream_load()
elseif arg[1] == 'cached_load' then
    cached_load()
elseif arg[1] == 'callback_child' then
    callback_child()
elseif arg[1] == 'stale_interpreter' then
    stale_interpreter()
elseif arg[1] == 'drop_during_recovery' then
    drop_during_recovery()
elseif arg[1] == 'cancel_initialization' then
    cancel_initialization()
elseif arg[1] == 'detached_run' then
    detached_run()
elseif arg[1] == 'cancel_cpu' then
    cancel_cpu()
elseif arg[1] == 'join_from_callback' then
    join_from_callback()
elseif arg[1] == 'crossing_callbacks' then
    crossing_callbacks()
elseif arg[1] == 'run_startup' then
    run_startup()
elseif arg[1] == 'concurrent_sessions' then
    concurrent_sessions()
elseif arg[1] == 'mixed_startup' then
    mixed_startup()
elseif arg[1] == 'load_config_snapshot' then
    load_config_snapshot()
elseif arg[1] == 'cancel_stateless' then
    cancel_stateless()
elseif arg[1] == 'cancel_startup' then
    cancel_startup()
elseif arg[1] == 'close_session' or arg[1] == 'drop' then
    close_from_callback(arg[1])
elseif arg[1] == 'reload_interpreter' then
    reload_interpreter()
elseif arg[1] == 'drop_interpreter' then
    drop_interpreter()
elseif arg[1] == 'drop_during_open' then
    drop_during_open()
elseif arg[1] == 'cancel_drop' then
    cancel_drop()
elseif arg[1] == 'drop_with_saved_proxy' then
    drop_with_saved_proxy()
else
    startup(arg[1])
end
os.exit()
