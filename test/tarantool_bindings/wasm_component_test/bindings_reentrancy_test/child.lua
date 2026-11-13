-- Child half of `tarantool_bindings_reentrancy_test.lua`.
--
-- A host call made by the guest (`database.insert`) fires an `on_replace`
-- trigger, and the trigger calls back into the *same* bound instance. The guest
-- thread is blocked waiting for the insert to return, so letting that nested
-- call through would deadlock the whole instance. It must be rejected with a
-- clean error instead. Run in a child process so the parent can impose a
-- wall-clock timeout and fail rather than hang the test run if this regresses.

local fio = require('fio')

local workdir = fio.tempdir()
box.cfg{
    memtx_dir = workdir,
    wal_dir = workdir,
    vinyl_dir = workdir,
    log = fio.pathjoin(workdir, 'tarantool.log'),
    log_level = 5,
}
box.ctl.set_on_shutdown_timeout(10)

local root = assert(os.getenv('WASM_REPO'))
package.path = fio.pathjoin(root, 'test', '?.lua') .. ';' .. package.path
local utils = require('utils')
local wasm = require('wasm')

local function fail(message)
    io.stderr:write(('reentrancy child: %s\n'):format(message))
    io.stderr:flush()
    os.exit(1)
end

box.schema.space.create('tester')
box.space.tester:format({ { name = 'id', type = 'unsigned' }, { name = 'value', type = 'string' } })
box.space.tester:create_index('primary')
local sp = { id = box.space.tester.id }

local component = fio.pathjoin(
    root,
    'test/tarantool_bindings/wasm_component_test/bindings_box_test/python/adder.wasm'
)
local m = wasm.load(component)
local guest = wasm.bind(m)

local nested
box.space.tester:on_replace(function(_, new)
    if new ~= nil and new[1] == 1 then
        -- Re-enter the instance that is currently inside `database.insert`.
        nested = { pcall(guest['t-insert'], sp, utils.enc({ 2, 'nested' })) }
    end
end)

local ok, err = pcall(guest['t-insert'], sp, utils.enc({ 1, 'outer' }))
if not ok then
    fail('outer insert failed: ' .. tostring(err))
end
if nested == nil then
    fail('trigger never ran')
end
if nested[1] then
    fail('re-entrant call was not rejected')
end
if not tostring(nested[2]):find('reentrant', 1, true) then
    fail('wrong error for re-entrant call: ' .. tostring(nested[2]))
end
if box.space.tester:get(2) ~= nil then
    fail('rejected re-entrant call still inserted a row')
end

-- The instance must still be usable afterwards.
local ok2, err2 = pcall(guest['t-insert'], sp, utils.enc({ 3, 'after' }))
if not ok2 then
    fail('instance unusable after rejected re-entrant call: ' .. tostring(err2))
end
if box.space.tester:get(3) == nil then
    fail('insert after rejection did not persist')
end

print('ok')
os.exit(0)
