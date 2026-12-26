local fiber = require('fiber')
local fio = require('fio')
local wasm = require('wasm')
local utils = require('utils')

local dir = utils.get_test_dir()
local callbacks = fio.pathjoin(dir, 'bindings', 'wasm_component_test', 'bindings_lua_callback_test')
local path = fio.pathjoin(dir, 'lualib', 'wasm_component_test', 'export_test',
    'c', 'adder.component.wasm')

local function start_load(opts)
    local done = fiber.channel(1)
    -- fiber.create returns at the first yield, while load waits for the worker.
    fiber.create(function()
        done:put({pcall(wasm.load, path, opts)})
    end)
    assert(done:is_empty(), 'load did not yield during startup')
    return done
end

local function startup(case)
    local opts = {interpreter = true}
    if case == 'failed_startup' then opts.memory_limit = 1 end
    local done = start_load(opts)
    if case == 'stats' then
        assert(wasm.stats().current.interpreters == 0)
        local result = assert(done:get(5), 'load did not finish')
        assert(result[1], tostring(result[2]))
        assert(wasm.stats().current.interpreters == 1)
        assert(wasm.drop(result[2]))
        return
    end
    local second_path = path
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

if arg[1] == 'close_session' or arg[1] == 'drop' then
    close_from_callback(arg[1])
elseif arg[1] == 'drop_interpreter' then
    drop_interpreter()
elseif arg[1] == 'drop_during_open' then
    drop_during_open()
elseif arg[1] == 'drop_with_saved_proxy' then
    drop_with_saved_proxy()
else
    startup(arg[1])
end
os.exit()
