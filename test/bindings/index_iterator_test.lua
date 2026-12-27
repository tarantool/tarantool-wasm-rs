local t = require('luatest')
local wasm = require('wasm')
local fio = require('fio')
local utils = require('test.utils')

local g = t.group()

g.after_all(function()
    box.space.tester:drop()
end)

local wasm_path = utils.fixture('index-c')

g.test_box_iterator = function()
    utils.create_space()

    local out = fio.pathjoin(fio.tempdir(), 'out.txt')

    local m = wasm.load(wasm_path, {
        stdout = out,
    })

    local handler = wasm.run(m)
    t.assert(wasm.join(handler))

    local expected = '[1,"a"]\n[2,"b"]\n[3,"c"]\n'
    wasm.drop(m)
    local content = utils.read_file(out)
    t.assert_equals(content, expected)
end
