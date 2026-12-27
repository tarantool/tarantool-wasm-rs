local t = require('luatest')
local wasm = require('wasm')
local fiber = require('fiber')
local utils = require('test.utils')

local g = t.group()

local resource_component = utils.fixture('resources-python')

g.before_all(function(cg)
    cg.module = wasm.load(resource_component)
    cg.bound = wasm.bind(cg.module)
    cg.counters = cg.bound['test:resources/counters@0.1.0']
end)

g.after_all(function(cg)
    wasm.drop(cg.module)
end)

g.test_resource_aliases_keep_original_exports = function(cg)
    local counters = cg.counters
    t.assert_equals(counters.counter.new, counters['[constructor]counter'])
    t.assert_equals(counters.counter.sum, counters['[static]counter.sum'])
    t.assert_equals(counters.counter.get, nil)
    local left = counters['[constructor]counter'](3)
    local right = counters.counter.new(4)
    t.assert_equals(counters['[static]counter.sum'](left, right), 7)
    t.assert(left:drop())
    t.assert(right:drop())
end

g.test_constructor_and_methods = function(cg)
    local counter = cg.counters.counter.new(10)

    t.assert_equals(counter:type(), 'counter')
    t.assert(counter:owned())
    t.assert(counter:is_alive())
    t.assert_equals(counter:get(), 10)
    t.assert_equals(counter:add(7), 17)
    t.assert_equals(cg.counters.peek(counter), 17)

    t.assert(counter:drop())
    t.assert_not(counter:is_alive())
    t.assert_not(counter:drop())
    local ok, err = pcall(counter.get, counter)
    t.assert_not(ok)
    t.assert_str_contains(tostring(err), 'WIT resource has been dropped')
end

g.test_owned_resource_is_consumed = function(cg)
    local counter = cg.counters.counter.new(42)
    t.assert_equals(cg.counters.consume(counter), 42)
    t.assert_not(counter:is_alive())

    local ok, err = pcall(cg.counters.peek, counter)
    t.assert_not(ok)
    t.assert_str_contains(tostring(err), 'WIT resource has been dropped')
end

g.test_nested_resource_results = function(cg)
    local pair = cg.counters.pair(3, 5)
    t.assert_equals(pair[1]:get(), 3)
    t.assert_equals(pair[2]:get(), 5)
    t.assert_equals(cg.counters.counter.sum(pair[1], pair[2]), 8)
    t.assert(pair[1]:drop())
    t.assert(pair[2]:drop())
end

g.test_resources_cannot_cross_instances = function(cg)
    local other = wasm.bind(cg.module)
    local counter = cg.counters.counter.new(9)

    local ok, err = pcall(other['test:resources/counters@0.1.0'].peek, counter)
    t.assert_not(ok)
    t.assert_str_contains(tostring(err), 'different WASM instance')
    t.assert(counter:drop())
end

g.test_interpreter_bindings_share_resources = function()
    local first_module = wasm.load(resource_component, {interpreter = true})
    local second_module = wasm.load(resource_component, {interpreter = true})
    local first = wasm.bind(first_module)
    local second = wasm.bind(second_module)
    local first_counters = first['test:resources/counters@0.1.0']
    local second_counters = second['test:resources/counters@0.1.0']

    local counter = first_counters.counter.new(21)
    t.assert_equals(second_counters.peek(counter), 21)

    local ok, err = pcall(first_counters.counter.sum, counter, 'not-a-resource')
    t.assert_not(ok)
    t.assert_str_contains(tostring(err), 'WIT resource')
    t.assert_equals(first_counters.peek(counter), 21)

    t.assert(wasm.interpreter_exec(
        first_module,
        [[
def read_latest():
    return latest_value()
]]
    ))
    t.assert_equals(second.interpreter_call('read_latest'), 21)

    t.assert_equals(counter:add(1), 22)
    t.assert_equals(wasm.interpreter_call(second_module, 'read_latest'), 22)

    t.assert(second.interpreter_exec([[
def double_latest():
    return add_to_latest(latest_value())
]]))
    t.assert_equals(wasm.interpreter_call(first_module, 'double_latest'), 44)
    t.assert_equals(counter:get(), 44)

    t.assert(wasm.drop(first_module))
    t.assert_equals(second_counters.peek(counter), 44)
    local remaining = second_counters.counter.new(22)
    t.assert(counter:drop())
    t.assert(wasm.drop(second_module))
    t.assert_not(remaining:is_alive())
    t.assert_not(remaining:drop())
