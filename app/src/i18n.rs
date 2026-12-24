//! Shared native strings for menus, system dialogs and notifications.
//!
//! Both Slint and the OS can need text before a window exists. Embed the same
//! five language catalogs and resolve a missing key via English, then its name.
//! Keep diagnostic details in logs, and map errors to localized messages here.

use std::collections::HashMap;
use std::sync::LazyLock;

use serde_json::Value;

// ────────────────────────────────────────────────────────────────────────────
// 语言
// ────────────────────────────────────────────────────────────────────────────

/// Supported languages for Slint and native controls.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash)]
pub enum Lang {
    ZhCN,
    ZhTW,
    EnUS,
    Ru,
    Fa,
}

pub const SUPPORTED: [Lang; 5] = [Lang::ZhCN, Lang::ZhTW, Lang::EnUS, Lang::Ru, Lang::Fa];

/// 回落语言。= 前端 `DEFAULT_LANGUAGE`（理由见模块文档「回落链」一节）。
pub const DEFAULT: Lang = Lang::EnUS;

impl Lang {
    /// i18n 资源键（= locale 文件名，= `config.language` 的取值）。
    #[must_use]
    pub const fn code(self) -> &'static str {
        match self {
            Lang::ZhCN => "zh-CN",
            Lang::ZhTW => "zh-TW",
            Lang::EnUS => "en-US",
            Lang::Ru => "ru",
            Lang::Fa => "fa",
        }
    }

    /// 该语种的 aux 分区 JSON 原文（编译期嵌入，理由见模块文档）。
    ///
    /// 路径写死而不是 `concat!` 拼 —— `include_str!` 的实参必须是字面量才能让 rustc 把它
    /// 记进 dep-info（改 JSON 才会重编）。
    const fn catalog_json(self) -> &'static str {
        match self {
            Lang::ZhCN => include_str!("../../ui/src/i18n/locales/auxiliary/zh-CN.json"),
            Lang::ZhTW => include_str!("../../ui/src/i18n/locales/auxiliary/zh-TW.json"),
            Lang::EnUS => include_str!("../../ui/src/i18n/locales/auxiliary/en-US.json"),
            Lang::Ru => include_str!("../../ui/src/i18n/locales/auxiliary/ru.json"),
            Lang::Fa => include_str!("../../ui/src/i18n/locales/auxiliary/fa.json"),
        }
    }
}

/// Normalize the Persian locale saved by earlier releases.
fn migrate_code(code: &str) -> &str {
    if code == "fa-IR" {
        "fa"
    } else {
        code
    }
}

/// Resolve BCP 47 language tags, distinguishing Traditional Chinese by script or region.
fn match_supported(raw: &str) -> Option<Lang> {
    let l = raw.trim().to_ascii_lowercase();
    if l.is_empty() {
        return None;
    }
    let mut segs = l.split(['-', '_']);
    let primary = segs.next().unwrap_or_default();
    match primary {
        "zh" => {
            let hant =
                l.contains("hant") || l.split(['-', '_']).any(|s| matches!(s, "tw" | "hk" | "mo"));
            Some(if hant { Lang::ZhTW } else { Lang::ZhCN })
        }
        "fa" => Some(Lang::Fa),
        "ru" => Some(Lang::Ru),
        "en" => Some(Lang::EnUS),
        _ => None,
    }
}

/// Resolve the effective application language.
///
/// - `choice` 为 `auto` / 空 / **不在受支持集合里**（含 `de-DE`、大小写不符的 `ZH-CN`）→ 按系统偏好解析；
/// - `choice` 是受支持的具体码（`fa-IR` 先迁移成 `fa`）→ 用它。
///
/// ⚠️ 与旧 `resolve_tray_lang` 的**行为差异**（刻意）：旧实现把「显式的非中文码」一律判英文
/// （`de-DE` → En），新实现按前端口径回落系统偏好（德语系统 + `de-DE` 选择 → 系统里若有俄语
/// 就取俄语）。分叉的那一版没有理由，只是二态解析的副产物。
#[cfg(test)]
#[must_use]
pub fn resolve_effective(choice: &str, system: &[String]) -> Lang {
    UiLanguageChoice::from_saved(choice).resolve(system)
}

