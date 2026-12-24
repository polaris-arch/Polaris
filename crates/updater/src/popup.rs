//! 更新弹窗先在 PopupSession 中写入初始状态，再由 Slint 绑定首帧并显示。
//! 推送失败时仍可从同一个会话读取最新状态，避免出现没有操作按钮的空窗。

pub mod invitation;

use crate::state::PopupPhase;
use std::sync::Arc;

/// 弹窗宽度（= 上游 `UPDATE_POPUP_WIDTH`，`update-popup-layout.ts:11`）。
pub const POPUP_WIDTH: u32 = 380;

/// 按阶段取弹窗高度（移植自 上游 `popupHeightFor`，`update-popup-layout.ts:18-28`）。
///
/// 上游四态高度逐字对齐：`remind`=184 / `error`=152 / `progress`|`done`=116。
/// 本移植新增的 `noupdate` 上游没有对应值，与 `progress`/`done` 同档：三者都是「标题 + 一两行
/// 辅助信息、无按钮行」的卡 ——**不新造魔数**。
///
/// 代价如实登记（真机可见）：`noupdate` 的内容只有标题 + 一行副文案，按本窗排版实算约 75px
/// （padding 28 + 标题 21 + gap 8 + 副文案 18），于是卡片**底部留约 41px 空白**。取舍是「宁可
/// 多一格空白，也不为一屏新造一个只此一处用的高度常量」；真要收，得连同 `progress`/`done`
/// 一起按内容算高，那是另一件事。
#[must_use]
pub fn popup_height_for(phase: PopupPhase) -> u32 {
    match phase {
        PopupPhase::Remind => 184,
        PopupPhase::Error => 152,
        PopupPhase::Progress | PopupPhase::Done | PopupPhase::NoUpdate => 116,
    }
}

/// `done` 态自动关窗延迟（ms）（= 上游 `UpdateService.ts:772` 的 800ms）。
pub const DONE_AUTO_CLOSE_MS: u64 = 800;

/// `noupdate` 态自动关窗延迟（ms）。
///
/// **刻意不沿用 [`DONE_AUTO_CLOSE_MS`]**：那 800ms 是上游「打勾即走」的确认动画时长 —— `done` 那一屏
/// 用户不必读任何字就知道发生了什么。`noupdate` 则是五档里**唯一要求用户把一句话读完才有
/// 信息量**的终态（「本次检查未找到 vX 的更新包」），800ms 内一闪而过等于没说 —— 那与本批要修的「只有状态、
/// 没有事实」是同一个病。
///
/// 取值属**判断**，不是实测：本仓没有可援引的一次性提示停留时长先例（应用内 toast 由 sonner 托管、
/// 未设显式时长），故取 3s 这个保守整数。
pub const NO_UPDATE_AUTO_CLOSE_MS: u64 = 3_000;

/// App 更新失败的**机器码**（U1）。
///
/// `update:progress` 的 error 帧、弹窗 error 态、以及 `update_download` 失败早退的信封
/// 三条出口共用同一张码表；正文本地化全部在前端按码取键完成，后端只产 `detail`
/// （语言中性的诊断串）。此前这三条出口直接携带硬编码中文正文（i18n 模块文档登记的
/// 出口 #1/#2），俄语/波斯语用户在更新失败时看到的是俄语按钮 + 整段中文正文。
///
/// ⚠️ `wire()` 的返回串是**跨语言契约**（前端 locale 键 `update.err.<code>` /
/// `updatePopup.err.<code>` 与覆盖门都咬它）——改串等于改协议，必须五语种同步。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UpdateErrCode {
    /// 调用契约破坏：`updateInfo.downloadUrl` 缺失/为空（前端与 Rust 的握手 bug，非用户可修）。
    MissingDownloadUrl,
    /// 摘要字段存在但类型不对（发布方写坏了清单，重试无用）。
    DigestFieldInvalid,
    /// 解析/创建更新缓存目录失败（本地文件系统问题）。
    CacheDirFailed,
    /// 下载本身失败（网络层）。
    DownloadFailed,
    /// 下载任务异常终止（join 层面的 panic/取消，非网络错误）。
    DownloadTaskFailed,
    /// 已收字节数与清单声明不符（可能被截断或掉包）。
    SizeMismatch,
    /// 清单里的 sha256 不是合法 64 位十六进制（发布方写坏，重试无用）。
    DigestHexInvalid,
    /// sha256 逐字节校验不中（可能被截断或篡改）。
    DigestMismatch,
    /// 落位失败（fsync / rename 阶段）。
    LandingFailed,
    /// 弹窗「更新」动作的复查阶段失败（检查腿报错 / 复查契约破损）。
    RecheckFailed,
}

