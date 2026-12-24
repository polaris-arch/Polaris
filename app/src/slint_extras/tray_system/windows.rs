use std::cell::{Cell, RefCell};
use std::io;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::ptr::null_mut;
use std::rc::Rc;

use windows_sys::core::{w, PCWSTR};
use windows_sys::Win32::Foundation::{
    GetLastError, SetLastError, HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, S_OK, TRUE, WPARAM,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::Shell::{
    Shell_NotifyIconGetRect, Shell_NotifyIconW, NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD,
    NIM_DELETE, NIM_MODIFY, NOTIFYICONDATAW, NOTIFYICONIDENTIFIER,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    ChangeWindowMessageFilterEx, CreateIconFromResourceEx, CreateWindowExW, DefWindowProcW,
    DestroyIcon, DestroyWindow, GetPhysicalCursorPos, GetWindowLongPtrW, RegisterClassW,
    RegisterWindowMessageW, SetWindowLongPtrW, UnregisterClassW, GWLP_USERDATA, HICON,
    MSGFLT_ALLOW, WM_APP, WM_LBUTTONUP, WM_NCDESTROY, WM_RBUTTONUP, WNDCLASSW, WS_EX_NOACTIVATE,
    WS_EX_TOOLWINDOW,
};

use super::{PhysicalRect, Visual};

const CLASS: PCWSTR = w!("PolarisTrayWindow");
const TRAY_ID: u32 = 1;
const TRAY_CALLBACK: u32 = WM_APP + 1;

struct Appearance {
    visual: Visual,
    icon: HICON,
}

impl Appearance {
    fn new(visual: Visual) -> Result<Self, String> {
        let png = visual.png();
        // Win32 accepts a PNG as an RT_ICON image and requires a DWORD-aligned buffer.
        let mut aligned = vec![0_u32; png.len().div_ceil(4)];
        let icon = unsafe {
            std::ptr::copy_nonoverlapping(png.as_ptr(), aligned.as_mut_ptr().cast(), png.len());
            CreateIconFromResourceEx(
                aligned.as_ptr().cast(),
                png.len() as u32,
                TRUE,
                0x30000,
                0,
                0,
                0,
            )
        };
        if icon.is_null() {
            return Err(io::Error::last_os_error().to_string());
        }
        Ok(Self { visual, icon })
    }
}

impl Drop for Appearance {
    fn drop(&mut self) {
        // The icon was created without LR_SHARED.
        unsafe { DestroyIcon(self.icon) };
    }
}

struct State {
    taskbar_created: u32,
    appearance: RefCell<Rc<Appearance>>,
    published: Cell<bool>,
    click: Box<dyn Fn(PhysicalRect)>,
}

impl State {
    fn publish(&self, hwnd: HWND) -> Result<(), String> {
        // Keep the icon alive across Shell calls, which can dispatch window messages.
        let appearance = self.appearance.borrow().clone();
        let mut tip = [0; 128];
        for (unit, value) in tip[..127]
            .iter_mut()
            .zip(appearance.visual.tooltip().encode_utf16())
        {
            *unit = value;
        }
        let data = NOTIFYICONDATAW {
            uFlags: NIF_ICON | NIF_MESSAGE | NIF_TIP,
            uCallbackMessage: TRAY_CALLBACK,
            hIcon: appearance.icon,
            szTip: tip,
            ..icon_data(hwnd)
        };
        // Modify also handles TaskbarCreated broadcasts caused by a DPI change.
        // After an Explorer restart the icon is missing and needs to be added.
        let published = unsafe {
            Shell_NotifyIconW(NIM_MODIFY, &data) != 0 || Shell_NotifyIconW(NIM_ADD, &data) != 0
        };
        self.published
            .set(published && Rc::ptr_eq(&appearance, &self.appearance.borrow()));
        if published {
            Ok(())
        } else {
            Err("Explorer did not accept the tray icon".into())
        }
    }
}

pub(super) struct NativeTray {
    hwnd: HWND,
    instance: HINSTANCE,
    state: Rc<State>,
}

impl NativeTray {
    pub(super) fn new(
        initial: Visual,
        click: impl Fn(PhysicalRect) + 'static,
    ) -> Result<Self, String> {
        let appearance = Rc::new(Appearance::new(initial)?);
        let taskbar_created = unsafe { RegisterWindowMessageW(w!("TaskbarCreated")) };
        if taskbar_created == 0 {
            return Err(io::Error::last_os_error().to_string());
        }
        let state = Rc::new(State {
            taskbar_created,
            appearance: RefCell::new(appearance),
            published: Cell::new(false),
            click: Box::new(click),
        });
        let instance = unsafe { GetModuleHandleW(std::ptr::null()) };
        if instance.is_null() {
            return Err(io::Error::last_os_error().to_string());
        }
        let class = WNDCLASSW {
            hInstance: instance,
            lpszClassName: CLASS,
            lpfnWndProc: Some(window_proc),
            ..Default::default()
        };
        if unsafe { RegisterClassW(&class) } == 0 {
            return Err(io::Error::last_os_error().to_string());
        }
        // Shell broadcasts reach hidden top-level windows on the running Slint loop.
        let hwnd = unsafe {
            CreateWindowExW(
                WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW,
                CLASS,
                std::ptr::null(),
                0,
                0,
                0,
                0,
                0,
                null_mut(),
                null_mut(),
                instance,
                std::ptr::null(),
            )
        };
        if hwnd.is_null() {
            let error = io::Error::last_os_error();
            unsafe { UnregisterClassW(CLASS, instance) };
            return Err(error.to_string());
        }

        let tray = Self {
            hwnd,
            instance,
            state,
        };
        // Give HWND one state reference, released when unbinding or on WM_NCDESTROY.
        let pointer = Rc::into_raw(tray.state.clone());
        let status = unsafe {
            SetLastError(0);
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, pointer as isize);
            GetLastError()
        };
        if status != 0 {
            drop(unsafe { Rc::from_raw(pointer) });
            return Err(io::Error::from_raw_os_error(status as i32).to_string());
        }
        unsafe { ChangeWindowMessageFilterEx(hwnd, taskbar_created, MSGFLT_ALLOW, null_mut()) };
        if let Err(error) = tray.state.publish(hwnd) {
            // Explorer may start after the app. Keep receiving TaskbarCreated and
            // let the shared tray refresh retry while the icon is unpublished.
            log::debug!("initial Windows tray registration failed: {error}");
        }
        Ok(tray)
    }

    pub(super) fn is_published(&self) -> bool {
        self.state.published.get()
    }

    pub(super) fn apply(&self, visual: Visual) -> Result<(), String> {
        if self.state.appearance.borrow().visual != visual {
            let appearance = Rc::new(Appearance::new(visual)?);
            self.state.appearance.replace(appearance);
        } else if self.is_published() {
            return Ok(());
        }
        self.state.publish(self.hwnd)
    }
}

