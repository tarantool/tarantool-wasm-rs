use mlua::prelude::*;

use crate::runtime::metrics::TimingSnapshot;
use crate::runtime::tarantool_wasm::tt_wasm_stats;

fn timing_stats_table(lua: &Lua, timing: TimingSnapshot) -> LuaResult<LuaTable> {
    let table = lua.create_table()?;
    table.set("count", timing.count)?;
    table.set("total_ns", timing.total_ns)?;
    table.set("max_ns", timing.max_ns)?;
    Ok(table)
}

pub(super) fn stats(lua: &Lua, _: ()) -> LuaResult<LuaTable> {
    let snapshot = tt_wasm_stats();
    let metrics = snapshot.metrics;
    let result = lua.create_table()?;

    result.set("compilation", timing_stats_table(lua, metrics.compilation)?)?;
    result.set(
        "worker_start",
        timing_stats_table(lua, metrics.worker_start)?,
    )?;
    result.set(
        "runtime_setup",
        timing_stats_table(lua, metrics.runtime_setup)?,
    )?;
    result.set("store_setup", timing_stats_table(lua, metrics.store_setup)?)?;
    result.set(
        "instantiation",
        timing_stats_table(lua, metrics.instantiation)?,
    )?;
    result.set(
        "argument_lowering",
        timing_stats_table(lua, metrics.argument_lowering)?,
    )?;
    result.set(
        "guest_execution",
        timing_stats_table(lua, metrics.guest_execution)?,
    )?;
    result.set(
        "result_lifting",
        timing_stats_table(lua, metrics.result_lifting)?,
    )?;
    result.set("worker_wait", timing_stats_table(lua, metrics.worker_wait)?)?;
    result.set("tx_wait", timing_stats_table(lua, metrics.tx_wait)?)?;
    result.set(
        "lua_callback",
        timing_stats_table(lua, metrics.lua_callback)?,
    )?;

    let fuel = lua.create_table()?;
    fuel.set("executions", metrics.fuel.executions)?;
    fuel.set("consumed", metrics.fuel.consumed)?;
    result.set("fuel", fuel)?;

    let current = lua.create_table()?;
    current.set("modules", snapshot.modules)?;
    current.set("sessions", snapshot.sessions)?;
    current.set("runs", snapshot.runs)?;
    current.set("interpreters", snapshot.interpreters)?;
    result.set("current", current)?;

    let cache = lua.create_table()?;
    let components = lua.create_table()?;
    components.set("hits", metrics.component_cache.hits)?;
    components.set("misses", metrics.component_cache.misses)?;
    cache.set("components", components)?;
    let exports = lua.create_table()?;
    exports.set("hits", metrics.export_cache.hits)?;
    exports.set("misses", metrics.export_cache.misses)?;
    cache.set("exports", exports)?;
    result.set("cache", cache)?;

    let traps = lua.create_table()?;
    let trap_kinds = lua.create_table()?;
    let mut trap_total = 0_u64;
    for (kind, count) in metrics.traps {
        trap_total = trap_total.saturating_add(count);
        trap_kinds.set(kind, count)?;
    }
    traps.set("total", trap_total)?;
    traps.set("by_kind", trap_kinds)?;
    result.set("traps", traps)?;

    let conversion_errors = lua.create_table()?;
    let conversion_kinds = lua.create_table()?;
    let mut conversion_total = 0_u64;
    for (kind, count) in metrics.conversion_errors {
        conversion_total = conversion_total.saturating_add(count);
        conversion_kinds.set(kind, count)?;
    }
    conversion_errors.set("total", conversion_total)?;
    conversion_errors.set("by_kind", conversion_kinds)?;
    result.set("conversion_errors", conversion_errors)?;

    let memory = lua.create_table()?;
    memory.set("current_bytes", metrics.current_memory_bytes)?;
    memory.set("peak_bytes", metrics.peak_memory_bytes)?;
    result.set("memory", memory)?;

    Ok(result)
}