/// A renderer-neutral projection of the user's saved language setting.
/// Unknown codes are automatic selection, never an explicit English choice.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(crate) struct UiLanguageChoice(Option<Lang>);

impl UiLanguageChoice {
    pub(crate) fn from_saved(choice: &str) -> Self {
        let code = migrate_code(choice.trim());
        Self(SUPPORTED.into_iter().find(|lang| lang.code() == code))
    }

    pub(crate) fn from_config(config: &Value) -> Self {
        Self::from_saved(
            config
                .get("language")
                .and_then(Value::as_str)
                .unwrap_or_default(),
        )
    }

    pub(crate) fn explicit(self) -> Option<Lang> {
        self.0
    }

    /// Respect the first supported OS language, including secondary preferences.
    pub(crate) fn resolve(self, system: impl IntoIterator<Item = impl AsRef<str>>) -> Lang {
        self.explicit().unwrap_or_else(|| {
            system
                .into_iter()
                .find_map(|tag| match_supported(tag.as_ref()))
                .unwrap_or(DEFAULT)
        })
    }
}

/// The Mac's preferred languages, independent of the app's launch-time AppleLanguages override.
#[cfg(target_os = "macos")]
fn mac_system_languages() -> &'static [String] {
    use objc2_foundation::{NSArray, NSGlobalDomain, NSString, NSUserDefaults};

    static LANGUAGES: LazyLock<Vec<String>> = LazyLock::new(|| {
        // SAFETY: NSGlobalDomain is Foundation's immutable preference domain name.
        let domain = NSUserDefaults::standardUserDefaults()
            .persistentDomainForName(unsafe { NSGlobalDomain });
        domain
            .and_then(|domain| domain.objectForKey(&NSString::from_str("AppleLanguages")))
            .and_then(|value| value.downcast::<NSArray>().ok())
            .into_iter()
            .flat_map(|list| list.to_vec())
            .filter_map(|value| value.downcast::<NSString>().ok())
            .map(|value| value.to_string())
            .collect()
    });
    &LANGUAGES
}

#[cfg(target_os = "macos")]
pub(crate) fn mac_system_lang() -> Lang {
    UiLanguageChoice::default().resolve(mac_system_languages())
}

/// Resolve the current language from the same runtime and platform preference.
#[must_use]
pub(crate) fn runtime_lang(runtime: Option<&crate::runtime::AppRuntime>) -> Lang {
    config_lang(runtime.map(crate::runtime::AppRuntime::config))
}

pub(crate) fn config_lang(config: Option<&crate::runtime::config::ConfigManager>) -> Lang {
    let choice = config
        .and_then(|config| {
            config
                .with_shell_preferences(|saved| {
                    UiLanguageChoice::from_saved(saved.language.unwrap_or_default())
                })
                .ok()
        })
        .unwrap_or_default();
    resolve_host_language(choice)
}

/// Share the existing locale migration and OS preference order with native UI hosts.
pub(crate) fn resolve_host_language(choice: UiLanguageChoice) -> Lang {
    if let Some(explicit) = choice.explicit() {
        return explicit;
    }
    #[cfg(target_os = "android")]
    if let Some(current) = crate::android_ui::system_language() {
        return current;
    }
    #[cfg(target_os = "macos")]
    {
        let system = mac_system_languages();
        if !system.is_empty() {
            return choice.resolve(system);
        }
    }
    choice.resolve(sys_locale::get_locales())
}

// ────────────────────────────────────────────────────────────────────────────
// 文案表
// ────────────────────────────────────────────────────────────────────────────

/// 一个语种的扁平文案表（`"tray.connect"` → 译文）。
type Catalog = HashMap<String, String>;

