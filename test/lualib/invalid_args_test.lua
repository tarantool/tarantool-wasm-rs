local t = require('luatest')
local wasm = require('wasm')
local utils = require('test.utils')

-- The host checks and converts arguments before dispatching to any guest.
local g = t.group()

g.before_all(function(cg)
    cg.m = wasm.load(utils.fixture('values-c'))
end)

g.after_all(function(cg)
    wasm.drop(cg.m)
end)

g.test_bool_invalid_arg = function(cg)
    -- Only the boolean true converts to true.
    t.assert_equals(wasm.call(cg.m, 't-bool', 'bool'), false)
end

local function check_error(cg, name, value, message)
    t.assert_error_msg_contains(message, wasm.call, cg.m, name, value)
end

g.test_s8_invalid_arg = function(cg)
    check_error(cg, 't-s8', 'x', 'expected s8')
end

g.test_s16_invalid_arg = function(cg)
    check_error(cg, 't-s16', 'x', 'expected s16')
end

g.test_s32_invalid_arg = function(cg)
    check_error(cg, 't-s32', 'x', 'expected s32')
end

g.test_s64_invalid_arg = function(cg)
    check_error(cg, 't-s64', 'x', 'expected s64')
end

g.test_u8_invalid_arg = function(cg)
    check_error(cg, 't-u8', 'not a number', 'expected u8')
end

g.test_u16_invalid_arg = function(cg)
    check_error(cg, 't-u16', 'not a number', 'expected u16')
end

g.test_u32_invalid_arg = function(cg)
    check_error(cg, 't-u32', 'not a number', 'expected u32')
end

g.test_u64_invalid_arg = function(cg)
    check_error(cg, 't-u64', 'not a number', 'expected u64')
end

g.test_integer_overflow = function(cg)
    local session = wasm.open_session(cg.m)
    for _, case in ipairs({
        {'s8', -129},
        {'s8', 128},
        {'u8', 256},
        {'s16', 32768},
        {'u16', 65536},
        {'s32', 2147483648},
        {'u32', 4294967296},
    }) do
        local name, value = 't-' .. case[1], case[2]
        local message = 'out of range for ' .. case[1]
        t.assert_error_msg_contains(message, wasm.call, cg.m, name, value)
        t.assert_error_msg_contains(
            message, wasm.session_call, session, name, value
        )
    end
    t.assert_equals(wasm.session_call(session, 't-u8', 255), 255)
    t.assert(wasm.close_session(session))
end

g.test_f32_invalid_arg = function(cg)
    check_error(cg, 't-f32', {}, 'expected f32')
end

g.test_f64_invalid_arg = function(cg)
    check_error(cg, 't-f64', {}, 'expected f64')
end

g.test_char_invalid_arg = function(cg)
    check_error(cg, 't-char', 'abc', 'expected single character string')
end

g.test_string_invalid_arg = function(cg)
    check_error(cg, 't-string', 123, 'expected string')
end

g.test_list_invalid_arg = function(cg)
    check_error(cg, 't-list', 'not a list', 'expected array for list')
end

g.test_tuple_invalid_arg = function(cg)
    check_error(cg, 't-tuple', {true}, 'tuple length mismatch')
end

g.test_record_invalid_arg = function(cg)
    check_error(cg, 't-record', 'not a table', 'expected map for record')
end

g.test_record_missing_field = function(cg)
    check_error(cg, 't-record', {x = 42}, 'missing field `y` in record')
end

g.test_unit_variant_payload = function(cg)
    local session = wasm.open_session(cg.m)
    local message = 'unexpected payload for unit variant `none`'
    for _, value in ipairs({42, false}) do
        t.assert_error_msg_contains(
            message,
            wasm.call,
            cg.m,
            't-variant',
            {none = value}
        )
        t.assert_error_msg_contains(
            message,
            wasm.session_call,
            session,
            't-variant',
            {none = value}
        )
    end
    t.assert_equals(
        wasm.session_call(session, 't-variant', {none = true}),
        {}
    )
    t.assert(wasm.close_session(session))
end

g.test_variant_invalid_type = function(cg)
    check_error(cg, 't-variant', 'not a variant', 'expected map for variant')
end

g.test_variant_multiple_keys = function(cg)
    check_error(
        cg,
        't-variant',
        {none = true, any = true},
        'expected exactly one key in variant'
    )
end

g.test_variant_unknown_tag = function(cg)
    check_error(
        cg,
        't-variant',
        {foobar = true},
        'unknown variant case: foobar'
    )
end

g.test_enum_invalid_arg = function(cg)
    check_error(cg, 't-enum', 'not-a-color', 'invalid enum case: not-a-color')
end

g.test_flags_invalid_type = function(cg)
    check_error(cg, 't-flags', 'get', 'expected array for flags')
end

g.test_flags_invalid_value = function(cg)
    check_error(cg, 't-flags', {'get', 'noop'}, 'invalid flag name: noop')
end