impl UpdateErrCode {
    /// 线上形态（camelCase，前端键的后缀）。
    #[must_use]
    pub const fn wire(self) -> &'static str {
        match self {
            Self::MissingDownloadUrl => "missingDownloadUrl",
            Self::DigestFieldInvalid => "digestFieldInvalid",
            Self::CacheDirFailed => "cacheDirFailed",
            Self::DownloadFailed => "downloadFailed",
            Self::DownloadTaskFailed => "downloadTaskFailed",
            Self::SizeMismatch => "sizeMismatch",
            Self::DigestHexInvalid => "digestHexInvalid",
            Self::DigestMismatch => "digestMismatch",
            Self::LandingFailed => "landingFailed",
            Self::RecheckFailed => "recheckFailed",
        }
    }

    /// 信封通道的英文回落文案（`err_with_code` 的 msg；诊断串由调用点拼进 detail）。
    /// 只在信封里出现——事件/弹窗两条出口的正文由前端按码本地化，不走这个。
    #[must_use]
    pub const fn en(self) -> &'static str {
        match self {
            Self::MissingDownloadUrl => "update contract broken: missing downloadUrl",
            Self::DigestFieldInvalid => "release digest field is malformed (retry won't help)",
            Self::CacheDirFailed => "failed to resolve or create the update cache dir",
            Self::DownloadFailed => "failed to download the update package",
            Self::DownloadTaskFailed => "download task terminated abnormally",
            Self::SizeMismatch => "package size does not match the release manifest",
            Self::DigestHexInvalid => "release sha256 is not valid hex (retry won't help)",
            Self::DigestMismatch => "package digest verification failed",
            Self::LandingFailed => "failed to land the downloaded package",
            Self::RecheckFailed => "update re-check failed",
        }
    }
}

/// 一次失败的全部事实：码 + 诊断串（`None` = 无可给的技术细节）。
#[derive(Debug, Clone, Copy)]
pub struct UpdateErr<'a> {
    pub code: UpdateErrCode,
    pub detail: Option<&'a str>,
}

impl<'a> UpdateErr<'a> {
    #[must_use]
    pub const fn new(code: UpdateErrCode) -> Self {
        Self { code, detail: None }
    }

    /// 诊断串要求**语言中性**（路径 / 哈希 / OS 错误原文）：它是数据不是文案。
    #[must_use]
    pub const fn with_detail(code: UpdateErrCode, detail: &'a str) -> Self {
        Self {
            code,
            detail: Some(detail),
        }
    }
}

