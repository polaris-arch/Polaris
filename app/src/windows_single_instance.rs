//! Serialize desktop admission until the primary has published its `WM_COPYDATA` listener.

use std::{ffi::OsStr, io, os::windows::ffi::OsStrExt, ptr, time::Duration};

use windows_sys::Win32::{
    Foundation::{
        CloseHandle, GetLastError, ERROR_ALREADY_EXISTS, HANDLE, WAIT_ABANDONED, WAIT_OBJECT_0,
        WAIT_TIMEOUT,
    },
    System::Threading::{CreateMutexW, ReleaseMutex, WaitForSingleObject},
};

const STARTUP_GATE_TIMEOUT: Duration = Duration::from_secs(10);

/// A short-lived startup mutex, distinct from the lease held by the runtime.
#[derive(Debug)]
pub struct StartupGate {
    handle: HANDLE,
}

impl StartupGate {
    pub fn acquire(identifier: &str) -> io::Result<Self> {
        Self::acquire_with_timeout(identifier, STARTUP_GATE_TIMEOUT)
    }

    fn acquire_with_timeout(identifier: &str, timeout: Duration) -> io::Result<Self> {
        let name = wide(&format!("{identifier}-single-instance-startup-gate"));
        // SAFETY: name 是以 NUL 结尾且在调用期间存活的 UTF-16；安全属性为空，句柄由 Drop 收回。
        let handle = unsafe { CreateMutexW(ptr::null(), 1, name.as_ptr()) };
        if handle.is_null() {
            return Err(io::Error::last_os_error());
        }

        // GetLastError 必须紧跟 CreateMutexW；已存在时 bInitialOwner 被系统忽略，须显式等待所有权。
        let already_exists = unsafe { GetLastError() } == ERROR_ALREADY_EXISTS;
        if already_exists {
            let timeout_ms = u32::try_from(timeout.as_millis()).unwrap_or(u32::MAX);
            // SAFETY: handle 是本函数刚取得的有效 mutex 句柄。
            match unsafe { WaitForSingleObject(handle, timeout_ms) } {
                WAIT_OBJECT_0 | WAIT_ABANDONED => {}
                WAIT_TIMEOUT => {
                    // SAFETY: 本分支未取得 mutex 所有权，只关闭自己的句柄。
                    unsafe { CloseHandle(handle) };
                    return Err(io::Error::new(
                        io::ErrorKind::TimedOut,
                        "Windows single-instance startup gate timed out",
                    ));
                }
                _ => {
                    let error = io::Error::last_os_error();
                    // SAFETY: 等待失败时未取得所有权，只关闭自己的句柄。
                    unsafe { CloseHandle(handle) };
                    return Err(error);
                }
            }
        }

        Ok(Self { handle })
    }
}

impl Drop for StartupGate {
    fn drop(&mut self) {
        // SAFETY: 构造成功即拥有 mutex；Drop 仅执行一次，先释放所有权再关闭句柄。
        unsafe {
            ReleaseMutex(self.handle);
            CloseHandle(self.handle);
        }
    }
}

pub(super) fn wide(value: &str) -> Vec<u16> {
    OsStr::new(value)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect()
}

#[cfg(test)]
mod tests;
