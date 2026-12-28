//! 更新运行时：把 `polaris-updater` 纯逻辑 crate 装配为持有真实 I/O 的运行时实例。
//!
//! 装配内容：
//!  - **随包内核版本**：与 HTTP UA 共用所选构建身份；发布选择仅用于补丁集标识。
//!  - **现役内核版本**：[`UpdaterRuntime::read_core_version_line`] 在探测失败时返回空串。
//!  - **应用更新状态持久化**（`update-state.json`，原子写 tmp+rename）。
//!  - **mini 更新弹窗会话**（`updater::popup::PopupSession` + Slint 原生窗口）。
//!
//! 内核本身不在这里更新：应用只从安装包解析内核，应用内没有更换内核的入口。
//!
//! # 核二进制路径
//!
//! 解析的单一真值是 [`crate::runtime::proxy::resolve_core_binary`]，本模块不复制第二份，经
//! [`UpdaterRuntime::with_core_binary`] 由 `lib.rs` 启动期注入。未注入时版本读取如实返回空串，
//! 不猜、不谎报。

#[cfg(any(desktop, test))]
use crate::runtime::core_version_probe::CoreVersionProbe;
#[cfg(any(desktop, target_os = "android", test))]
use std::{
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};

#[cfg(desktop)]
use polaris_updater::popup::action::AcceptedPopupAction;
#[cfg(any(desktop, test))]
use polaris_updater::popup::{
    action::{
        admit_popup_action, PopupActionInput, PopupActionReceipt, PopupActionRejection,
        PopupOperationReceipt,
    },
    projection::PopupAutoClose,
    PopupAction, RuntimePopupSession, UpdatePopupState,
};
#[cfg(any(desktop, target_os = "android", test))]
use polaris_updater::progress::ProgressFeed;
#[cfg(desktop)]
use polaris_updater::PopupPhase;
#[cfg(any(desktop, target_os = "android", test))]
use serde::{Deserialize, Serialize};

#[cfg(any(desktop, target_os = "android", test))]
pub(crate) mod custody;
#[cfg(any(desktop, target_os = "android", test))]
use custody::UpdateCustody;

#[cfg(any(desktop, test))]
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum PassivePopupDismissal {
    Dismissed,
    Rejected(PopupActionRejection),
}

/// Result of admitting a stamped intent on the existing popup owner. Only
/// an Update/Retry that owns the progress publication can carry a recheck.
#[cfg(desktop)]
pub(crate) enum PreparedPopupIntent<T> {
    Passive(Result<PassivePopupDismissal, String>),
    Rejected(PopupActionRejection),
    ViewLog(AcceptedPopupAction),
    Skip(AcceptedPopupAction, PopupActionReceipt),
    Rechecked(AcceptedPopupAction, PopupOperationReceipt, T),
    ManualDownload(AcceptedPopupAction),
}

/// `core-manifest.json` 的编译期嵌入。
///
/// 清单是**构建期生成**的常量（随包内核的版本与来源），故编译期嵌入语义正确，
/// 且免去运行期 resource 路径解析的一整类失败。
#[cfg(any(desktop, test))]
const CORE_MANIFEST_JSON: &str = include_str!("../../core-manifest.json");

/// Selected bundled build identity, shared with default HTTP UA. No process probe.
fn bundled_core_version() -> String {
    crate::runtime::core_version::selected_bundled_version().to_owned()
}

/// **桌面**补丁集标识：已编译发布合同的 `sourceTree`。选择无效时返回 `None`。
/// 移动端（Android、iOS）的内核不来自这份桌面合同，恒 `None`。
#[cfg(any(desktop, test))]
fn bundled_core_patch_set_from_manifest(raw: &str, mobile: bool) -> Option<String> {
    if mobile {
        return None;
    }
    let manifest = serde_json::from_str::<serde_json::Value>(raw).ok()?;
    polaris_updater::core_release::desktop_release_identity(manifest.get("desktopRelease")?)
        .map(|(_, tree)| tree)
}

