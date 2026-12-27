local fio = require('fio')
local popen = require('popen')
local t = require('luatest')
local utils = require('test.utils')

local g = t.group()

g.after_each(function(cg)
    if cg.child ~= nil then
        cg.child:close()
    end
end)

g.test_workers_are_joined_before_shutdown = function(cg)
    local child_script = fio.abspath('test/lualib/shutdown_child.lua')
    local env = utils.child_env()

    local child, err = popen.new({arg[-1], child_script}, {
        env = env,
        stdin = popen.opts.PIPE,
        stdout = popen.opts.PIPE,
        stderr = popen.opts.PIPE,
    })
    t.assert(child, err)
    cg.child = child

    local function fail(reason)
        local stderr = child:read({stderr = true, timeout = 0}) or ''
        t.fail(('%s\n%s'):format(reason, stderr))
    end

    local ready, ready_err = child:read({timeout = 120})
    if ready ~= 'ready\n' then
        fail(ready_err or ('unexpected child output %q'):format(ready))
    end

    local written, write_err = child:write('shutdown\n', {timeout = 5})
    t.assert(written, write_err)

    local status, wait_err = child:wait({timeout = 30})
    if status == nil then
        fail(wait_err)
    end
    t.assert_equals(status.state, 'exited')
    if status.exit_code ~= 0 then
        fail(('child exited with %d'):format(status.exit_code))
    end
end
