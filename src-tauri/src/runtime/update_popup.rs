//! mini 更新弹窗的 Tauri 窗口装配（`updater::popup` 纯逻辑的宿主实现）。
//!
//! 移植自 上游 `UpdateService.createUpdatePopup`（`UpdateService.ts:541-631`），
//! 但**建窗路径的初始态改由文档注入**而非建窗后 push IPC —— 理由见 `updater::popup` 模块文档
//! 「#300/#301 的不变式需要一个『结构上无法违反』的落点」。
//!
//! # 窗口参数对照（Polaris → Tauri）
//!
//! | 上游 `BrowserWindow` | Tauri `WebviewWindowBuilder` | 说明 |
//! |---|---|---|
//! | `frame: false` | `.decorations(false)` | 无边框 |
//! | `alwaysOnTop: true` | `.always_on_top(true)` | 置顶 toast |
//! | `skipTaskbar: true` | `.skip_taskbar(true)` | 不进任务栏 |
//! | `show: false` + `showInactive()` | `.visible(false)` + `show()` | 不抢焦点 |
//! | `transparent: false` | `.transparent(false)` | 上游注释：Win/Linux 透明窗有鼠标穿透 bug |
//! | `backgroundColor: dark?'#161C24':'#FFFFFF'` | `.background_color(...)` | 防白闪 |
//! | `resizable/minimizable/maximizable: false` | `.resizable(false)` 等 | 固定尺寸 |
//! | `setWindowOpenHandler(deny)` | 无子窗入口（Tauri 默认不开） | 拒绝子窗 |
//! | `did-finish-load` 重放 | `tauri://webview-created` 重放 | 使用现有建 WebView 事件（不是普通页面 reload 回执） |
//!
//! # 与主窗的隔离
//!
//! 弹窗用**独立 label**（[`POPUP_LABEL`]）与独立页面入口（`update-popup.html`），
//! 不复用主窗的 `index.html` —— 否则 380×184 的 toast 里会挂载整个 React 应用（含 i18n/路由/
//! 全部 provider），既慢又会让主窗的白屏自愈门（`window_health.rs` 只认 label=="main"）误判。

use std::sync::{Arc, OnceLock, Weak};

use polaris_updater::popup::placement::PhysicalPopupMonitor;
use polaris_updater::popup::{
    PopupBootstrap, PopupPublication, PopupTransport, PopupWindowPresence, RuntimePopupSession,
    TrackedPopupWindow, UpdatePopupState, POPUP_WIDTH,
};
use tauri::{AppHandle, Emitter, Listener, Manager, WebviewUrl, WebviewWindowBuilder};

use crate::events::channel::EVENT_UPDATE_POPUP_STATE;
use crate::runtime::{updater::UpdaterRuntime, AppRuntime};

/// 弹窗窗口 label（Tauri 内唯一标识；主窗为 `"main"`）。
pub const POPUP_LABEL: &str = "update-popup";

/// 弹窗页面入口（vite 多入口产物；dev 态由 devUrl 提供）。
const POPUP_PAGE: &str = "update-popup.html";

/// Tauri 实现的 [`PopupTransport`]：经 `emit_to(label, ...)` 推状态、经窗口句柄改窗高。
pub struct TauriPopupTransport {
    app: AppHandle,
    window: OnceLock<TrackedPopupWindow<tauri::WebviewWindow>>,
}

impl std::fmt::Debug for TauriPopupTransport {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TauriPopupTransport")
            .finish_non_exhaustive()
    }
}

impl TauriPopupTransport {
    #[must_use]
    pub fn new(app: AppHandle) -> Self {
        Self {
            app,
            window: OnceLock::new(),
        }
    }

    fn attach_window(&self, window: tauri::WebviewWindow) -> Result<(), String> {
        // Track this exact handle, not its reusable label. A request to close
        // may be refused; only the destruction event is authoritative.
        let bound = TrackedPopupWindow::track(window, |window, witness| {
            window.on_window_event(move |event| {
                if matches!(event, tauri::WindowEvent::Destroyed) {
                    witness.observe_destroyed();
                }
            });
        });
        self.window
            .set(bound)
            .map_err(|_| "更新弹窗已绑定".to_owned())
    }
}