/// 把 aux JSON（两层：命名空间 → 键 → 串）压成扁平表。
///
/// **解析失败即 panic，不回落空表**：入参是 `include_str!` 嵌进来的**编译期常量**，不是用户
/// 可写的运行期文件 —— 它坏掉是我们自己提交了破 JSON，不是用户输入异常。回落空表的后果是
/// 每一条文案都退化成裸键名（`native.allFiles` 显在对话框标题上），比早失败更糟且更难归因。
/// 这与 `app_language.rs` 「读 config.json 绝不 panic」并不矛盾：那边读的是**用户可写的磁盘文件**。
/// 本函数被下方键覆盖门对五个语种各跑一遍，破 JSON 进不了 CI。
fn flatten(json: &str, lang: Lang) -> Catalog {
    let root: Value = serde_json::from_str(json)
        .unwrap_or_else(|e| panic!("locale {} 不是合法 JSON：{e}", lang.code()));
    let obj = root
        .as_object()
        .unwrap_or_else(|| panic!("locale {} 顶层不是对象", lang.code()));
    let mut out = Catalog::new();
    for (ns, sub) in obj {
        let leaves = sub
            .as_object()
            .unwrap_or_else(|| panic!("locale {}：命名空间 {ns} 不是对象", lang.code()));
        for (k, v) in leaves {
            let s = v
                .as_str()
                .unwrap_or_else(|| panic!("locale {}：{ns}.{k} 不是字符串", lang.code()));
            out.insert(format!("{ns}.{k}"), s.to_owned());
        }
    }
    out
}

/// 五份文案表（首次取用时解析一次）。
static CATALOGS: LazyLock<HashMap<&'static str, Catalog>> = LazyLock::new(|| {
    SUPPORTED
        .into_iter()
        .map(|l| (l.code(), flatten(l.catalog_json(), l)))
        .collect()
});

/// 取某语种的文案表。语种恒在表内（由 [`SUPPORTED`] 构造），故 `expect` 不可达。
fn catalog(lang: Lang) -> &'static Catalog {
    CATALOGS
        .get(lang.code())
        .expect("CATALOGS 由 SUPPORTED 构造，不可能缺项")
}

/// 取文案。回落链 `lang → en-US → 键名`（理由见模块文档「回落链」一节）。
///
/// `key` 用 [`key`] 模块里的常量，别写裸串 —— 键覆盖门只认那个模块里声明的常量。
#[must_use]
pub fn t(lang: Lang, key: &str) -> String {
    catalog(lang)
        .get(key)
        .or_else(|| catalog(DEFAULT).get(key))
        .cloned()
        .unwrap_or_else(|| key.to_owned())
}

// ────────────────────────────────────────────────────────────────────────────
// 键
// ────────────────────────────────────────────────────────────────────────────

/// Keys shared by the system tray, native dialogs and other OS integrations.
pub mod key {
    #[cfg(windows)]
    pub const NATIVE_SESSION_PROXY_PENDING: &str = "native.sessionProxyPending";
    #[cfg(windows)]
    pub const NATIVE_SESSION_CANCELLED: &str = "native.sessionCancelled";
    #[cfg(windows)]
    pub const NATIVE_SESSION_CANCEL_FAILED: &str = "native.sessionCancelFailed";
    #[cfg(target_os = "macos")]
    pub const NATIVE_EXIT_BLOCKED: &str = "native.exitBlocked";
    #[cfg(any(desktop, test))]
    /// 节点/出口子菜单标题。
    pub const TRAY_NODES: &str = "tray.nodes";
    #[cfg(any(desktop, target_os = "android"))]
    pub const NATIVE_INTERFACE_FAILED: &str = "native.fatalPageTitle";
    #[cfg(desktop)]
    pub use desktop::*;

    #[cfg(desktop)]
    mod desktop {
        #[cfg(target_os = "macos")]
        pub const NATIVE_APP_MENU_ABOUT: &str = "native.appMenuAbout";
        #[cfg(target_os = "macos")]
        pub const NATIVE_APP_MENU_SERVICES: &str = "native.appMenuServices";
        #[cfg(target_os = "macos")]
        pub const NATIVE_APP_MENU_HIDE: &str = "native.appMenuHide";
        #[cfg(target_os = "macos")]
        pub const NATIVE_APP_MENU_HIDE_OTHERS: &str = "native.appMenuHideOthers";
        #[cfg(target_os = "macos")]
        pub const NATIVE_APP_MENU_SHOW_ALL: &str = "native.appMenuShowAll";