/// 更新会话持有完整状态，窗口只读取 projection::PopupView 定义的展示字段。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct UpdatePopupState {
    /// 当前阶段（决定布局与窗高）。
    pub phase: PopupPhase,
    /// 目标新版本号（remind 态展示）。
    pub version: Option<String>,
    /// 当前版本号（remind 态展示，Polaris 形如 `v4.2.3`）。
    pub current_version: Option<String>,
    /// 在更新和重试时沿用本次邀请的通道。未指定时仅检查稳定版。
    pub include_prerelease: Option<bool>,
    /// 下载进度百分比（progress/done 态，0-100）。
    pub percentage: Option<u8>,
    /// 下载回调提供的实际字节数，单位和文案由窗口格式化。
    pub received_bytes: Option<u64>,
    /// 本次下载的**总字节**（= 清单 `fileSize`）。
    ///
    /// 分母未知（清单没给 / 给了 0）时为 `None` —— 渲染端据此只显示已收量或回落百分比，
    /// **绝不拿已收字节凑一个假分母**（同 `progress_percent` 的第一条规则）。
    pub total_bytes: Option<u64>,
    /// 当前下载接口未报告镜像来源，保留默认值。
    pub mirror: bool,
    /// 下载成功后的落位路径。复查无可用更新时应发布 no_update，不能发布 done。
    pub file_path: Option<String>,
    /// App 更新失败的**机器码**（U1：error 态）。前端按 `updatePopup.err.<code>` 取五语种文案，
    /// 后端不再经任何通道产出本地化的（今天是硬编码中文的）失败正文。
    pub error_code: Option<String>,
    /// 失败的**技术诊断串**（error 态；语言中性的数据：路径 / 哈希 / OS 错误原文）。
    /// 不参与本地化——它给「想看细节的人」，正文那行给所有人。
    pub error_detail: Option<String>,
}

impl UpdatePopupState {
    /// remind 态（唯一入口态——#300 恰好杀死的就是它）。
    #[must_use]
    pub fn remind(version: impl Into<String>, current_version: impl Into<String>) -> Self {
        Self::remind_with_channel(version, current_version, false)
    }

    /// remind 态，并记录产出这次提醒时使用的预发布候选口径。
    #[must_use]
    pub fn remind_with_channel(
        version: impl Into<String>,
        current_version: impl Into<String>,
        include_prerelease: bool,
    ) -> Self {
        Self {
            phase: PopupPhase::Remind,
            version: Some(version.into()),
            current_version: Some(current_version.into()),
            include_prerelease: Some(include_prerelease),
            ..Self::default()
        }
    }

    /// progress 态（百分比 + 已收/总字节）。
    ///
    /// 两个字节参数都是 `Option` 且**必须显式传**（不给默认值）：调用点得为「这一帧到底知不知道
    /// 字节数」表态。今天两个调用点各占一种形态 —— 用户点「更新」后复查前那一发只有 `progress(0,
    /// None, None)`（此刻确实什么都不知道），下载回调那一发两者都有。
    #[must_use]
    pub fn progress(percentage: u8, received: Option<u64>, total: Option<u64>) -> Self {
        Self {
            phase: PopupPhase::Progress,
            percentage: Some(percentage.min(100)),
            received_bytes: received,
            total_bytes: total.filter(|n| *n > 0),
            ..Self::default()
        }
    }

    /// done 态（包**已经落在盘上**；宿主应在 [`DONE_AUTO_CLOSE_MS`] 后自动关窗）。
    ///
    /// # `file_path` 是必填参数，这就是本态的判据
    ///
    /// 本函数此前是零参的 `done()`，于是「复查回来发现没有可下的东西」那一档能拿它收场 ——
    /// 弹窗渲染「下载完成」+ 100% 进度条，而**一个字节都没下**。把落位路径提成必填参数之后，
    /// 调用点至少得为「包在哪儿」这件事**显式表态**一次，而不是什么都不填就拿到一个终态。
    /// 「没有可下的东西」现在有自己的一档（[`PopupPhase::NoUpdate`] /
    /// [`UpdatePopupState::no_update`]）。
    ///
    /// ⚠️ **别把这条读成「谎话在类型上写不出来」**（本注释初版就是那么写的，过头了）：
    /// `done(version, "")` 编译得过，`done(version, "/dev/null")` 也编译得过。类型消掉的只是
    /// 「零参即得终态」这一种形态；「编一个路径喂给它」由源码门
    /// `commands::updater::tests::the_no_download_path_never_claims_a_download` 挡
    /// （该门那边的注释是对的：类型挡拿不出路径，门挡随手编一个）。实测把那道门 `#[ignore]`
    /// 掉再把分支改回推 `done` ⇒ 全仓 4185 passed / 0 failed，缺陷复活且零告警 ——
    /// **看着这句话去删门的人会把缺陷放回来**，故此处必须写准。
    ///
    /// `version` 可缺（清单理论上可能没有 `version` 字段）；缺时由
    /// [`PopupSession::send_state`] 的会话级继承补上这次弹窗邀请的那一版 —— 两处都没有才留空。
    ///
    /// `percentage` 恒 100：done 与 progress 共用同一条进度条 DOM，留 `None` 会让条子在最后一帧
    /// 掉回 0（上游 `done` 载荷同样带满值）。
    #[must_use]
    pub fn done(version: Option<String>, file_path: impl Into<String>) -> Self {
        Self {
            phase: PopupPhase::Done,
            version,
            percentage: Some(100),
            file_path: Some(file_path.into()),
            ..Self::default()
        }
    }

