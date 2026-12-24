//! `QuickRouting.swift` 调进来的入口。FFI 放在这里，因为 `runtime::proxy` 禁止 unsafe。

use crate::runtime::proxy::set_quick_mode_once_launched;
use std::ffi::{c_char, c_void, CStr};

/// # Safety
/// `mode` 是以 NUL 结尾的字符串；`done` 恰好被调用一次，`context` 原样交回。
#[allow(
    unsafe_code,
    reason = "Swift calls this C symbol with a string that lives for the call"
)]
#[no_mangle]
unsafe extern "C" fn polaris_set_routing(
    mode: *const c_char,
    context: *mut c_void,
    done: extern "C" fn(*mut c_void, bool),
) {
    // SAFETY: 见上。只在这次同步调用里读，随即转成自有的值。
    let mode = unsafe { CStr::from_ptr(mode) }.to_string_lossy();
    let mode = serde_json::from_value(mode.into());
    let Some(executor) = crate::ios_product::executor_handle() else {
        done(context, false);
        return;
    };
    let context = context as usize;
    executor.spawn(async move {
        let applied = match mode {
            Ok(mode) => set_quick_mode_once_launched(mode).await,
            Err(_) => false,
        };
        done(context as *mut c_void, applied);
    });
}
