local t = require('luatest')
local wasm = require('wasm')
local fio = require('fio')

package.path = "./test/?.lua;" .. package.path
local utils = require('utils')

local test_group = "bindings_sequence_test"

local g = t.group(
    test_group,
    t.helpers.matrix({
        lang = {"python", "c", "js", "go"}
    })
)

g.before_all(function(cg)
    local path =
    fio.pathjoin(utils.get_test_dir(), "tarantool_bindings",
                 "wasm_component_test", test_group, cg.params.lang)
    if cg.params.lang == "c" then
    path = fio.pathjoin(path, "adder.component.wasm")
    else
    path = fio.pathjoin(path, "adder.wasm")
    end
    cg.m = wasm.load(path)

    box.cfg{}
end)

g.before_each(function(cg)
    cg.seq = box.schema.sequence.create('test_seq', {
        if_not_exists = true
    })
    cg.wasm_seq = {
        id = cg.seq.id
    }
end)

g.after_each(function(cg)
    cg.seq:drop()
    cg.wasm_seq = nil
end)

g.after_all(function()
    utils.cleanup_logs(fio.cwd())
end)

g.test_sequence_basic = function(cg)
    local res = wasm.call(cg.m, "t-current", cg.wasm_seq)
    t.assert_not(res[1])
    t.assert_str_contains(
        res[2].message,
        "Sequence 'test_seq' is not started"
    )

    res = wasm.call(cg.m, "t-next", cg.wasm_seq)
    t.assert_equals(res, {true, 1})

    res = wasm.call(cg.m, "t-current", cg.wasm_seq)
    t.assert_equals(res, {true, 1})

    res = wasm.call(cg.m, "t-next", cg.wasm_seq)
    t.assert_equals(res, {true, 2})

    res = wasm.call(cg.m, "t-set", cg.wasm_seq, 100)
    t.assert_equals(res, {true})

    res = wasm.call(cg.m, "t-current", cg.wasm_seq)
    t.assert_equals(res, {true, 100})

    res = wasm.call(cg.m, "t-next", cg.wasm_seq)
    t.assert_equals(res, {true, 101})

    res = wasm.call(cg.m, "t-next", cg.wasm_seq)
    t.assert_equals(res, {true, 102})

    res = wasm.call(cg.m, "t-reset", cg.wasm_seq)
    t.assert_equals(res, {true})

    res = wasm.call(cg.m, "t-current", cg.wasm_seq)
    t.assert_not(res[1])
    t.assert_str_contains(
        res[2].message,
        "Sequence 'test_seq' is not started"
    )

    res = wasm.call(cg.m, "t-next", cg.wasm_seq)
    t.assert_equals(res, {true, 1})

    res = wasm.call(cg.m, "t-next", cg.wasm_seq)
    t.assert_equals(res, {true, 2})
end

local metadata = t.group("bindings_sequence_metadata_test")

metadata.before_all(function(cg)
    box.cfg{}
    cg.m = wasm.load(fio.pathjoin(utils.get_test_dir(), "tarantool_bindings",
                                  "wasm_component_test", test_group, "c",
                                  "adder.component.wasm"))
end)

metadata.after_each(function()
    if box.space.seq_orders then box.space.seq_orders:drop() end
    box.schema.sequence.drop('orders_seq', {if_exists = true})
end)

metadata.after_all(function()
    utils.cleanup_logs(fio.cwd())
end)

metadata.test_lookup_and_info = function(cg)
    local seq = box.schema.sequence.create('orders_seq', {
        start = -10, step = -2, min = -100, max = -1, cache = 19, cycle = true,
    })
    local found = wasm.call(cg.m, "t-sequence-by-name", seq.name)
    t.assert_equals(found, {true, {id = seq.id}})
    t.assert_equals(wasm.call(cg.m, "t-info", found[2]), {true, {
        id = seq.id, name = seq.name,
        start = -10, step = -2, min = -100, max = -1, cache = 19, cycle = true,
    }})
    t.assert_equals(seq:next(), -10)

    seq:drop()
    t.assert_equals(wasm.call(cg.m, "t-sequence-by-name", "orders_seq"), {true})
    local missing = wasm.call(cg.m, "t-info", found[2])
    t.assert_not(missing[1])
    t.assert_equals(missing[2].code, box.error.NO_SUCH_SEQUENCE)
end

metadata.test_negative_cache = function(cg)
    local seq = box.schema.sequence.create('orders_seq', {cache = -1})
    local res = wasm.call(cg.m, "t-info", {id = seq.id})
    t.assert_not(res[1])
    t.assert_equals(res[2].code, box.error.ILLEGAL_PARAMS)
    t.assert_equals(res[2].message, "Sequence cache cannot be negative")
end

metadata.test_sequence_for_space = function(cg)
    local space = box.schema.space.create('seq_orders')
    local sp = {id = space.id}
    t.assert_equals(wasm.call(cg.m, "t-sequence-for-space", sp), {true})

    local seq = box.schema.sequence.create('orders_seq')
    local pk = space:create_index('primary', {
        parts = {{field = 2, type = 'integer', path = '.id'}},
        sequence = seq.name,
    })
    t.assert_equals(wasm.call(cg.m, "t-sequence-for-space", sp), {true, {
        seq = {id = seq.id}, ["field-no"] = 1, path = '.id',
    }})
    pk:alter{sequence = false}
    t.assert_equals(wasm.call(cg.m, "t-sequence-for-space", sp), {true})
    space:drop()
    local missing = wasm.call(cg.m, "t-sequence-for-space", sp)
    t.assert_not(missing[1])
    t.assert_equals(missing[2].code, box.error.NO_SUCH_SPACE)
end

metadata.test_generated_sequence = function(cg)
    local space = box.schema.space.create('seq_orders')
    local pk = space:create_index('primary', {sequence = true})
    local binding = wasm.call(cg.m, "t-sequence-for-space", {id = space.id})
    t.assert_equals(binding, {true, {
        seq = {id = pk.sequence_id}, ["field-no"] = 0,
    }})
end
