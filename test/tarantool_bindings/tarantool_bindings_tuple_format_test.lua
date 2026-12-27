local t = require('luatest')
local wasm = require('wasm')
local fio = require('fio')

package.path = "./test/?.lua;" .. package.path
local utils = require('utils')

local g = t.group("bindings_tuple_format_test")

g.before_all(function(cg)
    cg.m = wasm.load(utils.fixture('tuple-format-c'))
    cg.s = wasm.open_session(cg.m)

    box.cfg{}
end)

g.after_all(function()
    utils.cleanup_logs(fio.cwd())
end)

g.test_tuple_format_lifecycle = function(cg)
    local parts = {
        {
            ["field-no"] = 1,
            ["field-type"] = "unsigned",
            ["flags"] = {"is-nullable"},
        },
        {
            ["field-no"] = 2,
            ["field-type"] = "string",
            ["collation"] = "unicode",
            ["path"] = "tmp",
            ["flags"] = {"exclude-null"},
        },
    }

    local res = wasm.session_call(cg.s, "t-key-def-new", parts)
    t.assert(res[1])
    local kd = res[2]
    t.assert_type(kd, "table")
    t.assert_type(kd.handle, "number")

    res = wasm.session_call(cg.s, "t-new", {kd})
    t.assert(res[1])
    local tf = res[2]
    t.assert_type(tf, "table")
    t.assert_type(tf.handle, "number")

    wasm.session_call(cg.s, "t-ref", tf)
    wasm.session_call(cg.s, "t-unref", tf)
    wasm.session_call(cg.s, "t-unref", tf)

    -- Get default tuple_format
    local default_tf = wasm.session_call(cg.s, "t-default")
    t.assert_type(default_tf, "table")
    t.assert_type(default_tf.handle, "number")
    wasm.session_call(cg.s, "t-ref", default_tf)
    wasm.session_call(cg.s, "t-unref", default_tf)
    wasm.session_call(cg.s, "t-unref", default_tf)
end
