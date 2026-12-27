local t = require('luatest')
local wasm = require('wasm')
local fio = require('fio')
local msgpack = require('msgpack')
local socket = require('socket')
local utils = require('test.utils')

local enc = utils.enc

local g = t.group()

g.before_all(function(cg)
    cg.m = wasm.load(utils.fixture('session-c'))

    utils.configure_box()
    cg.listen = box.cfg.listen
    box.cfg{listen = fio.pathjoin(fio.tempdir(), 'session.sock')}
end)

g.after_all(function(cg)
    box.cfg{listen = cg.listen or box.NULL}
    wasm.drop(cg.m)
end)

g.test_current = function(cg)
    local res = wasm.call(cg.m, 't-current')
    t.assert_equals(res.id, box.session.id())
end

g.test_broadcast = function(cg)
    local received
    local watcher = box.watch('foo', function(key, value)
        received = {key, value}
    end)

    local payload = '{a = 42}'
    local res = wasm.call(cg.m, 't-broadcast', 'foo', payload)

    t.assert_equals(res, {true})

    t.helpers.retrying({timeout = 2, delay = 0.01}, function()
        t.assert_equals(received, {'foo', {a = 42}})
    end)

    watcher:unregister()
end

g.test_iproto_send = function(cg)
    local sid
    local function on_connect()
        sid = box.session.id()
    end
    box.session.on_connect(on_connect)
    local client = socket.tcp_connect('unix/', box.cfg.listen)
    t.assert_is_not(client, nil)
    t.assert_equals(#client:read(128), 128)
    box.session.on_connect(nil, on_connect)
    t.assert_type(sid, 'number')

    local expected_header = {
        SYNC = 42,
        request_type = 999,
    }
    local expected_body = {message = 'hi'}
    local header = enc(expected_header)
    local body = enc(expected_body)

    local res = wasm.call(cg.m, 't-iproto-send', {id = sid}, header, body)
    t.assert_equals(res, {true})

    local size = 5 + #header + #body
    local packet = client:read(size)
    client:close()
    t.assert_equals(#packet, size)

    local packet_len, next_offset = msgpack.decode(packet)
    t.assert_equals(#packet - next_offset + 1, packet_len)
    local packet_header
    packet_header, next_offset = msgpack.decode(packet, next_offset)
    local packet_body
    packet_body, next_offset = msgpack.decode(packet, next_offset)
    t.assert_equals(next_offset, #packet + 1)
    t.assert_equals(packet_header, expected_header)
    t.assert_equals(packet_body, expected_body)
end