/// 持久化的更新状态（`<config_dir>/update-state.json`）。
///
/// 旧版本在同一文件里还写过内核自动更新的字段（暂存记录、跨带提示、版本变更通知）；读取时
/// 它们被忽略，下一次写回即从盘上消失。
#[cfg(any(desktop, target_os = "android", test))]
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct UpdateStateFile {
    /// 用户「跳过此版本」的 App 版本号（= 上游 `UPDATE_SKIP`）。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub skipped_version: Option<String>,
    /// Windows 便携版：应用为了让用户手动覆盖而退出时留下的那两个位置。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pending_portable_update: Option<PendingPortableUpdate>,
}

/// 便携版手动交接的两个位置及来源/目标版本；记录不等于安装完成证据。
///
/// 应用退出之后，写着这两个路径的那张卡片就不在了；而系统「打开文件夹」是否真的弹出了窗口，
/// 应用这边看不出来。留下这条记录，用户重开应用时卡片回到原处。
#[cfg(any(desktop, target_os = "android", test))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PendingPortableUpdate {
    /// 更新压缩包的位置。
    pub archive: String,
    /// 程序所在目录（覆盖解压的目标）。
    pub program_dir: String,
    /// 留下记录时正在运行的应用版本。
    pub from_version: String,
    /// 正式资产名中的目标版本；旧记录缺此字段时，完成情况保持未确认。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_version: Option<String>,
}

/// 重启后能观察到的交接状态；没有「已安装」结论。
#[cfg(any(desktop, test))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PortableHandoffStatus {
    AwaitingTargetVersion,
    CompletionUnverified,
}

#[cfg(any(desktop, test))]
impl PendingPortableUpdate {
    /// 目标版本已运行或压缩包不可继续使用时，不恢复交接卡。
    /// 同版本修复、旧记录和意外版本变化均无法证明是否覆盖，保持「完成未确认」。
    #[must_use]
    pub fn handoff_status(
        &self,
        running_version: &str,
        archive_exists: bool,
    ) -> Option<PortableHandoffStatus> {
        if !archive_exists {
            return None;
        }
        match self.target_version.as_deref() {
            Some(target) if target == running_version && target != self.from_version => None,
            Some(target) if target != self.from_version && running_version == self.from_version => {
                Some(PortableHandoffStatus::AwaitingTargetVersion)
            }
            _ => Some(PortableHandoffStatus::CompletionUnverified),
        }
    }
}

#[cfg(any(desktop, test))]
impl UpdateStateFile {
    /// 用户显式重新检查时清除交接提示；不改安装状态，不删除压缩包。
    pub fn clear_portable_handoff(&mut self) {
        self.pending_portable_update = None;
    }
}

#[cfg(target_os = "android")]
#[derive(Default)]
struct AndroidUpdateEntry {
    startup_offer: Option<(bool, serde_json::Value)>,
    dismissed: std::collections::HashSet<String>,
}

#[cfg(desktop)]
#[derive(Clone)]
struct DesktopUpdateOffer {
    prerelease: bool,
    version: String,
    show_banner: bool,
}

#[cfg(desktop)]
fn reminded_update(state: &UpdatePopupState) -> Option<(bool, &str)> {
    (state.phase == PopupPhase::Remind)
        .then_some((state.include_prerelease?, state.version.as_deref()?))
}