impl PopupTransport for TauriPopupTransport {
    fn window_presence(&self) -> PopupWindowPresence {
        self.window
            .get()
            .map_or(PopupWindowPresence::Unknown, TrackedPopupWindow::presence)
    }

    fn send_state(&self, publication: PopupPublication<'_>) -> Result<(), String> {
        // emit_to 只投给弹窗 label —— 主窗不该收到弹窗态（避免主窗 listener 误响应）。
        self.app
            .emit_to(POPUP_LABEL, EVENT_UPDATE_POPUP_STATE, publication)
            .map_err(|e| format!("推送弹窗状态失败: {e}"))
    }

    fn set_content_height(&self, height: u32) -> Result<(), String> {
        let Some(win) = self.window.get() else {
            // 窗口已销毁：对齐上游 `sendPopupState` 的 destroyed 检查（静默跳过，不报错升级）。
            return Ok(());
        };
        win.handle().set_size(tauri::LogicalSize::new(
            f64::from(POPUP_WIDTH),
            f64::from(height),
        ))
        .map_err(|e| format!("调整弹窗高度失败: {e}"))
    }

    fn enqueue_close(&self) -> Result<(), String> {
        let window = self
            .window
            .get()
            .ok_or_else(|| "更新弹窗未绑定".to_owned())?;
        // The stored Wry handle targets its native ID, never a current label lookup.
        queue_popup_close(window.handle())
    }
}

/// 建窗（或复用）并下发状态。
///
/// 移植自 `UpdateService.createUpdatePopup:541-631`，两条路径逐条对齐：
///
///  1. **复用分支**（`:542-545`）：当前会话已绑定窗口 → 通过同一 transport 发布，早返回。
///  2. **新建分支**（`:552-631`）：`session.seed(state)` 提供唯一渲染帧，转换为 bootstrap → 建窗（注入 init script）→ 显示。
///     **初始态随文档注入，不经 IPC** → #300 的「建窗但从未下发初始态」在此不可达。
///
/// # Errors
///
/// 当前会话窗口状态未知、发布失败或建窗失败。
pub fn show_update_popup(
    app: &AppHandle,
    updater: &Arc<UpdaterRuntime>,
    state: UpdatePopupState,
) -> Result<(), String> {
    // Bind host and state owner before looking up or creating a window.
    // The callback may follow an async check; it cannot pair this host with
    // another runtime's popup slot.
    let owner = app
        .try_state::<AppRuntime>()
        .ok_or_else(|| "更新弹窗没有应用运行时".to_owned())?;
    if !Arc::ptr_eq(&owner.updater, updater) {
        return Err("更新弹窗运行时与窗口宿主不一致".to_owned());
    }
    updater.present_popup(state, |state| {
        // Legacy Wry orphan recovery only, never an owner/presence lookup for a
        // session. The Wry builder still enforces label uniqueness during close.
        if let Some(orphan) = app.get_webview_window(POPUP_LABEL) {
            log::warn!("弹窗窗口存在但会话缺失：关窗重建（避免无人驱动的挂死窗）");
            let _ = orphan.close();
        }

        // ── 新建分支 ──
        // seed() 先写 last_state；同一渲染帧转成 bootstrap：拿不到 script 就建不出窗，
        // 于是「建窗但没初始态」写不出来（#300 不变式的结构性落点）。
        let transport = Arc::new(TauriPopupTransport::new(app.clone()));
        let mut session = RuntimePopupSession::new(transport.clone());
        let boot = session.seed(state).web_bootstrap();

        let win = build_popup_window(app, &boot, Arc::downgrade(updater), session.generation())?;
        // Capture the exact Wry window once. An old receipt must never resolve
        // the same label to a later native instance.
        transport.attach_window(win.clone())?;
        if let Err(e) = win.show() {
            let _ = queue_popup_close(&win);
            return Err(format!("显示更新弹窗失败: {e}"));
        }
        Ok(session)
    })
}