        pub const NATIVE_TRANSFER_PERMISSION: &str = "native.transferPermission";
        pub const NATIVE_TRANSFER_AS_USER: &str = "native.transferAsUser";
        pub const NATIVE_TRANSFER_CONFLICT: &str = "native.transferConflict";
        pub const NATIVE_TRANSFER_TAKEOVER: &str = "native.transferTakeover";
        pub const NATIVE_TRANSFER_FAILED: &str = "native.transferFailed";
        pub const NATIVE_SHOW_PREVIOUS: &str = "native.showPrevious";
        #[cfg(target_os = "macos")]
        pub const NATIVE_FILE_MENU_TITLE: &str = "native.fileMenuTitle";
        #[cfg(target_os = "macos")]
        pub const NATIVE_CLOSE_WINDOW: &str = "native.closeWindow";
        /// macOS 应用菜单栏的「编辑」标题。
        #[cfg(target_os = "macos")]
        pub const NATIVE_EDIT_MENU_TITLE: &str = "native.editMenuTitle";
        #[cfg(target_os = "macos")]
        pub const NATIVE_EDIT_UNDO: &str = "native.editUndo";
        #[cfg(target_os = "macos")]
        pub const NATIVE_EDIT_REDO: &str = "native.editRedo";
        #[cfg(target_os = "macos")]
        pub const NATIVE_EDIT_CUT: &str = "native.editCut";
        #[cfg(target_os = "macos")]
        pub const NATIVE_EDIT_COPY: &str = "native.editCopy";
        #[cfg(target_os = "macos")]
        pub const NATIVE_EDIT_PASTE: &str = "native.editPaste";
        #[cfg(target_os = "macos")]
        pub const NATIVE_EDIT_SELECT_ALL: &str = "native.editSelectAll";

        // ── 托盘原生菜单（与浮层共用）──
        #[cfg(target_os = "linux")]
        pub const TRAY_QUICK_CONTROLS: &str = "tray.quickControls";
        /// 「连接代理」。
        pub const TRAY_CONNECT: &str = "tray.connect";
        /// 「断开代理」。
        pub const TRAY_DISCONNECT: &str = "tray.disconnect";
        /// 「取消启动」。
        pub const TRAY_CANCEL_STARTUP: &str = "tray.cancelStartup";
        pub const TRAY_MANAGE_IN_MAIN: &str = "tray.manageInMain";
        /// 自建节点分组。
        pub const TRAY_GROUP_MANUAL: &str = "tray.groupManual";
        /// 组网节点分组。
        pub const TRAY_GROUP_MESH: &str = "tray.groupMesh";
        /// 阻断出口。
        pub const TRAY_BLOCKED: &str = "tray.blocked";
        /// 直连模式下无效。
        pub const TRAY_NO_EFFECT_IN_DIRECT: &str = "tray.noEffectInDirect";
        pub const TRAY_SWITCH_PENDING: &str = "tray.switchPending";
        pub const TRAY_SWITCH_UNCONFIRMED: &str = "tray.switchUnconfirmed";
        pub const TRAY_SWITCH_REQUIRES_APPLY: &str = "tray.switchRequiresApply";
        /// 接管方式子菜单标题。
        pub const TRAY_GROUP_TAKEOVER: &str = "tray.groupTakeover";
        /// 分流策略子菜单标题。
        pub const TRAY_GROUP_MODE: &str = "tray.groupMode";
        /// 「打开设置」。
        pub const TRAY_OPEN_SETTINGS: &str = "tray.openSettings";
        /// 「检查更新」。
        pub const TRAY_CHECK_UPDATE: &str = "tray.checkUpdate";
        /// 「测速」。
        pub const TRAY_SPEEDTEST: &str = "tray.speedtest";
        /// 「停止测速」：批量手动测速进行中替换上一项。
        pub const TRAY_STOP_SPEEDTEST: &str = "tray.stopSpeedtest";
        /// 「立即锁定」。
        pub const TRAY_LOCK_NOW: &str = "tray.lockNow";
        /// 「进入轻量模式」。
        pub const TRAY_LIGHTWEIGHT: &str = "tray.lightweight";
        /// 托盘动作失败模板。
        pub const TRAY_ACTION_FAILED: &str = "tray.actionFailed";
        /// 「打开主窗口」。
        pub const TRAY_OPEN_MAIN: &str = "tray.openMain";
        /// 「退出 Polaris」（托盘菜单 + 应用菜单 ⌘Q 共用）。
        pub const TRAY_QUIT: &str = "tray.quit";

