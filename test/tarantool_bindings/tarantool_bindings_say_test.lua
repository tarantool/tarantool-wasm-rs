local t = require('luatest')
local wasm = require('wasm')

package.path = "./test/?.lua;" .. package.path
local utils = require('utils')
local read_new_log = utils.read_new_log

local g = t.group("bindings_say_test")

g.before_all(function(cg)
    box.cfg{log_level = 7}

    cg.m = wasm.load(utils.fixture('log-c'))
end)

local levels = {
    error = 'E',
    critical = 'C',
    warning = 'W',
    info = 'I',
    verbose = 'V',
    debug = 'D',
}

local function check_messages(cg, ctx)
    local get_new_log = read_new_log()
    for level in pairs(levels) do
        wasm.call(cg.m, "t-say", level, "guest " .. level, ctx)
    end

    local prefix = ctx and "some_file.lua:42 " or ""
    t.helpers.retrying({timeout = 2, delay = 0.01}, function()
        local content = get_new_log()
        for level, letter in pairs(levels) do
            local message = prefix .. letter .. "> guest " .. level
            t.assert_str_contains(content, message)
        end
    end)
end

g.test_say_interfaces = function(cg)
    check_messages(cg)
end

g.test_say_interfaces_with_context = function(cg)
    check_messages(cg, {file = "some_file.lua", line = 42})
end
