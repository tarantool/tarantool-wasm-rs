local t = require('luatest')
local wasm = require('wasm')
local fio = require('fio')
local fiber = require('fiber')

package.path = "./test/?.lua;" .. package.path
local utils = require('utils')

local g = t.group("drop_component")

g.test_drop_component = function()
    local path = fio.pathjoin(utils.get_test_dir(), "lualib", "wasm_component_test", "component_exports_test", "adder.wasm")
    local m = wasm.load(path)
    local ok, err, res

    res = wasm.call(m, "docs:adder/nums@0.1.0::t-bool", true)
    t.assert_equals(res, true)

    res = wasm.drop(m)
    t.assert(res)

    ok, err = pcall(wasm.call, m, "docs:adder/nums@0.1.0::t-bool", true)
    t.assert_not(ok)
    t.assert_str_contains(tostring(err), "not found")

    ok, err = pcall(wasm.drop, "unknown-module-uid")
    t.assert_not(ok)
    t.assert_str_contains(tostring(err), "module `unknown-module-uid` not found")
end

g.test_drop_without_owned_workers_does_not_yield = function()
    local path = fio.pathjoin(utils.get_test_dir(), 'lualib', 'wasm_component_test',
        'export_test', 'c', 'adder.component.wasm')
    local owner = wasm.load(path)
    local session = wasm.open_session(owner)
    local opts = {interpreter = true}
    local shared = wasm.load(path, opts)
    local proxy = wasm.bind(shared)
    local self = fiber.self()
    for _, id in ipairs({wasm.load(path), wasm.load(path, opts)}) do
        local switches = self:csw()
        t.assert_equals({wasm.drop(id)}, {true})
        t.assert_equals(self:csw(), switches)
        t.assert_error_msg_contains('not found', wasm.drop, id)
    end
    t.assert_equals(wasm.session_call(session, 't-u32', 42), 42)
    t.assert_equals(proxy['t-u32'](43), 43)
    t.assert(wasm.drop(owner))
    t.assert_error_msg_contains('not found', wasm.session_call, session, 't-u32', 44)
    t.assert(wasm.drop(shared))
end