        // ── 接管方式三档（`config.proxyModeType` 值域）──
        /// 系统代理。
        pub const TRAY_TAKEOVER_SYSTEM_PROXY: &str = "tray.takeoverSystemProxy";
        /// TUN 模式。
        pub const TRAY_TAKEOVER_TUN: &str = "tray.takeoverTun";
        /// 仅本机。
        pub const TRAY_TAKEOVER_MANUAL: &str = "tray.takeoverManual";

        // ── 分流策略三档（`config.proxyMode` 值域）──
        /// 智能分流。
        pub const TRAY_MODE_SMART: &str = "tray.modeSmart";
        /// 全局。
        pub const TRAY_MODE_GLOBAL: &str = "tray.modeGlobal";
        /// 直连。
        pub const TRAY_MODE_DIRECT: &str = "tray.modeDirect";

        // ── tooltip 四态 ──
        /// 已连接。
        pub const TRAY_STATUS_CONNECTED: &str = "tray.statusConnected";
        pub const TRAY_STATUS_PROXY_INACTIVE: &str = "tray.statusProxyInactive";
        /// 连接中。
        pub const TRAY_STATUS_CONNECTING: &str = "tray.statusConnecting";
        /// 连接异常。
        pub const TRAY_STATUS_ERROR: &str = "tray.statusError";
        /// 未连接。
        pub const TRAY_STATUS_DISCONNECTED: &str = "tray.statusDisconnected";

        // ── 托盘检查更新结果 ──
        /// 已是最新版本。
        pub const TRAY_NO_UPDATE_AVAILABLE: &str = "tray.noUpdateAvailable";

        pub const NATIVE_UPDATE_NOTIFY_TITLE: &str = "native.updateNotifyTitle";
        /// Linux 原生托盘测速完成后的系统通知正文。
        pub const NATIVE_SPEED_TEST_COMPLETE: &str = "native.speedTestComplete";
        pub const NATIVE_SPEED_TEST_FAILURE_COUNTS: &str = "native.speedTestFailureCounts";
        pub const NATIVE_SPEED_TEST_INTERRUPTED: &str = "native.speedTestInterrupted";
        pub const NATIVE_SPEED_TEST_NO_MEASUREMENTS: &str = "native.speedTestNoMeasurements";
        pub const NATIVE_SPEED_TEST_CORE_STARTING: &str = "native.speedTestCoreStarting";
        /// Linux 原生托盘切换出口被拒绝后的系统通知正文。
        pub const NATIVE_SWITCH_REJECTED: &str = "native.switchRejected";

        /// 原生通知复用更新弹窗的完整失败短句，浮层保留紧凑徽标。
        pub const TRAY_UPDATE_CHECK_FAILED: &str = "updatePopup.errRecheckFailed";

        // ── 托盘「检查更新」的系统通知 ──
        /// 通知标题。
        pub const NATIVE_DASHBOARD_WINDOW_TITLE: &str = "native.dashboardWindowTitle";
        /// `hasUpdate` 为真却缺 version（后端契约破损）。
        pub const NATIVE_UPDATE_INFO_INCOMPLETE: &str = "native.updateInfoIncomplete";
        /// 提醒窗弹不出来。
        pub const NATIVE_UPDATE_POPUP_FAILED: &str = "native.updatePopupFailed";

        /// 归档旧版无界核日志：保存框标题。
        pub const NATIVE_LEGACY_LOG_ARCHIVE_TITLE: &str = "native.legacyLogArchiveTitle";
        /// `.log` 过滤器显示名。
        pub const NATIVE_LOG_FILE_TYPE: &str = "native.logFileType";
        /// 本地导入配置：打开框标题。
        pub const NATIVE_CONFIG_PICK_TITLE: &str = "native.configPickTitle";
        /// 配置文件过滤器显示名。
        pub const NATIVE_CONFIG_FILE_TYPE: &str = "native.configFileType";
        /// 「所有文件」过滤器显示名。
        pub const NATIVE_ALL_FILES: &str = "native.allFiles";
        /// Taildrop 取件：保存框标题。
        pub const NATIVE_TAILDROP_SAVE_TITLE: &str = "native.taildropSaveTitle";
        /// Taildrop 发件：多文件选择框标题。
        pub const NATIVE_TAILDROP_SEND_TITLE: &str = "native.taildropSendTitle";

