use serde_json::{json, Value};
use std::path::Path;
use std::sync::{
    atomic::{AtomicU64, Ordering},
    Arc,
};
use std::time::Duration;
use tauri::{AppHandle, Manager, State, WebviewUrl, WebviewWindowBuilder};

use crate::response::ApiResponse;
use crate::runtime::proxy::runtime_config::api_handoff::ApiRelayEpoch;
use crate::runtime::AppRuntime;

mod intent;

use intent::DashboardWindowIntent;

/// sing-box 官方面板内窗口 label（单例：已存在则聚焦复用，对齐 上游 `dashboardWindow`）。
pub(crate) const DASHBOARD_WINDOW_LABEL: &str = "singbox-dashboard";
// The preload and navigation boundary are fixed at construction. Store no raw credential.
static DASHBOARD_BINDING: tokio::sync::Mutex<Option<DashboardBinding>> =
    tokio::sync::Mutex::const_new(None);
// Native CloseRequested advances this before Tauri releases the old window label.
static DASHBOARD_CLOSE_REVISION: AtomicU64 = AtomicU64::new(0);

struct DashboardBinding {
    epoch: Arc<ApiRelayEpoch>,
    preload_digest: String,
    language: &'static str,
    close_revision: u64,
    replacement_pending: bool,
}

impl DashboardBinding {
    fn new(
        epoch: Arc<ApiRelayEpoch>,
        script: &str,
        language: &'static str,
        close_revision: u64,
    ) -> Self {
        Self {
            epoch,
            preload_digest: polaris_updater::sha256_hex(script.as_bytes()),
            language,
            close_revision,
            replacement_pending: false,
        }
    }

    fn matches_preload(&self, current: &Self) -> bool {
        Arc::ptr_eq(&self.epoch, &current.epoch) && self.preload_digest == current.preload_digest
    }

    fn allows_refresh(&self, close_revision: u64, window_is_open: bool) -> bool {
        self.close_revision == close_revision && (window_is_open || self.replacement_pending)
    }
}

pub(crate) fn observe_singbox_dashboard_close() {
    DASHBOARD_CLOSE_REVISION.fetch_add(1, Ordering::AcqRel);
}

/// 上游 `OPEN_SINGBOX_DASHBOARD`：打开 sing-box 官方面板（应用内 webview 窗，dashboard #55）。
///
/// 对齐 上游 helper-handlers `OPEN_SINGBOX_DASHBOARD`：开一个内窗口加载核 serve 的运行期
/// `http://127.0.0.1:<clash_api_port>/dashboard/`，并经 `initialization_script`（= Electron preload 等价：
/// document-start 于面板同源执行）在面板 JS 读 localStorage 前预写后端连接——**面板只读 localStorage、不读 URL
/// 参数**（上游 真机 + 面板源码实证），故必须此路径注入而非 URL query。写两个键覆盖各版本面板：
///  - `sing-box-dashboard.servers`：权威 `{servers:[{id,name,url,secret}],activeId}`；
///  - `sing-box-dashboard.server` ：旧版扁平 `{url,secret}` 迁移键。
///
/// 安全（H1）：本窗加载第三方面板代码且 localStorage 内含 clash_api secret → `on_navigation` 锁死导航边界，
/// 仅允许停留在本地 api service 源，跨源 http(s) 一律拦（防 secret 外泄）。代理未运行（端口=0）→ 不开窗。
///
/// 系统右键菜单：本窗与本仓三个前端入口同口径禁掉（第二条 `initialization_script`，见
/// [`DISABLE_CONTEXT_MENU_SCRIPT`]）。`initialization_script` 是 **push 语义**（tauri 2.11.5
/// `webview/mod.rs`：`initialization_scripts.push(..)`），两次调用都会注入，不互相覆盖。
///
/// # 为什么必须是 `async fn`（W18 同族，issue #2）
///
/// 同步 command 由 tauri-macros 的 Blocking 分支在 **WebView2 `WebResourceRequested` 回调帧内**
/// （UI 线程）执行。在这里 `build()`：runtime-wry 判定为主线程 → 内联建窗 → wry
/// `create_environment` 开嵌套消息循环（`webview2_com::wait_with_pump`）等完成回调，而 WebView2
/// 回调不可重入 ⇒ 永远等不到。表现 = 面板窗白屏、全部 IPC 卡死（主窗 ×、托盘「退出」一起失效）、
/// 只能杀进程。tauri 自己在 `WebviewWindowBuilder::new` 的 Known issues 里写明：「On Windows, this
/// function deadlocks when used in a synchronous command or event handlers … You should use `async`
/// commands」（tauri 2.11.5 `webview/webview_window.rs`）。
///
/// async command 被 spawn 到 async runtime，IPC 回调立即返回；`build()` 在工作线程上走
/// `send_user_message` 的 `PostMessageW` 分支，主线程在全新的事件循环帧里建窗 —— 与 W18 已真机
/// 验证的 `show_main_window` / `queue_overlay_build` 同一帧形态。
///
/// **不持 `State<'_, _>` 参数**：带借用参数的 async command 必须返回 `Result`，而本命令的前端契约是
/// `ApiResponse` 信封；故在体内取 `app.state::<AppRuntime>()`（先例 `tray::commands::tray_check_update`）。
///
/// 建窗点与入口线程纪律由 `src/tests/window_build_sites.rs` 的登记表守。
#[allow(
    clippy::needless_pass_by_value,
    reason = "Tauri IPC command owns its deserialized payload across the call"
)]
#[tauri::command]
pub async fn open_singbox_dashboard(app: AppHandle, locale: Option<String>) -> ApiResponse<Value> {
    reconcile_dashboard_window(
        &app,
        DashboardWindowIntent::OpenByUser {
            language: map_locale_to_dashboard_lang(locale.as_deref()),
        },
    )
    .await
}