impl Drop for NativeTray {
    fn drop(&mut self) {
        // Unbind first so a Shell callback during removal cannot re-add the icon.
        unsafe {
            detach_state(self.hwnd);
            DestroyWindow(self.hwnd);
            UnregisterClassW(CLASS, self.instance);
        }
    }
}

fn icon_data(hwnd: HWND) -> NOTIFYICONDATAW {
    NOTIFYICONDATAW {
        cbSize: size_of::<NOTIFYICONDATAW>() as u32,
        hWnd: hwnd,
        uID: TRAY_ID,
        ..Default::default()
    }
}

unsafe extern "system" fn window_proc(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if message == WM_NCDESTROY {
        unsafe { detach_state(hwnd) };
        return unsafe { DefWindowProcW(hwnd, message, wparam, lparam) };
    }
    let state = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *const State;
    if state.is_null() {
        return unsafe { DefWindowProcW(hwnd, message, wparam, lparam) };
    }

    // The UI thread owns a reference while userdata is set. Retain one locally
    // because dispatching a click may close the tray from inside its callback.
    let state = unsafe {
        Rc::increment_strong_count(state);
        Rc::from_raw(state)
    };
    if message == state.taskbar_created {
        if let Err(error) = state.publish(hwnd) {
            log::debug!("Windows tray registration after TaskbarCreated failed: {error}");
        }
        return 0;
    }
    if message == TRAY_CALLBACK {
        // Keep the Shell's original mouse-event format and native tooltip.
        if wparam == TRAY_ID as usize && matches!(lparam as u32, WM_LBUTTONUP | WM_RBUTTONUP) {
            if let Some(rect) = tray_rect(hwnd) {
                if catch_unwind(AssertUnwindSafe(|| (state.click)(rect))).is_err() {
                    log::error!("Windows tray click callback panicked");
                }
            }
        }
        return 0;
    }
    unsafe { DefWindowProcW(hwnd, message, wparam, lparam) }
}

unsafe fn detach_state(hwnd: HWND) {
    // Taking the pointer ensures that only one path releases the HWND reference.
    let state = unsafe { SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0) } as *const State;
    if !state.is_null() {
        unsafe { Shell_NotifyIconW(NIM_DELETE, &icon_data(hwnd)) };
        drop(unsafe { Rc::from_raw(state) });
    }
}

fn tray_rect(hwnd: HWND) -> Option<PhysicalRect> {
    let id = NOTIFYICONIDENTIFIER {
        cbSize: size_of::<NOTIFYICONIDENTIFIER>() as u32,
        hWnd: hwnd,
        uID: TRAY_ID,
        ..Default::default()
    };
    let mut rect = RECT::default();
    if unsafe { Shell_NotifyIconGetRect(&id, &mut rect) } == S_OK {
        // Winit enables per-monitor DPI awareness before this window is created.
        return Some(PhysicalRect {
            x: f64::from(rect.left),
            y: f64::from(rect.top),
            w: f64::from(rect.right) - f64::from(rect.left),
            h: f64::from(rect.bottom) - f64::from(rect.top),
        });
    }
    let mut cursor = POINT::default();
    (unsafe { GetPhysicalCursorPos(&mut cursor) } != 0).then_some(PhysicalRect {
        x: f64::from(cursor.x),
        y: f64::from(cursor.y),
        w: 1.0,
        h: 1.0,
    })
}