    /// noupdate 态（用户点了「更新」，复查回来没有任何可下载的包）。
    ///
    /// 只带**主语**（这次弹窗邀请的版本号），不带成因 —— 后端分辨不出五条 `NoUpdate` 成因里的哪
    /// 一条（见 [`PopupPhase::NoUpdate`] 的文档），编一个出来就是拿状态冒充事实。
    #[must_use]
    pub fn no_update(version: Option<String>) -> Self {
        Self {
            phase: PopupPhase::NoUpdate,
            version,
            ..Self::default()
        }
    }

    /// error 态（U1 起携带机器码 + 诊断串，本地化在渲染端完成）。
    #[must_use]
    pub fn error(code: UpdateErrCode, detail: impl Into<String>) -> Self {
        Self {
            phase: PopupPhase::Error,
            error_code: Some(code.wire().to_string()),
            error_detail: Some(detail.into()),
            ..Self::default()
        }
    }

    /// 本状态对应的窗高。
    #[must_use]
    pub fn height(&self) -> u32 {
        popup_height_for(self.phase)
    }
}

/// 原生更新窗的可选操作。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PopupAction {
    /// 立即更新（remind → progress）。
    Update,
    /// 稍后（关窗，本次不再提醒）。
    Later,
    /// 跳过此版本（写 skipped 版本号）。
    Skip,
    /// 查看发布说明（开浏览器；**不 resolve 等待**，弹窗停在 remind）。
    ViewLog,
    /// 兼容旧动作：收起进度窗，后台下载继续（不表示下载已取消）。
    Cancel,
    /// 重试（error → progress）。
    Retry,
    /// 手动下载（开浏览器；仅 https URL 放行）。
    ManualDownload,
    /// 关闭弹窗。
    Close,
}

impl PopupAction {
    /// 动作到达时只接受当前阶段仍支持的操作。
    #[must_use]
    pub fn is_valid_for(self, phase: PopupPhase) -> bool {
        match phase {
            // remind：update / later / skip（+ viewLog 非 resolving）
            PopupPhase::Remind => matches!(
                self,
                Self::Update | Self::Later | Self::Skip | Self::ViewLog | Self::Close
            ),
            // 关闭始终可用：阶段可能已在渲染与动作投递之间变化。
            PopupPhase::Progress => matches!(self, Self::Cancel | Self::Close),
            // error：retry / manualDownload / close
            PopupPhase::Error => matches!(self, Self::Retry | Self::ManualDownload | Self::Close),
            PopupPhase::Done | PopupPhase::NoUpdate => matches!(self, Self::Close),
        }
    }
}

/// One synchronous publication from the live session.
#[derive(Clone, Copy)]
pub struct PopupPublication<'a> {
    #[cfg(test)]
    state: &'a UpdatePopupState,
    view: projection::PopupView<'a>,
}

impl PopupPublication<'_> {
    /// Read-only renderer facts. Only the owner can admit an intent from them.
    #[must_use]
    pub fn view(&self) -> &projection::PopupView<'_> {
        &self.view
    }
}

/// Lifecycle evidence for the exact window attached to one popup transport.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PopupWindowPresence {
    /// A window is attached and its host has not reported destruction.
    Attached,
    /// The host has confirmed destruction of that exact window.
    Destroyed,
    /// The transport has not established lifecycle evidence.
    Unknown,
}

