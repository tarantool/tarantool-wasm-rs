local t = require('luatest')
local server = require('luatest.server')
local utils = require('test.utils')

local g = t.group()

g.before_all(function(cg)
    cg.server = server:new()
    cg.server:start()
end)

g.after_all(function(cg)
    cg.server:drop()
end)

local expected = {
    'transaction id before begin: none',
    'transaction%.begin%(%)',
    'transaction id first: %d+',
    'transaction isolation: read%-confirmed',
    'transaction%.make_synchronous%(%)',
    'transaction%.set_isolation%(%)',
    'transaction isolation after set: best%-effort',
    'transaction%.commit%(%)',
    'transaction%.begin%(%) second',
    'transaction id second: %d+',
    'transaction%.rollback%(%)',
    'transaction id after rollback: none',
}

g.test_txn_lifecycle = function(cg)
    cg.server:exec(function(path)
        local wasm = require('wasm')
        local m = wasm.load(path)
        assert(wasm.join(wasm.run(m)))
        wasm.drop(m)
    end, {utils.fixture('transaction-c')})

    for _, message in ipairs(expected) do
        local pattern = 'unknown say%.rs:%d+ I> ' .. message .. '$'
        t.assert(cg.server:grep_log(pattern), message)
    end
end
