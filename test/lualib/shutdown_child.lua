local fio = require('fio')
local fiber = require('fiber')

local workdir = fio.tempdir()
box.cfg{
    memtx_dir = workdir,
    wal_dir = workdir,
    vinyl_dir = workdir,
    log = fio.pathjoin(workdir, 'tarantool.log'),
    log_level = 7,
}
box.ctl.set_on_shutdown_timeout(10)
local utils = require('test.utils')

-- Session and interpreter shutdown only require a live persistent worker.
-- Keep their fixture small so debug Wasmtime compilation does not dominate
-- the shutdown deadline exercised by the parent test.
local idle_component = utils.fixture('values-c')
local tx_component = utils.fixture('bridge-c')
local run_component = utils.fixture('command-c')
local long_call_component = utils.fixture('cpu')

local function report_setup(phase)
    io.stderr:write(('shutdown test setup: %s\n'):format(phase))
    io.stderr:flush()
end

local wasm
box.ctl.on_shutdown(function()
    local ok, err = pcall(wasm.load, idle_component)
    assert(not ok)
    assert(tostring(err):match('WASM runtime is stopp'))
end)
wasm = require('wasm')
report_setup('runtime loaded')

local session_module = wasm.load(idle_component)
assert(wasm.call(session_module, 't-s16', 7) == 7)
report_setup('stateless worker pool started')
_G.shutdown_session = wasm.open_session(session_module)
report_setup('session started')

local tx_module = wasm.load(tx_component)
for _ = 1, 64 do
    assert(type(wasm.call(tx_module, 't-schema-version')) == 'number')
end
report_setup('stateless worker pool tx callbacks initialized')
do
    local orphan_binding = wasm.bind(tx_module)
    assert(type(orphan_binding['t-schema-version']()) == 'number')
end
collectgarbage('collect')
report_setup('orphan bound session with tx callback collected')

local run_module = wasm.load(run_component, {
    env = {INF = 'True'},
    stdout = fio.pathjoin(workdir, 'run.log'),
})

-- Let stats reap the guest first. Keep the handle alive through shutdown
-- so garbage collection cannot mask a leaked worker.
_G.reaped_pipe = wasm.pipe.spawn(run_module, {inherit_env = false})
local deadline = fiber.clock() + 5
while wasm.stats().current.runs > 0 do
    assert(fiber.clock() < deadline, 'stats did not reap the pipe')
    fiber.sleep(0.001)
end
assert(_G.reaped_pipe:join())
assert(_G.reaped_pipe:close())

_G.shutdown_run = wasm.run(run_module)
report_setup('background run started')

_G.shutdown_pipe = wasm.pipe.spawn(run_module, nil, {capacity = 64})
report_setup('live pipe started')

do
    local orphan = wasm.pipe.spawn(run_module, nil, {capacity = 64})
    assert(orphan:is_alive())
end
collectgarbage('collect')
report_setup('orphan pipe collected')

_G.shutdown_interpreter = wasm.load(idle_component, {
    interpreter = true,
})
report_setup('interpreter started')

_G.shutdown_call_module = wasm.load(long_call_component)
_G.shutdown_calls = {}
-- These calls cannot finish naturally before shutdown interrupts them.
local before = wasm.stats().argument_lowering.count
local run = 'wasi:cli/run@0.2.12::run'
for i = 1, 64 do
    _G.shutdown_calls[i] = fiber.create(function()
        pcall(wasm.call, _G.shutdown_call_module, run)
    end)
end
deadline = fiber.clock() + 5
while wasm.stats().argument_lowering.count == before do
    assert(fiber.clock() < deadline, 'stateless guest did not start')
    fiber.sleep(0.001)
end
report_setup('stateless calls running and queued')

-- Keep the writer open and silent until shutdown interrupts the reader.
local ffi = require('ffi')
ffi.cdef('int mkfifo(const char *pathname, unsigned int mode);')
local fifo = fio.pathjoin(workdir, 'component')
assert(ffi.C.mkfifo(fifo, 384) == 0)
_G.shutdown_load = fiber.create(function()
    pcall(wasm.load, fifo)
end)
_G.shutdown_writer = assert(fio.open(fifo, {'O_WRONLY'}))
assert(fio.unlink(fifo))
report_setup('component stream waiting for data')

for _, call in ipairs(_G.shutdown_calls) do
    assert(call:status() ~= 'dead', 'stateless call exited before shutdown')
end
io.stdout:write('ready\n')
io.stdout:flush()
assert(io.stdin:read('*l') == 'shutdown')

os.exit(0)
