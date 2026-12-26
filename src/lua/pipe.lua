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

local function busy(gate)
    return gate == true or (gate and not gate:is_empty())
end

local function read_available(self, size)
    return try_read(self, nil, size, busy(outputs.stdout[self]), busy(outputs.stderr[self]))
end

local function with_stream(self, due, stream, operation, ...)
    local gate = stream[self]
    if not gate then
        -- No channel is needed until a second fiber wants the same stream.
        stream[self] = true
    else
        if busy(gate) then check_wait(self) end
        if gate == true then
            gate = fiber.channel(1)
            gate:put(true) -- Reserve the slot for the current owner.
            stream[self] = gate
        end
        local remaining = due and math.max(0, due - monotonic())
        if not gate:put(true, remaining) then error('pipe operation timed out', 0) end
    end
    local ok, a, b, c = pcall(poll, self, due, operation, ...)
    -- A waiter may have installed a channel while poll yielded.
    gate = stream[self]
    if gate == true then stream[self] = nil else gate:get() end
    if not ok then error(a, 0) end
    return a, b, c
end

local methods = {}

function methods:write(data, options)
    return (with_stream(self, deadline(options), stdin, try_write, data))
end

function methods:read(options)
    local stream = options and options.stream
    if stream == nil then stream = 'stdout' end
    if not outputs[stream] then
        error(('invalid pipe stream `%s`'):format(tostring(stream)), 2)
    end
    local data, eof = with_stream(self, deadline(options), outputs[stream],
        try_read, stream == 'stderr', max_bytes(options))
    return data, eof
end

function methods:read_any(options)
    local data, eof, stream = with_stream(self, deadline(options), any_reader,
        read_available, max_bytes(options))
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
