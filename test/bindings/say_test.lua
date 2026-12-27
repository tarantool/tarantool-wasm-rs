local t = require('luatest')
local server = require('luatest.server')
local utils = require('test.utils')

local g = t.group()

-- Give each case its own log so a previous call cannot satisfy a check.
g.before_each(function(cg)
    cg.server = server:new({box_cfg = {log_level = 7}})
    cg.server:start()
end)

g.after_each(function(cg)
    cg.server:drop()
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
    cg.server:exec(function(path, messages, location)
        local wasm = require('wasm')
        local m = wasm.load(path)
        for level in pairs(messages) do
            wasm.call(m, 't-say', level, 'guest ' .. level, location)
        end
        wasm.drop(m)
    end, {utils.fixture('log-c'), levels, ctx})

    local prefix = ctx and 'some_file%.lua:42 ' or ''
    for level, letter in pairs(levels) do
        local pattern = prefix .. letter .. '> guest ' .. level .. '$'
        t.assert(cg.server:grep_log(pattern), pattern)
    end
end

g.test_say_interfaces = function(cg)
    check_messages(cg)
end

g.test_say_interfaces_with_context = function(cg)
    check_messages(cg, {file = 'some_file.lua', line = 42})
end