        // ── 提权引导消息框 ──
        /// 未装 helper：标题。
        pub const NATIVE_HELPER_INSTALL_TITLE: &str = "native.helperInstallTitle";
        /// 未装 helper：正文。
        pub const NATIVE_HELPER_INSTALL_BODY: &str = "native.helperInstallBody";
        /// 未装 helper：确认按钮。
        pub const NATIVE_HELPER_INSTALL_CONFIRM: &str = "native.helperInstallConfirm";
        /// 兼容助手已在位，仅安装当前选定内核。
        /// 已装但不可用：标题。
        pub const NATIVE_HELPER_REPAIR_TITLE: &str = "native.helperRepairTitle";
        /// 已装但不可用：正文。
        pub const NATIVE_HELPER_REPAIR_BODY: &str = "native.helperRepairBody";
        /// 已装但不可用：确认按钮。
        pub const NATIVE_HELPER_REPAIR_CONFIRM: &str = "native.helperRepairConfirm";
        /// 已装但**可升级**：标题（温和提示腿，不阻断起核）。
        pub const NATIVE_HELPER_UPGRADE_TITLE: &str = "native.helperUpgradeTitle";
        /// 已装但可升级：正文。
        pub const NATIVE_HELPER_UPGRADE_BODY: &str = "native.helperUpgradeBody";
        /// 已装但可升级：确认按钮（升级并继续）。
        pub const NATIVE_HELPER_UPGRADE_CONFIRM: &str = "native.helperUpgradeConfirm";
        /// 已装但可升级：取消按钮。**不是「取消」而是「直接继续」**——本腿不阻断起核，
        /// 写「取消」会让用户以为点了就不连接了，按钮文案必须与真实后果一致。
        pub const NATIVE_HELPER_UPGRADE_SKIP: &str = "native.helperUpgradeSkip";
    }

    #[cfg(any(desktop, test))]
    pub use uninstall::*;

