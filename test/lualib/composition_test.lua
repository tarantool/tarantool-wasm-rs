local t = require('luatest')
local fiber = require('fiber')
local fio = require('fio')
local wasm = require('wasm')
local utils = require('test.utils')
local g = t.group()

local counter = 'test:composition/counter@1.0.0'
local left = 'test:composition/left@1.0.0'
local right = 'test:composition/right@1.0.0'
local items = 'test:composition/items@1.0.0'
local other_items = 'test:composition/other@1.0.0'
local records = 'test:composition/records@1.0.0'

local function branch(provider)
    return {
        path = utils.fixture('composition-branch'),
        imports = {[counter] = provider},
    }
end

local function diamond()
    return {
        root = {
            path = utils.fixture('composition-root'),
            imports = {[left] = 'a', [right] = 'b'},
        },
        a = branch('shared'),
        b = branch('shared'),
        shared = {path = utils.fixture('composition-counter')},
    }
end

g.after_each(function(cg)
    if cg.process then
        cg.process:close({timeout_ms = 5000})
        cg.process = nil
    end
    if cg.dir then
        fio.rmtree(cg.dir)
        cg.dir = nil
    end
    if cg.module then
        t.assert(wasm.drop(cg.module))
        cg.module = nil
    end
end)

g.test_diamond_shares_state_only_within_one_instance = function(cg)
    cg.module = wasm.compose(diamond())
    local signature = {params = {}, result = {'u32'}}
    t.assert_equals(wasm.exports(cg.module), {
        left = signature, right = signature,
    })

    local session = wasm.open_session(cg.module)
    local bound = wasm.bind(cg.module)
    local calls = {{'left'}, {'right'}, {'left'}}
    t.assert_equals(wasm.session_batch(session, calls), {1, 2, 3})
    t.assert_equals(bound.right(), 1)
    t.assert_equals(wasm.batch(cg.module, calls), {1, 1, 1})
    t.assert_equals(wasm.call(cg.module, 'left'), 1)
    t.assert_error_msg_contains('not found', wasm.call, cg.module, 'root::left')
    t.assert_error_msg_contains('not found', wasm.call, cg.module,
                                counter .. '::next')
    t.assert_equals(wasm.session_call(session, 'right'), 4)
    t.assert(wasm.close_session(session))
    t.assert_equals(bound.left(), 2)
end

g.test_distinct_nodes_with_the_same_path_have_private_state = function(cg)
    local graph = diamond()
    graph.b = branch('other')
    graph.other = {path = graph.shared.path}
    cg.module = wasm.compose(graph)
    local bound = wasm.bind(cg.module)
    t.assert_equals(bound.left(), 1)
    t.assert_equals(bound.right(), 1)
    t.assert_equals(bound.left(), 2)
    t.assert_equals(bound.right(), 2)
end

g.test_interface_exports = function(cg)
    cg.module = wasm.compose({
        root = branch('provider'),
        provider = {path = utils.fixture('composition-counter')},
    }, {max_instructions = 10000})
    local bound = wasm.bind(cg.module)
    t.assert_equals(bound[left].next(), 1)
    t.assert_equals(bound[right].next(), 2)
    t.assert_equals(wasm.call(cg.module, left .. '::next'), 1)
    t.assert_error_msg_contains('not found', wasm.call, cg.module,
                                'root/' .. left .. '::next')
end

g.test_loaded_and_single_node_components_can_export_root = function(cg)
    local path = utils.fixture('composition-counter')
    cg.module = wasm.load(path)
    t.assert_equals(wasm.call(cg.module, 'root::next'), 1)
    t.assert(wasm.drop(cg.module))
    cg.module = wasm.compose({root = {path = path}})
    t.assert_equals(wasm.bind(cg.module).root.next(), 1)
end

g.test_single_root_preserves_resource_exports = function(cg)
    cg.module = wasm.compose({root = {path = utils.fixture('fuel')}})
    local thing = wasm.bind(cg.module).mk()
    t.assert_equals(thing:echo(42), 42)
    t.assert(thing:drop())
end

g.test_execution_limits = function(cg)
    cg.module = wasm.compose(diamond(), {max_instructions = 1000})
    -- Both branches can allocate one page with a one-page limit.
    local opts = {memory_limit = 65536, max_instructions = 1000}
    local session = wasm.open_session(cg.module, opts)
    t.assert_equals(wasm.session_call(session, 'left'), 1)
    opts.memory_limit = 65535
    t.assert_error(wasm.open_session, cg.module, opts)
    opts.memory_limit = 65536
    opts.max_instructions = 1
    local limited = wasm.open_session(cg.module, opts)
    local traps = wasm.stats().traps.by_kind.out_of_fuel or 0
    t.assert_error(wasm.session_call, limited, 'left')
    t.assert_equals(wasm.stats().traps.by_kind.out_of_fuel, traps + 1)
    t.assert_equals(wasm.session_call(session, 'right'), 2)
