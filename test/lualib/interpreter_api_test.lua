local t = require('luatest')
local wasm = require('wasm')
local utils = require('test.utils')

local g = t.group()

local wasm_path = utils.interpreter

local function load_interpreter(cg)
    local module_uid = wasm.load(wasm_path, {interpreter = true})
    table.insert(cg.modules, module_uid)
    return module_uid
end

g.before_each(function(cg)
    cg.modules = {}
end)

g.after_each(function(cg)
    for _, module_uid in ipairs(cg.modules) do
        pcall(wasm.drop, module_uid)
    end
end)

g.test_shared_state_between_calls_and_instances = function(cg)
    local before = wasm.stats()
    local m1 = load_interpreter(cg)
    t.assert_equals(
        wasm.stats().current.interpreters,
        before.current.interpreters + 1
    )
    local m2 = load_interpreter(cg)
    t.assert_equals(
        wasm.stats().current.interpreters,
        before.current.interpreters + 1
    )

    local script = [[
counter = 0

def next():
    global counter
    counter += 1
    return counter
]]

    t.assert_equals(wasm.interpreter_exec(m1, script), true)

    t.assert_equals(wasm.interpreter_call(m1, 'next'), 1)
    t.assert_equals(wasm.interpreter_call(m2, 'next'), 2)

    t.assert_equals(wasm.drop(m1), true)

    t.assert_equals(wasm.interpreter_call(m2, 'next'), 3)

    t.assert_equals(wasm.drop(m2), true)
    t.assert_equals(
        wasm.stats().current.interpreters, before.current.interpreters
    )

    -- Remove dropped modules from automatic cleanup.
    cg.modules = {}

    local m3 = load_interpreter(cg)
    t.assert_equals(
        wasm.stats().current.interpreters, before.current.interpreters + 1
    )
    t.assert_equals(wasm.interpreter_exec(m3, script), true)
    t.assert_equals(wasm.interpreter_call(m3, 'next'), 1)
end

g.test_python_error_preserves_state = function(cg)
    local m = load_interpreter(cg)

    t.assert_equals(
        wasm.interpreter_exec(
            m,
            [[
counter = 0
def next_value():
    global counter
    counter += 1
    return counter

def fail():
    raise RuntimeError('expected failure')
]]
        ),
        true
    )
    t.assert_equals(wasm.interpreter_call(m, 'next_value'), 1)

    local ok, err = pcall(wasm.interpreter_call, m, 'fail')
    t.assert_equals(ok, false)
    t.assert_str_contains(tostring(err), 'expected failure')

    t.assert_equals(wasm.interpreter_call(m, 'next_value'), 2)
end

g.test_exec_error_preserves_state = function(cg)
    local m = load_interpreter(cg)
    t.assert(wasm.interpreter_exec(m, 'def answer(): return 42'))
    t.assert_error_msg_contains(
        'expected failure',
        wasm.interpreter_exec,
        m,
        'raise RuntimeError("expected failure")'
    )
    t.assert_equals(wasm.interpreter_call(m, 'answer'), 42)
end

g.test_missing_interpreter_exports_preserve_state = function(cg)
    local path = utils.fixture('counter')
    local m = wasm.load(path, {interpreter = true})
    table.insert(cg.modules, m)
    local next_value = wasm.bind(m)['t-func']
    t.assert_equals(next_value(), 1)
    t.assert_error_msg_contains(
        'function `exec` not found', wasm.interpreter_exec, m, ''
    )
    t.assert_equals(next_value(), 2)
    t.assert_error_msg_contains(
        'function `call` not found', wasm.interpreter_call, m, 'missing'
    )
    t.assert_equals(next_value(), 3)
end

g.test_exec_recovers_after_wasi_exit = function(cg)
    local m = wasm.load(wasm_path, {interpreter = true, inherit_stderr = false})
    table.insert(cg.modules, m)
    -- WASI proc_exit interrupts the guest with a host error.
    local before = wasm.stats().traps.by_kind.host or 0
    local ok = pcall(wasm.interpreter_exec, m, 'raise SystemExit(0)')
    t.assert_not(ok)
    t.assert_equals(wasm.stats().traps.by_kind.host, before + 1)
    t.assert(wasm.interpreter_exec(m, 'def answer(): return 42'))
    t.assert_equals(wasm.interpreter_call(m, 'answer'), 42)
end

