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
