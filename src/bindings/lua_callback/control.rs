use std::{
    cell::RefCell,
    collections::HashMap,
    ffi::CStr,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    time::Instant,
};

use mlua::ffi;
use tarantool::ffi::tarantool::{fiber_self, Fiber};

use crate::runtime::lifecycle::{self, RuntimeLifecycle};

#[derive(Clone)]
pub(super) struct CallbackControl {
    name: String,
    canceled: Arc<AtomicBool>,
    deadline: Option<Instant>,
}

impl CallbackControl {
    pub(super) fn new(name: String, canceled: Arc<AtomicBool>, deadline: Option<Instant>) -> Self {
        Self {
            name,
            canceled,
            deadline,
        }
    }

    fn failure(&self) -> Option<&'static CStr> {
        if self.canceled.load(Ordering::Acquire) || lifecycle::state() != RuntimeLifecycle::Running
        {
            Some(c"was canceled")
        } else if self
            .deadline
            .is_some_and(|deadline| Instant::now() >= deadline)
        {
            Some(c"timed out")
        } else {
            None
        }
    }

    pub(super) fn check(&self) -> mlua::Result<()> {
        if let Some(failure) = self.failure() {
            return Err(mlua::Error::runtime(format!(
                "Lua callback `{}` {}",
                self.name,
                failure.to_string_lossy()
            )));
        }
        Ok(())
    }
}

struct SavedHook {
    function: Option<ffi::lua_Hook>,
    mask: i32,
    count: i32,
}

#[derive(Default)]
struct CallbackHooks {
    active: HashMap<*mut Fiber, CallbackControl>,
    saved_hook: Option<SavedHook>,
}

thread_local! {
    static CALLBACK_HOOKS: RefCell<CallbackHooks> = RefCell::new(CallbackHooks::default());
}

unsafe extern "C-unwind" fn check_callback(state: *mut ffi::lua_State, _ar: *mut ffi::lua_Debug) {
    let fiber = unsafe { fiber_self() };
    let failure = CALLBACK_HOOKS
        .with_borrow(|hooks| hooks.active.get(&fiber).and_then(CallbackControl::failure));
    if let Some(failure) = failure {
        // lua_error leaves via the protected Lua call. No Rust borrow is held here.
        unsafe {
            ffi::lua_pushstring(state, failure.as_ptr());
            ffi::lua_error(state);
        }
    }
}

pub(super) struct HookGuard {
    state: *mut ffi::lua_State,
    fiber: *mut Fiber,
    previous: Option<CallbackControl>,
}

impl HookGuard {
    /// # Safety
    /// `state` belongs to the TX Lua VM and stays alive until the guard is dropped on TX.
    pub(super) unsafe fn install(state: *mut ffi::lua_State, control: CallbackControl) -> Self {
        let fiber = unsafe { fiber_self() };
        // LuaJIT shares one hook across the VM. Use the Tarantool fiber to track
        // callbacks through scheduler yields and nested Lua coroutines.
        let previous = CALLBACK_HOOKS.with_borrow_mut(|hooks| {
            if hooks.active.is_empty() {
                unsafe {
                    hooks.saved_hook = Some(SavedHook {
                        function: ffi::lua_gethook(state),
                        mask: ffi::lua_gethookmask(state),
                        count: ffi::lua_gethookcount(state),
                    });
                    ffi::lua_sethook(state, Some(check_callback), ffi::LUA_MASKCOUNT, 10_000);
                }
            }
            hooks.active.insert(fiber, control)
        });
        Self {
            state,
            fiber,
            previous,
        }
    }
}

impl Drop for HookGuard {
    fn drop(&mut self) {
        CALLBACK_HOOKS.with_borrow_mut(|hooks| {
            if let Some(previous) = self.previous.take() {
                hooks.active.insert(self.fiber, previous);
            } else {
                hooks.active.remove(&self.fiber);
            }
            if hooks.active.is_empty() {
                if let Some(saved) = hooks.saved_hook.take() {
                    // Respect hook changes made by Lua while the callback ran.
                    unsafe {
                        if ffi::lua_gethook(self.state).is_some_and(|hook| {
                            std::ptr::fn_addr_eq(hook, check_callback as ffi::lua_Hook)
                        }) {
                            ffi::lua_sethook(self.state, saved.function, saved.mask, saved.count);
                        }
                    }
                }
            }
        });
    }
}
