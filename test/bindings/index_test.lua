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

g.test_get_many_bytes = function(cg)
    local before = wasm.stats().tx_wait.count
    local res = wasm.call(cg.m, 't-get-many-bytes', cg.idx, {0x90})
    t.assert_equals(res, {true, {}})
    t.assert_equals(wasm.stats().tx_wait.count, before)

    local keys = utils.enc({{2}, {4}, {1}, {2}})
    res = wasm.call(cg.m, 't-get-many-bytes', cg.idx, keys)
    t.assert_equals(wasm.stats().tx_wait.count - before, 1)
    local a, b = utils.enc({1, 'a'}), utils.enc({2, 'b'})
    t.assert_equals(res, {true, {b, nil, a, b}})

    local secondary = box.space.tester:create_index('pair', {
        parts = {{2, 'string'}, {1, 'unsigned'}},
    })
    local idx = {id = secondary.id, ['space-id'] = box.space.tester.id}
    keys = utils.enc({{'b', 2}, {'a', 1}})
    res = wasm.call(cg.m, 't-get-many-bytes', idx, keys)
    secondary:drop()
    t.assert_equals(res, {true, {b, a}})

    -- A failed second lookup must discard the first row.
    keys = utils.enc({{1}, {'wrong type'}})
    res = wasm.call(cg.m, 't-get-many-bytes', cg.idx, keys)
    t.assert_equals(res[1], false)
    t.assert_equals(res[2].code, box.error.KEY_PART_TYPE)
end

g.test_get_many_bytes_invalid_input = function(cg)
    local before = wasm.stats().tx_wait.count
    for _, keys in ipairs({
        {0x80}, -- map instead of the outer array
        {0x91, 1}, -- scalar instead of a key array
        {0x92, 0x91, 1, 0x91}, -- truncated second key
        {0x91, 0x91, 1, 0xc0}, -- trailing object
    }) do
        local res = wasm.call(cg.m, 't-get-many-bytes', cg.idx, keys)
        t.assert_equals(res[1], false)
        t.assert_equals(res[2].code, box.error.ILLEGAL_PARAMS)
        t.assert_not_equals(res[2]['error-type'], 'BatchLimitExceeded')
    end
    t.assert_equals(wasm.stats().tx_wait.count, before)

    -- UUID payloads need validation on TX.
    local keys = {0x91, 0x91, 0xd4, 2, 0}
    local res = wasm.call(cg.m, 't-get-many-bytes', cg.idx, keys)
    t.assert_equals(res[1], false)
    t.assert_equals(res[2].code, box.error.ILLEGAL_PARAMS)
end

local function assert_batch_limit(res)
    t.assert_equals(res[1], false)
    t.assert_equals(res[2].code, box.error.ILLEGAL_PARAMS)
    t.assert_equals(res[2]['error-type'], 'BatchLimitExceeded')
end

g.test_get_many_bytes_input_limits = function(cg)
    local keys = {}
    for i = 1, 32 do
        keys[i] = {1}
    end
    local res = wasm.call(cg.m, 't-get-many-bytes', cg.idx, utils.enc(keys))
    t.assert(res[1])
    t.assert_equals(#res[2], 32)
    keys[33] = {1}
    res = wasm.call(cg.m, 't-get-many-bytes', cg.idx, utils.enc(keys))
    assert_batch_limit(res)

    local space = box.space.tester
    local secondary = space:create_index('by_value', {parts = {2, 'string'}})
    local idx = {id = secondary.id, ['space-id'] = space.id}
    -- Two array headers and str16 leave 65,531 bytes for the string.
    local data = {0x91, 0x91, 0xda, 0xff, 0xfb}
    for i = 6, 65536 do
        data[i] = 0x61
    end
    res = wasm.call(cg.m, 't-get-many-bytes', idx, data)
    t.assert(res[1])
    data[5], data[65537] = 0xfc, 0x61
    res = wasm.call(cg.m, 't-get-many-bytes', idx, data)
    secondary:drop()
    assert_batch_limit(res)
end

g.test_get_many_bytes_output_limit = function(cg)
    -- One array header, a fixint and the str32 header take seven bytes.
    local size = 512 * 1024
    local space = box.space.tester
    space:insert({5, string.rep('a', size - 7)})
    space:insert({6, string.rep('b', size - 6)})
    local function read(x, y)
        local keys = utils.enc({{x}, {y}})
        return wasm.call(cg.m, 't-get-many-bytes', cg.idx, keys)
    end
    local exact, over, duplicate = read(5, 5), read(5, 6), read(6, 6)
    space:delete({5})
    space:delete({6})
    t.assert(exact[1])
    t.assert_equals(#exact[2][1], size)
    t.assert_equals(#exact[2][2], size)
    assert_batch_limit(over)
    assert_batch_limit(duplicate)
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