/// 更新运行时。
pub struct UpdaterRuntime {
    #[cfg(any(desktop, target_os = "android", test))]
    pub(crate) custody: UpdateCustody,
    /// 状态文件路径（`<config_dir>/update-state.json`）。
    #[cfg(any(desktop, target_os = "android", test))]
    state_path: PathBuf,
    /// 配套内核版本（编译期自 `core-manifest.json`）。
    bundled_core_version: String,
    /// 补丁集标识（见 [`bundled_core_patch_set_from_manifest`]）。
    #[cfg(any(desktop, test))]
    bundled_core_patch_set: Option<String>,
    /// 核二进制路径（**注入**；None = 未注入，版本读取如实报未知）。
    #[cfg(any(desktop, test))]
    core_binary: Mutex<Option<PathBuf>>,
    // Retain original process/readers when cleanup cannot yet be observed.
    #[cfg(any(desktop, test))]
    core_version_probe: CoreVersionProbe,
    /// mini 更新弹窗会话（None = 弹窗未开）。
    #[cfg(any(desktop, test))]
    popup: Mutex<Option<RuntimePopupSession>>,
    // Keep the checked invitation when either of its presentations is dismissed.
    #[cfg(desktop)]
    desktop_update: Mutex<Option<DesktopUpdateOffer>>,
    /// 本次进程发出的**最后一帧** App 更新进度（`update:progress` 的原样载荷）。
    ///
    /// 设置页的更新卡状态全在组件本地 state 里，初值 idle。窗口销毁重建 / 切页 / 轻量模式回收之后
    /// 它对在途下载一无所知，只能等下一帧事件 —— 而下载**已经下完**时那一帧永不再来，卡片就永远
    /// 停在「检查更新」。下载本身跑在 `spawn_blocking`，窗口没了照跑，故「进度还在、UI 却不知道」
    /// 是常态而非边角；弹窗侧的 `popup` 槽兜不住它（`publish_popup_operation` 在弹窗未开时直接返回，
    /// 用户只在设置页操作的那条路径上一帧都不留）。
    ///
    /// **只在内存、不落盘。** 进程重启后在途残件已被 `PartialDownload` 的 RAII Drop 清掉，成品则会被
    /// `cached_download_is_reusable` 那条复用腿重新认出来 —— 两种情形都不需要这份快照。而快照若落盘，
    /// 重启后 UI 会照着它说「下载中 47%」，此刻却没有任何下载在跑：那是拿一个假状态换掉一个真状态。
    #[cfg(any(desktop, target_os = "android", test))]
    progress: Arc<ProgressFeed>,
    #[cfg(target_os = "android")]
    android_update_entry: Mutex<AndroidUpdateEntry>,
    /// 内存态状态缓存（避免每次读盘；写时同步落盘）。
    #[cfg(any(desktop, target_os = "android", test))]
    state: Mutex<UpdateStateFile>,
}

impl UpdaterRuntime {
    /// 装配（`AppRuntime::new` 调用一次）。
    ///
    /// 桌面与 Android 启动时读更新状态；首次启动或读取失败时使用空状态。
    #[must_use]
    pub fn new(#[cfg(any(desktop, target_os = "android", test))] config_dir: PathBuf) -> Self {
        #[cfg(any(desktop, target_os = "android", test))]
        let state_path = config_dir.join("update-state.json");
        #[cfg(any(desktop, target_os = "android", test))]
        let state = load_state_file(&state_path);
        Self {
            #[cfg(any(desktop, target_os = "android", test))]
            custody: UpdateCustody::default(),
            #[cfg(any(desktop, target_os = "android", test))]
            state_path,
            bundled_core_version: bundled_core_version(),
            #[cfg(any(desktop, test))]
            bundled_core_patch_set: bundled_core_patch_set_from_manifest(
                CORE_MANIFEST_JSON,
                cfg!(any(target_os = "android", target_os = "ios")),
            ),
            // 路径解析归 `proxy::resolve_core_binary` 一份实现，`lib.rs` 启动期经
            // `with_core_binary` 注入；这里不自己找。
            #[cfg(any(desktop, test))]
            core_binary: Mutex::new(None),
            #[cfg(any(desktop, test))]
            core_version_probe: CoreVersionProbe::default(),
            #[cfg(any(desktop, test))]
            popup: Mutex::new(None),
            #[cfg(desktop)]
            desktop_update: Mutex::default(),
            #[cfg(any(desktop, target_os = "android", test))]
            progress: Arc::new(ProgressFeed::default()),
            #[cfg(target_os = "android")]
            android_update_entry: Mutex::default(),
            #[cfg(any(desktop, target_os = "android", test))]
            state: Mutex::new(state),
        }
    }

