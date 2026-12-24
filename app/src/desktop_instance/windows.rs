// The window and message names and COPYDATA tags come from the vendored
// single-instance adapter (Copyright Tauri Programme, Apache-2.0 OR MIT).

use std::{io, ptr, sync::mpsc, thread};

use tokio::runtime::Runtime;
use windows_sys::Win32::{
    Foundation::{
        CloseHandle, GetLastError, SetLastError, ERROR_ALREADY_EXISTS, HANDLE, HWND, LPARAM,
        LRESULT, WPARAM,
    },
    System::{
        DataExchange::COPYDATASTRUCT,
        LibraryLoader::GetModuleHandleW,
        Threading::{CreateMutexW, GetCurrentThreadId, ReleaseMutex},
    },
    UI::WindowsAndMessaging::{
        AllowSetForegroundWindow, CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW,
        FindWindowW, GetMessageW, GetWindowLongPtrW, GetWindowThreadProcessId, PostThreadMessageW,
        RegisterClassW, SendMessageTimeoutW, SetWindowLongPtrW, UnregisterClassW, GWLP_USERDATA,
        MSG, SMTO_ABORTIFHUNG, WM_CLOSE, WM_COPYDATA, WM_QUIT, WNDCLASSW, WS_EX_NOACTIVATE,
        WS_EX_TOOLWINDOW, WS_POPUP,
    },
};

use crate::windows_single_instance::{wide, StartupGate};

const LEGACY_COPYDATA: usize = 1542;
const NUL_COPYDATA: usize = 1543;
const FORWARD_TIMEOUT_MS: u32 = 10_000;
type Recall = Box<dyn Fn() -> bool + Send + Sync>;

pub(super) struct Lease {
    listener: Option<thread::JoinHandle<()>>,
    listener_thread: u32,
    _mutex: MutexLease,
}

struct MutexLease(HANDLE);

impl Drop for MutexLease {
    fn drop(&mut self) {
        // This stays on the thread owning the Win32 mutex.
        unsafe {
            ReleaseMutex(self.0);
            CloseHandle(self.0);
        }
    }
}

pub(super) fn admit(
    _executor: &Runtime,
    identifier: &str,
    recall: impl Fn() -> bool + Send + Sync + 'static,
) -> io::Result<Option<Lease>> {
    let _gate = StartupGate::acquire(identifier)?;
    let class_name = wide(&format!("{identifier}-sic"));
    let window_name = wide(&format!("{identifier}-siw"));
    let mutex_name = wide(&format!("{identifier}-sim"));
    // Keep the old lock namespace across upgrade and rollback.
    unsafe { SetLastError(0) };
    let mutex = unsafe { CreateMutexW(ptr::null(), 1, mutex_name.as_ptr()) };
    if mutex.is_null() {
        return Err(io::Error::last_os_error());
    }
    if unsafe { GetLastError() } == ERROR_ALREADY_EXISTS {
        unsafe { CloseHandle(mutex) };
        return forward(&class_name, &window_name).map(|()| None);
    }
    let mutex = MutexLease(mutex);

    // A receiver with its own native message loop can acknowledge an early
    // recall while configuration and the main-thread Slint loop start.
    let (ready, published) = mpsc::sync_channel(1);
    let listener = thread::Builder::new()
        .name("polaris-instance".into())
        .spawn(move || {
            let recall: Recall = Box::new(recall);
            if let Err(error) = listen(&class_name, &window_name, &recall, &ready) {
                let _ = ready.send(Err(error));
            }
        })?;
    match published.recv() {
        Ok(Ok(listener_thread)) => Ok(Some(Lease {
            listener: Some(listener),
            listener_thread,
            _mutex: mutex,
        })),
        outcome => {
            let _ = listener.join();
            Err(outcome.ok().and_then(Result::err).unwrap_or_else(|| {
                io::Error::other("desktop instance listener stopped during startup")
            }))
        }
    }
}