end

g.test_interpreter_export_recovery_keeps_resource_ids_distinct = function()
    local module = wasm.load(resource_component, {
        interpreter = true,
        inherit_stderr = false,
    })
    local counters = wasm.bind(module)['test:resources/counters@0.1.0']
    local previous = counters.counter.new(11)
    local consumed = counters.counter.new(42)
    local consume = counters['consume-with-delta']
    t.assert_error_msg_contains('expected u32', consume, consumed, 'invalid')
    t.assert_equals(counters.peek(consumed), 42)
    t.assert(previous:is_alive())

    -- The guest traps while returning a value larger than u32.
    t.assert_error_msg_contains(
        'error while executing at wasm', consume, consumed, 4294967295
    )
    t.assert_not(consumed:is_alive())
    local current = counters.counter.new(17)
    -- A stale handle must never alias a resource in the replacement instance.
    t.assert_error_msg_contains('no longer available', counters.peek, previous)
    t.assert_not(previous:is_alive())
    t.assert_not(previous:drop())
    t.assert(current:is_alive())
    t.assert_equals(counters.consume(current), 17)
    t.assert(wasm.drop(module))
end

g.test_explicit_session_api = function(cg)
    local session = wasm.open_session(cg.module)
    local selector = 'test:resources/counters@0.1.0::'
    local first =
        wasm.session_call(session, selector .. '[constructor]counter', 11)
    local second =
        wasm.session_call(session, selector .. '[constructor]counter', 13)

    local ok, err = pcall(
        wasm.session_call,
        session,
        selector .. '[static]counter.sum',
        first,
        'not-a-resource'
    )
    t.assert_not(ok)
    t.assert_str_contains(tostring(err), 'WIT resource')
    t.assert_equals(wasm.session_call(session, selector .. 'peek', first), 11)

    local restored =
        wasm.session_call(session, selector .. '[constructor]counter', 19)
    ok, err = pcall(
        wasm.session_call,
        session,
        selector .. 'consume-with-delta',
        restored,
        'invalid'
    )
    t.assert_not(ok)
    t.assert_str_contains(tostring(err), 'expected u32')
    t.assert(restored:is_alive())
    t.assert_equals(
        wasm.session_call(session, selector .. 'peek', restored), 19
    )
    t.assert_equals(
        wasm.session_call(
            session,
            selector .. 'consume-with-delta',
            restored,
            4
        ),
        23
    )
    t.assert_not(restored:is_alive())

    local values = wasm.session_batch(session, {
        {selector .. 'peek', first},
        {selector .. '[static]counter.sum', first, second},
    })
    t.assert_equals(values, {11, 24})

    local consumed =
        wasm.session_call(session, selector .. '[constructor]counter', 17)
    t.assert_equals(
        wasm.session_call(session, selector .. 'consume', consumed), 17
    )
    t.assert_not(consumed:is_alive())

    t.assert(first:drop())
    t.assert(second:drop())
    t.assert(wasm.close_session(session))
end

g.test_integer_overflow_restores_owned_argument = function(cg)
    local session = wasm.open_session(cg.module)
    local selector = 'test:resources/counters@0.1.0::'
    local counter =
        wasm.session_call(session, selector .. '[constructor]counter', 42)
    t.assert_error_msg_contains(
        'out of range for u32',
        wasm.session_call,
        session,
        selector .. 'consume-with-delta',
        counter,
        4294967296
    )
    t.assert(counter:is_alive())
    t.assert_equals(
        wasm.session_call(session, selector .. 'consume', counter), 42
    )
    t.assert_not(counter:is_alive())
    t.assert(wasm.close_session(session))
end