    /// 注入核二进制路径（单一真值在 `proxy.rs`，此处只接收）。
    #[cfg(desktop)]
    pub fn with_core_binary(&self, path: PathBuf) {
        if let Ok(mut g) = self.core_binary.lock() {
            *g = Some(path);
        }
    }

    /// 配套内核版本：本应用版本随包的那个内核构建。
    #[must_use]
    pub fn bundled_core_version(&self) -> &str {
        &self.bundled_core_version
    }

    /// 桌面补丁集标识（移动端、清单不含或未被认作冻结清单 → `None`）。
    #[must_use]
    #[cfg(any(desktop, test))]
    pub fn bundled_core_patch_set(&self) -> Option<&str> {
        self.bundled_core_patch_set.as_deref()
    }

    // ── 活核版本探测 ──

    /// 读现役内核 `sing-box version` 的**原始第一行**；**探测失败返回空串**。
    ///
    /// 绝不回落配套版本 —— 那会把「读不到」伪装成「就是配套版本」。
    #[must_use]
    #[cfg(any(desktop, test))]
    pub fn read_core_version_line(&self) -> String {
        let Some(bin) = self.core_binary_path() else {
            // 未注入路径 = 探测不可能成功 → 空串（诚实失败，不猜）。
            return String::new();
        };
        self.core_version_probe.first_line(&bin)
    }

    #[cfg(any(desktop, test))]
    fn core_binary_path(&self) -> Option<PathBuf> {
        self.core_binary.lock().ok().and_then(|g| g.clone())
    }

    // ── 状态持久化 ──

    /// 读当前状态（内存缓存快照）。
    #[must_use]
    #[cfg(any(desktop, target_os = "android", test))]
    pub fn state(&self) -> UpdateStateFile {
        self.state.lock().map(|g| g.clone()).unwrap_or_default()
    }

    /// 改状态并落盘（原子写 tmp+rename；= 上游 `saveAutoState` 的 merge + 原子写）。
    ///
    /// # Errors
    ///
    /// 落盘失败时保留原内存态；成功落盘后才发布新状态。
    #[cfg(any(desktop, target_os = "android", test))]
    pub fn mutate_state<F: FnOnce(&mut UpdateStateFile)>(&self, f: F) -> Result<(), String> {
        let mut g = self
            .state
            .lock()
            .map_err(|e| format!("state 锁中毒: {e}"))?;
        let mut next = g.clone();
        f(&mut next);
        save_state_file(&self.state_path, &next)?;
        *g = next;
        Ok(())
    }

    /// 显式清除便携版提示：落盘成功后才更新内存；不删除 ZIP 或宣称安装成功。
    ///
    /// # Errors
    ///
    /// 锁或落盘失败时保留原内存记录，调用方须向用户报告失败。
    #[cfg(any(desktop, test))]
    pub fn clear_portable_handoff(&self) -> Result<(), String> {
        let mut g = self
            .state
            .lock()
            .map_err(|e| format!("state 锁中毒: {e}"))?;
        if g.pending_portable_update.is_none() {
            return Ok(());
        }
        let mut next = g.clone();
        next.clear_portable_handoff();
        save_state_file(&self.state_path, &next)?;
        *g = next;
        Ok(())
    }
}

#[cfg(any(desktop, test))]
impl UpdaterRuntime {
    /// Reuse the existing exact transport, or let the active host prepare,
    /// bind and show a new session. The slot stays locked from admission to
    /// commit. The host must not re-enter the
    /// updater during this callback or substitute a label for window identity.
    #[cfg(test)]
    pub(crate) fn present_popup(
        &self,
        state: UpdatePopupState,
        open: impl FnOnce(UpdatePopupState) -> Result<RuntimePopupSession, String>,
    ) -> Result<(), String> {
        let mut slot = self
            .popup
            .lock()
            .map_err(|e| format!("popup 锁中毒: {e}"))?;

        RuntimePopupSession::present_in_slot(&mut slot, state, open)
    }