    #[cfg(any(desktop, test))]
    mod uninstall {
        pub const UNINSTALL_HALT_CORE: &str = "native.uninstallHaltCore";
        pub const UNINSTALL_HALT_STARTUP: &str = "native.uninstallHaltStartup";
        pub const UNINSTALL_HALT_HELPER: &str = "native.uninstallHaltHelper";
        pub const UNINSTALL_HALT_CONFIG: &str = "native.uninstallHaltConfig";
        pub const UNINSTALL_HALT_CACHE: &str = "native.uninstallHaltCache";
        pub const UNINSTALL_HALT_PREFS: &str = "native.uninstallHaltPrefs";
        pub const UNINSTALL_HALT_APP: &str = "native.uninstallHaltApp";
        pub const UNINSTALL_NO_CORE: &str = "native.uninstallNoCore";
        pub const UNINSTALL_STOPPED: &str = "native.uninstallStopped";
        pub const UNINSTALL_STOP_ERROR: &str = "native.uninstallStopError";
        #[cfg(desktop)]
        pub const UNINSTALL_EXIT_READY: &str = "native.uninstallExitReady";
        #[cfg(desktop)]
        pub const UNINSTALL_RETRY: &str = "native.uninstallRetry";
        pub const UNINSTALL_PATH_RELATIVE: &str = "native.uninstallPathRelative";
        pub const UNINSTALL_PATH_FOREIGN: &str = "native.uninstallPathForeign";
        pub const UNINSTALL_PATH_SHALLOW: &str = "native.uninstallPathShallow";
        pub const UNINSTALL_MISSING: &str = "native.uninstallMissing";
        pub const UNINSTALL_SYMLINK: &str = "native.uninstallSymlink";
        pub const UNINSTALL_PATH_KIND: &str = "native.uninstallPathKind";
        pub const UNINSTALL_PREFS_EMPTY: &str = "native.uninstallPrefsEmpty";
        pub const UNINSTALL_PREFS_GLOBAL: &str = "native.uninstallPrefsGlobal";
        pub const UNINSTALL_PREFS_INVALID: &str = "native.uninstallPrefsInvalid";
        pub const UNINSTALL_MAC_FILE: &str = "native.uninstallMacFile";
        pub const UNINSTALL_LINUX_PACKAGE: &str = "native.uninstallLinuxPackage";
        pub const UNINSTALL_LINUX_MANUAL: &str = "native.uninstallLinuxManual";
        pub const UNINSTALL_WINDOWS_APPS: &str = "native.uninstallWindowsApps";
        pub const UNINSTALL_NO_UNINSTALLER: &str = "native.uninstallNoUninstaller";
        pub const UNINSTALL_MANUAL: &str = "native.uninstallManual";
        pub const UNINSTALL_DELETED: &str = "native.uninstallDeleted";
        pub const UNINSTALL_DELETE_ERROR: &str = "native.uninstallDeleteError";
        pub const UNINSTALL_LAUNCHED: &str = "native.uninstallLaunched";
        pub const UNINSTALL_LAUNCH_ERROR: &str = "native.uninstallLaunchError";
        pub const UNINSTALL_STOP_ORDER: &str = "native.uninstallStopOrder";
        #[cfg(target_os = "macos")]
        pub const UNINSTALL_PREFS_CLEARED: &str = "native.uninstallPrefsCleared";
        #[cfg(target_os = "macos")]
        pub const UNINSTALL_PREFS_NO_FILE: &str = "native.uninstallPrefsNoFile";
        #[cfg(not(target_os = "macos"))]
        pub const UNINSTALL_NO_PREFS: &str = "native.uninstallNoPrefs";
        pub const UNINSTALL_STARTUP_OFF: &str = "native.uninstallStartupOff";
        pub const UNINSTALL_STARTUP_UNKNOWN: &str = "native.uninstallStartupUnknown";
        pub const UNINSTALL_STARTUP_DISABLED: &str = "native.uninstallStartupDisabled";
        pub const UNINSTALL_STARTUP_ERROR: &str = "native.uninstallStartupError";
        pub const UNINSTALL_NO_CACHE: &str = "native.uninstallNoCache";
        pub const UNINSTALL_UNSUPPORTED_HELPER: &str = "native.uninstallUnsupportedHelper";
        pub const UNINSTALL_NO_HELPER: &str = "native.uninstallNoHelper";
        pub const UNINSTALL_HELPER_REMOVED: &str = "native.uninstallHelperRemoved";
        pub const UNINSTALL_DATA_KEPT: &str = "native.uninstallDataKept";
        pub const UNINSTALL_HELPER_ERROR: &str = "native.uninstallHelperError";
    }