g.test_failed_batch_only_consumes_transferred_resources = function(cg)
    local session = wasm.open_session(cg.module)
    local selector = 'test:resources/counters@0.1.0::'
    local function counter(value)
        return wasm.session_call(
            session,
            selector .. '[constructor]counter',
            value
        )
    end
    local consumed, borrowed, restored, skipped =
        counter(11), counter(12), counter(13), counter(14)
    local last = counter(15)
    local ok, err = pcall(wasm.session_batch, session, {
        {selector .. 'consume', last},
        {selector .. 'consume', consumed},
        {selector .. 'peek', borrowed},
        {selector .. 'consume-with-delta', restored, 'invalid'},
        {selector .. 'consume', skipped},
    })
    t.assert_not(ok)
    t.assert_str_contains(tostring(err), 'expected u32')
    t.assert_not(consumed:is_alive())
    t.assert_not(last:is_alive())
    t.assert(borrowed:is_alive())
    t.assert(restored:is_alive())
    t.assert(skipped:is_alive())
    t.assert_equals(
        wasm.session_batch(session, {
            {selector .. 'consume', borrowed},
            {selector .. 'consume', restored},
            {selector .. 'consume', skipped},
        }),
        {12, 13, 14}
    )
    t.assert_not(borrowed:is_alive())
    t.assert_not(restored:is_alive())
    t.assert_not(skipped:is_alive())
    t.assert(wasm.close_session(session))
end

g.test_close_invalidates_session_resources = function(cg)
    local session = wasm.open_session(cg.module)
    local counter = wasm.session_call(
        session, 'test:resources/counters@0.1.0::[constructor]counter', 1
    )
    t.assert(wasm.close_session(session))
    t.assert_not(counter:is_alive())
    t.assert_not(counter:drop())
end

local fuel_component = utils.fixture('fuel')

g.test_resource_method_preserves_large_integers = function()
    local module = wasm.load(fuel_component)
    local thing = wasm.bind(module).mk()
    local value = 9007199254740993ULL
    t.assert_equals(thing:echo(value), value)
    t.assert(thing:drop())
    t.assert(wasm.drop(module))
end

g.test_fuel_per_destructor = function()
    local module = wasm.load(fuel_component, {max_instructions = 1000})
    local session = wasm.open_session(module)
    -- Each destructor fits the budget. Seven together exceed it.
    local jobs = {}
    for i = 1, 7 do
        jobs[i] = {'mk'}
    end
    jobs[8] = {'read', 1}
    t.assert_error_msg_contains(
        'argument count mismatch', wasm.session_batch, session, jobs
    )
    t.assert_equals(wasm.session_call(session, 'read'), 3)
    jobs[8] = nil
    local handles = wasm.session_batch(session, jobs)
    for _, handle in ipairs(handles) do
        t.assert(handle:drop())
    end
    local remaining = wasm.session_batch(session, jobs)
    t.assert(wasm.close_session(session))
    t.assert_not(remaining[1]:is_alive())
    t.assert(wasm.drop(module))
end

g.test_interpreter_recovers_from_destructor_trap = function()
    local module = wasm.load(
        fuel_component,
        {interpreter = true, max_instructions = 100}
    )
    local bound = wasm.bind(module)
    local first, second = bound.mk(), bound.mk()
    t.assert_error_msg_contains(
        'error while executing at wasm', first.drop, first
    )
    t.assert_not(first:is_alive())
    t.assert_not(second:is_alive())
    t.assert_equals(bound.read(), 3)
    t.assert(wasm.drop(module))
end

g.test_cleanup_trap_preserves_batch_error = function()
    -- Even a fresh budget is insufficient for this destructor.
    local module = wasm.load(fuel_component, {max_instructions = 100})
    local session = wasm.open_session(module)
    local previous = wasm.session_call(session, 'mk')
    local ok, err =
        pcall(wasm.session_batch, session, {{'mk'}, {'read', 1}})
    t.assert_error_msg_contains('is closed', wasm.session_call, session, 'read')
    t.assert_not(ok)
    t.assert_str_contains(tostring(err), 'argument count mismatch')
    t.assert_str_contains(tostring(err), 'batch cleanup failed')
    t.assert_not(previous:is_alive())
    t.assert(wasm.close_session(session))
    t.assert(wasm.drop(module))
end

