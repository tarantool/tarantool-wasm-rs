local t = require('luatest')
local wasm = require('wasm')
local utils = require('test.utils')

local g = t.group()

g.before_all(function(cg)
    cg.m = wasm.load(utils.fixture('zlib-c'))
end)

g.after_all(function(cg)
    wasm.drop(cg.m)
end)

local function to_bytes(str)
    return {string.byte(str, 1, #str)}
end

local function from_bytes(bytes)
    return string.char(unpack(bytes))
end

local function copy_bytes(arr)
    local out = {}
    for i = 1, #arr do
        out[i] = arr[i]
    end
    return out
end

g.test_compress_decompress = function(cg)
    local input = 'The quick brown fox jumps over the lazy dog'
    local input_bytes = to_bytes(input)

    local compressed = wasm.call(cg.m, 't-compress', input_bytes, 6)
    t.assert_type(compressed, 'table')
    t.assert_gt(#compressed, 0)

    local decompressed = wasm.call(cg.m, 't-decompress', compressed)
    local output = from_bytes(decompressed)

    t.assert_equals(output, input)
end

g.test_crc32 = function(cg)
    local input = '123456789'
    local bytes = to_bytes(input)

    local crc = wasm.call(cg.m, 't-crc32', bytes)
    t.assert_equals(crc, 0xcbf43926)
end

g.test_adler32 = function(cg)
    local input = '123456789'
    local bytes = to_bytes(input)

    local adler = wasm.call(cg.m, 't-adler32', bytes)
    t.assert_equals(adler, 0x091e01de)
end

g.test_decompress_invalid_garbage = function(cg)
    local garbage = to_bytes('\001\002\003\004\005plain-text-not-zlib')
    local out = wasm.call(cg.m, 't-decompress', garbage)
    t.assert_type(out, 'table')
    t.assert_equals(
        #out, 0, 'decompress(garbage) must fail and return empty result'
    )
end

g.test_decompress_truncated_stream = function(cg)
    local input = to_bytes('some data to compress and then cut')
    local compressed = wasm.call(cg.m, 't-compress', input, 6)
    t.assert_gt(#compressed, 0)

    local truncated = {}
    local cut = math.min(5, #compressed)
    for i = 1, cut do
        truncated[i] = compressed[i]
    end

    local out = wasm.call(cg.m, 't-decompress', truncated)
    t.assert_type(out, 'table')
    t.assert_equals(
        #out, 0, 'decompress(truncated) must fail and return empty result'
    )
end

g.test_decompress_corrupted_checksum = function(cg)
    local input = to_bytes('checksum should not match after corruption')
    local compressed = wasm.call(cg.m, 't-compress', input, 6)
    t.assert_gt(#compressed, 0)

    local corrupted = copy_bytes(compressed)
    corrupted[#corrupted] = (255 - corrupted[#corrupted]) % 256

    local out = wasm.call(cg.m, 't-decompress', corrupted)
    t.assert_type(out, 'table')
    t.assert_equals(
        #out, 0, 'decompress(corrupted) must fail and return empty result'
    )
end
