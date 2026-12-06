local fio = require('fio')
local utils = require('utils')
local wasm = require('wasm')

local workdir, mode = arg[1], arg[2]
box.cfg{
    memtx_dir = workdir,
    wal_dir = workdir,
    vinyl_dir = workdir,
    log_level = 4,
}

local space = box.schema.space.create('reentry_test')
space:create_index('primary')

local component = fio.pathjoin(utils.get_test_dir(), 'tarantool_bindings',
    'wasm_component_test', 'bindings_box_test', 'c', 'adder.component.wasm')
local module = wasm.load(component, {interpreter = mode == 'interpreter'})
local bound = wasm.bind(module)

local function insert(id, value)
    return bound['t-insert']({id = space.id}, utils.enc({id, value}))
end

local caught, reentry_msg
space:on_replace(function(_, new)
    if new and new[1] == 1 then
        caught, reentry_msg = pcall(insert, 2, 'caught reentry')
    elseif new and new[1] == 3 then
        insert(4, 'uncaught reentry')
    end
end)

local reentry_error = 'reentrant WASM call rejected'
local result = insert(1, 'outer')
assert(result[1], result[2] and result[2].message)
assert(caught == false and tostring(reentry_msg):find(reentry_error, 1, true),
    'expected a reentry error inside on_replace, got ' .. tostring(reentry_msg))
assert(space:get(1)[2] == 'outer', 'catching the reentry error should allow the outer write')
assert(space:get(2) == nil, 'rejected nested write persisted')

result = insert(3, 'aborted outer')
assert(result[1] == false and result[2].message:find(reentry_error, 1, true),
    'expected on_replace to propagate the reentry error')
assert(space:get(3) == nil, 'outer write persisted after an uncaught error')
assert(space:get(4) == nil, 'rejected nested write persisted')

result = insert(5, 'after reentry')
assert(result[1], result[2] and result[2].message)
assert(space:get(5)[2] == 'after reentry', 'the instance did not recover after rejection')
assert(wasm.drop(module))
os.exit()
