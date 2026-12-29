local t = require('luatest')
local wasm = require('wasm')
local utils = require('test.utils')

local g = t.group()

g.before_all(function(cg)
    cg.m = wasm.load(utils.fixture('index-c'))

    utils.create_space()

    cg.idx = {
        id = box.space.tester.index.primary.id,
        ['space-id'] = box.space.tester.id,
        ['index-base'] = 1,
    }
end)

g.after_all(function(cg)
    box.space.tester:drop()
    wasm.drop(cg.m)
end)

g.test_index_calls_run_on_tx_thread = function(cg)
    local before = wasm.stats().tx_wait.count
    t.assert_equals(wasm.call(cg.m, 't-len', cg.idx), {true, 3})
    t.assert_gt(wasm.stats().tx_wait.count, before)
end

g.test_bsize = function(cg)
    local res = wasm.call(cg.m, 't-bsize', cg.idx)
    t.assert(res[1])
    t.assert_gt(res[2], 0)
end

g.test_random = function(cg)
    local res = wasm.call(cg.m, 't-random', cg.idx, 42)

    t.assert(res[1])
    t.assert_type(res[2], 'table')
    local decoded = utils.dec(res[2])

    t.assert_items_include({1, 2, 3}, {decoded[1]})
    t.assert_equals(decoded, box.space.tester:get(decoded[1]):totable())
end

g.test_get = function(cg)
    local res = wasm.call(cg.m, 't-get', cg.idx, utils.enc({2}))

    t.assert(res[1])

    t.assert_type(res[2], 'table')
    local decoded = utils.dec(res[2])

    t.assert_equals(decoded, {2, 'b'})
end

g.test_get_missing_and_malformed_key = function(cg)
    local key = utils.enc({4})
    local res = wasm.call(cg.m, 't-get', cg.idx, key)
    t.assert_equals(res[1], true)
    t.assert_equals(res[2], nil)

    key[#key + 1] = 0xc0
    res = wasm.call(cg.m, 't-get', cg.idx, key)
    t.assert_equals(res[1], false)
    t.assert_str_contains(res[2].message, 'Trailing bytes')
end

g.test_get_bytes = function(cg)
    for _, key in ipairs({2, 4}) do
        local encoded = utils.enc({key})
        local expected = wasm.call(cg.m, 't-get', cg.idx, encoded)
        local before = wasm.stats().tx_wait.count
        local res = wasm.call(cg.m, 't-get-bytes', cg.idx, encoded)
        t.assert_equals(wasm.stats().tx_wait.count - before, 1)
        t.assert_equals(res, expected)
    end

    local res = wasm.call(cg.m, 't-get-bytes', cg.idx, {0x91, 1, 0xc0})
    t.assert_equals(res[1], false)
    t.assert_str_contains(res[2].message, 'Trailing bytes')

    res = wasm.call(cg.m, 't-get-bytes', cg.idx, utils.enc({'wrong type'}))
    t.assert_equals(res[1], false)
    t.assert_equals(res[2].code, box.error.KEY_PART_TYPE)
end

g.test_min = function(cg)
    local res = wasm.call(cg.m, 't-min', cg.idx, utils.enc({}))

    t.assert(res[1])
    t.assert_equals(utils.dec(res[2]), {1, 'a'})
end

g.test_max = function(cg)
    local res = wasm.call(cg.m, 't-max', cg.idx, utils.enc({}))

    t.assert(res[1])
    t.assert_equals(utils.dec(res[2]), {3, 'c'})
end

g.test_count = function(cg)
    local res = wasm.call(cg.m, 't-count', cg.idx, 'all', utils.enc({}))
    t.assert_equals(res, {true, 3})
end