end

local function record_graph()
    return {
        root = {
            path = utils.fixture('composition-records-left'),
            imports = {[records] = 'provider'},
        },
        provider = {path = utils.fixture('composition-records')},
    }
end

g.test_independent_branches_import_different_types_named_value = function(cg)
    local graph = record_graph()
    graph.a = graph.root
    graph.b = {
        path = utils.fixture('composition-records-right'),
        imports = {['test:composition/ids@1.0.0'] = 'provider'},
    }
    graph.root = {
        path = utils.fixture('composition-root'),
        imports = {[left] = 'a', [right] = 'b'},
    }
    cg.module = wasm.compose(graph)
    local bound = wasm.bind(cg.module)
    t.assert_equals(bound.left(), 10)
    t.assert_equals(bound.right(), 20)
end

g.test_nested_record_in_direct_and_aliased_exports = function(cg)
    cg.module = wasm.compose(record_graph())
    local record = 'record{items: list<option<record{n: u32}>>}'
    local echo = {params = {{'arg', record}}, result = {record}}
    local next_value = {params = {}, result = {'u32'}}
    t.assert_equals(wasm.exports(cg.module), {
        direct = echo, alias = echo, TYPES = next_value,
        [left] = {next = next_value},
    })
    local bound = wasm.bind(cg.module)
    local input = {items = {{n = 1}, {n = 42}}}
    t.assert_equals(wasm.call(cg.module, 'direct', input), input)
    t.assert_equals(bound.alias(input), input)
    t.assert_equals(bound.TYPES(), 10)
    t.assert_equals(bound.types1, nil)
    t.assert_equals(bound[records], nil)
end

local function items_graph(consumer)
    return {
        root = {
            path = utils.fixture('composition-' .. consumer),
            imports = {[items] = 'provider'},
        },
        provider = {path = utils.fixture('composition-items')},
    }
end

local function check_command(cg, graph)
    cg.module = wasm.compose(graph)
    t.assert(wasm.join(wasm.run(cg.module)))
    cg.process = wasm.pipe.spawn(cg.module)
    t.assert(cg.process:join({timeout_ms = 5000}))
end

g.test_command_without_type_dependencies = function(cg)
    check_command(cg, diamond())
end

g.test_command_borrows_and_drops_resource_from_provider = function(cg)
    check_command(cg, items_graph('command'))
end

g.test_world_resource_keeps_provider_identity = function(cg)
    cg.module = wasm.compose(items_graph('borrow'))
    local bound = wasm.bind(cg.module)
    t.assert_equals(bound[items], nil)
    t.assert_equals(bound.types, nil)
    local item = bound.make(42)
    t.assert(item:owned())
    t.assert_equals(item:type(), 'item')
    t.assert_error_msg_contains('not found', item.read, item)
    t.assert_equals(bound.read(item), 42)
    t.assert_equals(bound.read(item), 42)
    t.assert(item:drop())
end

g.test_private_resources_with_the_same_name = function(cg)
    local graph = items_graph('box')
    graph.root.imports[other_items] = 'provider'
    graph.root.imports.types = 'bridge'
    graph.bridge = {
        path = utils.fixture('composition-api'),
        imports = {[items] = 'base'},
    }
    graph.base = {path = graph.provider.path}
    cg.module = wasm.compose(graph)
    local bound = wasm.bind(cg.module)
    local item, other, nested = bound.make(1), bound.other(2), bound.api.make(3)
    -- Only the boxed field and the nested factory share a namespace.
    t.assert_equals(item:type(), 'item')
    t.assert_equals(other:type(), 'item')
    t.assert_equals(nested:type(), 'item1')
    t.assert_error_msg_contains('wrong WIT type', bound.read, other)
    t.assert_error_msg_contains('wrong WIT type', bound.read, nested)
    t.assert_equals(bound.read(item), 1)
    t.assert(item:drop())
    t.assert(other:drop())
    t.assert(nested:drop())
end

g.test_root_resource_methods = function(cg)
    local graph = items_graph('methods')
    graph.root.imports[other_items] = 'provider'
    cg.module = wasm.compose(graph)
    local bound = wasm.bind(cg.module)
    local first = bound.thing.new(1)
    local second = bound.thing.create(2)
    t.assert_equals(first:type(), 'thing')
    t.assert_equals(first:read(), 1)
    t.assert_equals(second:read(), 2)
    t.assert_error_msg_contains('wrong WIT type', bound.probe, first)
    t.assert(first:drop())
    t.assert(second:drop())

    local public, private = bound.make(3), bound.other(4)
    t.assert_equals(public:type(), 'thing')
    t.assert_equals(public:read(), 3)
    t.assert_equals(private:type(), 'item')
    t.assert(public:drop())
    t.assert(private:drop())