fn forward(class_name: &[u16], window_name: &[u16]) -> io::Result<()> {
    // The startup gate serialized us with the listener's actual publication.
    let window = unsafe { FindWindowW(class_name.as_ptr(), window_name.as_ptr()) };
    let mut pid = 0;
    if window.is_null() || unsafe { GetWindowThreadProcessId(window, &mut pid) } == 0 {
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            "desktop instance owns a mutex but has no ready listener",
        ));
    }
    // The caller may have Windows foreground permission from a user launch.
    unsafe { AllowSetForegroundWindow(pid) };
    let copy = COPYDATASTRUCT {
        dwData: NUL_COPYDATA,
        cbData: 0,
        lpData: ptr::null_mut(),
    };
    let mut accepted = 0;
    unsafe { SetLastError(0) };
    let sent = unsafe {
        SendMessageTimeoutW(
            window,
            WM_COPYDATA,
            0,
            ptr::from_ref(&copy) as LPARAM,
            SMTO_ABORTIFHUNG,
            FORWARD_TIMEOUT_MS,
            &mut accepted,
        )
    };
    if sent == 0 {
        let error = io::Error::last_os_error();
        return Err(io::Error::new(
            error.kind(),
            format!("desktop recall delivery failed: {error}"),
        ));
    }
    if accepted != 1 {
        return Err(io::Error::other("desktop recall was not acknowledged"));
    }
    Ok(())
}

fn listen(
    class_name: &[u16],
    window_name: &[u16],
    recall: &Recall,
    ready: &mpsc::SyncSender<io::Result<u32>>,
) -> io::Result<()> {
    unsafe {
        let module = GetModuleHandleW(ptr::null());
        let class = WNDCLASSW {
            lpfnWndProc: Some(window_proc),
            hInstance: module,
            lpszClassName: class_name.as_ptr(),
            ..Default::default()
        };
        if RegisterClassW(&class) == 0 {
            return Err(io::Error::last_os_error());
        }
        let window = CreateWindowExW(
            WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW,
            class_name.as_ptr(),
            window_name.as_ptr(),
            WS_POPUP,
            0,
            0,
            0,
            0,
            ptr::null_mut(),
            ptr::null_mut(),
            module,
            ptr::null(),
        );
        let result = if window.is_null() {
            Err(io::Error::last_os_error())
        } else {
            SetLastError(0);
            let previous = SetWindowLongPtrW(window, GWLP_USERDATA, ptr::from_ref(recall) as isize);
            let result = if previous == 0 && GetLastError() != 0 {
                Err(io::Error::last_os_error())
            } else if FindWindowW(class_name.as_ptr(), window_name.as_ptr()) != window {
                Err(io::Error::other(
                    "desktop instance did not publish its listener",
                ))
            } else {
                if ready.send(Ok(GetCurrentThreadId())).is_ok() {
                    let mut message = MSG::default();
                    while GetMessageW(&mut message, ptr::null_mut(), 0, 0) > 0 {
                        DispatchMessageW(&message);
                    }
                }
                Ok(())
            };
            DestroyWindow(window);
            result
        };
        UnregisterClassW(class_name.as_ptr(), module);
        result
    }
}

unsafe extern "system" fn window_proc(
    window: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_CLOSE => 0,
        WM_COPYDATA => {
            // Win32 owns the message data until this call returns. The
            // callback lives in the listener above until after DestroyWindow.
            let recall =
                unsafe { (GetWindowLongPtrW(window, GWLP_USERDATA) as *const Recall).as_ref() };
            let copy = unsafe { (lparam as *const COPYDATASTRUCT).as_ref() };
            isize::from(
                copy.is_some_and(|copy| matches!(copy.dwData, LEGACY_COPYDATA | NUL_COPYDATA))
                    && recall.is_some_and(|recall| recall()),
            )
        }
        _ => unsafe { DefWindowProcW(window, msg, wparam, lparam) },
    }
}

impl Lease {
    pub(super) fn release(self, _executor: &Runtime) {
        drop(self);
    }
}

impl Drop for Lease {
    fn drop(&mut self) {
        if let Some(listener) = self.listener.take() {
            unsafe { PostThreadMessageW(self.listener_thread, WM_QUIT, 0, 0) };
            let _ = listener.join();
        }
    }
}

#[cfg(test)]
#[path = "windows/tests/mod.rs"]
mod tests;
