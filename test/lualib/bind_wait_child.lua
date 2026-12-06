local fiber = require('fiber')
local fio = require('fio')
local wasm = require('wasm')
local utils = require('utils')

fiber.tx_user_pool_size(1)
local test_dir = utils.get_test_dir()
local callback_module = wasm.load(fio.pathjoin(test_dir, 'bindings', 'wasm_component_test',
    'bindings_lua_callback_test', 'python', 'adder.wasm'))
local bound = wasm.bind(callback_module)

local function invoke_in_fiber(value)
    local done = fiber.channel(1)
    fiber.new(function()
        done:put({pcall(bound.invoke, 'bind-wait-test', utils.enc({value = value}))})
    end)
    return done
end

local function check_invoke(result, expected)
    assert(result, 'callback did not finish')
    assert(result[1], tostring(result[2]))
    assert(result[2][1], result[2][2])
    assert(utils.dec(result[2][2]) == expected)
end

local function nested_calls()
    local module = wasm.load(fio.pathjoin(test_dir, 'lualib', 'wasm_component_test',
        'component_exports_test', 'adder.wasm'))
    local echo = wasm.bind(module)['t-string']
    local session = wasm.open_session(module)
    for _, call in ipairs({
        echo,
        function(value) return wasm.session_call(session, 't-string', value) end,
        function(value) return wasm.session_batch(session, {{'t-string', value}})[1] end,
    }) do
        local callback_fiber
        wasm.register_callback('bind-wait-test', function(request)
            callback_fiber = fiber.self()
            return call(request.value)
        end)
        local done = invoke_in_fiber('hello')
        local result = done:get(5)
        if result == nil and callback_fiber then
            -- Unblock the old wait so the child can report the failure and exit.
            callback_fiber:wakeup()
            done:get(5)
        end
        check_invoke(result, 'hello')
    end
    assert(wasm.close_session(session))
    assert(wasm.drop(module))
end

local function next_wait()
    local module = wasm.load(fio.pathjoin(test_dir, 'lualib', 'wasm_component_test',
        'component_limits_test', 'adder.wasm'))
    -- This export takes long enough to wait for its result and makes no TX calls.
    local work = wasm.bind(module).foo
    local entered, release = fiber.channel(1), fiber.channel(1)
    wasm.register_callback('bind-wait-test', function(request)
        entered:put(true)
        assert(release:get(15), 'test did not release callback')
        return request.value
    end)
    local invoke_done = invoke_in_fiber('unblocked')
    assert(entered:get(5), 'callback did not occupy the tx_user fiber')

    local sleeping = false
    local sleep_done = fiber.channel(1)
    local caller = fiber.create(function()
        work()
        local start = fiber.clock()
        sleeping = true
        fiber.sleep(0.5)
        sleep_done:put(fiber.clock() - start)
    end)

    -- Let the caller observe completion while the tx_user pool is still busy.
    local deadline = fiber.clock() + 10
    while not sleeping and fiber.clock() < deadline do
        caller:wakeup()
        fiber.sleep(0.01)
    end
    release:put(true)
    assert(sleeping, 'bound call did not finish')
    local elapsed = assert(sleep_done:get(5), 'caller did not finish sleeping')
    check_invoke(invoke_done:get(5), 'unblocked')
    assert(elapsed >= 0.4, ('later sleep was interrupted after %.3fs'):format(elapsed))
    assert(wasm.drop(module))
end

local cases = {nested_calls = nested_calls, next_wait = next_wait}
assert(cases[arg[1]], 'unknown test case')()
assert(wasm.unregister_callback('bind-wait-test'))
assert(wasm.drop(callback_module))
os.exit()