/// 绑定一次原生窗口展示，关闭请求和系统销毁回调分别处理。
pub trait PopupTransport {
    /// Read this transport's bound window, without looking up a mutable label
    /// or waiting for its event loop. Only explicit destruction permits replacement.
    fn window_presence(&self) -> PopupWindowPresence {
        PopupWindowPresence::Unknown
    }

    /// # Errors
    /// 窗口已销毁或事件投递失败。会话已保留状态供下次渲染。
    fn send_state(&self, publication: PopupPublication<'_>) -> Result<(), String>;

    /// Nonblocking close enqueue against the exact attached window. This may
    /// be called under the popup owner lock; never wait for window callbacks.
    /// An unsupported transport must leave the owner in place.
    ///
    /// # Errors
    /// No close implementation is installed, or the host refuses the enqueue.
    fn enqueue_close(&self) -> Result<(), String> {
        Err("popup transport does not support close enqueue".to_owned())
    }
}

impl<T: PopupTransport + ?Sized> PopupTransport for Arc<T> {
    fn window_presence(&self) -> PopupWindowPresence {
        (**self).window_presence()
    }

    fn send_state(&self, publication: PopupPublication<'_>) -> Result<(), String> {
        (**self).send_state(publication)
    }

    fn enqueue_close(&self) -> Result<(), String> {
        (**self).enqueue_close()
    }
}

/// The application's single popup slot stores this session. Erasure changes
/// only the transport type; it does not give another host a second slot.
pub type RuntimePopupSession = PopupSession<Arc<dyn PopupTransport + Send + Sync>>;

/// 弹窗代次的**进程级**计数源（🟡#4，复审 F1 修正）。
///
/// 必须跨会话单调：宿主的 `close_update_popup` 会把整个 `PopupSession` 连槽丢弃、新建分支每次
/// `PopupSession::new`——若代次是**每会话对象**自增，新会话从 1 重开，「关旧窗 → 3s 内开新窗」
/// 恰好撞回同一编号（1==1），陈旧定时器照样关掉新窗（守卫在标称主场景失效）。进程级原子
/// 计数让「另一扇窗」永远拿不到旧窗用过的号。
static POPUP_GENERATION: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// 弹窗会话：持有 `last_state` + 推送通道，编排「建窗初始态 / 状态流转 / 重放」。
///
/// **`last_state` 的写入点唯一**（[`Self::seed`] 与 [`Self::send_state`]），且二者都在推送**之前**写——
/// 这正是 #300 的根因所在（上游 `lastPopupState` 只在 `sendPopupState` 内写，而建窗路径不调它）。
#[derive(Debug)]
pub struct PopupSession<T: PopupTransport> {
    transport: T,
    last_state: Option<UpdatePopupState>,
    /// Monotonic within a generation. Replay does not create a publication.
    publication_revision: u64,
    invitation_revision: u64,
    // The Progress publication that reserved the active operation, not each later progress frame.
    operation_revision: Option<core::num::NonZeroU64>,
    /// 本窗的代次（[`POPUP_GENERATION`] 进程级发号，`seed` 时领取；`reuse`/`send_state` 不换号，
    /// `new` 后、`seed` 前为 0=未建窗）。自动关窗定时器捕获调度时的代次、fire 时核对——
    /// 不等说明这扇窗已经不在了（用户关掉后另一条腿开了新窗），陈旧定时器不得关新窗。
    /// 本批把 noupdate 窗口从 800ms 拉到 3000ms（3.75 倍），「3s 内关旧开新」从理论竞态变成
    /// 现实可达，这条守卫是它的解。
    generation: u64,
}

impl<T: PopupTransport> PopupSession<T> {
    /// 构造会话（尚未建窗，`last_state` 为空，代次 0=未领号——首次 `seed` 从进程计数领新号）。
    pub fn new(transport: T) -> Self {
        Self {
            transport,
            last_state: None,
            publication_revision: 0,
            invitation_revision: 0,
            operation_revision: None,
            generation: 0,
        }
    }