    /// Admit a native invitation under the same lock that owns popup actions.
    /// A check can reveal the current transfer without replacing its receipt.
    #[cfg(desktop)]
    pub(crate) fn present_desktop_popup(
        &self,
        state: UpdatePopupState,
        open: impl FnOnce(UpdatePopupState) -> Result<RuntimePopupSession, String>,
    ) -> Result<u64, String> {
        use polaris_updater::popup::{PopupTransport, PopupWindowPresence};
        let mut slot = self.popup.lock().map_err(|error| error.to_string())?;
        if let Some((prerelease, version)) = reminded_update(&state) {
            if self.update_is_skipped(version) {
                return Err("update version was skipped".into());
            }
            self.remember_desktop_update(prerelease, version, false);
        }
        if let Some(session) = slot.as_ref().filter(|session| {
            session.transport().window_presence() == PopupWindowPresence::Attached
                && session
                    .last_state()
                    .is_some_and(|state| state.phase == PopupPhase::Progress)
        }) {
            return Ok(session.generation());
        }
        RuntimePopupSession::present_in_slot(&mut slot, state, open)?;
        slot.as_ref()
            .map(RuntimePopupSession::generation)
            .ok_or_else(|| "update popup session is unavailable".to_owned())
    }

    /// Project a display-only frame from this exact session while it is borrowed.
    #[cfg(desktop)]
    pub(crate) fn read_popup_frame<T>(
        &self,
        generation: Option<u64>,
        project: impl FnOnce(&polaris_updater::popup::projection::PopupView<'_>) -> T,
    ) -> Option<T> {
        let slot = self.popup.lock().ok()?;
        let session = slot.as_ref()?;
        if generation.is_some_and(|expected| session.generation() != expected) {
            return None;
        }
        session.view().as_ref().map(project)
    }

    #[cfg(desktop)]
    pub(crate) fn offer_startup_update(&self, prerelease: bool, version: &str) {
        self.remember_desktop_update(prerelease, version, true);
    }

    #[cfg(desktop)]
    fn remember_desktop_update(&self, prerelease: bool, version: &str, show_banner: bool) {
        let _ = self.custody.read_selected_release(version, |_| {
            if let Ok(mut slot) = self.desktop_update.lock() {
                if !slot
                    .as_ref()
                    .is_some_and(|offer| offer.prerelease == prerelease && offer.version == version)
                {
                    *slot = Some(DesktopUpdateOffer {
                        prerelease,
                        version: version.to_owned(),
                        show_banner,
                    });
                }
            }
        });
    }

    #[cfg(desktop)]
    pub(crate) fn update_is_skipped(&self, version: &str) -> bool {
        self.state.lock().is_ok_and(|state| {
            state.skipped_version.as_deref() == Some(polaris_updater::github::strip_v(version))
        })
    }

    #[cfg(desktop)]
    pub(crate) fn startup_update(&self) -> Option<(bool, String)> {
        let offer = self.desktop_update.lock().ok()?.clone()?;
        if !offer.show_banner || self.update_is_skipped(&offer.version) {
            return None;
        }
        self.custody.read_selected_release(&offer.version, |_| ())?;
        Some((offer.prerelease, offer.version))
    }

    #[cfg(desktop)]
    pub(crate) fn dismiss_startup_update(&self, version: &str) {
        if let Ok(mut slot) = self.desktop_update.lock() {
            if let Some(offer) = slot.as_mut().filter(|offer| offer.version == version) {
                offer.show_banner = false;
            }
        }
    }

    /// Settings can continue a checked invitation after either reminder was dismissed.
    #[cfg(desktop)]
    pub(crate) fn read_desktop_update_offer<T>(
        &self,
        prerelease: bool,
        read: impl FnOnce(&str, &serde_json::Value) -> T,
    ) -> Option<T> {
        let downloading = self
            .popup
            .lock()
            .ok()?
            .as_ref()
            .and_then(RuntimePopupSession::last_state)
            .is_some_and(|state| state.phase == PopupPhase::Progress);
        let offer = self.desktop_update.lock().ok()?.clone()?;
        if downloading || offer.prerelease != prerelease || self.update_is_skipped(&offer.version) {
            return None;
        }
        self.custody
            .read_selected_release(&offer.version, |info| read(&offer.version, info))
    }

    #[cfg(desktop)]
    pub(crate) fn dismiss_update_reminder(
        &self,
        prerelease: bool,
        version: &str,
    ) -> Result<(), String> {
        let mut slot = self.popup.lock().map_err(|error| error.to_string())?;
        if let Some(session) = slot.as_ref().filter(|session| {
            session.last_state().and_then(reminded_update) == Some((prerelease, version))
        }) {
            session.transport().enqueue_close()?;
            *slot = None;
        }
        Ok(())
    }

    /// A native build failure can only release the session it attempted to show.
    #[cfg(desktop)]
    pub(crate) fn abandon_failed_popup(&self, generation: u64) {
        if let Ok(mut slot) = self.popup.lock() {
            if slot
                .as_ref()
                .is_some_and(|session| session.generation() == generation)
            {
                *slot = None;
            }
        }
    }

    /// Replay the last frame only to the presentation that owns this generation.
    /// Missing/expired owners are silent; a matched session reports the actual
    /// transport outcome. This does not create a new publication or receipt.
    #[cfg(test)]
    pub(crate) fn replay_popup(&self, generation: u64) -> Option<Result<bool, String>> {
        let slot = self.popup.lock().ok()?;
        let session = slot
            .as_ref()
            .filter(|session| session.generation() == generation)?;
        Some(session.replay())
    }

    /// Admit a popup intent under the one slot used by startup and tray.
    /// The selected version and channel leave the lock as owned data; this
    /// does not start an update, close a window, or schedule the terminal timer.
    #[cfg(desktop)]
    pub(crate) fn popup_action(
        &self,
        input: PopupActionInput,
    ) -> Result<(AcceptedPopupAction, PopupActionReceipt), PopupActionRejection> {
        let slot = self
            .popup
            .lock()
            .map_err(|_| PopupActionRejection::Closed)?;
        let session = slot.as_ref().ok_or(PopupActionRejection::Closed)?;
        let action = admit_popup_action(Some(session), input)?;
        let frame = session
            .view()
            .ok_or(PopupActionRejection::Closed)?
            .action_receipt();
        Ok((action, frame))
    }

    /// Reserve the admitted invitation before recheck can await. Failure
    /// to deliver the first progress frame leaves the owner state replayable.
    pub(crate) fn begin_popup_operation(
        &self,
        admitted: PopupActionReceipt,
    ) -> Result<PopupOperationReceipt, PopupActionRejection> {
        let mut slot = self
            .popup
            .lock()
            .map_err(|_| PopupActionRejection::Closed)?;
        let session = slot.as_mut().ok_or(PopupActionRejection::Closed)?;
        let (receipt, transport_error) = session.begin_operation(admitted)?;
        if let Some(error) = transport_error {
            log::debug!("弹窗初始进度发送失败: {error}");
        }
        Ok(receipt)
    }

    /// Resolve the original input, then reserve exactly one recheck before
    /// awaiting it. The transport keeps passive dismissal atomic; the host
    /// still supplies the recheck and owns every later effect.
    #[cfg(desktop)]
    pub(crate) async fn prepare_popup_intent<T, F>(
        &self,
        input: PopupActionInput,
        recheck: impl FnOnce(&AcceptedPopupAction) -> F,
    ) -> PreparedPopupIntent<T>
    where
        F: std::future::Future<Output = T>,
    {
        use PreparedPopupIntent::*;

        if let Some(result) = self.dismiss_passive_popup_input(input) {
            return Passive(result);
        }
        let (popup, admitted) = match self.popup_action(input) {
            Ok(action) => action,
            Err(reason) => return Rejected(reason),
        };
        match popup.action {
            PopupAction::ViewLog => ViewLog(popup),
            PopupAction::Skip => Skip(popup, admitted),
            PopupAction::Update | PopupAction::Retry => {
                let operation = match self.begin_popup_operation(admitted) {
                    Ok(operation) => operation,
                    Err(reason) => return Rejected(reason),
                };
                let checked = recheck(&popup).await;
                Rechecked(popup, operation, checked)
            }
            PopupAction::ManualDownload => ManualDownload(popup),
            PopupAction::Later | PopupAction::Close | PopupAction::Cancel => {
                // Already dispatched above; do not add a second execution path.
                Rejected(PopupActionRejection::StalePublication)
            }
        }
    }

    /// Publish through the same slot that admitted the popup operation.
    /// The receipt fences old work; the transport owns rendering and no host
    /// handle is needed to recover the updater from an app registry.
    pub(crate) fn publish_popup_operation(
        &self,
        operation: PopupOperationReceipt,
        state: UpdatePopupState,
    ) -> Option<PopupAutoClose> {
        let mut slot = self.popup.lock().ok()?;
        let session = slot.as_mut()?;
        #[cfg(desktop)]
        let reconsidering = state.phase == PopupPhase::Remind;
        let (close, transport_error) = session.publish_operation(operation, state);
        #[cfg(desktop)]
        if reconsidering {
            if let Some((prerelease, version)) = session.last_state().and_then(reminded_update) {
                self.remember_desktop_update(prerelease, version, false);
            }
        }
        if let Some(error) = transport_error {
            log::debug!("弹窗状态推送失败（窗可能已关）: {error}");
        }
        close
    }

    /// Close, Later, and Cancel affect presentation only. Admit and enqueue
    /// against one owner under one lock, without a host or a label lookup.
    pub(crate) fn dismiss_passive_popup_input(
        &self,
        input: PopupActionInput,
    ) -> Option<Result<PassivePopupDismissal, String>> {
        use PassivePopupDismissal::{Dismissed, Rejected};

        let action = input.action;
        if !matches!(
            action,
            PopupAction::Close | PopupAction::Later | PopupAction::Cancel
        ) {
            return None;
        }

        Some((|| {
            let mut slot = match self.popup.lock() {
                Ok(slot) => slot,
                Err(_) => return Ok(Rejected(PopupActionRejection::Closed)),
            };
            let Some(session) = slot.as_ref() else {
                return Ok(Rejected(PopupActionRejection::Closed));
            };
            if let Err(reason) = admit_popup_action(Some(session), input) {
                return Ok(Rejected(reason));
            }
            session.transport().enqueue_close()?;
            // Enqueue failure preserves the owner; success is not physical destruction.
            *slot = None;
            Ok(Dismissed)
        })())
    }

    /// Revalidate the admitted invitation and enqueue close against its bound
    /// presentation. A later invitation must not be closed by an old action.
    pub(crate) fn dismiss_popup_action(
        &self,
        receipt: PopupActionReceipt,
        action: PopupAction,
        before_close: impl FnOnce() -> Result<(), String>,
    ) -> Result<bool, String> {
        let mut slot = self
            .popup
            .lock()
            .map_err(|e| format!("popup 锁中毒: {e}"))?;
        let Some(transport) = slot.as_ref().map(|session| Arc::clone(session.transport())) else {
            return Ok(false);
        };
        receipt.dismiss(&mut slot, action, || {
            before_close()?;
            transport.enqueue_close()
        })
    }

    /// Schedule the original terminal receipt on the active host's executor.
    /// Queuing a close is not a physical window destruction receipt.
    pub(crate) fn schedule_terminal_popup_dismissal(
        self: &Arc<Self>,
        executor: &tokio::runtime::Handle,
        receipt: PopupAutoClose,
    ) {
        // A display timer is not another runtime owner. It may only complete
        // against the originating updater if the application still owns it.
        let updater = Arc::downgrade(self);
        drop(executor.spawn(async move {
            tokio::time::sleep(receipt.delay()).await;
            let Some(updater) = updater.upgrade() else {
                return;
            };
            match updater.dismiss_terminal_popup(receipt) {
                Ok(true) => {}
                Ok(false) => log::debug!("自动关窗跳过：终态已被替换"),
                Err(e) => log::debug!("终态自动关窗失败: {e}"),
            }
        }));
    }

    /// Match the exact terminal publication and enqueue its close under the
    /// same owner lock. Transport callbacks must not run inside this lock.
    pub(crate) fn dismiss_terminal_popup(&self, receipt: PopupAutoClose) -> Result<bool, String> {
        let mut slot = self
            .popup
            .lock()
            .map_err(|e| format!("popup 锁中毒: {e}"))?;
        receipt.dismiss_attached(&mut slot)
    }
}

#[cfg(any(desktop, target_os = "android", test))]
impl UpdaterRuntime {
    /// Borrow the single feed for this runtime. Download jobs may move a
    /// clone into their worker; this does not create another authority.
    #[must_use]
    pub fn progress_feed(&self) -> Arc<ProgressFeed> {
        Arc::clone(&self.progress)
    }