pub(crate) fn refresh_open_singbox_dashboard(
    app: &AppHandle,
    confirmed_handoff: Option<Arc<ApiRelayEpoch>>,
) {
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        let _ = reconcile_dashboard_window(
            &app,
            DashboardWindowIntent::RefreshOpen { confirmed_handoff },
        )
        .await;
    });
}

async fn reconcile_dashboard_window(
    app: &AppHandle,
    intent: DashboardWindowIntent<ApiRelayEpoch>,
) -> ApiResponse<Value> {
    let mut active = DASHBOARD_BINDING.lock().await;
    let Some(language) = intent.language(active.as_ref().map(|b| b.language)) else {
        return ApiResponse::ok(json!({ "ok": false }));
    };
    let opening = intent.is_user_open();
    let (parsed, api_url, script, binding) = loop {
        let window = app.get_webview_window(DASHBOARD_WINDOW_LABEL);
        let close_revision = DASHBOARD_CLOSE_REVISION.load(Ordering::Acquire);
        if !opening
            && !active
                .as_ref()
                .is_some_and(|b| b.allows_refresh(close_revision, window.is_some()))
        {
            *active = None;
            return ApiResponse::ok(json!({ "ok": false }));
        }
        let Some((epoch, port, secret, enabled)) = app
            .state::<AppRuntime>()
            .proxy()
            .verified_dashboard_endpoint()
        else {
            return ApiResponse::ok(json!({ "ok": false }));
        };
        if !intent.accepts_endpoint(&epoch) {
            return ApiResponse::ok(json!({ "ok": false }));
        }
        if !enabled {
            if !opening {
                if let Some(window) = window {
                    if let Err(e) = window.destroy() {
                        return ApiResponse::err(format!("关闭旧面板窗失败：{e}"));
                    }
                }
                *active = None;
            }
            return ApiResponse::ok(json!({ "ok": false }));
        }
        let bare = format!("127.0.0.1:{port}");
        let api_url = format!("http://{bare}");
        let parsed = match format!("{api_url}/dashboard/").parse::<tauri::Url>() {
            Ok(u) => u,
            Err(e) => return ApiResponse::err(format!("面板 URL 非法：{e}")),
        };
        let script = build_dashboard_preload_script(&bare, &secret, language);
        let binding = DashboardBinding::new(epoch, &script, language, close_revision);
        let Some(win) = window else {
            break (parsed, api_url, script, binding);
        };
        if active.as_ref().is_some_and(|b| b.matches_preload(&binding)) {
            if opening {
                let _ = win.set_focus();
            }
            return ApiResponse::ok(json!({ "ok": true }));
        }
        if let Err(e) = win.destroy() {
            return ApiResponse::err(format!("关闭旧面板窗失败：{e}"));
        }
        // Keep the user's open intent if a new Core transition delays the replacement.
        if let Some(current) = active.as_mut() {
            current.replacement_pending = true;
        }
        // destroy queues the close. Wait until Tauri releases the label, then
        // recheck native CloseRequested and the current Core endpoint.
        if tokio::time::timeout(Duration::from_secs(2), async {
            while app.get_webview_window(DASHBOARD_WINDOW_LABEL).is_some() {
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
        })
        .await
        .is_err()
        {
            return ApiResponse::err("关闭旧面板窗超时");
        }
    };
    // 仅允许停留在本地 api service 源（`http://127.0.0.1:<port>/…`）；跨源 http(s) 拦下。内部 scheme 放行。
    let allowed_prefix = format!("{api_url}/");
    let navigation_app = app.clone();
    let navigation_epoch = binding.epoch.clone();
    let mut builder =
        WebviewWindowBuilder::new(app, DASHBOARD_WINDOW_LABEL, WebviewUrl::External(parsed))
            .title(crate::i18n::t(
                crate::i18n::app_lang(app),
                crate::i18n::key::NATIVE_DASHBOARD_WINDOW_TITLE,
            ))
            .inner_size(1100.0, 760.0)
            .min_inner_size(800.0, 600.0)
            // preload 等价：document-start 于面板同源预写 localStorage（读前已写）。
            .initialization_script(&script)
            // 同一条 preload 通道再挂一次系统右键菜单禁用（面板是第三方产物，改不了它的 JS）。
            .initialization_script(DISABLE_CONTEXT_MENU_SCRIPT)
            .on_navigation(move |u| {
                let scheme = u.scheme();
                if scheme == "http" || scheme == "https" {
                    u.as_str().starts_with(&allowed_prefix)
                        && navigation_app
                            .state::<AppRuntime>()
                            .proxy()
                            .dashboard_epoch_is_current(&navigation_epoch)
                } else {
                    true // tauri:/about:/data: 等内部 scheme 放行
                }
            });
    #[cfg(desktop)]
    {
        builder = builder.focused(opening);
    }
    // WebView2 启动参数（图形逃生门 `--disable-gpu`）：四个建窗点同值，唯一真值在 graphics_compat。
    // 面板加载的是外部 URL，但与主窗共用默认 data directory ⇒ 参数必须一致，否则关硬件加速后面板建不出来。
    if let Some(args) = crate::graphics_compat::webview_additional_browser_args() {
        builder = builder.additional_browser_args(args);
    }
    if !intent.allows_build_after_close(
        binding.close_revision,
        DASHBOARD_CLOSE_REVISION.load(Ordering::Acquire),
    ) {
        *active = None;
        return ApiResponse::ok(json!({ "ok": false }));
    }
    if !app
        .state::<AppRuntime>()
        .proxy()
        .dashboard_epoch_is_current(&binding.epoch)
    {
        return ApiResponse::ok(json!({ "ok": false }));
    }
    match builder.build() {
        Ok(_) => {
            *active = Some(binding);
            ApiResponse::ok(json!({ "ok": true }))
        }
        Err(e) => ApiResponse::err(format!("建面板窗失败：{e}")),
    }
}

/// Electron/系统 locale → 面板合法语言码（源码实证 `en/zh-Hans/zh-Hant/fa/ru`；前缀匹配处理 zh-CN/zh-TW/fa-IR 等）。
fn map_locale_to_dashboard_lang(locale: Option<&str>) -> &'static str {
    let l = locale.unwrap_or("").to_ascii_lowercase();
    if l.starts_with("zh-hant")
        || l.starts_with("zh-tw")
        || l.starts_with("zh-hk")
        || l.starts_with("zh-mo")
    {
        "zh-Hant"
    } else if l.starts_with("zh") {
        "zh-Hans"
    } else if l.starts_with("fa") {
        "fa"
    } else if l.starts_with("ru") {
        "ru"
    } else {
        "en"
    }
}

