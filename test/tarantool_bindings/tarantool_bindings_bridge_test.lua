local t = require('luatest')
local wasm = require('wasm')
local fio = require('fio')

package.path = './test/?.lua;' .. package.path
local utils = require('utils')

local enc = utils.enc
local dec = utils.dec

local g = t.group('bindings_bridge_test', t.helpers.matrix({
    lang = utils.fixture_languages(),
}))

g.before_all(function(cg)
    box.cfg{}
    cg.m = wasm.load(utils.fixture('bridge-' .. cg.params.lang))
    cg.s = wasm.open_session(cg.m)
    local space = box.schema.space.create('bridge_space')
    cg.sp = {id = space.id}
end)

g.after_all(function(cg)
    box.space.bridge_space:drop()
    wasm.close_session(cg.s)
    wasm.drop(cg.m)
    utils.cleanup_logs(fio.cwd())
end)

-- space-by-name
g.test_space_by_name = function(cg)
    local res = wasm.call(cg.m, "t-space-by-name", "bridge_space")
    t.assert(res[1])
    local space = res[2]
    t.assert_equals(space, cg.sp)
end

g.test_space_by_name_missing = function(cg)
    local res = wasm.call(cg.m, "t-space-by-name", "space_that_does_not_exist")
    t.assert_equals(res[1], true)
    t.assert_equals(res[2], nil)
end

g.test_create_tuple_and_refcount = function(cg)
    local data = enc({1, "abc", {x = 42}})
    local res = wasm.session_call(cg.s, "t-new", data)
    t.assert(res[1])
    local tup = res[2]

    res = wasm.session_batch(cg.s, {
        {"t-to-bytes", tup},
        {"t-retain", tup},
        {"t-release", tup},
    })

    t.assert(res[1][1])
    t.assert_equals(dec(res[1][2]), {1, "abc", {x = 42}})
    t.assert_equals(res[2], nil)
    t.assert_equals(res[3], nil)

    res = wasm.session_call(cg.s, "t-to-bytes", tup)
    t.assert(res[1])
    t.assert_equals(res[2], data)
    wasm.session_call(cg.s, "t-release", tup)
    res = wasm.session_call(cg.s, "t-to-bytes", tup)
    t.assert_not(res[1])
    t.assert_str_contains(res[2].message, "stale box-tuple")
end

g.test_tuple_iterator_all = function(cg)
    local src = {1, "abc", {x = 42}}
    local data = enc(src)
    local res = wasm.session_call(cg.s, "t-new", data)
    t.assert(res[1])
    local tup = res[2]

    res = wasm.session_call(cg.s, "t-iter-test-all", tup)

    t.assert(res[1], res)
    local result = dec(res[2])

    t.assert_equals(result[1], {0, 1})
    t.assert_equals(result[2], {1, "abc"})
    t.assert_equals(result[3], {2, {x = 42}})

    t.assert_equals(result[4][1], "rewind")
    t.assert_equals(result[4][2], 0)
    t.assert_equals(result[4][3], 1)

    t.assert_equals(result[5][1], "seek")
    t.assert_equals(result[5][2], 2)
    t.assert_equals(result[5][3], "abc")
end
