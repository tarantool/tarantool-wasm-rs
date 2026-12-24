local t = require('luatest')
local wasm = require('wasm')
local fio = require('fio')
local socket = require('socket')
local json = require('json')

local g = t.group('js_capabilities')
local root = fio.abspath('guests/js/tests/components')
local observations = {fresh = {}}

g.after_all(function()
    local file =
        assert(io.open('guests/js/dist/capabilities-observed.json', 'w'))
    file:write(json.encode(observations))
    file:close()
end)

local function with_module(path, options, fn)
    local module = wasm.load(fio.pathjoin(root, path), options)
    local ok, value = pcall(fn, module)

    wasm.drop(module)
    if not ok then
        error(value, 0)
    end

    return value
end

local function with_server(http, fn)
    local received_ping = false
    local server = assert(socket.tcp_server('127.0.0.1', 0, function(client)
        if http then
            assert(client:read({delimiter = '\r\n\r\n', chunk = 4096}, 5))
            client:write(
                'HTTP/1.1 200 OK\r\nContent-Length: 4\r\n'
                .. 'Connection: close\r\n\r\npong'
            )
        else
            assert(client:read('\n', 5) == 'ping\n')
            received_ping = true
            client:write('pong')
        end
    end))

    local ok, value = pcall(fn, server:name().port)
    server:close()
    if not ok then
        error(value, 0)
    end

    if not http then
        t.assert(received_ping)
    end
    return value
end

for _, profile in ipairs({'fresh'}) do
    g['test_' .. profile .. '_compression'] = function()
        with_module('builtins/' .. profile .. '.wasm', {}, function(module)
            local features = json.decode(wasm.call(module, 'features'))
            observations[profile].features = features
            observations[profile].compression =
                {'deflate', 'gzip', 'deflate-raw'}

            t.assert_equals(features.CompressionStream, 'function')
            t.assert_equals(features.DecompressionStream, 'function')

            for _, format in ipairs({'deflate', 'gzip', 'deflate-raw'}) do
                local input = {0, 1, 2, 255, 0, 77}
                local encoded = wasm.call(module, 'compress', format, input)

                t.assert_equals(
                    wasm.call(module, 'decompress', format, encoded),
                    input
                )
            end
        end)
    end

    g['test_' .. profile .. '_http'] = function()
        with_server(true, function(port)
            local url = 'http://127.0.0.1:' .. port .. '/'
            with_module(
                'builtins/' .. profile .. '-http.wasm',
                {},
                function(module)
                    t.assert_equals(
                        wasm.call(module, 'fetch-url', url),
                        '200:pong'
                    )
                end
            )
            -- Observation only: WASI HTTP and WASI socket policies may differ.
            with_module(
                'builtins/' .. profile .. '-http.wasm',
                {inherit_network = false, allow_tcp = false},
                function(module)
                    local ok, value = pcall(wasm.call, module, 'fetch-url', url)
                    observations[profile].http = {
                        localhost = '200:pong',
                        socket_policy = {success = ok, result = tostring(
                            value
                        )},
                    }
                end
            )
            with_module('builtins/' .. profile .. '.wasm', {}, function(module)
                local ok, value = pcall(wasm.call, module, 'fetch-url', url)
                observations[profile].http_disabled =
                    {success = ok, result = tostring(value)}

                t.assert_not(ok)
            end)
        end)
    end
end

g.test_node_zlib_requires_another_host_abi = function()
    local ok, value =
        pcall(wasm.load, fio.pathjoin(root, 'node-zlib/fresh.wasm'))
    if ok then
        wasm.drop(value)
    end

    t.assert_not(ok)
    t.assert_str_contains(tostring(value), 'jco:node/zlib')
    observations.node_zlib =
        {status = 'unsupported-host-import', detail = tostring(value)}
end

local function check_tcp(path)
    with_server(false, function(port)
        with_module(path, {}, function(module)
            t.assert_equals(wasm.call(module, 'exchange', port), 'pong')
        end)
        for _, policy in ipairs({{allow_tcp = false}, {inherit_network = false}}) do
            with_module(path, policy, function(module)
                t.assert_equals(
                    wasm.call(module, 'exchange', port),
                    'access-denied'
                )
            end)
        end
    end)
end

g.test_fresh_wasi_sockets_audit = function()
    local path = 'sockets/fresh.wasm'
    check_tcp(path)
    with_module(path, {}, function(module)
        local address = json.decode(wasm.call(module, 'resolve', 'localhost'))

        if address.tag == 'ipv4' then
            t.assert_equals(address.val, {127, 0, 0, 1})
        else
            t.assert_equals(address.tag, 'ipv6')
            t.assert_equals(address.val, {0, 0, 0, 0, 0, 0, 0, 1})
        end
    end)
    observations.fresh.sockets = {status = 'tcp-and-dns-executed'}
end

g.test_fresh_node_net_audit = function()
    check_tcp('node-net/fresh.wasm')
    observations.node_net = {status = 'tcp-executed'}
end

local https_url = os.getenv('TWR_JS_HTTPS_PROBE_URL')

if https_url ~= nil then
    g.test_fresh_https = function()
        with_module('builtins/fresh-http.wasm', {}, function(module)
            local result = wasm.call(module, 'fetch-url', https_url)

            t.assert_str_contains(result, '200:')
            observations.https =
                {url = https_url, status = 'executed', response = result}
        end)
    end
else
    observations.https = {
        status = 'not-run',
        reason = 'External HTTPS is opt-in; no external network in CI.',
    }
end