    /// The latest emitted progress, including a terminal frame, or no event.
    #[must_use]
    pub fn last_progress(&self) -> Option<serde_json::Value> {
        self.progress.snapshot()
    }
}

#[cfg(target_os = "android")]
impl UpdaterRuntime {
    pub(crate) fn record_android_startup_offer(&self, testing: bool, info: serde_json::Value) {
        if let Ok(mut entry) = self.android_update_entry.lock() {
            entry.startup_offer = Some((testing, info));
        }
    }

    pub(crate) fn android_startup_offer(&self, testing: bool) -> Option<serde_json::Value> {
        let entry = self.android_update_entry.lock().ok()?;
        let (offered_channel, info) = entry.startup_offer.as_ref()?;
        (*offered_channel == testing).then(|| info.clone())
    }

    pub(crate) fn android_update_dismissed(&self, version: &str) -> bool {
        self.android_update_entry
            .lock()
            .is_ok_and(|entry| entry.dismissed.contains(version))
    }

    pub(crate) fn dismiss_android_update(&self, version: &str) {
        if let Ok(mut entry) = self.android_update_entry.lock() {
            entry.dismissed.insert(version.into());
        }
    }
}

/// 读状态文件；不存在/损坏 → 默认空态（首次启动即此路径）。
#[cfg(any(desktop, target_os = "android", test))]
fn load_state_file(path: &Path) -> UpdateStateFile {
    match std::fs::read_to_string(path) {
        Ok(s) => serde_json::from_str(&s).unwrap_or_else(|e| {
            // 损坏不该让更新域整个瘫掉；如实告警后按空态继续（用户最多丢一次 skip 记录）。
            log::warn!("update-state.json 解析失败 {e}：按空状态继续");
            UpdateStateFile::default()
        }),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => UpdateStateFile::default(),
        Err(e) => {
            log::warn!("update-state.json 读取失败 {e}：按空状态继续");
            UpdateStateFile::default()
        }
    }
}

/// 原子写状态文件（tmp → rename；对齐 上游 `CoreUpdateStateStore` 的原子写）。
///
/// rename 同目录为原子 syscall：崩在半路也不会留下截断的 JSON（读到半截 JSON 会让状态静默归零）。
#[cfg(any(desktop, target_os = "android", test))]
fn save_state_file(path: &Path, state: &UpdateStateFile) -> Result<(), String> {
    let json =
        serde_json::to_string_pretty(state).map_err(|e| format!("序列化更新状态失败: {e}"))?;
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| format!("建目录失败 {}: {e}", dir.display()))?;
    }
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, &json)
        .map_err(|e| format!("写临时状态文件失败 {}: {e}", tmp.display()))?;
    std::fs::rename(&tmp, path).map_err(|e| {
        // rename 失败 → 清残件，避免 .tmp 堆积。
        let _ = std::fs::remove_file(&tmp);
        format!("原子替换状态文件失败 {}: {e}", path.display())
    })
}

#[cfg(test)]
mod tests;
