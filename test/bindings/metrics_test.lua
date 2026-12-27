local t = require('luatest')
local wasm = require('wasm')
local fio = require('fio')
local utils = require('test.utils')

local g = t.group()

local path = utils.fixture('metrics-c')

g.test_uptime = function()
    local out = fio.pathjoin(fio.tempdir(), 'out.txt')

    local m = wasm.load(path, {
        stdout = out,
    })

    local handler = wasm.run(m)
    t.assert(wasm.join(handler))
    wasm.drop(m)

    local res = utils.read_file(out)

    local nums = {}
    for n in res:gmatch('[%d%.]+') do
        table.insert(nums, tonumber(n))
    end

    t.assert_equals(#nums, 2)

    local diff = math.abs(nums[2] - nums[1])
    t.assert_almost_equals(diff, 1.0, 0.1)
end
