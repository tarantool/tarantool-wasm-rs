local t = require('luatest')
local wasm = require('wasm')
local fio = require('fio')

package.path = './test/?.lua;' .. package.path
local utils = require('utils')
local g = t.group('module_api')

g.test_public_functions = function()
    for _, name in ipairs({
        'load', 'precompile', 'drop', 'stats', 'run', 'join', 'cancel',
        'call', 'batch', 'exports', 'bind', 'interpreter_exec', 'interpreter_call',
        'open_session', 'session_call', 'session_batch', 'close_session',
        'register_callback', 'unregister_callback',
    }) do
        t.assert_type(wasm[name], 'function', name)
    end
    t.assert_type(wasm.pipe, 'table')
    t.assert_type(wasm.pipe.spawn, 'function')
end

g.after_each(function(cg)
    if cg.module then
        t.assert(wasm.drop(cg.module))
        cg.module = nil
    end
end)

g.test_load_http_informational_responses = function(cg)
    -- Rebuild from the repository root.
    -- wasm-tools component embed wit/deps/wasi-http-0.2.12.wasm -w imports --dummy \
    --   --features informational-outbound-responses | wasm-tools component new | \
    --   wasm-tools strip --all -o test/lualib/wasm_component_test/module_api_test/http.wasm
    cg.module = wasm.load(fio.pathjoin(utils.get_test_dir(), 'lualib',
        'wasm_component_test', 'module_api_test', 'http.wasm'))
    t.assert_type(cg.module, 'string')
end

g.test_large_integers_round_trip_without_rounding = function(cg)
    cg.module = wasm.load(fio.pathjoin(utils.get_test_dir(), 'lualib',
        'wasm_component_test', 'export_test', 'c', 'adder.component.wasm'))
    local proxy = wasm.bind(cg.module)
    local session = wasm.open_session(cg.module)
    for _, case in ipairs({
        {'t-s64', -9007199254740993LL},
        {'t-s64', -9223372036854775807LL},
        {'t-u64', 9007199254740993ULL},
        {'t-u64', 9223372036854775807ULL},
        {'t-u64', 18446744073709551615ULL},
    }) do
        local name, value = unpack(case)
        local function check(actual)
            t.assert_equals(type(actual), 'cdata')
            t.assert_equals(actual, value)
        end
        check(wasm.call(cg.module, name, value))
        check(proxy[name](value))
        check(wasm.session_call(session, name, value))
        if name == 't-u64' then
            check(proxy['t-record']({x = value, y = 'test'}).x)
        end
    end
    t.assert_equals(type(proxy['t-s64'](-9007199254740991)), 'number')
    t.assert_equals(type(proxy['t-u64'](9007199254740991)), 'number')
    t.assert(wasm.close_session(session))
end

g.test_batch_selectors_and_errors = function(cg)
    cg.module = wasm.load(fio.pathjoin(utils.get_test_dir(), 'lualib',
        'wasm_component_test', 'component_exports_test', 'adder.wasm'))
    local session = wasm.open_session(cg.module)
    local calls = {{'t-string', 'abc'}, {'docs:adder/nums@0.1.0::t-bool', false}}
    t.assert_equals(wasm.batch(cg.module, calls), {'abc', false})
    t.assert_equals(wasm.session_batch(session, calls), {'abc', false})
    t.assert_error_msg_contains('each call must be table', wasm.batch, cg.module, {42})
    t.assert_error_msg_contains('function name string', wasm.batch, cg.module, {{false}})
    t.assert_error_msg_contains('call function name must be a string',
        wasm.session_batch, session, {{false}})
    t.assert(wasm.close_session(session))
end

g.test_bound_and_explicit_sessions_keep_independent_state = function(cg)
    local path = fio.pathjoin(utils.get_test_dir(), 'lualib', 'wasm_component_test',
                              'session_test', 'adder.wasm')
    cg.module = wasm.load(path)
    local bound = wasm.bind(cg.module)
    local session = wasm.open_session(cg.module)
    t.assert_equals(bound.interpreter_exec, nil)
    t.assert_equals(bound.interpreter_call, nil)
    t.assert_equals(bound['t-func'](), 1)
    t.assert_equals(wasm.session_call(session, 't-func'), 1)
    t.assert_equals(wasm.session_batch(session, {{'t-func'}, {'t-func'}}), {2, 3})
    t.assert_equals(wasm.call(cg.module, 't-func'), 1)
    t.assert(wasm.close_session(session))
    t.assert_equals(bound['t-func'](), 2)
end
