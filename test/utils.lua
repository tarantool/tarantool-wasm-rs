local fio = require('fio')
local msgpack = require('msgpack')
local popen = require('popen')

local utils = {}
local test_dir = fio.abspath('test')
local dist = fio.abspath('target/test-fixtures/dist')
utils.interpreter = fio.abspath('guests/python/interpreter/adder.wasm')

function utils.child_env()
    local env = os.environ()
    env.LUA_PATH = package.path
    env.LUA_CPATH = package.cpath
    return env
end

-- A blocked TX thread cannot run a timeout fiber in the same process.
function utils.run_child(script, timeout, ...)
    local t = require('luatest')
    local path = fio.pathjoin(test_dir, script)
    local child = assert(popen.new({arg[-1], path, ...}, {
        env = utils.child_env(),
        stderr = popen.opts.PIPE,
    }))
    local status, err = child:wait({timeout = timeout})
    local stderr = child:read({stderr = true, timeout = 0}) or ''
    child:close()
    t.assert(status, ('%s: %s\n%s'):format(script, tostring(err), stderr))
    t.assert_equals(status.state, 'exited', stderr)
    t.assert_equals(status.exit_code, 0, stderr)
end

function utils.fixture(name)
    return fio.pathjoin(dist, name .. '.wasm')
end

function utils.fixture_languages()
    if os.getenv('TWR_TEST_ABI') == '1' then
        return {'c', 'go', 'js', 'python'}
    end
    return {'c'}
end

-- luatest puts temporary directories under its own VARDIR. Keep all
-- snapshots and WALs there, even when several groups share a process.
function utils.configure_box()
    if type(box.cfg) == 'function' then
        local dir = fio.tempdir()
        box.cfg{memtx_dir = dir, wal_dir = dir, vinyl_dir = dir}
    end
end

function utils.create_space()
    utils.configure_box()
    local space = box.schema.space.create('tester')
    space:format({
        {name = 'id', type = 'unsigned'},
        {name = 'value', type = 'string'},
    })
    space:create_index('primary')
    space:insert({1, 'a'})
    space:insert({2, 'b'})
    space:insert({3, 'c'})
end

function utils.enc(val)
    local raw = msgpack.encode(val)
    return {raw:byte(1, #raw)}
end

function utils.dec(bytes)
    return msgpack.decode(string.char(unpack(bytes)))
end

function utils.read_file(path)
    local file = assert(io.open(path, 'rb'))
    local data = file:read('*a')
    file:close()
    return data
end

return utils