g.test_session_call_trap_after_ownership_transfer = function(cg)
    local session = wasm.open_session(cg.module, {inherit_stderr = false})
    local selector = 'test:resources/counters@0.1.0::'
    local counter =
        wasm.session_call(session, selector .. '[constructor]counter', 42)
    local other =
        wasm.session_call(session, selector .. '[constructor]counter', 11)
    -- The guest consumes the counter before its result overflows u32.
    local ok, err = pcall(
        wasm.session_call,
        session,
        selector .. 'consume-with-delta',
        counter,
        4294967295
    )
    t.assert_not(ok)
    t.assert_str_contains(tostring(err), 'error while executing at wasm')
    t.assert_not(counter:is_alive())
    t.assert_not(other:is_alive())
    t.assert_not(other:drop())

    ok, err = pcall(wasm.session_call, session, selector .. 'peek', counter)
    t.assert_not(ok)
    t.assert_str_contains(tostring(err), 'WIT resource has been dropped')
    t.assert(wasm.close_session(session))
end

g.test_batch_trap_after_ownership_transfer = function(cg)
    local session = wasm.open_session(cg.module, {inherit_stderr = false})
    local selector = 'test:resources/counters@0.1.0::'
    local counter =
        wasm.session_call(session, selector .. '[constructor]counter', 42)
    -- The guest consumes the counter before its result overflows u32.
    local ok, err = pcall(wasm.session_batch, session, {
        {selector .. 'consume-with-delta', counter, 4294967295},
    })
    t.assert_not(ok)
    t.assert_str_contains(tostring(err), 'error while executing at wasm')
    t.assert_not(counter:is_alive())
    t.assert(wasm.close_session(session))
end

g.test_drop_queued_after_consume_does_not_revive_resource = function(cg)
    local session = wasm.open_session(cg.module)
    local selector = 'test:resources/counters@0.1.0::'
    local counter =
        wasm.session_call(session, selector .. '[constructor]counter', 42)
    local calls = {}
    for i = 1, 500 do
        calls[i] = {selector .. 'peek', counter}
    end
    local batch, consumed = fiber.channel(1), fiber.channel(1)
    fiber.create(function()
        batch:put({pcall(wasm.session_batch, session, calls)})
    end)
    fiber.create(function()
        consumed:put({
            pcall(wasm.session_call, session, selector .. 'consume', counter),
        })
    end)
    local ok, released = pcall(counter.drop, counter)
    t.assert(assert(batch:get(5))[1])
    t.assert_equals(consumed:get(5), {true, 42})
    t.assert(ok, tostring(released))
    t.assert_equals(released, false)
    t.assert_not(counter:is_alive())
    t.assert(wasm.close_session(session))
end

g.test_cancelled_session_call_still_records_consumed_resource = function(cg)
    local session = wasm.open_session(cg.module)
    local selector = 'test:resources/counters@0.1.0::'
    local counter =
        wasm.session_call(session, selector .. '[constructor]counter', 42)
    local calls = {}
    for _ = 1, 2000 do
        table.insert(calls, {selector .. 'peek', counter})
    end

    local blocker_done = fiber.channel(1)
    fiber.create(function()
        blocker_done:put({pcall(wasm.session_batch, session, calls)})
    end)

    local consumer_started = fiber.channel(1)
    local consumer_done = fiber.channel(1)
    local consumer = fiber.create(function()
        consumer_started:put(true)
        consumer_done:put({
            pcall(wasm.session_call, session, selector .. 'consume', counter),
        })
    end)
    t.assert(consumer_started:get(1), 'session consumer did not start')
    consumer:cancel()

    local blocker_result = blocker_done:get(30)
    t.assert(blocker_result ~= nil, 'blocking session batch timed out')
    t.assert(blocker_result[1], tostring(blocker_result[2]))
    local consumer_result = consumer_done:get(30)
    t.assert(consumer_result ~= nil, 'cancelled session call timed out')
    t.assert_not(consumer_result[1])
    t.assert_str_contains(tostring(consumer_result[2]), 'fiber is cancelled')
    local cleanup_deadline = fiber.clock() + 5
    while counter:is_alive() and fiber.clock() < cleanup_deadline do
        fiber.sleep(0.001)
    end
    t.assert_not(counter:is_alive())
    t.assert(wasm.close_session(session))
end