end

g.test_resource_keeps_exported_interface_methods = function(cg)
    cg.module = wasm.compose(items_graph('api'))
    local bound = wasm.bind(cg.module)
    local item = bound.root.make(42)
    t.assert_equals(bound.types['[method]item.read'](item), 42)
    t.assert_equals(item:read(), 42)
    t.assert(item:drop())
end

g.test_bad_declarations = function()
    local before = wasm.stats().current.modules
    local graph = diamond()
    local function rejects(message, nodes, opts)
        t.assert_error_msg_contains(message, wasm.compose, nodes, opts)
    end
    rejects('missing composition node', {})
    rejects('component name', {[1] = {path = 'file'}})
    rejects('component table', {root = 'file'})
    rejects('missing component path', {root = {}})
    rejects('non-empty string', {root = {path = ''}})
    rejects('unknown component field', {root = {path = 'x', typo = 1}})
    rejects('imports as a table', {root = {path = 'x', imports = 1}})
    rejects('precompiled', graph, {precompiled = true})
    rejects('interpreter', graph, {interpreter = true})
    graph.a.imports[counter] = {}
    rejects('provider name', graph)
    graph.a.imports[counter] = 'missing'
    rejects('unknown node `missing`', graph)
    graph.a.imports[counter] = 'root'
    rejects('cycle', graph)
    graph.root.imports[left] = 'b'
    rejects('unreachable', graph)
    t.assert_equals(wasm.stats().current.modules, before)
end

g.test_bad_bindings = function()
    local graph = diamond()
    local before = wasm.stats().current.modules
    graph.a.imports = {['test:composition/counter@2.0.0'] = 'shared'}
    t.assert_error_msg_contains('does not import', wasm.compose, graph)
    graph.a.imports = {}
    t.assert_error_msg_contains(counter, wasm.compose, graph)
    graph.a = branch('shared')
    graph.shared.path = utils.fixture('counter')
    t.assert_error_msg_contains('does not have an export', wasm.compose, graph)
    graph.shared.path = utils.fixture('composition-mismatch')
    t.assert_error_msg_contains('expected u32, found u64', wasm.compose, graph)
    graph.shared.path = utils.fixture('absent')
    t.assert_error_msg_contains('absent.wasm', wasm.compose, graph)
    t.assert_equals(wasm.stats().current.modules, before)
end

g.test_cache_checks_graph_files_and_fuel = function(cg)
    cg.dir = fio.tempdir()
    local graph = diamond()
    local original = graph.shared.path
    graph.shared.path = cg.dir
    t.assert_error_msg_contains('regular file', wasm.compose, graph)
    local path = fio.pathjoin(cg.dir, 'counter.wasm')
    t.assert(fio.copyfile(original, path))
    graph.shared.path = path
    cg.module = wasm.compose(graph)
    local hits = wasm.stats().cache.components.hits
    local misses = wasm.stats().cache.components.misses
    t.assert(wasm.drop(wasm.compose(graph, {memory_limit = 65536})))
    t.assert_equals(wasm.stats().cache.components.hits, hits + 1)
    graph.root.imports = {[right] = 'a', [left] = 'b'}
    t.assert(wasm.drop(wasm.compose(graph)))
    t.assert(wasm.drop(wasm.compose(graph, {max_instructions = 1000})))
    t.assert_equals(wasm.stats().cache.components.misses, misses + 2)

    -- A cache hit must check even a same-length change to a transitive input.
    local file = assert(fio.open(path, {'O_WRONLY'}))
    t.assert(file:write('bad!'))
    file:close()
    t.assert_error_msg_contains('invalid component', wasm.compose, graph)
    t.assert(fio.unlink(path))
    t.assert(fio.symlink(original, path))
    t.assert(wasm.drop(wasm.compose(graph)))
    t.assert_equals(wasm.call(cg.module, 'left'), 1)
end

g.test_cancel_during_load = function()
    local before = wasm.stats().current.modules
    local done = fiber.channel(1)
    local worker = fiber.create(function()
        done:put({pcall(wasm.compose, diamond())})
    end)
    worker:cancel()
    local ok, err = unpack(assert(done:get(5)))
    t.assert_not(ok)
    t.assert_str_contains(tostring(err), 'cancel')
    t.assert(wasm.drop(wasm.compose(diamond())))
    t.assert_equals(wasm.stats().current.modules, before)
end