/// 构造面板 preload 脚本（注入 localStorage 后端连接）。payload 经 serde_json **双重序列化**嵌为 JS 字符串字面量
/// （secret 含引号/反斜杠也不破——serde 产的字符串本身即合法 JS 字面量），杜绝脚本注入。对齐 上游 `dashboard-preload.ts`。
fn build_dashboard_preload_script(bare_url: &str, secret: &str, lang: &str) -> String {
    // 单一 server（id 固定即可，面板按 activeId 选中）。
    const SERVER_ID: &str = "polaris";
    let servers_val = json!({
        "servers": [{ "id": SERVER_ID, "name": "", "url": bare_url, "secret": secret }],
        "activeId": SERVER_ID,
    });
    let legacy_val = json!({ "url": bare_url, "secret": secret });
    // localStorage 值须为 string → 先 stringify 成 JSON 字符串，再序列化成 JS 字符串字面量嵌入脚本。
    let servers_lit =
        serde_json::to_string(&servers_val.to_string()).unwrap_or_else(|_| "\"\"".into());
    let legacy_lit =
        serde_json::to_string(&legacy_val.to_string()).unwrap_or_else(|_| "\"\"".into());
    let lang_lit = serde_json::to_string(lang).unwrap_or_else(|_| "\"en\"".into());
    let origin_lit = json!(format!("http://{bare_url}"));
    format!(
        "(function(){{try{{if(window.location.origin!=={origin_lit})return;var ls=window.localStorage;if(!ls)return;\
ls.setItem('sing-box-dashboard.servers',{servers_lit});\
ls.setItem('sing-box-dashboard.server',{legacy_lit});\
if(!ls.getItem('sing-box-dashboard.language')){{ls.setItem('sing-box-dashboard.language',{lang_lit});}}\
}}catch(e){{}}}})();"
    )
}

