local t = require('luatest')
local wasm = require('wasm')
local utils = require('test.utils')

local g = t.group()

g.test_session = function()
    local module = wasm.load(utils.fixture('counter'))
    t.assert_equals(wasm.call(module, 't-func'), 1)
    t.assert_equals(wasm.call(module, 't-func'), 1)

    local session = wasm.open_session(module)

    t.assert_equals(wasm.session_call(session, 't-func'), 1)
    t.assert_equals(wasm.session_call(session, 't-func'), 2)
    t.assert_equals(wasm.session_call(session, 't-func'), 3)

    local batch_res = wasm.session_batch(session, {
        {'t-func'},
        {'t-func'},
    })
    t.assert_equals(batch_res, {4, 5})

    t.assert(wasm.close_session(session))
    t.assert_error_msg_contains(
        'not found', wasm.session_call, session, 't-func'
    )
    t.assert_error_msg_contains('not found', wasm.close_session, session)
    t.assert_equals(wasm.call(module, 't-func'), 1)

    local other = wasm.open_session(module)
    t.assert_equals(wasm.session_call(other, 't-func'), 1)
    t.assert(wasm.drop(module))

    -- Dropping the module also invalidates its remaining session.
    for _, id in ipairs({session, other}) do
        t.assert_error_msg_contains(
            'not found', wasm.session_call, id, 't-func'
        )
    end
end
