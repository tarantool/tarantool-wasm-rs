local clock = require('clock')
local fiber = require('fiber')
local utils = require('test.utils')
local wasm = require('wasm')

local case, workdir = arg[1], arg[2]

local function invoke_async(bound, name, request)
    local done = fiber.channel(1)
    local payload = utils.enc(request)
    fiber.new(function()
        done:put({pcall(bound.invoke, name, payload)})
    end)
    return done
end

local function reply(done)
    local result = assert(done:get(5), 'WASM callback did not finish')
    assert(result[1], tostring(result[2]))
    return result[2]
end

local function bind_pair()
    local module = wasm.load(utils.fixture('callback-python'))
    local first, second = wasm.bind(module), wasm.bind(module)
    wasm.register_callback('warmup', function()
        return true
    end)
    for _, bound in ipairs({first, second}) do
        local result = bound.invoke('warmup', utils.enc({}))
        assert(result[1], result[2])
    end
    wasm.unregister_callback('warmup')
    return module, first, second
end

local function overlap()
    local module, first, second = bind_pair()
    local echo = wasm.load(
        utils.fixture('command-c'),
        {inherit_env = false, env = {PIPE_ECHO = '1'}}
    )
    local pipe = wasm.pipe.spawn(echo)
    local entered = fiber.channel(2)
    local release = {fiber.channel(1), fiber.channel(1)}
    wasm.register_callback('overlap-handler', function(request)
        assert(entered:put(request.id, 5))
        assert(release[request.id]:get(5), 'callback was not released')
        return {id = request.id, result = request.value .. ':reply'}
    end)

    local a = invoke_async(first, 'overlap-handler', {id = 1, value = 'first'})
    assert(entered:get(5) == 1, 'first callback did not start')
    local b =
        invoke_async(second, 'overlap-handler', {id = 2, value = 'second'})
    assert(entered:get(5) == 2, 'callbacks did not overlap')

    -- Keep another fiber in a native WASM API while the callbacks complete.
    local read_done = fiber.channel(1)
    fiber.create(function()
        read_done:put({pcall(pipe.read, pipe, {timeout_ms = 15000})})
    end)
    assert(read_done:is_empty(), 'pipe read did not wait for input')
    assert(release[1]:put(true, 5))
    local a_reply = reply(a)
    assert(release[2]:put(true, 5))
    local b_reply = reply(b)
    assert(read_done:is_empty(), 'pipe read finished before the callbacks')
    assert(pipe:close_stdin())
    local read = assert(read_done:get(5), 'pipe read did not finish')
    assert(read[1] and read[2] == '' and read[3], tostring(read[2]))
    assert(pipe:join({timeout_ms = 5000}))
    for i, result in ipairs({a_reply, b_reply}) do
        assert(result[1], result[2])
        local value = utils.dec(result[2])
        local expected = i == 1 and 'first:reply' or 'second:reply'
        assert(
            value.id == i and value.result == expected,
            'callback received another result'
        )
    end
    wasm.unregister_callback('overlap-handler')
    assert(wasm.drop(echo))
    assert(wasm.drop(module))
end

local function timeout()
    local module, first, second = bind_pair()
    local entered = fiber.channel(2)
    local release_short = fiber.channel(1)
    local release_peer = fiber.channel(1)
    local started_work, finished_work = false, false
    wasm.register_callback('short-handler', function()
        assert(entered:put('short', 5))
        assert(release_short:get(5), 'short callback was not released')
        started_work = true
        local deadline = clock.monotonic() + 0.7
        while clock.monotonic() < deadline do
        end
        finished_work = true
        return true
    end, {timeout_ms = 500})
    wasm.register_callback('peer-handler', function()
        assert(entered:put('peer', 5))
        assert(release_peer:get(5), 'peer callback was not released')
        return 'peer result'
    end, {timeout_ms = 5000})

    local short = invoke_async(first, 'short-handler', {})
    assert(entered:get(5) == 'short')
    local peer = invoke_async(second, 'peer-handler', {})
    assert(entered:get(5) == 'peer')
    assert(release_short:put(true, 5))
    local timed_out = reply(short)
    assert(release_peer:put(true, 5))
    local peer_result = reply(peer)
    assert(
        timed_out[1] == false
            and tostring(timed_out[2]):find('timed out', 1, true),
        'expected a timeout after a fiber yield, got ' .. tostring(timed_out[2])
    )
    assert(
        started_work and not finished_work,
        'deadline did not interrupt Lua work'
    )
    assert(
        peer_result[1] and utils.dec(peer_result[2]) == 'peer result',
        'the peer callback was affected by the timeout'
    )
    wasm.unregister_callback('short-handler')
    wasm.unregister_callback('peer-handler')
    assert(wasm.drop(module))
end

local function cancel()
    local module = wasm.load(utils.fixture('callback-c'))
    local entered = fiber.channel(1)
    local release = fiber.channel(1)
    local resumed = false
    wasm.register_callback('command-handler', function(request)
        assert(request[1] == 1)
        assert(entered:put(true, 5))
        assert(release:get(5), 'canceled callback was not released')
        coroutine.yield()
        resumed = true
        return true
    end)

    local completed = wasm.stats().lua_callback.count
    local pipe = wasm.pipe.spawn(module)
    assert(entered:get(5), 'guest did not enter callback')
    assert(pipe:cancel())
    local ok, err = pcall(pipe.join, pipe, {timeout_ms = 5000})
    assert(
        ok == false and tostring(err):find('canceled', 1, true),
        'guest did not cancel while the Lua callback was pending: '
            .. tostring(err)
    )
    assert(release:put(true, 5))
    local deadline = clock.monotonic() + 5
    while
        wasm.stats().lua_callback.count <= completed
        and clock.monotonic() < deadline
    do
        fiber.sleep(0.01)
    end
    assert(
        wasm.stats().lua_callback.count > completed,
        'canceled callback did not finish'
    )
    assert(not resumed, 'canceled callback resumed its Lua coroutine')
    assert(pipe:close({timeout_ms = 5000}))

    wasm.register_callback('command-handler', function(request)
        return request[1] == 1
    end)
    assert(wasm.join(wasm.run(module)))
    wasm.unregister_callback('command-handler')
    assert(wasm.drop(module))
end

local function transaction()
    box.cfg({
        memtx_dir = workdir,
        wal_dir = workdir,
        vinyl_dir = workdir,
        memtx_use_mvcc_engine = true,
        log_level = 4,
    })
    local space = box.schema.space.create('callback_txn')
    space:create_index('primary')
    local ran = false
    wasm.register_callback('command-handler', function(request)
        assert(box.is_in_txn(), 'callback ran outside the guest transaction')
        space:insert({request[1]})
        fiber.yield()
        assert(
            box.is_in_txn() and space:get({request[1]}),
            'callback lost its transaction after yielding'
        )
        ran = true
        return true
    end)

    local module =
        wasm.load(utils.fixture('callback-c'), {args = {'transaction'}})
    assert(wasm.join(wasm.run(module)))
    assert(ran, 'transaction callback was not executed')
    assert(
        space:get({1}) == nil,
        'guest rollback did not undo the callback write'
    )
    wasm.unregister_callback('command-handler')
    assert(wasm.drop(module))
end

local cases = {
    overlap = overlap,
    timeout = timeout,
    cancel = cancel,
    transaction = transaction,
}
assert(cases[case], 'unknown test case')()
os.exit()
