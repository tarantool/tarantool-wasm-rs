use wasmtime_wasi::p2::bindings::clocks::timezone;

use crate::runtime::tarantool_wasm::SyncWasmStates;

// WASI specifies UTC when the host does not expose its local time zone.
impl timezone::Host for SyncWasmStates {
    fn display(&mut self, _: timezone::Datetime) -> wasmtime::Result<timezone::TimezoneDisplay> {
        Ok(timezone::TimezoneDisplay {
            utc_offset: 0,
            name: "UTC".into(),
            in_daylight_saving_time: false,
        })
    }

    fn utc_offset(&mut self, _: timezone::Datetime) -> wasmtime::Result<i32> {
        Ok(0)
    }
}