g.test_dynamic_exec_recovers_after_error_and_trap = function(cg)
    local m = wasm.load(wasm_path, {
        interpreter = true,
        max_instructions = 100 * 1000 * 1000,
    })
    table.insert(cg.modules, m)

    local ok, err = pcall(wasm.interpreter_exec, m, 'def invalid(: pass')
    t.assert_not(ok)
    t.assert_str_contains(tostring(err), 'invalid syntax')

    ok = pcall(
        wasm.interpreter_exec,
        m,
        [[
while True:
    pass
]]
    )
    t.assert_not(ok)

    t.assert_equals(
        wasm.interpreter_exec(
            m,
            [[
def answer_after_recovery():
    return 42
]]
        ),
        true
    )
    t.assert_equals(wasm.interpreter_call(m, 'answer_after_recovery'), 42)
end

g.test_large_payload_round_trip = function(cg)
    local m = load_interpreter(cg)
    t.assert_equals(
        wasm.interpreter_exec(
            m,
            [[
def echo(value):
    return value

def echo_pair(first, second):
    return first + second

def binary():
    return bytes([0, 255, 1, 254])

def binary_at_threshold():
    return bytes([0, 255]) * 32766 + bytes([0])

def binary_large():
    return bytes([0, 255]) * 32768

def nested_binary():
    return [bytes([0, 255]) * 40000]
]]
        ),
        true
    )

    local payload = string.rep('x', 1024 * 1024)
    t.assert_equals(wasm.interpreter_call(m, 'echo', payload), payload)

    local threshold_payload = string.rep('t', 64 * 1024)
    t.assert_equals(
        wasm.interpreter_call(m, 'echo', threshold_payload),
        threshold_payload
    )
    local below_threshold = string.rep('b', 64 * 1024 - 1)
    t.assert_equals(
        wasm.interpreter_call(m, 'echo', below_threshold),
        below_threshold
    )
    t.assert_equals(
        wasm.interpreter_call(m, 'echo_pair', payload, payload),
        payload .. payload
    )

    local invalid_utf8 = string.rep(string.char(255), 64 * 1024)
    local ok, err = pcall(wasm.interpreter_call, m, 'echo', invalid_utf8)
    t.assert_equals(ok, false)
    t.assert_str_contains(tostring(err), 'invalid utf-8')

    local binary = string.char(0, 255, 1, 254)
    t.assert_equals(wasm.interpreter_call(m, 'binary'), binary)

    local pair = string.char(0, 255)
    t.assert_equals(
        wasm.interpreter_call(m, 'binary_at_threshold'),
        string.rep(pair, 32766) .. string.char(0)
    )
    t.assert_equals(
        wasm.interpreter_call(m, 'binary_large'),
        string.rep(pair, 32768)
    )
    t.assert_equals(
        wasm.interpreter_call(m, 'nested_binary'),
        {string.rep(pair, 40000)}
    )
end

g.test_rejects_different_config_for_shared_path = function(cg)
    load_interpreter(cg)

    local ok, err = pcall(wasm.load, wasm_path, {
        interpreter = true,
        memory_limit = 256 * 1024 * 1024,
    })
    t.assert_equals(ok, false)
    t.assert_str_contains(
        tostring(err), 'already loaded with a different config'
    )
end

g.test_memory_limit_applies_during_interpreter_startup = function()
    local ok, err = pcall(wasm.load, wasm_path, {
        interpreter = true,
        memory_limit = 1024 * 1024,
    })
    t.assert_equals(ok, false)
    t.assert_str_contains(tostring(err), 'exceeds memory limits')
end

g.test_fuel_interrupts_call_and_interpreter_recovers = function(cg)
    local m = wasm.load(wasm_path, {
        interpreter = true,
        max_instructions = 100 * 1000 * 1000,
    })
    table.insert(cg.modules, m)

    t.assert_equals(
        wasm.interpreter_exec(
            m,
            [[
def spin():
    while True:
        pass
]]
        ),
        true
    )

    local ok = pcall(wasm.interpreter_call, m, 'spin')
    t.assert_equals(ok, false)

    t.assert_equals(
        wasm.interpreter_exec(
            m,
            [[
def answer():
    return 42
]]
        ),
        true
    )
    t.assert_equals(wasm.interpreter_call(m, 'answer'), 42)
end