/// 按 bootstrap 建出弹窗窗口。
fn build_popup_window(
    app: &AppHandle,
    boot: &PopupBootstrap,
    updater: Weak<UpdaterRuntime>,
    generation: u64,
) -> Result<tauri::WebviewWindow, String> {
    let (native_theme, dark) = crate::tray::native_window_appearance(app);
    let bg = crate::tray::surface_color(dark);

    let mut builder =
        WebviewWindowBuilder::new(app, POPUP_LABEL, WebviewUrl::App(POPUP_PAGE.into()))
            .title(crate::i18n::t(
                crate::i18n::app_lang(app),
                crate::i18n::key::UPDATE_POPUP_WINDOW_TITLE,
            ))
            // 初始态注入文档：页面 boot 时同步可读 window.__POLARIS_UPDATE_POPUP_INITIAL__。
            // **这一行是 #300 整类 bug 的结构性解**：无 script 即无页面，无页面即无窗。
            .initialization_script(&boot.init_script)
            .inner_size(f64::from(boot.width), f64::from(boot.height))
            .resizable(false)
            // 上游注释：透明窗在 Win/Linux 有鼠标穿透 bug → 恒不透明 + 主题化底色防白闪。
            .transparent(false)
            .background_color(bg)
            // 先隐藏：定位完再 show，避免「先出现在错位置再跳」。
            .visible(false);
    // Seed explicit choices with the same color as the native backplate.
    // In system mode the CSS media query needs to remain live after first paint.
    if native_theme.is_some() || cfg!(mobile) {
        builder = builder.initialization_script(crate::tray::theme_boot_script(dark));
    }
    #[cfg(target_os = "macos")]
    {
        if let Some(script) = crate::i18n::webview_system_languages_script() {
            builder = builder.initialization_script(script);
        }
        builder = builder.on_document_title_changed(|window, title| {
            let _ = window.set_title(&title);
        });
    }
    // ── 桌面独有的窗口装饰/层级属性，整组收进一个 `cfg(desktop)` ──
    //
    // 这五个方法**全部**来自 Tauri 的 `#[cfg(desktop)] impl WebviewWindowBuilder`
    // （tauri 2.11.5 `src/webview/webview_window.rs:445`，同块还有 menu / fullscreen / icon /
    // shadow / parent 等）—— 移动端没有窗口装饰、任务栏与 z-order 这些概念，整组在 mobile 上不存在。
    // 逐个撞着修会一个一个来（rustc 对同一条链只报第一个未知方法：本批就先只看见 `minimizable`，
    // 修完才露出 `maximizable`），故按**那个 impl 块**一次性划线。
    //
    // 挪到链尾而不是逐个 `#[cfg]`：属性宏加不进方法链中段；这几个方法各设一个独立字段，
    // 调用先后不影响结果，桌面行为逐字节不变。
    //
    // TODO(mobile) 运行期语义仍待做：Tauri 2 在 mobile 上**不支持多窗口**，这两个次级窗
    // （托盘浮层 / 更新弹窗）在移动端根本不该被创建。本批只做编译隔离；建窗调用点的门控随
    // 移动端触发面（前台服务通知 / 商店更新通道）一起定，见 `app_tray` 模块文档的裁定表。
    #[cfg(desktop)]
    {
        builder = builder
            .minimizable(false)
            .maximizable(false)
            .decorations(false)
            .always_on_top(true)
            .skip_taskbar(true)
            .on_page_load(|window, payload| {
                if payload.event() == tauri::webview::PageLoadEvent::Finished {
                    let theme = crate::tray::ui_theme(window.app_handle());
                    apply_popup_theme(
                        &window,
                        crate::tray::native_theme_override(theme.as_deref()),
                    );
                }
            });
    }
    // WebView2 启动参数（图形逃生门 `--disable-gpu`）：四个建窗点同值，唯一真值在 graphics_compat。
    if let Some(args) = crate::graphics_compat::webview_additional_browser_args() {
        builder = builder.additional_browser_args(args);
    }
    let win = builder
        .build()
        .map_err(|e| format!("建更新弹窗失败: {e}"))?;

    // The first window after lightweight mode and Windows contrast themes can
    // differ from the startup preference. Match the hidden window before show.
    #[cfg(any(target_os = "macos", target_os = "windows"))]
    if native_theme.is_none() {
        if let Ok(theme) = win.theme() {
            let _ = win.set_background_color(Some(crate::tray::surface_color(
                theme == tauri::Theme::Dark,
            )));
        }
    }
    position_popup_bottom_right(&win, boot);

    // Keep the existing Wry created-event readback; it is not an ordinary
    // page-load receipt. The first frame still comes from document bootstrap.
    win.listen("tauri://webview-created", move |_| {
        let Some(replay) = updater
            .upgrade()
            .and_then(|updater| updater.replay_popup(generation))
        else {
            return;
        };
        match replay {
            Ok(true) => log::debug!("弹窗重放 last_state 完成"),
            Ok(false) => log::error!("弹窗重放无状态可放 —— #300 不变式被破坏！"),
            Err(e) => log::warn!("弹窗重放失败 {e}"),
        }
    });

    Ok(win)
}