    /// 本窗代次（自动关窗定时器的核对值；0=尚未建窗，语义见 `POPUP_GENERATION`）。
    pub fn generation(&self) -> u64 {
        self.generation
    }

    /// Establish the first renderer publication without choosing a backend
    /// or issuing a transport send. A native host can read it before showing.
    #[must_use]
    pub fn seed(&mut self, state: UpdatePopupState) -> PopupPublication<'_> {
        // Keep first paint and replay on the same owner state.
        self.last_state = Some(state);
        self.publication_revision = 1;
        self.invitation_revision = 1;
        self.operation_revision = None;
        // 新窗口 = 从进程计数领新号（🟡#4/F1）：跨会话不复用，上一窗遗留的定时器永远对不上新窗的号。
        self.generation = POPUP_GENERATION.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1;
        self.publication()
            .expect("seed writes the state and its renderer view")
    }

    /// 复用已存在弹窗时的状态下发（= 上游 `createUpdatePopup:542-545` 复用分支）。
    ///
    /// # Errors
    ///
    /// 透传 [`PopupTransport::send_state`] 失败（`last_state` 已先写，重放仍可兜底）。
    pub fn reuse(&mut self, state: UpdatePopupState) -> Result<(), String> {
        self.send_state(state)
    }

    /// Run the original show/reuse/reopen transaction for the caller's one
    /// owned slot. Only that session's transport can confirm destruction.
    ///
    /// The caller holds its owner lock through this call. The presenter must
    /// return the same prepared session it actually bound and showed, and must
    /// not re-enter the owner inline. This helper neither creates a slot nor
    /// decides which presenter or event loop to use.
    ///
    /// # Errors
    /// Unknown window presence, failed reuse publication or an open failure.
    /// Failed reuse keeps the original slot; failed open publishes no session.
    pub fn present_in_slot(
        slot: &mut Option<Self>,
        state: UpdatePopupState,
        open: impl FnOnce(UpdatePopupState) -> Result<Self, String>,
    ) -> Result<(), String> {
        let state = if let Some(session) = slot.as_mut() {
            let Some(state) = session.reuse_attached_window(state)? else {
                return Ok(());
            };
            *slot = None;
            state
        } else {
            state
        };
        *slot = Some(open(state)?);
        Ok(())
    }

    /// Reuse this session's exact attached window, or return the requested state
    /// for a new window only after this transport has confirmed destruction.
    ///
    /// # Errors
    /// Missing lifecycle evidence or a failed publication; neither is permission
    /// to replace the current session.
    pub fn reuse_attached_window(
        &mut self,
        state: UpdatePopupState,
    ) -> Result<Option<UpdatePopupState>, String> {
        match self.transport.window_presence() {
            PopupWindowPresence::Attached => self.reuse(state).map(|()| None),
            PopupWindowPresence::Destroyed => Ok(Some(state)),
            PopupWindowPresence::Unknown => Err("无法确认当前更新弹窗的窗口状态".to_owned()),
        }
    }