/// 面板窗的系统右键菜单禁用脚本（document-start 注入）—— 本仓第四个 webview 入口。
///
/// 前三个（主窗 / 托盘浮层 / 更新弹窗）在前端各调一次 `disableNativeContextMenu()`
/// （`ui/src/lib/native-context-menu.ts`）。面板窗**够不到那条腿**：页面是
/// `scripts/fetch-dashboard.mjs` 拉下来的第三方产物、由核 serve，我们改不了它的 JS，
/// 只能经 `initialization_script`（= preload 等价，document-start 同源执行）从外面挂同一条监听。
///
/// 判据与 TS 侧**逐条对齐**（可编辑文本控件放行系统菜单以便粘贴 / 复制，其余一律禁）：
/// input 类型白名单、label→control 解析、disabled 不放行 / readonly 放行、contenteditable 继承。
/// 完整论证在 TS 那份头注，此处不复述。
///
/// ⚠️ 这是**跨语言的第二份实现**（TS 那份跑不到本窗里）。防漂移靠
/// `ui/src/lib/native-context-menu.test.ts` 的 parity 断言：它把两边的类型白名单抠出来比对，
/// 只改一边即转红。
const DISABLE_CONTEXT_MENU_SCRIPT: &str = "(function(){\
var T=['text','search','url','tel','email','password','number'];\
document.addEventListener('contextmenu',function(e){\
var el=e.target;\
if(el&&el.closest){\
var h=el.closest('input, textarea')||(el.closest('label')||{}).control||el;\
var g=(h.tagName||'').toUpperCase();\
if(g==='TEXTAREA'?!h.disabled:g==='INPUT'\
?(!h.disabled&&T.indexOf((h.type||'text').toLowerCase())>=0)\
:h.isContentEditable===true)return;\
}\
e.preventDefault();\
});})();";

/// sing-box 官方面板资源缓存目录名（`<config_dir>/singbox-dashboard`）。核首启时若该目录为空，从
/// `download_url` 拉 zip 解此 + 写 `.etag`；「刷新面板资源」清此目录使核下次启动重拉。对齐 上游
/// `getSingboxDashboardDir()`（`<userData>/singbox-dashboard`，utils/paths.ts）。
const SINGBOX_DASHBOARD_DIR: &str = "singbox-dashboard";

/// 清 sing-box 面板资源缓存目录（best-effort，幂等）。抽出为纯函数便于单测喂临时目录。
///
/// 对齐 上游 `clearSingboxDashboardCache`（helper-handlers.ts）：`fs.rmSync(dir, {recursive, force})`——
/// 删失败 / 目录不存在（ENOENT）均**不致命**（核启动若目录仍非空只是沿用旧资源，下次仍可重试清理），
/// 故忽略错误。
fn clear_singbox_dashboard_cache(dashboard_dir: &Path) {
    let _ = std::fs::remove_dir_all(dashboard_dir);
}

/// 上游 `REFRESH_SINGBOX_DASHBOARD`：清面板资源缓存目录（核下次启动重拉）。
///
/// 对齐 上游 helper-handlers `REFRESH_SINGBOX_DASHBOARD`：清 `<config_dir>/singbox-dashboard` → 核下次
/// 启动（或下次配置变更触发的 `switch_mode` 重启）重拉新 zip。**不在此触发重启**（保「不打断连接」语义）
/// ——UI 提示用户重连 / 下次启动生效。删目录幂等，不存在不报错。
#[allow(
    clippy::needless_pass_by_value,
    reason = "Tauri IPC command owns its deserialized payload across the call"
)]
#[tauri::command]
pub fn refresh_singbox_dashboard(state: State<'_, AppRuntime>) -> ApiResponse<Value> {
    clear_singbox_dashboard_cache(&state.config().dir().join(SINGBOX_DASHBOARD_DIR));
    ApiResponse::ok(json!({ "ok": true }))
}

/// 上游 `GET_SINGBOX_DASHBOARD_CONNECTION`：取面板连接信息（URL + secret）。
#[allow(
    clippy::needless_pass_by_value,
    reason = "Tauri IPC command owns its deserialized payload across the call"
)]
#[tauri::command]
pub fn get_singbox_dashboard_connection(state: State<'_, AppRuntime>) -> ApiResponse<Value> {
    ApiResponse::ok(state.proxy().dashboard_connection())
}

#[cfg(test)]
mod tests;
