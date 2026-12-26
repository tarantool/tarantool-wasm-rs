local t = require('luatest')
local wasm = require('wasm')
local fio = require('fio')

package.path = "./test/?.lua;" .. package.path
local utils = require('utils')

local g = t.group("load_same_path")

g.test_load_same_path_twice = function()
    local path = fio.pathjoin(utils.get_test_dir(), "lualib", "wasm_component_test", "component_exports_test", "adder.wasm")
    local m1 = wasm.load(path)
    local m2 = wasm.load(path)
    t.assert_not_equals(m1, m2)

    t.assert_equals(wasm.call(m1, "docs:adder/nums@0.1.0::t-s16", 1), 1)
    t.assert_equals(wasm.call(m2, "docs:adder/nums@0.1.0::t-s16", 2), 2)

    wasm.drop(m1)
    wasm.drop(m2)
end

g.test_cached_alias_follows_retargeted_symlink = function()
    local path = fio.abspath(fio.pathjoin(utils.get_test_dir(), 'lualib', 'wasm_component_test',
        'export_test', 'c', 'adder.component.wasm'))
    local dir = fio.tempdir()
    local alias, copy = fio.pathjoin(dir, 'alias'), fio.pathjoin(dir, 'copy')
    t.assert(fio.copyfile(path, copy))
    t.assert(fio.symlink(path, alias))
    local opts = {interpreter = true}
    local before = wasm.stats().current.interpreters
    local first = wasm.load(path, setmetatable({}, {__index = opts}))
    t.assert_equals(wasm.stats().current.interpreters, before + 1)
    local hits = wasm.stats().cache.components.hits
    t.assert(wasm.drop(wasm.load(alias)))
    t.assert_equals(wasm.stats().cache.components.hits, hits + 1)
    local shared = wasm.load(alias, opts)
    t.assert_equals(wasm.stats().current.interpreters, before + 1)
    t.assert(wasm.drop(shared))
    t.assert(fio.unlink(alias))
    t.assert(fio.symlink(copy, alias))
    local misses = wasm.stats().cache.components.misses
    t.assert(wasm.drop(wasm.load(alias)))
    t.assert_equals(wasm.stats().cache.components.misses, misses + 1)
    local second = wasm.load(alias, opts)
    t.assert_equals(wasm.stats().current.interpreters, before + 2)
    t.assert(wasm.drop(first))
    t.assert(wasm.drop(second))
    fio.rmtree(dir)
end

g.test_cached_path_rechecks_bytes_and_replaced_symlinks = function()
    local source = fio.pathjoin(utils.get_test_dir(), 'lualib', 'wasm_component_test',
        'export_test', 'c', 'adder.component.wasm')
    local dir = fio.tempdir()
    local path, target = fio.pathjoin(dir, 'component'), fio.pathjoin(dir, 'target')
    t.assert(fio.copyfile(source, path))
    t.assert(fio.copyfile(source, target))
    t.assert(wasm.drop(wasm.load(path)))

    -- A warm path can become an alias for another component with identical bytes.
    t.assert(fio.unlink(path))
    t.assert(fio.symlink(target, path))
    local misses = wasm.stats().cache.components.misses
    t.assert(wasm.drop(wasm.load(path)))
    t.assert_equals(wasm.stats().cache.components.misses, misses + 1)

    -- Corrupt the magic without changing the file length or inode.
    local file = assert(fio.open(target, {'O_WRONLY'}))
    t.assert(file:write('bad!'))
    file:close()
    t.assert_error(wasm.load, path)
    t.assert_error(wasm.load, target)
    fio.rmtree(dir)
end

g.test_precompiled_component = function()
    local path = fio.pathjoin(utils.get_test_dir(), "lualib", "wasm_component_test", "component_exports_test", "adder.wasm")
    local tmpdir = fio.tempdir()
    local artifact = fio.pathjoin(tmpdir, "adder.cwasm")

    t.assert_equals(wasm.precompile(path, artifact), true)

    local ok, err = pcall(wasm.load, artifact)
    t.assert_equals(ok, false)
    t.assert_str_contains(tostring(err), "requires `precompiled = true`")

    local module = wasm.load(artifact, { precompiled = true })
    t.assert_equals(wasm.call(module, "docs:adder/nums@0.1.0::t-s16", 42), 42)
    wasm.drop(module)
    fio.rmtree(tmpdir)
end