/// Project the current app override into a live document, including after a reload.
#[cfg(desktop)]
pub(crate) fn apply_popup_theme(window: &tauri::WebviewWindow, theme: Option<tauri::Theme>) {
    #[cfg(not(target_os = "linux"))]
    let _ = window.set_theme(theme);
    let script = match theme {
        Some(tauri::Theme::Dark) => "document.documentElement.dataset.theme = 'dark';",
        Some(tauri::Theme::Light) => "document.documentElement.dataset.theme = 'light';",
        _ => "document.documentElement.removeAttribute('data-theme');",
    };
    if let Err(e) = window.eval(script) {
        log::debug!("Failed to update the popup document theme: {e}");
    }
}

/// 定位到当前整个显示器的逻辑右下角（不是工作区）。保留宿主原有定位输入。
/// 拿不到显示器信息则维持默认位置，不猜坐标。
fn position_popup_bottom_right(win: &tauri::WebviewWindow, boot: &PopupBootstrap) {
    let Ok(Some(monitor)) = win.current_monitor() else {
        log::debug!("取不到显示器信息：弹窗保持默认位置");
        return;
    };
    let bounds = PhysicalPopupMonitor {
        left: monitor.position().x,
        top: monitor.position().y,
        width: monitor.size().width,
        height: monitor.size().height,
        scale: monitor.scale_factor(),
    };
    let Some(anchor) = bounds.popup_anchor((boot.width, boot.height)) else {
        log::debug!("显示器缩放无效：弹窗保持默认位置");
        return;
    };
    let (x, y) = anchor.legacy_position();
    if let Err(e) = win.set_position(tauri::LogicalPosition::new(f64::from(x), f64::from(y))) {
        log::warn!("弹窗定位失败 {e}：保持默认位置");
    }
}

/// Only an actually unowned popup can use the unstamped bootstrap escape.
pub(crate) fn close_unowned_update_popup(
    window: &tauri::WebviewWindow,
    updater: &UpdaterRuntime,
) -> Result<bool, String> {
    if window.label() != POPUP_LABEL {
        return Ok(false);
    }
    // Tauri Window::close uses Wry's EventLoopProxy to enqueue by window ID;
    // it does not run close/destroy callbacks inline under the owner lock.
    // Use the invoking handle: a label lookup can resolve to a later window.
    updater.dismiss_orphaned_popup(|| queue_popup_close(window))
}

fn queue_popup_close(window: &tauri::WebviewWindow) -> Result<(), String> {
    window.close().map_err(|e| format!("关闭更新弹窗失败: {e}"))
}