g.test_cancelled_waiters_do_not_modify_shared_state = function(cg)
    local fiber = require('fiber')
    local m, alias = load_interpreter(cg), load_interpreter(cg)
    wasm.interpreter_exec(
        m,
        [[
import time
x = 0
def block():
    time.sleep(0.15)
def mutate():
    global x
    x += 1
def read():
    return x
]]
    )
    local function check_waiters()
        for _, op in ipairs({
            function()
                return wasm.interpreter_exec(alias, 'x = 21')
            end,
            function()
                return wasm.interpreter_call(alias, 'mutate')
            end,
        }) do
            local result = fiber.channel(1)
            local waiter = fiber.create(function()
                result:put({pcall(op)})
            end)
            waiter:cancel()
            local ok, err = unpack(assert(result:get(5)))
            t.assert_not(ok)
            t.assert_str_contains(tostring(err), 'cancel')
        end
    end
    local done = fiber.channel(1)
    local first = fiber.create(function()
        done:put({pcall(wasm.interpreter_call, m, 'block')})
    end)
    check_waiters()
    -- Cancelling the active caller releases the Lua lock while the worker
    -- is still busy. Commands cancelled in the queue must be skipped too.
    fiber.sleep(0.02)
    first:cancel()
    t.assert_not(assert(done:get(5))[1])
    check_waiters()
    t.assert_equals(wasm.interpreter_call(m, 'read'), 0)
end

g.test_concurrent_fibers_are_serialized = function(cg)
    local fiber = require('fiber')
    local m = load_interpreter(cg)
    local result = fiber.channel(20)

    t.assert_equals(
        wasm.interpreter_exec(
            m,
            [[
counter = 0
def next_value():
    global counter
    counter += 1
    return counter
]]
        ),
        true
    )

    for _ = 1, 2 do
        fiber.new(function()
            for _ = 1, 10 do
                local value = wasm.interpreter_call(m, 'next_value')
                result:put(value)
            end
        end)
    end

    local values = {}
    for _ = 1, 20 do
        local value = result:get(10)
        t.assert(value ~= nil, 'interpreter call fiber timed out')
        t.assert_equals(type(value), 'number', tostring(value))
        table.insert(values, value)
    end
    table.sort(values)
    for i, value in ipairs(values) do
        t.assert_equals(value, i)
    end
end

g.test_tarantool_wasi_python_and_datetime = function(cg)
    local m = load_interpreter(cg)

    local script = [[
from wit.imports.tarantool.tarantool_v0_3 import metrics, session
from wit.imports.wasi.clocks_v0_2 import monotonic_clock
import datetime
import hashlib

def tarantool_uptime():
    return metrics.uptime()

def wasi_now():
    return monotonic_clock.now()

def py_sha256():
    return hashlib.sha256(b"tarantool-wasm-rs").hexdigest()

def add(a, b):
    return a + b

def make_dt():
    return datetime.datetime(2024, 5, 6, 7, 8, 9, tzinfo=datetime.timezone.utc)

def make_naive_dt():
    return datetime.datetime(2024, 5, 6, 7, 8, 9)

def make_large_dt():
    return {
        "padding": "x" * 65536,
        "value": datetime.datetime(2024, 5, 6, 7, 8, 9,
                                   tzinfo=datetime.timezone.utc),
    }

def caller_session_id():
    return session.current().id
]]

    t.assert_equals(wasm.interpreter_exec(m, script), true)

    local uptime = wasm.interpreter_call(m, 'tarantool_uptime')
    t.assert_equals(type(uptime), 'number')
    t.assert_gt(uptime, 0)

    local now_ns = wasm.interpreter_call(m, 'wasi_now')
    t.assert_equals(type(now_ns), 'number')
    t.assert_gt(now_ns, 0)

    local digest = wasm.interpreter_call(m, 'py_sha256')
    t.assert_equals(
        digest,
        'ba81ef2c684b5764f9331cee7e51d4e3193925ad0b28decf6af15f234b794287'
    )

    t.assert_equals(wasm.interpreter_call(m, 'add', 10, 32), 42)

    local dt = wasm.interpreter_call(m, 'make_dt')
    t.assert_equals(dt.year, 2024)
    t.assert_equals(dt.month, 5)
    t.assert_equals(dt.day, 6)
    t.assert_equals(dt.hour, 7)
    t.assert_equals(dt.min, 8)
    t.assert_equals(dt.sec, 9)
    t.assert_str_contains(tostring(dt), '2024-05-06T07:08:09')

    local naive_dt = wasm.interpreter_call(m, 'make_naive_dt')
    t.assert_equals(naive_dt.year, 2024)
    t.assert_equals(naive_dt.month, 5)
    t.assert_equals(naive_dt.day, 6)
    t.assert_equals(naive_dt.tzoffset, 0)

    local large_dt = wasm.interpreter_call(m, 'make_large_dt')
    t.assert_equals(#large_dt.padding, 65536)
    t.assert_equals(large_dt.value.year, 2024)
    t.assert_equals(large_dt.value.month, 5)
    t.assert_equals(large_dt.value.day, 6)

    t.assert_equals(
        wasm.interpreter_call(m, 'caller_session_id'), box.session.id()
    )
end