    /// 推一条新状态：**先写 `last_state`，再推 renderer**（对齐 `UpdateService.ts:637` 的写入时序）。
    ///
    /// renderer 从同一帧读取内容和窗体尺寸。
    ///
    /// # Errors
    ///
    /// 透传推送失败。**失败也已写 `last_state`** —— 这是上游把 `lastPopupState = state` 放在
    /// destroyed 检查之前的原因：推送失败不能让重放失去依据。
    ///
    /// # 邀请过的版本号是**会话级**事实，不是 phase 级事实
    ///
    /// [`UpdatePopupState::progress`] / [`UpdatePopupState::done`] / [`UpdatePopupState::error`]
    /// 三个构造点都只填自己那一档要用的字段（`..Self::default()` ⇒ `version: None`）。不继承的话，
    /// **一离开 remind，「这次弹窗邀请的是哪一版」就在会话里蒸发了** —— 而下游有两个消费者要它：
    ///
    ///  1. `commands/updater.rs` 的 `Update` / `Retry` 分支：复查回来要与邀请版本逐字对账。
    ///     `Retry` 按 [`PopupAction::is_valid_for`] **只在 `Error` 态合法**，那里 `version` 恒 `None`
    ///     ⇒ 对账恒判「变了」⇒ 退回 remind 而**一个字节都不下**，「重试」实际变成「返回」。
    ///  2. 同文件 `ManualDownload` 分支（同样只在 `Error` 态合法）：拿它去拼该版本的 release tag 页。
    ///     `None` 时回落泛列表页 —— #311 修的正是「找不到对应版本说明」，而 error 态恰好是最需要
    ///     它的一屏。
    ///
    /// 只继承 `version`，**不继承 `current_version`**：前者有决策依赖它（上面两条），后者今天在
    /// remind 之外无任何消费者，而 remind 恒自带两者。为对称而继承是给未来的猜测付税。
    ///
    /// 继承只在 `version.is_none()` 时发生 ⇒ [`UpdatePopupState::remind`] 恒显式带版本，覆盖关系
    /// 明确（新邀请永远压过旧记忆）。[`Self::seed`] 不需要这一层：开启邀请时会话
    /// 刚 `new` 出来、`last_state` 为空。
    pub fn send_state(&mut self, mut state: UpdatePopupState) -> Result<(), String> {
        if state.version.is_none() {
            state.version = self.last_state.as_ref().and_then(|s| s.version.clone());
        }
        if state.include_prerelease.is_none() {
            state.include_prerelease = self.last_state.as_ref().and_then(|s| s.include_prerelease);
        }
        // 先写：任何推送失败都不得让 last_state 失同步（#300 的核心教训）。
        let next_revision = self
            .publication_revision
            .checked_add(1)
            .ok_or_else(|| "popup publication revision exhausted".to_owned())?;
        if state.phase == PopupPhase::Remind {
            self.invitation_revision = next_revision;
        }
        if state.phase != PopupPhase::Progress {
            self.operation_revision = None;
        }
        self.last_state = Some(state);
        self.publication_revision = next_revision;
        let publication = self
            .publication()
            .ok_or_else(|| "popup has not opened".to_owned())?;
        self.transport.send_state(publication)
    }

    /// 重放最后一次状态（= 上游 `did-finish-load` 的 `lastPopupState` 重放，`:596-599`）。
    ///
    /// 用 `.on` 而非 `.once` 语义：renderer 每次 reload / 崩溃重建都重放，覆盖崩溃自愈。
    /// 返回 `Ok(false)` = 无可重放状态（本移植下**不可达**：`seed` 先于窗口呈现；保留返回值
    /// 供宿主断言，作为不变式被破坏时的哨兵）。
    ///
    /// # Errors
    ///
    /// 透传推送失败。
    pub fn replay(&self) -> Result<bool, String> {
        let Some(publication) = self.publication() else {
            return Ok(false);
        };
        self.transport.send_state(publication)?;
        Ok(true)
    }

    /// Borrow exactly the current publication used by first paint, event
    /// delivery and replay. No I/O and no independent renderer state.
    #[must_use]
    pub fn publication(&self) -> Option<PopupPublication<'_>> {
        Some(PopupPublication {
            #[cfg(test)]
            state: self.last_state.as_ref()?,
            view: self.view()?,
        })
    }

    /// 最后一次状态（宿主/测试断言用）。
    #[must_use]
    pub fn last_state(&self) -> Option<&UpdatePopupState> {
        self.last_state.as_ref()
    }

    /// 会话是否已 seed（#300 不变式的直接断言点）。
    #[must_use]
    pub fn is_seeded(&self) -> bool {
        self.last_state.is_some()
    }

    /// 清状态（关窗；= 上游 `closed` 事件后重置）。
    pub fn reset(&mut self) {
        self.last_state = None;
        self.operation_revision = None;
    }

    /// 取推送通道（宿主取回以关窗等）。
    #[must_use]
    pub fn transport(&self) -> &T {
        &self.transport
    }
}

pub mod action;
pub mod placement;
pub mod projection;

#[cfg(test)]
mod tests;
