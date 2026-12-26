use mlua::prelude::*;

use super::args::parse_required_string;
use super::config::parse_config_table;
use super::task::{self, OnCancel};
use crate::runtime::tarantool_wasm::{
    tt_wasm_pipe_spawn, PipeStream, WasmPipeProcess, DEFAULT_PIPE_CAPACITY, MAX_PIPE_CAPACITY,
};

struct LuaPipeProcess(WasmPipeProcess);

impl Drop for LuaPipeProcess {
    fn drop(&mut self) {
        self.0.abandon();
    }
}

fn pipe_timeout(_: &Lua, options: Option<LuaTable>) -> LuaResult<Option<f64>> {
    let timeout_ms = options
        .map(|options| options.get::<Option<u64>>("timeout_ms"))
        .transpose()?
        .flatten();
    if timeout_ms == Some(0) {
        return Err(LuaError::runtime("timeout_ms must be greater than zero"));
    }
    Ok(timeout_ms.map(|ms| ms as f64 / 1000.0))
}

fn pipe_max_bytes(_: &Lua, options: Option<LuaTable>) -> LuaResult<usize> {
    let max_bytes = options
        .map(|options| options.get::<Option<usize>>("max_bytes"))
        .transpose()?
        .flatten()
        .unwrap_or(DEFAULT_PIPE_CAPACITY);
    if !(1..=MAX_PIPE_CAPACITY).contains(&max_bytes) {
        return Err(LuaError::runtime(format!(
            "max_bytes must be between 1 and {MAX_PIPE_CAPACITY}"
        )));
    }
    Ok(max_bytes)
}

type PipeRef = LuaUserDataRef<LuaPipeProcess>;

fn pipe_try_read(
    lua: &Lua,
    (this, stderr, max_bytes, stdout_busy, stderr_busy): (PipeRef, Option<bool>, usize, bool, bool),
) -> LuaResult<(Option<LuaString>, bool, Option<&'static str>)> {
    // read_any passes nil. Return data first so Lua can distinguish an
    // empty string at EOF from nil while waiting for either stream.
    let result = match stderr {
        Some(stderr) => {
            let stream = if stderr {
                PipeStream::Stderr
            } else {
                PipeStream::Stdout
            };
            this.0
                .try_read(stream, max_bytes)
                .map(|data| data.map(|(bytes, eof)| (None, bytes, eof)))
        }
        None => this.0.try_read_any(max_bytes, [stdout_busy, stderr_busy]),
    }
    .map_err(LuaError::runtime)?;
    let Some((stream, data, eof)) = result else {
        return Ok((None, false, None));
    };
    let stream = stream.map(|stream| match stream {
        PipeStream::Stdout => "stdout",
        PipeStream::Stderr => "stderr",
    });
    Ok((Some(lua.create_string(&data)?), eof, stream))
}

impl LuaUserData for LuaPipeProcess {
    fn add_fields<F: LuaUserDataFields<Self>>(fields: &mut F) {
        fields.add_meta_field_with(LuaMetaMethod::Index, |lua| {
            lua.load(include_str!("pipe.lua")).call::<LuaTable>((
                lua.create_function(pipe_timeout)?,
                lua.create_function(pipe_max_bytes)?,
                lua.create_function(|_, (this, data): (PipeRef, LuaString)| {
                    this.0
                        .try_write(&data.as_bytes())
                        .map_err(LuaError::runtime)
                })?,
                lua.create_function(pipe_try_read)?,
                lua.create_function(|_, this: PipeRef| {
                    this.0.check_wait().map_err(LuaError::runtime)
                })?,
                lua.create_function(|_, (this, close): (PipeRef, bool)| {
                    this.0.try_join(close).map_err(LuaError::runtime)
                })?,
            ))
        });
    }

    fn add_methods<M: LuaUserDataMethods<Self>>(methods: &mut M) {
        methods.add_method("close_stdin", |_, this, ()| {
            this.0.close_stdin();
            Ok(true)
        });
        methods.add_method("cancel", |_, this, ()| {
            this.0.cancel();
            Ok(true)
        });
        methods.add_method("is_alive", |_, this, ()| Ok(this.0.is_alive()));
    }
}

async fn pipe_spawn(lua: Lua, args: LuaMultiValue) -> LuaResult<LuaPipeProcess> {
    let mut iter = args.into_iter();
    let module_uid = parse_required_string(iter.next(), "expected module_uid as string")?;
    let cfg = match iter.next() {
        Some(value) if !matches!(value, LuaValue::Nil) => {
            let table = LuaTable::from_lua(value, &lua)?;
            for key in [
                "stdin",
                "stdout",
                "stderr",
                "inherit_stdin",
                "inherit_stdout",
                "inherit_stderr",
            ] {
                if !matches!(table.get::<LuaValue>(key)?, LuaValue::Nil) {
                    return Err(LuaError::runtime(format!(
                        "pipe spawn config must not set `{key}`"
                    )));
                }
            }
            Some(parse_config_table(Some(table))?)
        }
        _ => None,
    };
    let options = match iter.next() {
        Some(value) if !matches!(value, LuaValue::Nil) => Some(LuaTable::from_lua(value, &lua)?),
        _ => None,
    };
    if iter.next().is_some() {
        return Err(LuaError::runtime("too many arguments to wasm.pipe.spawn"));
    }
    let capacity = options
        .as_ref()
        .map(|options| options.get::<Option<usize>>("capacity"))
        .transpose()?
        .flatten()
        .unwrap_or(DEFAULT_PIPE_CAPACITY);
    if !(1..=MAX_PIPE_CAPACITY).contains(&capacity) {
        return Err(LuaError::runtime(format!(
            "pipe capacity must be between 1 and {MAX_PIPE_CAPACITY} bytes"
        )));
    }
    tt_wasm_pipe_spawn(module_uid, cfg, capacity)
        .await
        .map(LuaPipeProcess)
        .map_err(LuaError::runtime)
}

pub(super) fn create_pipe(lua: &Lua) -> LuaResult<LuaTable> {
    let pipe = lua.create_table()?;
    pipe.set("spawn", task::wrap(lua, OnCancel::Abort, pipe_spawn)?)?;
    Ok(pipe)
}
