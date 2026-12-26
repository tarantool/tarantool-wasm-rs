//! Pure MessagePack/JSON conversion helpers operating on guest-owned buffers.

use crate::bindings::helpers::illegal_params;
use crate::bindings::tarantool::tarantool::msgpack;
use crate::bindings::tarantool::tarantool::types::BoxError;
use crate::bindings::types::validate_json_input;
use crate::runtime::tarantool_wasm::SyncWasmStates;

use rmp_serde::{from_slice, to_vec};
use serde_json::Value;

impl msgpack::Host for SyncWasmStates {
    async fn from_json(&mut self, json: String) -> Result<Vec<u8>, BoxError> {
        let value: Value =
            serde_json::from_str(&json).map_err(|err| illegal_params(err.to_string()))?;
        to_vec(&value).map_err(|err| illegal_params(err.to_string()))
    }

    async fn to_json(&mut self, data: Vec<u8>) -> Result<String, BoxError> {
        validate_json_input(&data).map_err(illegal_params)?;
        let value: Value = from_slice(&data).map_err(|err| illegal_params(err.to_string()))?;
        serde_json::to_string(&value).map_err(|err| illegal_params(err.to_string()))
    }
}
