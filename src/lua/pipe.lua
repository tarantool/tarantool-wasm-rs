local timeout, max_bytes, try_write, try_read, check_wait, try_join = ...
local fiber = require('fiber')
local monotonic = require('clock').monotonic

local function deadline(options)
    local seconds = timeout(options)
    return seconds and monotonic() + seconds
end

-- Yield only after the Rust callback has released mlua's stack guard.
local function poll(self, due, operation, ...)
    local now = monotonic()
    local fast_until = now + 0.0005
    local checked = operation == try_join
    while not due or now < due do
        local result, eof, stream = operation(self, ...)
        if result then return result, eof, stream end
        -- A callback may use buffered data but cannot wait for its own guest.
        if not checked then
            check_wait(self)
            checked = true
        end
        if now < fast_until or (due and due - now <= 0.001) then
            fiber.yield()
        else
            fiber.sleep(0.001)
        end
        now = monotonic()
    end
    error(operation == try_join and 'pipe join timed out' or 'pipe operation timed out', 0)
end

-- Serialize readers of the same kind. A multiplexed reader must never
-- hold stdout while waiting for a dedicated stderr reader, or vice versa.
local function gates()
    return setmetatable({}, {__mode = 'k'})
end

local stdin = gates()
local outputs = {stdout = gates(), stderr = gates()}
local any_reader = gates()

local function read_available(self, size)
    local stdout, stderr = outputs.stdout[self], outputs.stderr[self]
    return try_read(self, nil, size, stdout and not stdout:is_empty(), stderr and not stderr:is_empty())
end

local function with_stream(self, due, stream, fn, ...)
    local gate = stream[self]
    if not gate then
        gate = fiber.channel(1)
        stream[self] = gate
    elseif not gate:is_empty() then
        check_wait(self)
    end
    local remaining = due and math.max(0, due - monotonic())
    if not gate:put(true, remaining) then error('pipe operation timed out', 0) end
    local ok, a, b, c = pcall(fn, self, due, ...)
    gate:get()
    if not ok then error(a, 0) end
    return a, b, c
end

local methods = {}

function methods:write(data, options)
    return (with_stream(self, deadline(options), stdin, poll, try_write, data))
end

function methods:read(options)
    local stream = options and options.stream
    if stream == nil then stream = 'stdout' end
    if not outputs[stream] then
        error(('invalid pipe stream `%s`'):format(tostring(stream)), 2)
    end
    local data, eof = with_stream(self, deadline(options), outputs[stream], poll,
        try_read, stream == 'stderr', max_bytes(options))
    return data, eof
end

function methods:read_any(options)
    local data, eof, stream = with_stream(self, deadline(options), any_reader,
        poll, read_available, max_bytes(options))
    return stream, data, eof
end

function methods:join(options)
    check_wait(self)
    return (poll(self, deadline(options), try_join, false))
end

function methods:close(options)
    check_wait(self)
    local due = deadline(options)
    self:cancel()
    return (poll(self, due, try_join, true))
end

return methods
