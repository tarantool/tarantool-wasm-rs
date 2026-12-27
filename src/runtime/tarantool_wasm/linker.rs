use wasmtime::{
    component::Linker, Cache, Config, Engine, InstanceAllocationStrategy, PoolingAllocationConfig,
};
use wasmtime_wasi::p2::bindings::clocks::timezone;
use wasmtime_wasi_http::{p2::bindings::http, WasiHttp, WasiHttpView};
use wasmtime_wasi_tls::p2::LinkOptions;

use super::SyncWasmStates;
use crate::bindings::HostBindings;

const POOLING_ALLOCATOR_TOTAL_SLOTS: u32 = if cfg!(target_pointer_width = "64") {
    1_000
} else {
    100
};
const POOLING_ALLOCATOR_MAX_INSTANCE_SIZE: usize = 1 << 20;
const POOLING_ALLOCATOR_MAX_TABLES_PER_MODULE: u32 = 1;
const POOLING_ALLOCATOR_TABLE_ELEMENTS: usize = 20_000;
const POOLING_ALLOCATOR_MAX_MEMORIES_PER_MODULE: u32 = 1;

#[cfg(target_pointer_width = "64")]
const POOLING_ALLOCATOR_MAX_MEMORY_SIZE: usize = 1 << 32;
#[cfg(target_pointer_width = "32")]
const POOLING_ALLOCATOR_MAX_MEMORY_SIZE: usize = 10 << 20;

fn pooling_allocation_strategy() -> InstanceAllocationStrategy {
    let mut pooling = PoolingAllocationConfig::new();
    pooling
        .total_component_instances(POOLING_ALLOCATOR_TOTAL_SLOTS)
        .total_core_instances(POOLING_ALLOCATOR_TOTAL_SLOTS)
        .total_memories(POOLING_ALLOCATOR_TOTAL_SLOTS)
        .total_tables(POOLING_ALLOCATOR_TOTAL_SLOTS)
        .total_stacks(POOLING_ALLOCATOR_TOTAL_SLOTS)
        .total_gc_heaps(POOLING_ALLOCATOR_TOTAL_SLOTS)
        .max_component_instance_size(POOLING_ALLOCATOR_MAX_INSTANCE_SIZE)
        .max_core_instance_size(POOLING_ALLOCATOR_MAX_INSTANCE_SIZE)
        .max_tables_per_module(POOLING_ALLOCATOR_MAX_TABLES_PER_MODULE)
        .table_elements(POOLING_ALLOCATOR_TABLE_ELEMENTS)
        .max_memories_per_module(POOLING_ALLOCATOR_MAX_MEMORIES_PER_MODULE)
        .max_memory_size(POOLING_ALLOCATOR_MAX_MEMORY_SIZE);
    InstanceAllocationStrategy::Pooling(pooling)
}

pub(super) fn runtime_config(with_fuel: bool, cache: Option<Cache>) -> Config {
    let mut config = Config::new();
    config.cache(cache);
    config.allocation_strategy(pooling_allocation_strategy());
    if with_fuel {
        config.consume_fuel(true);
    }

    /*
     * Epoch checks support pipe-local cancellation and global shutdown.
     * Every store has a callback which rearms on another pipe's tick, and
     * traps when shutdown starts or its own cancellation is requested.
     */
    config.epoch_interruption(true);
    config
}

pub(super) fn build_runtime_linker(engine: &Engine) -> anyhow::Result<Linker<SyncWasmStates>> {
    let mut linker = Linker::<SyncWasmStates>::new(engine);
    // Jco's node:net adapter imports this optional WASI socket error decoder.
    let mut wasi = wasmtime_wasi::p2::bindings::LinkOptions::default();
    wasi.network_error_code(true).clocks_timezone(true);
    wasmtime_wasi::p2::add_to_linker_with_options_async(&mut linker, &wasi)?;
    // Wasmtime provides timezone bindings but omits them from the Preview 2 linker.
    timezone::add_to_linker::<_, SyncWasmStates>(&mut linker, &wasi.into(), |state| state)?;

    // The default HTTP linker omits send-informational. Wasmtime 51 traps if called.
    let mut http_options = http::types::LinkOptions::default();
    http_options.informational_outbound_responses(true);
    http::outgoing_handler::add_to_linker::<_, WasiHttp>(&mut linker, SyncWasmStates::http)?;
    http::types::add_to_linker::<_, WasiHttp>(&mut linker, &http_options, SyncWasmStates::http)?;

    let mut opts = LinkOptions::default();
    opts.tls(true);
    wasmtime_wasi_tls::p2::add_to_linker(&mut linker, &opts)?;

    HostBindings::add_to_linker::<_, SyncWasmStates>(&mut linker, |state| state)?;
    #[cfg(feature = "python-ssl-compat")]
    twr_python_ssl_host::add_to_linker(&mut linker)?;
    Ok(linker)
}
