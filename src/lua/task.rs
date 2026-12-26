//! Poll runtime operations from Lua so a fiber switch never suspends an
//! mlua callback with another fiber's Lua state installed.

use std::future::Future;
use std::pin::Pin;
use std::task::{Context, Poll, Waker};

use mlua::prelude::*;

pub(super) enum OnCancel {
    // Drop unpublished startup state and its command sender immediately.
    Abort,
    // Closing workers and releasing resources must run to completion.
    Finish,
}

type Operation = Pin<Box<dyn Future<Output = LuaResult<LuaValue>>>>;

pub(super) struct Task(Option<Operation>);

impl Task {
    pub(super) fn start(
        future: impl Future<Output = LuaResult<LuaValue>> + 'static,
    ) -> LuaResult<(Option<Self>, LuaValue)> {
        let mut task = Task(Some(Box::pin(future)));
        let (ready, value) = task.poll()?;
        Ok(((!ready).then_some(task), value))
    }

    fn poll(&mut self) -> LuaResult<(bool, LuaValue)> {
        let future = self.0.as_mut().expect("only pending tasks can be polled");
        // Lua polls again after yielding. A queued wakeup could interrupt
        // the fiber's next wait after this operation has completed.
        let mut cx = Context::from_waker(Waker::noop());
        match future.as_mut().poll(&mut cx) {
            Poll::Pending => Ok((false, LuaValue::Nil)),
            Poll::Ready(result) => {
                self.0 = None;
                Ok((true, result?))
            }
        }
    }
}

impl LuaUserData for Task {
    fn add_methods<M: LuaUserDataMethods<Self>>(methods: &mut M) {
        methods.add_method_mut("poll", |_, task, ()| task.poll());
        methods.add_method("pending", |_, task, ()| Ok(task.0.is_some()));
        methods.add_method_mut("abort", |_, task, ()| {
            task.0 = None;
            Ok(())
        });
    }
}

const CALL_WRAPPER_KEY: &str = "wasm.call_wrapper";

pub(super) fn install_wrapper(lua: &Lua, wrapper: LuaFunction) -> LuaResult<()> {
    lua.set_named_registry_value(CALL_WRAPPER_KEY, wrapper)
}

pub(super) fn wrap<A, R, F>(
    lua: &Lua,
    cancel: OnCancel,
    start: impl Fn(Lua, A) -> F + 'static,
) -> LuaResult<LuaFunction>
where
    A: FromLuaMulti + 'static,
    R: IntoLua + 'static,
    F: Future<Output = LuaResult<R>> + 'static,
{
    let start = lua.create_function(move |lua, args| {
        let future = start(lua.clone(), args);
        let lua = lua.clone();
        Task::start(async move { future.await?.into_lua(&lua) })
    })?;
    wrap_start(lua, cancel, start)
}

pub(super) fn wrap_start(
    lua: &Lua,
    cancel: OnCancel,
    start: LuaFunction,
) -> LuaResult<LuaFunction> {
    let wrap: LuaFunction = lua.named_registry_value(CALL_WRAPPER_KEY)?;
    wrap.call((start, matches!(cancel, OnCancel::Abort)))
}
