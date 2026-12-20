//! C boundary for the Packet Tunnel's serial route planner.

use polaris_config_engine::builder::endpoint_routes::MAX_TAILNET_RULE_BYTES;
use polaris_config_engine::builder::ios_tailnet_routes::{
    IosTailnetPlan, IosTailnetPlanner, IosTailnetRouteIntent, IosTailnetStatus,
};
use std::ffi::{c_char, CString};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::ptr;

pub struct Planner {
    active: IosTailnetPlanner,
    pending: Option<IosTailnetPlan>,
}

/// # Safety
/// The caller lends a valid buffer for the duration of this call. The returned
/// handle belongs to the caller's serial queue and must be closed exactly once.
#[no_mangle]
pub unsafe extern "C" fn polaris_ios_tailnet_open(input: *const u8, len: usize) -> *mut Planner {
    catch_unwind(|| {
        if input.is_null() || len > MAX_TAILNET_RULE_BYTES {
            return ptr::null_mut();
        }
        let Ok(intent) =
            serde_json::from_slice::<IosTailnetRouteIntent>(std::slice::from_raw_parts(input, len))
        else {
            return ptr::null_mut();
        };
        Box::into_raw(Box::new(Planner {
            active: IosTailnetPlanner::new(intent),
            pending: None,
        }))
    })
    .unwrap_or(ptr::null_mut())
}

/// # Safety
/// The handle must be live and used only from its queue. The input is borrowed.
/// A non-null result is an owned, NUL-terminated UTF-8 string released by
/// `polaris_ios_tailnet_free_plan`. Resolve the plan before the next call.
#[no_mangle]
pub unsafe extern "C" fn polaris_ios_tailnet_plan(
    handle: *mut Planner,
    input: *const u8,
    len: usize,
) -> *mut c_char {
    catch_unwind(AssertUnwindSafe(|| {
        let Some(planner) = handle.as_mut() else {
            return ptr::null_mut();
        };
        if planner.pending.is_some() || input.is_null() || len > 2 * MAX_TAILNET_RULE_BYTES {
            return ptr::null_mut();
        }
        let Ok(frames) =
            serde_json::from_slice::<Vec<IosTailnetStatus>>(std::slice::from_raw_parts(input, len))
        else {
            return ptr::null_mut();
        };
        let Ok(plan) = planner.active.plan(&frames) else {
            return ptr::null_mut();
        };
        let Ok(document) = serde_json::to_vec(&(&plan.exclusions, &plan.sources)) else {
            return ptr::null_mut();
        };
        let Ok(document) = CString::new(document) else {
            return ptr::null_mut();
        };
        planner.pending = Some(plan);
        document.into_raw()
    }))
    .unwrap_or(ptr::null_mut())
}

/// # Safety
/// The string must come from `polaris_ios_tailnet_plan` and be released once.
#[no_mangle]
pub unsafe extern "C" fn polaris_ios_tailnet_free_plan(document: *mut c_char) {
    if !document.is_null() {
        drop(CString::from_raw(document));
    }
}

/// # Safety
/// The handle must be live and the caller must have finished reading the plan.
#[no_mangle]
pub unsafe extern "C" fn polaris_ios_tailnet_settle(handle: *mut Planner, confirmed: u8) {
    if let Some(planner) = handle.as_mut() {
        if let Some(update) = planner.pending.take() {
            if confirmed == 1 {
                update.confirm(&mut planner.active);
            }
        }
    }
}

/// # Safety
/// The handle must be live and the caller must never use it again.
#[no_mangle]
pub unsafe extern "C" fn polaris_ios_tailnet_close(handle: *mut Planner) {
    if !handle.is_null() {
        drop(Box::from_raw(handle));
    }
}