    pub const NATIVE_IMPORT_IGNORED_FIELDS: &str = "native.importIgnoredFields";
    pub const NATIVE_IMPORT_UNSUPPORTED_OUTBOUND: &str = "native.importUnsupportedOutbound";
    pub const NATIVE_IMPORT_UNSUPPORTED_TRANSPORT: &str = "native.importUnsupportedTransport";
    pub const NATIVE_IMPORT_INVALID_OUTBOUND: &str = "native.importInvalidOutbound";
    pub const NATIVE_IMPORT_UNSUPPORTED_ENDPOINT: &str = "native.importUnsupportedEndpoint";
    pub const NATIVE_IMPORT_WIRE_GUARD_PEERS: &str = "native.importWireGuardPeers";
    pub const NATIVE_IMPORT_OPEN_VPN_REMOTES: &str = "native.importOpenVpnRemotes";
    pub const NATIVE_IMPORT_WIRE_GUARD_FIELDS: &str = "native.importWireGuardFields";
    pub const NATIVE_IMPORT_MASQUE_SETTINGS: &str = "native.importMasqueSettings";
    pub const NATIVE_IMPORT_VPN_SETTINGS: &str = "native.importVpnSettings";
    pub const NATIVE_IMPORT_TAILSCALE_INTERFACE: &str = "native.importTailscaleInterface";
    pub const NATIVE_IMPORT_TAILSCALE_PATH: &str = "native.importTailscalePath";
    pub const NATIVE_IMPORT_TAILSCALE_FIELD: &str = "native.importTailscaleField";
    pub const NATIVE_IMPORT_TAILSCALE_UDP: &str = "native.importTailscaleUdp";
    pub const NATIVE_IMPORT_TAILSCALE_PORT: &str = "native.importTailscalePort";
    pub const NATIVE_IMPORT_TAILSCALE_SSH: &str = "native.importTailscaleSsh";
    pub const NATIVE_IMPORT_TAILSCALE_EXIT: &str = "native.importTailscaleExit";
    pub const NATIVE_IMPORT_TAILSCALE_DUPLICATE: &str = "native.importTailscaleDuplicate";
    pub const NATIVE_IMPORT_NAIVE_TRUST: &str = "native.importNaiveTrust";
    pub const NATIVE_IMPORT_NAIVE_INLINE_CA: &str = "native.importNaiveInlineCa";
    pub const NATIVE_IMPORT_INVALID_PIN: &str = "native.importInvalidPin";
    pub const NATIVE_IMPORT_TRANSPORT_IGNORED: &str = "native.importTransportIgnored";
    pub const NATIVE_IMPORT_VISION_TRANSPORT: &str = "native.importVisionTransport";
    pub const NATIVE_IMPORT_INVALID_DETOUR: &str = "native.importInvalidDetour";
    pub const NATIVE_IMPORT_CUSTOM_DETOUR: &str = "native.importCustomDetour";
    pub const NATIVE_IMPORT_DETOUR_REJECTED: &str = "native.importDetourRejected";
    pub const NATIVE_IMPORT_CLASH_MASQUE: &str = "native.importClashMasque";
    pub const NATIVE_IMPORT_CLASH_SKIPPED: &str = "native.importClashSkipped";
    pub const NATIVE_IMPORT_CLASH_FAILED: &str = "native.importClashFailed";
    pub const NATIVE_IMPORT_XRAY_UNSUPPORTED: &str = "native.importXrayUnsupported";
    pub const NATIVE_IMPORT_XRAY_HEADERS: &str = "native.importXrayHeaders";
    pub const NATIVE_IMPORT_XRAY_NETWORK: &str = "native.importXrayNetwork";
    pub const NATIVE_IMPORT_INVALID_LINK: &str = "native.importInvalidLink";
    pub const NATIVE_IMPORT_IGNORED_OBFS: &str = "native.importIgnoredObfs";
    pub const NATIVE_IMPORT_INVALID_SHADOW_TLS: &str = "native.importInvalidShadowTls";
    pub const NATIVE_IMPORT_CERT_PIN: &str = "native.importCertPin";
    pub const NATIVE_IMPORT_EMPTY: &str = "native.importEmpty";
    pub const NATIVE_IMPORT_LARGE: &str = "native.importTooLarge";
    pub const NATIVE_IMPORT_TIMEOUT: &str = "native.importTimedOut";

    #[cfg(desktop)]
    pub const NATIVE_BACKUP_EXPORT_TITLE: &str = "native.backupExportTitle";
    /// 导入配置备份：打开框标题。
    #[cfg(desktop)]
    pub const NATIVE_BACKUP_IMPORT_TITLE: &str = "native.backupImportTitle";
    /// `.polaris-backup` 过滤器显示名。
    #[cfg(desktop)]
    pub const NATIVE_BACKUP_FILE_TYPE: &str = "native.backupFileType";
    /// `.json` 过滤器显示名。
    #[cfg(desktop)]
    pub const NATIVE_JSON_FILE_TYPE: &str = "native.jsonFileType";
    /// 导出诊断报告：保存框标题。
    #[cfg(desktop)]
    pub const NATIVE_DIAGNOSTIC_EXPORT_TITLE: &str = "native.diagnosticExportTitle";
    /// 导出日志：保存框标题。
    #[cfg(desktop)]
    pub const NATIVE_LOGS_EXPORT_TITLE: &str = "native.logsExportTitle";
    /// 取消按钮。
    #[cfg(any(desktop, test))]
    pub const NATIVE_CANCEL: &str = "native.cancel";

    /// 兜底错误串。
    pub const NATIVE_UNKNOWN_ERROR: &str = "native.unknownError";
    /// 无渲染端参与的起核入口发现主窗仍有未保存草稿。
    pub const NATIVE_UNSAVED_CONFIG_CHANGES: &str = "native.unsavedConfigChanges";
}

#[cfg(test)]
mod tests;
