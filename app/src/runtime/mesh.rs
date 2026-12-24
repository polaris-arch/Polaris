//! Tailscale and VPN status, Tailscale login state, and WARP registration.

#![forbid(unsafe_code)]

#[cfg(any(target_os = "macos", test))]
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, RwLock};
use std::time::Duration;

use async_trait::async_trait;
use polaris_mesh::tailscale_state::TailscaleStateFs;
#[cfg(not(any(target_os = "ios", windows)))]
use polaris_mesh::tailscale_state::{state_exists, tailscale_state_dir};
use polaris_mesh::warp::{
    enqueue_pending_deregister, plan_deregister_drain, DeregisterResult, DrainAction,
    DrainPlanItem, PendingDeregisterEntry,
};
use polaris_mesh::warp_http::{
    WarpHttp, WarpHttpRequest, WarpHttpResponse, WarpKeypair, WarpLog, WarpService,
};

use crate::runtime::http::HttpRuntime;
use crate::runtime::tailscale_login_core::{AuthUrlEmitter, LoginCoreRegistry, StartLoginOutcome};
use crate::runtime::tailscale_status::{TailscaleStatusEvent, TailscaleStatusSnapshot};
use crate::runtime::vpn_status::{OpenConnectStatusEvent, OpenVpnStatusEvent, VpnStatusSnapshot};
use crate::runtime::x25519;
use polaris_config_engine::user_config::server_config::ServerConfig;

/// 基于 `std::fs` 的 [`TailscaleStateFs`] 实现（应用层注入）。
/// Polaris 用 `fs.readdirSync(dir)` 直接读盘；失败安全返 None（对齐 Polaris catch → false）。
struct StdTailscaleFs;

fn same_auth_file(before: &std::fs::Metadata, after: &std::fs::Metadata) -> bool {
    if !after.is_file()
        || after.file_type().is_symlink()
        || before.len() != after.len()
        || before.modified().ok() != after.modified().ok()
    {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        before.dev() == after.dev() && before.ino() == after.ino()
    }
    #[cfg(not(unix))]
    {
        before.created().ok() == after.created().ok()
    }
}

impl TailscaleStateFs for StdTailscaleFs {
    fn read_dir_names(&self, dir: &Path) -> Option<Vec<String>> {
        std::fs::read_dir(dir)
            .ok()?
            .map(|res| {
                res.ok()
                    .map(|e| e.file_name().to_string_lossy().into_owned())
            })
            .collect()
    }
}

/// WARP 待注销队列 drain 周期（启动先跑一次，之后按此间隔）。Polaris 无显式常量（按事件 + 定时驱动），
/// 取 1h 折中：孤儿设备清理不必激进（`WARP_DEREGISTER_MAX_AGE_MS`=7 天护栏 + 单次 `MAX_PER_DRAIN`=10 限流
/// 已避免 hammer CF），过密只徒增 CF 1020 风险。真机可再校准。
const WARP_DRAIN_INTERVAL: Duration = Duration::from_secs(60 * 60);

/// 组网登录期出口让位判定输入（上游 `shared/mesh-login-fallback.ts` `MeshLoginFallbackInput` 1:1 镜像）。
///
/// 全部字段与「default=proxy-selector→未连上 TS 出口」这一死锁形态一一对应（见 [`mesh_login_fallback_should_engage`]）。
/// 纯输入、无 I/O：便于单测 + 单一真值防漂移。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MeshLoginFallbackInput {
    /// 开关：`meshLoginFallbackDirect !== false`（默认开）。
    pub fallback_enabled: bool,
    /// 当前是否 direct 代理模式（default 本就 direct，不适用让位）。
    pub proxy_mode_direct: bool,
    /// 选中出口是否已「回退直连」（`meshSelectedExitFallsBackToDirect`：off-mesh / 仅子网段组网节点）。
    pub selected_exit_falls_back_direct: bool,
    /// 选中出口是否为 Tailscale 协议。
    pub selected_is_tailscale: bool,
    /// 选中 TS 是否配置了 authKey（静态凭据，无交互登录死锁）。
    pub selected_has_auth_key: bool,
    /// 选中 TS 隧道是否已就绪（STATUS backendState=Running）。
    pub selected_tunnel_ready: bool,
}

/// 是否应让默认路由让位直连（引导期）。上游 `meshLoginFallbackShouldEngage`（1:1 移植）。
///
/// 场景（缺陷 1）：选中出口为账号制 Tailscale 且承载全隧道时，proxy-selector.default = 该 TS endpoint。
/// 隧道尚未 Running（未登录/未授权/netmap 未同步）时，浏览器授权页与引导期控制平面流量被导向这个「尚未
/// 连上的出口」→ 授权页打不开 → 授权永不完成 → 引导链死锁。治法：就绪前把默认路由临时热切 direct（零重启），
/// Running 后切回。本谓词判「配置层是否符合让位形态」；就绪与否（tunnel_ready）由 reconcile 按 backendState 决策。
#[must_use]
pub fn mesh_login_fallback_should_engage(i: &MeshLoginFallbackInput) -> bool {
    i.fallback_enabled
        && !i.proxy_mode_direct
        && !i.selected_exit_falls_back_direct
        && i.selected_is_tailscale
        && !i.selected_has_auth_key
        && !i.selected_tunnel_ready
}

/// mesh 运行时（`State`-managed，单实例）。
pub struct MeshRuntime {
    /// 配置根（`<app_config_dir>/polaris/`）。tailscale state 子目录由 crate 自算 `<root>/tailscale/<id>`。
    config_dir: PathBuf,
    /// warp 待注销队列持久化路径。
    warp_queue_path: PathBuf,
    /// warp 队列文件读改写串行化锁（enqueue 同步命令线程 + drain 异步任务共享同一队列文件，
    /// 防交错丢更新）。锁只护「读→改→写」临界段，**绝不跨 await 持有**（drain 的网络调用在锁外）。
    warp_queue_lock: Mutex<()>,
    /// 新注销条目入队时立即唤醒 drain；定时 tick 只作网络失败后的兜底重试。
    warp_queue_changed: tokio::sync::Notify,
    /// Tailscale 瞬态登录核生命周期注册表（与 `ProxyRuntime` 常驻代理核隔离）。
    login_registry: LoginCoreRegistry,
    /// A3：Tailscale STATUS 流末帧缓存（各在册 TS 节点的解码事件）。
    ///
    /// `None` = 尚无帧（核未起 / 起后尚未收到首帧 / 停核已清）。relay（`runtime/proxy::spawn_tailscale_status_relay`）
    /// 每收一帧全量端点快照即整体替换（`update_ts_status`），停核清空（`clear_ts_status`）；
    /// `tailscale_get_status` 命令读它（配合核 running 态给出 `connected`）。
    /// `RwLock`：relay 单写、命令多读，无跨 await 持锁。
    ts_status: RwLock<Option<Vec<TailscaleStatusEvent>>>,
    /// OpenConnect/OpenVPN 原生状态末帧缓存。两条流各自是全量快照，故独立整体替换；停核/崩溃同刻清空。
    openconnect_status: RwLock<Option<Vec<OpenConnectStatusEvent>>>,
    openvpn_status: RwLock<Option<Vec<OpenVpnStatusEvent>>>,
}

impl MeshRuntime {
    #[cfg(desktop)]
    pub fn begin_shutdown(&self) {
        self.login_registry.begin_shutdown();
    }

    #[cfg(desktop)]
    pub async fn shutdown_for_exit(&self) -> Result<(), String> {
        self.login_registry.shutdown_for_exit().await
    }

    #[must_use]
    pub fn new(config_dir: PathBuf) -> Self {
        let warp_queue_path = config_dir.join("warp-deregister-queue.json");
        // A login core left by a killed host process still writes its node's state directory.
        let login_registry = LoginCoreRegistry::production().with_stale_login_sweeper(Arc::new(
            crate::runtime::tailscale_login_core::ProcessStaleLoginSweeper::new(config_dir.clone()),
        ));
        Self {
            config_dir,
            warp_queue_path,
            warp_queue_lock: Mutex::new(()),
            warp_queue_changed: tokio::sync::Notify::new(),
            login_registry,
            ts_status: RwLock::new(None),
            openconnect_status: RwLock::new(None),
            openvpn_status: RwLock::new(None),
        }
    }

    /// A3：relay 收到一帧全量 TS 端点快照 → 整体替换末帧缓存（非增量：每帧即全量）。
    pub fn update_ts_status(&self, statuses: Vec<TailscaleStatusEvent>) {
        if let Ok(mut g) = self.ts_status.write() {
            *g = Some(statuses);
        }
    }

    /// A3：停核 → 清 TS 状态末帧缓存（陈旧 live 数据不再供 `tailscale_get_status`；核未跑即诚实空）。
    pub fn clear_ts_status(&self) {
        if let Ok(mut g) = self.ts_status.write() {
            *g = None;
        }
    }

    pub fn update_openconnect_status(&self, statuses: Vec<OpenConnectStatusEvent>) {
        if let Ok(mut guard) = self.openconnect_status.write() {
            *guard = Some(statuses);
        }
    }

    pub fn update_openvpn_status(&self, statuses: Vec<OpenVpnStatusEvent>) {
        if let Ok(mut guard) = self.openvpn_status.write() {
            *guard = Some(statuses);
        }
    }

    /// 核会话结束时一次清掉两类 VPN 原生状态，防认证挑战跨会话复用。
    pub fn clear_vpn_status(&self) {
        if let Ok(mut guard) = self.openconnect_status.write() {
            *guard = None;
        }
        if let Ok(mut guard) = self.openvpn_status.write() {
            *guard = None;
        }
    }

    #[must_use]
    pub fn vpn_status_snapshot(&self, connected: bool) -> VpnStatusSnapshot {
        let open_connect = self
            .openconnect_status
            .read()
            .ok()
            .and_then(|guard| guard.clone())
            .unwrap_or_default();
        let open_vpn = self
            .openvpn_status
            .read()
            .ok()
            .and_then(|guard| guard.clone())
            .unwrap_or_default();
        VpnStatusSnapshot {
            connected,
            open_connect,
            open_vpn,
        }
    }

    /// Borrow the installed Core's cached endpoint status. The callback must
    /// not call runtime owners.
    pub(crate) fn project_dashboard_endpoints<T>(
        &self,
        project: impl FnOnce(
            &[TailscaleStatusEvent],
            &[OpenConnectStatusEvent],
            &[OpenVpnStatusEvent],
        ) -> T,
    ) -> T {
        let tailscale = self.ts_status.read().ok();
        let openconnect = self.openconnect_status.read().ok();
        let openvpn = self.openvpn_status.read().ok();
        project(
            tailscale
                .as_deref()
                .and_then(Option::as_deref)
                .unwrap_or_default(),
            openconnect
                .as_deref()
                .and_then(Option::as_deref)
                .unwrap_or_default(),
            openvpn
                .as_deref()
                .and_then(Option::as_deref)
                .unwrap_or_default(),
        )
    }

    /// 提交/取消前的挑战新鲜度门：serverId + challengeID 必须仍与末帧一致。
    #[must_use]
    pub fn has_openconnect_challenge(&self, server_id: &str, challenge_id: &str) -> bool {
        self.openconnect_status.read().ok().is_some_and(|guard| {
            guard.as_ref().is_some_and(|statuses| {
                statuses.iter().any(|status| {
                    status.server_id == server_id
                        && status
                            .auth_challenge
                            .as_ref()
                            .is_some_and(|challenge| challenge.id == challenge_id)
                })
            })
        })
    }

    #[must_use]
    pub fn has_openvpn_challenge(&self, server_id: &str, challenge_id: &str) -> bool {
        self.openvpn_status.read().ok().is_some_and(|guard| {
            guard.as_ref().is_some_and(|statuses| {
                statuses.iter().any(|status| {
                    status.server_id == server_id
                        && status
                            .challenge
                            .as_ref()
                            .is_some_and(|challenge| challenge.id == challenge_id)
                })
            })
        })
    }

    /// A3：`TAILSCALE_GET_STATUS` 拉缓存末帧 + 新鲜度。`connected` 由调用方传入（= 主核是否在运行，
    /// 即状态流是否 live）——缓存本身不含 running 态，二者在命令层合成。缓存空（无帧/已清）→ `statuses: []`。
    #[must_use]
    pub fn tailscale_status_snapshot(&self, connected: bool) -> TailscaleStatusSnapshot {
        let statuses = self
            .ts_status
            .read()
            .ok()
            .and_then(|g| g.clone())
            .unwrap_or_default();
        TailscaleStatusSnapshot {
            connected,
            statuses,
            observed_main_generation: None,
            observed_config_digest: None,
            main_core_hold: None, // STATUS cache alone cannot attest main-core custody.
        }
    }

    /// A4：选中出口 STATUS 末帧 backendState（读缓存）。上游 `selectedExitBackendState`。
    ///
    /// `expired` → 视作 `"NeedsLogin"`（key 过期即便 backendState 仍 Running 也须重新交互登录，否则过期后
    /// 走死出口黑洞）。无该端点帧（核未起 / 未选中 TS / 首帧未到）→ `None`。登录期出口让位对账据此三态决策。
    #[must_use]
    pub fn selected_exit_backend_state(&self, selected_id: &str) -> Option<String> {
        let guard = self.ts_status.read().ok()?;
        let statuses = guard.as_ref()?;
        let ev = statuses.iter().find(|e| e.server_id == selected_id)?;
        if ev.expired {
            return Some("NeedsLogin".to_string());
        }
        Some(ev.backend_state.clone())
    }

    /// **廉价存在性探问**：末帧缓存里是否有任何在册 TS 端点（`None` / 空 vec → false）。
    ///
    /// 存在的理由是**每帧调用方的开销**：`runtime/proxy::reconcile_ts_exit_block` 由 STATUS relay 每帧
    /// （~1/s）驱动，其判定需要深拷贝整份配置（含 200 节点级 `servers` 数组）+ 反序列化。而无任何 TS
    /// 帧时该判定的结果**恒为「无告警」**（`derive_ts_exit_warning` 在 `logged_in=false` 时提前返回），
    /// 故用这个只读锁 + 一次 `is_empty` 把绝大多数用户（不用 Tailscale）的那份常驻开销整个挡掉。
    /// **只跳过工作、绝不改变结论**（等价性由 `exit_block_is_none_when_status_cache_empty` 钉住）。
    #[must_use]
    pub fn has_ts_status(&self) -> bool {
        self.ts_status
            .read()
            .ok()
            .and_then(|g| g.as_ref().map(|v| !v.is_empty()))
            .unwrap_or(false)
    }

    /// item6：某在册 TS 节点的 STATUS 末帧（供选中出口无效直判读 `peers`/`logged_in`）。
    /// 无帧（核未起/未收首帧/已清）/ 未在册 → None。`RwLock` 读，clone 出帧不持锁跨用。
    #[must_use]
    pub fn ts_status_event(&self, server_id: &str) -> Option<TailscaleStatusEvent> {
        let guard = self.ts_status.read().ok()?;
        guard
            .as_ref()?
            .iter()
            .find(|e| e.server_id == server_id)
            .cloned()
    }

    pub(crate) fn with_ts_status<R>(&self, read: impl FnOnce(&[TailscaleStatusEvent]) -> R) -> R {
        let guard = self.ts_status.read().ok();
        read(
            guard
                .as_deref()
                .and_then(Option::as_deref)
                .unwrap_or_default(),
        )
    }

    #[cfg(windows)]
    pub(crate) fn directory_in_use(&self, id: &str, main_alive: bool) -> bool {
        self.login_registry.state_in_use(id, main_alive)
    }

    /// 某节点 tailscale state 目录（`<config_dir>/tailscale/<server_id>`）。
    pub fn tailscale_state_dir(&self, server_id: &str) -> std::io::Result<PathBuf> {
        #[cfg(target_os = "ios")]
        {
            crate::runtime::tailscale_directory::DirectoryLease::actual_directory(
                &self.config_dir,
                server_id,
            )
        }
        #[cfg(windows)]
        {
            crate::runtime::windows_directory::actual_directory(&self.config_dir, server_id)
        }
        #[cfg(not(any(target_os = "ios", windows)))]
        tailscale_state_dir(&self.config_dir, server_id).map_err(|error| {
            std::io::Error::new(std::io::ErrorKind::InvalidInput, error.to_string())
        })
    }

    /// 批量查 TS 节点 state 目录存在性（上游 `tailscale:stateExists`，纯文件存在性判定）。
    pub fn tailscale_state_exists(
        &self,
        server_ids: &[String],
    ) -> std::collections::HashMap<String, bool> {
        let fs = StdTailscaleFs;
        let mut out = std::collections::HashMap::new();
        for id in server_ids {
            #[cfg(target_os = "ios")]
            let exists = crate::runtime::tailscale_directory::DirectoryLease::acquire(
                &self.config_dir,
                id,
                false,
            )
            .ok()
            .and_then(|lease| fs.read_dir_names(&lease.directory_path()))
            .is_some_and(|names| {
                names
                    .iter()
                    .any(|name| name != ".polaris-directory-incarnation")
            });
            #[cfg(windows)]
            let exists = self
                .tailscale_state_dir(id)
                .ok()
                .and_then(|path| fs.read_dir_names(&path))
                .is_some_and(|names| {
                    names
                        .iter()
                        .any(|name| name != ".polaris-directory-incarnation")
                });
            #[cfg(not(any(target_os = "ios", windows)))]
            let exists = state_exists(&fs, &self.config_dir, id);
            out.insert(id.clone(), exists);
        }
        out
    }

    /// Physical deletion is available only under the shared gate and after state writers exit.
    pub(crate) fn tailscale_logout_under_gate(
        &self,
        server_id: &str,
        _gate: &tokio::sync::MutexGuard<'_, ()>,
        main_alive: bool,
    ) -> std::io::Result<()> {
        if self.login_registry.state_in_use(server_id, main_alive) {
            return Err(std::io::Error::new(
                std::io::ErrorKind::WouldBlock,
                "Tailscale state is in use",
            ));
        }
        let dir = self.tailscale_state_dir(server_id)?;
        if !dir.exists() {
            return Ok(());
        }
        // 目录从未建出时无物可删；已存在的目录在这两个平台上只能经绑定意图与 custody 删除。
        if cfg!(any(target_os = "ios", windows)) {
            return Err(std::io::Error::new(
                std::io::ErrorKind::WouldBlock,
                "CleanupUnknown: whole-directory deletion requires bound intent and custody",
            ));
        }

        // 单路径组件堵住直接逃逸；canonical containment 再堵住 `tailscale` 父目录或目标目录被
        // symlink/junction 替换后的间接逃逸。先验检查失败时宁可留下状态，也绝不递归删除边界外目录。
        let config_root = self.config_dir.canonicalize()?;
        let state_root = self.config_dir.join("tailscale").canonicalize()?;
        let target = dir.canonicalize()?;
        if !state_root.starts_with(&config_root)
            || target == state_root
            || !target.starts_with(&state_root)
        {
            return Err(std::io::Error::new(
                std::io::ErrorKind::PermissionDenied,
                "Tailscale state path escaped its configured root",
            ));
        }
        std::fs::remove_dir_all(&dir)
    }

    /// Authentication retirement keeps Taildrop, machine identity, other
    /// profiles, and unknown FileStore entries. Whole-node deletion above is
    /// reserved for the existing explicit node-deletion journal.
    #[cfg(any(not(target_os = "ios"), test))]
    pub(crate) fn tailscale_retire_auth_under_gate(
        &self,
        server_id: &str,
        gate: &tokio::sync::MutexGuard<'_, ()>,
        keep: Option<&Arc<crate::runtime::tailscale_login_core::Attempt>>,
        provenance: polaris_mesh::tailscale_state::AuthProjectionProvenance<'_>,
        sealed_revision: Option<&str>,
    ) -> std::io::Result<()> {
        self.tailscale_retire_auth_at_directory_under_gate(
            server_id,
            gate,
            keep,
            provenance,
            sealed_revision,
            None,
        )
    }

    pub(crate) fn tailscale_retire_auth_at_directory_under_gate(
        &self,
        server_id: &str,
        gate: &tokio::sync::MutexGuard<'_, ()>,
        keep: Option<&Arc<crate::runtime::tailscale_login_core::Attempt>>,
        provenance: polaris_mesh::tailscale_state::AuthProjectionProvenance<'_>,
        sealed_revision: Option<&str>,
        sealed_directory: Option<&str>,
    ) -> std::io::Result<()> {
        use polaris_store::fs::{durable_atomic_write, random_tmp_suffix};
        use std::io::Read;
        const MAX_BYTES: u64 = 4 * 1024 * 1024;
        let unknown = || {
            std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "Tailscale authentication state is unknown",
            )
        };
        #[cfg(target_os = "ios")]
        if sealed_directory.is_none() {
            return Err(unknown());
        }
        self.login_registry
            .assert_auth_state_available(server_id, gate, keep)
            .map_err(std::io::Error::other)?;
        #[cfg(unix)]
        let _directory_lease = crate::runtime::tailscale_directory::DirectoryLease::acquire(
            &self.config_dir,
            server_id,
            false,
        )?;
        #[cfg(unix)]
        let directory = _directory_lease.directory_path();
        #[cfg(windows)]
        let _windows_auth_lease =
            crate::runtime::windows_directory::auth_lease(&self.config_dir, server_id)?;
        #[cfg(not(unix))]
        let directory = self.tailscale_state_dir(server_id)?;
        #[cfg(any(target_os = "ios", target_os = "android", test))]
        if let Some(expected) = sealed_directory {
            let actual = crate::runtime::tailscale_login_core::canonical_tailscale_claim_directory(
                &directory,
            )
            .map_err(std::io::Error::other)?;
            if actual != Path::new(expected) {
                return Err(unknown());
            }
        }
        #[cfg(not(any(target_os = "ios", target_os = "android", test)))]
        let _ = sealed_directory;
        let state_root = directory.parent().ok_or_else(unknown)?.to_path_buf();
        for path in [&state_root, &directory] {
            let metadata = std::fs::symlink_metadata(path)?;
            if !metadata.is_dir() || metadata.file_type().is_symlink() {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::PermissionDenied,
                    "Tailscale state path escaped its configured root",
                ));
            }
        }
        let config_root = self.config_dir.canonicalize()?;
        let root = state_root.canonicalize()?;
        let target = directory.canonicalize()?;
        if !root.starts_with(&config_root) || target.parent() != Some(root.as_path()) {
            return Err(std::io::Error::new(
                std::io::ErrorKind::PermissionDenied,
                "Tailscale state path escaped its configured root",
            ));
        }
        let path = target.join("tailscaled.state");
        let before = std::fs::symlink_metadata(&path)?;
        if !before.is_file() || before.file_type().is_symlink() || before.len() > MAX_BYTES {
            return Err(unknown());
        }
        let file = std::fs::File::open(&path)?;
        let opened = file.metadata()?;
        if !same_auth_file(&before, &opened) {
            return Err(unknown());
        }
        let mut bytes = Vec::new();
        file.take(MAX_BYTES + 1).read_to_end(&mut bytes)?;
        if bytes.len() as u64 > MAX_BYTES
            || !same_auth_file(&before, &std::fs::symlink_metadata(&path)?)
        {
            return Err(unknown());
        }
        let revision = polaris_updater::sha256_hex(&bytes);
        if sealed_revision.is_some_and(|expected| expected != revision) {
            return Err(unknown());
        }
        // A sealed revision without SDK Bound is only an already-retired
        // no-write candidate. Local PC retirement has no native sealed revision.
        let require_unchanged = sealed_revision.is_some()
            && matches!(
                &provenance,
                polaris_mesh::tailscale_state::AuthProjectionProvenance::CurrentFileReferences
            );
        let projected =
            polaris_mesh::tailscale_state::project_tailscale_auth_state(&bytes, provenance)
                .map_err(|_| unknown())?;
        if require_unchanged && (projected.changed || projected.bytes != bytes) {
            return Err(unknown());
        }
        // Recheck the actual revision immediately before the existing atomic
        // writer. The caller continuously owns the real TS gate and, on iOS,
        // the captured action-generation/cancel locks across this commit.
        let mut rechecked = Vec::new();
        std::fs::File::open(&path)?
            .take(MAX_BYTES + 1)
            .read_to_end(&mut rechecked)?;
        if !same_auth_file(&before, &std::fs::symlink_metadata(&path)?)
            || rechecked != bytes
            || directory.canonicalize()? != target
        {
            return Err(unknown());
        }
        if projected.changed {
            let text = std::str::from_utf8(&projected.bytes).map_err(|_| unknown())?;
            durable_atomic_write(&path, text, &random_tmp_suffix()).map_err(|_| unknown())?;
        }
        Ok(())
    }

    #[cfg(all(target_os = "ios", unix))]
    pub(crate) fn delete_original_tailscale_directory_under_gate(
        &self,
        intent: &polaris_mesh::tailscale_state::directory_retirement::DirectoryDeletionIntent,
        receipt: Option<&polaris_ios_services::TailscaleDirectoryRetirementReceipt>,
        _gate: &tokio::sync::MutexGuard<'_, ()>,
        main_alive: bool,
        current: &serde_json::Value,
    ) -> std::io::Result<crate::runtime::tailscale_directory::DirectoryLease> {
        if self
            .login_registry
            .state_in_use(&intent.server_id, main_alive)
        {
            return Err(std::io::Error::new(
                std::io::ErrorKind::WouldBlock,
                "Tailscale state is in use",
            ));
        }
        match receipt {
            Some(receipt) => crate::runtime::tailscale_directory::commit_original_directory(
                &self.config_dir,
                intent,
                receipt,
                current,
            ),
            None => crate::runtime::tailscale_directory::resume_committed_directory(
                &self.config_dir,
                intent,
                current,
            ),
        }
    }

    /// PC/Android closure may find no FileStore at all. This is a scoped no-write
    /// observation under the actual gate, never an SDK Bound or global NoOwner receipt.
    #[cfg(any(desktop, test))]
    pub(crate) fn tailscale_retire_pc_auth_under_gate(
        &self,
        id: &str,
        gate: &tokio::sync::MutexGuard<'_, ()>,
        keep: Option<&Arc<crate::runtime::tailscale_login_core::Attempt>>,
    ) -> std::io::Result<()> {
        self.login_registry
            .assert_auth_state_available(id, gate, keep)
            .map_err(std::io::Error::other)?;
        let directory = self.tailscale_state_dir(id)?;
        let config_root = self.config_dir.canonicalize()?;
        for path in [self.config_dir.join("tailscale"), directory.clone()] {
            match std::fs::symlink_metadata(&path) {
                Ok(metadata) => {
                    if !metadata.is_dir()
                        || metadata.file_type().is_symlink()
                        || !path.canonicalize()?.starts_with(&config_root)
                    {
                        return Err(std::io::Error::new(
                            std::io::ErrorKind::PermissionDenied,
                            "Tailscale state path escaped its configured root",
                        ));
                    }
                }
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(error) => return Err(error),
            }
        }
        match std::fs::symlink_metadata(directory.join("tailscaled.state")) {
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(error),
            Ok(_) => self.tailscale_retire_auth_under_gate(
                id,
                gate,
                keep,
                polaris_mesh::tailscale_state::AuthProjectionProvenance::CurrentFileReferences,
                None,
            ),
        }
    }

    #[cfg(any(target_os = "android", test))]
    pub(crate) fn tailscale_retire_android_auth_under_gate(
        &self,
        id: &str,
        gate: &tokio::sync::MutexGuard<'_, ()>,
        attempt: &Arc<crate::runtime::tailscale_login_core::Attempt>,
        node: &polaris_mesh::tailscale_state::retirement::TailscaleStoreRetirementNode,
    ) -> std::io::Result<()> {
        use polaris_mesh::tailscale_state::{
            retirement::{TailscaleProfileState, TailscaleStateFileState, TailscaleWriterState},
            AuthProjectionProvenance,
        };
        self.login_registry
            .assert_auth_state_available(id, gate, Some(attempt))
            .map_err(std::io::Error::other)?;
        let directory = crate::runtime::tailscale_login_core::canonical_tailscale_claim_directory(
            &self.tailscale_state_dir(id)?,
        )
        .map_err(std::io::Error::other)?;
        if directory.to_str() != Some(node.state_directory.as_str())
            || directory.join("tailscaled.state").to_str() != Some(node.state_file.as_str())
        {
            return Err(std::io::Error::other("profileBindingUnknown"));
        }
        if node.state_file_state == TailscaleStateFileState::Missing {
            // A sealed Missing fact authorizes only no write. A newly present file
            // must not fall through to a cached-profile or unsealed projection.
            return match std::fs::symlink_metadata(&node.state_file) {
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
                _ => Err(std::io::Error::other("stateRevisionChanged")),
            };
        }
        if node.state_file_state != TailscaleStateFileState::Regular {
            return Err(std::io::Error::other("profileBindingUnknown"));
        }
        if node.profile_state == TailscaleProfileState::Bound
            && node.writer_state != TailscaleWriterState::SealedDrained
        {
            return Err(std::io::Error::other("profileBindingUnknown"));
        }
        let provenance = if node.profile_state == TailscaleProfileState::Bound {
            AuthProjectionProvenance::BoundFingerprint(&node.profile_fingerprint)
        } else {
            AuthProjectionProvenance::CurrentFileReferences
        };
        self.tailscale_retire_auth_under_gate(
            id,
            gate,
            Some(attempt),
            provenance,
            Some(&node.state_file_revision),
        )
    }

    #[cfg(target_os = "ios")]
    pub(crate) async fn retire_tailscale_other_attempts_under_gate(
        &self,
        id: &str,
        gate: &tokio::sync::MutexGuard<'_, ()>,
        keep: &Arc<crate::runtime::tailscale_login_core::Attempt>,
    ) -> Result<(), String> {
        self.login_registry
            .retire_other_attempts_under_state_gate(id, gate, keep)
            .await
    }

    /// warp 待注销队列路径（供待注销队列 actor 持久化）。
    #[cfg(test)]
    #[must_use]
    pub fn warp_queue_path(&self) -> &Path {
        &self.warp_queue_path
    }

    /// 读待注销队列（缺失/损坏 → 空，best-effort 不 panic）。**须在持 `warp_queue_lock` 时调**。
    fn load_warp_queue(&self) -> Vec<PendingDeregisterEntry> {
        match std::fs::read_to_string(&self.warp_queue_path) {
            Ok(text) => match serde_json::from_str(&text) {
                Ok(queue) => queue,
                Err(e) => {
                    // 只记解析位置，不打印队列正文（正文含设备 token）。
                    log::warn!("warp 待注销队列损坏，忽略本轮内容: {e}");
                    Vec::new()
                }
            },
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Vec::new(),
            Err(e) => {
                log::warn!("warp 待注销队列读取失败: {e}");
                Vec::new()
            }
        }
    }

    /// 原子写待注销队列（临时文件 + rename）。调用方决定失败是 best-effort 还是保留 Apply 意图重试。
    /// **须在持 `warp_queue_lock` 时调**。
    fn save_warp_queue(&self, queue: &[PendingDeregisterEntry]) -> Result<(), String> {
        let text =
            serde_json::to_string(queue).map_err(|e| format!("warp 待注销队列序列化失败: {e}"))?;
        polaris_store::fs::durable_atomic_write(
            &self.warp_queue_path,
            &text,
            &polaris_store::fs::random_tmp_suffix(),
        )
        .map(|_| ())
        .map_err(|error| format!("warp 待注销队列持久写入失败: {error}"))
    }

    /// WARP 节点删除时把远端自删凭据入待注销队列（防孤儿设备计费）。上游 `enqueuePendingDeregister`。
    /// 落盘后由 drain 循环（[`Self::spawn_warp_drain`]）在启动 + 定时 tick 时消费。队列护栏（去最旧超上限）
    /// 与「注销/丢弃/重试」分类判定全在 crate 纯逻辑（`warp.rs`），本层只做锁 + 文件 I/O 装配。
    #[cfg(test)]
    pub fn enqueue_warp_deregister(&self, device_id: &str, token: &str) {
        if let Err(error) = self.try_enqueue_warp_deregister(device_id, token) {
            log::warn!("{error}");
        }
    }

    /// 延迟删除事务使用的可靠入队腿：只有持久队列原子写成功才返回成功；否则上层保留删除意图重试。
    pub(crate) fn try_enqueue_warp_deregister(
        &self,
        device_id: &str,
        token: &str,
    ) -> Result<(), String> {
        if device_id.is_empty() || token.is_empty() {
            return Err("warp 设备注销未入队：缺少设备凭据".to_string());
        }
        let _guard = self
            .warp_queue_lock
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let queue = self.load_warp_queue();
        let entry = PendingDeregisterEntry {
            device_id: device_id.to_string(),
            token: token.to_string(),
            enqueued_at: now_millis(),
        };
        let (next, dropped) = enqueue_pending_deregister(&queue, entry);
        for d in &dropped {
            log::warn!(
                "warp 待注销队列超上限，丢弃最旧 device={}…",
                id_prefix(&d.device_id)
            );
        }
        self.save_warp_queue(&next)?;
        self.warp_queue_changed.notify_one();
        log::debug!(
            "warp 设备注销已入队：device={}…，队列长度={}",
            id_prefix(device_id),
            next.len()
        );
        Ok(())
    }

    /// drain 一遍队列：超龄条目直接出队（不调网络）；在龄条目调 crate `WarpService::unregister`
    /// （真 CF DELETE），按返回 Done/Drop 出队、Retry 留队。**读→改→写**两段各在锁内、网络调用在锁外，
    /// 出队按精确条目匹配（reload 后 retain），故与并发 `enqueue_warp_deregister` 不丢新入队条目。
    pub async fn drain_warp_deregister_once(&self, http: &Arc<HttpRuntime>) {
        let now = now_millis();
        // ① 锁内取快照 + 算计划（纯逻辑，crate）。
        let (plan, deferred) = {
            let _guard = self
                .warp_queue_lock
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let snapshot = self.load_warp_queue();
            if snapshot.is_empty() {
                return;
            }
            plan_deregister_drain(&snapshot, now)
        };
        let eligible = plan
            .iter()
            .filter(|item| item.action == DrainAction::Eligible)
            .count();
        let expired = plan.len().saturating_sub(eligible);
        log::debug!(
            "warp 设备注销队列 drain：eligible={eligible}, expired={expired}, deferred={}",
            deferred.len()
        );
        // ② 锁外跑网络（unregister 是 crate 纯编排 + 真 HTTP；drain 用占位种子——unregister 不碰 keypair）。
        let svc = warp_service(http.clone(), [0u8; 32]);
        let mut eligible_results: Vec<DeregisterResult> = Vec::new();
        for item in &plan {
            if item.action == DrainAction::Eligible {
                eligible_results.push(
                    svc.unregister(&item.entry.device_id, &item.entry.token)
                        .await,
                );
            }
        }
        let to_remove = plan_removals(&plan, &eligible_results);
        if to_remove.is_empty() {
            return;
        }
        // ③ 锁内 reload + 精确出队 + 回写（reload 保住网络期间的并发新入队）。
        let _guard = self
            .warp_queue_lock
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let current = self.load_warp_queue();
        let next = retain_unresolved(current, &to_remove);
        if let Err(error) = self.save_warp_queue(&next) {
            log::warn!("{error}");
        }
        log::debug!(
            "warp 设备注销队列 drain 完成：移除={}，剩余={}",
            to_remove.len(),
            next.len()
        );
    }

    /// Drain the queue at startup and when notified on the owning app executor.
    pub fn spawn_warp_drain(
        self: Arc<Self>,
        http: Arc<HttpRuntime>,
        executor: &tokio::runtime::Handle,
    ) {
        executor.spawn(async move {
            // 启动即 drain（消化上次会话遗留的孤儿设备）。
            self.drain_warp_deregister_once(&http).await;
            let mut ticker = tokio::time::interval(WARP_DRAIN_INTERVAL);
            ticker.tick().await; // 首 tick 立即返回，跳过（启动已 drain）。
            loop {
                tokio::select! {
                    _ = ticker.tick() => {}
                    _ = self.warp_queue_changed.notified() => {}
                }
                self.drain_warp_deregister_once(&http).await;
            }
        });
    }

    pub async fn prepare_tailscale_login(
        &self,
        server_id: &str,
        attempt_id: &str,
        form_id: Option<&str>,
        from_main_window: bool,
    ) -> Result<(), String> {
        self.login_registry
            .prepare_for_form(server_id, attempt_id, form_id, from_main_window)
            .await
    }

    #[cfg(desktop)]
    pub(crate) fn retire_main_window_tailscale_drafts(&self) {
        self.login_registry.retire_main_window_drafts();
    }

    pub(crate) fn provisional_tailscale_draft_attempt(
        &self,
        server_id: &str,
        attempt_id: &str,
    ) -> Option<Arc<crate::runtime::tailscale_login_core::Attempt>> {
        self.login_registry
            .provisional_draft_attempt(server_id, attempt_id)
    }

    pub(crate) fn provisional_tailscale_draft_requires_state(
        &self,
        server_id: &str,
        id: &str,
        gate: &tokio::sync::MutexGuard<'_, ()>,
    ) -> Option<bool> {
        self.login_registry
            .provisional_draft_requires_state(server_id, id, gate)
    }

    pub fn tailscale_login_progress(
        &self,
        server_id: &str,
        attempt_id: &str,
    ) -> Option<crate::runtime::tailscale_login_core::LoginProgressReceipt> {
        self.login_registry.login_progress(server_id, attempt_id)
    }

    pub async fn start_tailscale_login(
        &self,
        emitter: Arc<dyn AuthUrlEmitter>,
        server: &ServerConfig,
        request: crate::runtime::tailscale_login_core::LoginRequest,
        saved_server: &(dyn Fn() -> Result<ServerConfig, String> + Send + Sync),
        main_core: &(dyn Fn() -> crate::runtime::tailscale_login_core::MainLoginSnapshot
              + Send
              + Sync),
    ) -> StartLoginOutcome {
        self.login_registry
            .start_attempt_with_saved(
                server,
                &self.config_dir,
                request,
                saved_server,
                main_core,
                emitter,
            )
            .await
    }

    #[allow(
        clippy::too_many_arguments,
        reason = "normal login retains the frozen saved-config and epoch binding"
    )]
    pub async fn start_tailscale_login_with_normal_main(
        &self,
        emitter: Arc<dyn AuthUrlEmitter>,
        server: &ServerConfig,
        request: crate::runtime::tailscale_login_core::LoginRequest,
        saved_server: &(dyn Fn() -> Result<ServerConfig, String> + Send + Sync),
        main_core: &(dyn Fn() -> crate::runtime::tailscale_login_core::MainLoginSnapshot
              + Send
              + Sync),
        proxy: &Arc<crate::runtime::proxy::ProxyRuntime>,
        saved: &serde_json::Value,
        identity_epoch: Option<String>,
        candidate: &serde_json::Value,
        action_generation: u64,
    ) -> StartLoginOutcome {
        self.login_registry
            .start_attempt_with_normal_main(
                server,
                &self.config_dir,
                request,
                saved_server,
                main_core,
                emitter,
                proxy,
                saved,
                identity_epoch,
                candidate,
                action_generation,
            )
            .await
    }

    pub async fn cancel_tailscale_login_attempt(
        &self,
        server_id: &str,
        attempt_id: &str,
    ) -> Result<(), String> {
        self.login_registry
            .cancel_attempt(server_id, attempt_id)
            .await
    }

    pub async fn tailscale_state_gate(&self) -> tokio::sync::MutexGuard<'_, ()> {
        self.login_registry.state_gate().await
    }

    pub(crate) fn try_tailscale_state_gate(&self) -> Option<tokio::sync::MutexGuard<'_, ()>> {
        self.login_registry.try_state_gate()
    }

    pub(crate) fn mint_tailscale_main_birth(
        &self,
    ) -> crate::runtime::tailscale_login_core::MainBirthToken {
        self.login_registry.mint_main_birth()
    }

    pub(crate) async fn reserve_tailscale_main_states<'a, 'g>(
        &'a self,
        generated: &serde_json::Value,
        gate: &'g tokio::sync::MutexGuard<'a, ()>,
        token: crate::runtime::tailscale_login_core::MainBirthToken,
    ) -> Result<crate::runtime::tailscale_login_core::MainReservation<'a, 'g>, String> {
        self.login_registry
            .reserve_main_states(generated, &self.config_dir, gate, token)
            .await
    }

    /// Reserve a connected apply's Tailscale adds and removals under the
    /// running birth (design 5.2, 5.3).
    pub(crate) fn reserve_tailscale_runtime(
        &self,
        gate: &tokio::sync::MutexGuard<'_, ()>,
        token: &crate::runtime::tailscale_login_core::MainBirthToken,
        txn: crate::runtime::tailscale_login_core::TxnKey,
        added: &[serde_json::Value],
        removed: &[String],
    ) -> Result<
        crate::runtime::tailscale_login_core::RuntimeClaimGuard,
        crate::runtime::tailscale_login_core::ClaimError,
    > {
        self.login_registry
            .reserve_runtime(gate, token, txn, &self.config_dir, added, removed)
    }

    pub(crate) fn arm_tailscale_runtime(
        &self,
        guard: &mut crate::runtime::tailscale_login_core::RuntimeClaimGuard,
    ) -> Result<(), crate::runtime::tailscale_login_core::ClaimError> {
        guard.arm(&self.login_registry)
    }

    pub(crate) fn settle_tailscale_runtime(
        &self,
        guard: &crate::runtime::tailscale_login_core::RuntimeClaimGuard,
        outcome: crate::runtime::tailscale_login_core::Settle,
    ) -> bool {
        self.login_registry
            .settle_runtime(guard.token(), guard.txn(), outcome)
    }

    pub(crate) fn observe_tailscale_runtime_drain(
        &self,
        guard: &crate::runtime::tailscale_login_core::RuntimeClaimGuard,
        drain: crate::runtime::tailscale_login_core::Drain,
    ) -> bool {
        self.login_registry
            .observe_runtime_drain(guard.token(), guard.txn(), drain)
    }

    pub(crate) fn tailscale_runtime_add_blocked(&self, server_id: &str) -> bool {
        self.login_registry.runtime_add_blocked(server_id)
    }

    pub(crate) fn tailscale_main_entry_state(
        &self,
        server_id: &str,
    ) -> Option<crate::runtime::tailscale_login_core::ClaimStateKind> {
        self.login_registry.main_entry_state(server_id)
    }

    pub(crate) fn release_tailscale_main_states_if_token(
        &self,
        token: &crate::runtime::tailscale_login_core::MainBirthToken,
        gate: &tokio::sync::MutexGuard<'_, ()>,
    ) -> Result<bool, String> {
        self.login_registry
            .release_main_states_if_token(token, gate)
    }

    #[cfg(any(not(target_os = "android"), test))]
    pub(crate) fn assert_tailscale_main_claims_drained(
        &self,
        gate: &tokio::sync::MutexGuard<'_, ()>,
    ) -> Result<(), String> {
        self.login_registry.assert_main_claims_drained(gate)
    }

    #[cfg(any(target_os = "ios", target_os = "android"))]
    pub(crate) fn tailscale_main_scope_if_token(
        &self,
        token: &crate::runtime::tailscale_login_core::MainBirthToken,
        gate: &tokio::sync::MutexGuard<'_, ()>,
    ) -> Result<Vec<(String, String, String)>, String> {
        self.login_registry.main_scope_if_token(token, gate)
    }

    #[cfg(target_os = "ios")]
    pub(crate) fn bind_tailscale_main_actual_scope(
        &self,
        token: &crate::runtime::tailscale_login_core::MainBirthToken,
        gate: &tokio::sync::MutexGuard<'_, ()>,
        digest: &str,
        runs: &[polaris_ios_services::TailscaleStoreRetirementInstance],
        hot: bool,
    ) -> Result<bool, String> {
        self.login_registry
            .bind_main_actual_scope(token, gate, &self.config_dir, digest, runs, hot)
    }

    #[cfg(target_os = "ios")]
    pub(crate) fn bind_tailscale_main_ready_scope(
        &self,
        token: &crate::runtime::tailscale_login_core::MainBirthToken,
        gate: &tokio::sync::MutexGuard<'_, ()>,
        ready: &polaris_ios_services::ReadySessionReceipt,
    ) -> Result<(), String> {
        if let Some(scope) = ready.managed_cold_store_scope() {
            return self.login_registry.bind_main_managed_cold_scope(
                token,
                gate,
                &self.config_dir,
                scope,
            );
        }
        self.bind_tailscale_main_actual_scope(
            token,
            gate,
            ready.config_digest(),
            ready.original_instances(),
            false,
        )
        .map(|_| ())
    }

    #[cfg(test)]
    pub(crate) fn poison_tailscale_main_claim_lock_for_test(&self) {
        self.login_registry.poison_main_claim_lock_for_test();
    }

    #[cfg(any(target_os = "android", test))]
    pub fn main_owns_tailscale(&self, id: &str, alive: bool) -> bool {
        self.login_registry.main_owns(id, alive)
    }

    // Compatibility fixture for the original guarded auth-only body. Production
    // now also fences the original saved credential CAS in the entry below.
    #[cfg(test)]
    pub async fn logout_tailscale_safely(
        &self,
        id: &str,
        main_alive: &(dyn Fn() -> bool + Send + Sync),
        keep_attempt: Option<&str>,
    ) -> std::io::Result<bool> {
        self.login_registry
            .logout(id, main_alive, keep_attempt, |gate| {
                self.tailscale_retire_auth_under_gate(
                    id,
                    gate,
                    None,
                    polaris_mesh::tailscale_state::AuthProjectionProvenance::CurrentFileReferences,
                    None,
                )
            })
            .await
    }

    #[cfg(any(not(target_os = "ios"), test))]
    pub(crate) async fn logout_tailscale_with_credentials(
        &self,
        id: &str,
        proxy: &Arc<crate::runtime::proxy::ProxyRuntime>,
        saved: &serde_json::Value,
        generation: u64,
        keep_attempt: Option<&str>,
    ) -> std::io::Result<bool> {
        #[cfg(target_os = "android")]
        {
            if keep_attempt.is_some() {
                return Err(std::io::Error::other("Login request ownership changed"));
            }
            return self
                .login_registry
                .logout_with_android_store(id, proxy, saved, generation)
                .await
                .map(|()| true)
                .map_err(std::io::Error::other);
        }
        #[cfg(not(target_os = "android"))]
        {
            let _lease = proxy
                .tailscale_action_lease()
                .map_err(std::io::Error::other)?;
            self.login_registry
                .logout(
                    id,
                    &|| proxy.tailscale_writer_alive(),
                    keep_attempt,
                    |gate| {
                        proxy
                            .commit_tailscale_credential(saved, id, generation, None, |current| {
                                self.tailscale_retire_pc_auth_under_gate(id, gate, None)
                                    .map_err(|_| "stateRevisionChanged")?;
                                crate::runtime::tailscale_login_core::park_saved_tailscale_key(
                                    current, id,
                                )
                            })
                            .map(|_| ())
                            .map_err(std::io::Error::other)
                    },
                )
                .await
        }
    }

    #[cfg(target_os = "ios")]
    pub(crate) async fn logout_tailscale_with_normal_main(
        &self,
        id: &str,
        proxy: &Arc<crate::runtime::proxy::ProxyRuntime>,
        saved: &serde_json::Value,
        generation: u64,
    ) -> Result<(), (String, String)> {
        self.login_registry
            .logout_with_normal_main(id, proxy, saved, generation)
            .await
    }

    /// PID 保留至进程被收割；主核清扫持有同一 state gate。
    #[must_use]
    pub fn inflight_login_core_pids(&self) -> Vec<u32> {
        self.login_registry.inflight_login_pids()
    }

    /// **测试专用**：暴露登录注册表本体，供跨模块行为门登记/注销假的在飞条目。
    /// 读侧仍走生产的 [`Self::inflight_login_core_pids`]。
    #[cfg(test)]
    pub(crate) fn login_registry_for_test(&self) -> &LoginCoreRegistry {
        &self.login_registry
    }

    #[cfg(test)]
    pub(crate) fn with_login_registry_for_test(
        config_dir: PathBuf,
        registry: LoginCoreRegistry,
    ) -> Self {
        let mut runtime = Self::new(config_dir);
        runtime.login_registry = registry;
        runtime
    }
}

// ── WARP 服务装配（注入真实 HTTP + keypair + 日志，供 warp_register/warp_apply_license 命令）─────
//
// `polaris_mesh::WarpService<H,K,L>` 是纯逻辑编排（register/applyLicense/unregister），把网络/密钥/日志
// 抽象成 trait。本层注入三个真实实现：
//   H = [`HttpWarpAdapter`]：转发到 [`HttpRuntime`] 的 `WarpHttp` 实现（reqwest+rustls，见 runtime/http.rs）。
//   K = [`SeededWarpKeypair`]：ring CSPRNG 出种子 + RFC 7748 X25519 出公钥（见 runtime/x25519.rs）。
//   L = [`LogWarpLog`]：转发到 `log` crate。

/// 把 `Arc<HttpRuntime>` 适配成 `WarpHttp`（`HttpRuntime` 已实现 `WarpHttp`，此处只做 Arc 转发）。
///
/// 为何要 newtype：`WarpService` 按值持有 `H: WarpHttp`，而命令层握的是 `Arc<HttpRuntime>`；
/// `impl WarpHttp for Arc<HttpRuntime>` 触孤儿规则（trait 与 `Arc` 皆非本 crate）。故 newtype 绕开。
pub struct HttpWarpAdapter(Arc<HttpRuntime>);

#[async_trait]
impl WarpHttp for HttpWarpAdapter {
    async fn json_request(&self, req: &WarpHttpRequest) -> Result<String, String> {
        self.0.json_request(req).await
    }
    async fn status_request(&self, req: &WarpHttpRequest) -> Result<WarpHttpResponse, String> {
        self.0.status_request(req).await
    }
}

/// 由固定 32 字节种子产出 WARP 的 WG keypair（base64 私钥 = 裸种子，公钥 = X25519(种子, 基点)）。
///
/// 种子在命令层用 CSPRNG 预生成（[`generate_warp_seed`]，可失败 → 结构化 error），本类型的
/// `generate_keypair` 遂是**确定性、不可失败**（X25519 标量乘无失败态），满足 `WarpKeypair` 的无错契约。
/// 对齐 上游 `WarpService.generateKeyPair`：存储私钥为**未裁剪**的裸种子（node PKCS8 末 32 字节同款）。
pub struct SeededWarpKeypair {
    seed: [u8; 32],
}

impl WarpKeypair for SeededWarpKeypair {
    fn generate_keypair(&self) -> (String, String) {
        let public = x25519::x25519_base(&self.seed);
        (base64_encode(&self.seed), base64_encode(&public))
    }
}

/// WARP 日志：转发到 `log` crate（对齐 上游 `LogManager` 的 info/warn/error 落盘最小面）。
pub struct LogWarpLog;

impl WarpLog for LogWarpLog {
    fn log(&self, level: &str, message: &str) {
        match level {
            "error" => log::error!("[WarpService] {message}"),
            "warn" => log::warn!("[WarpService] {message}"),
            _ => log::info!("[WarpService] {message}"),
        }
    }
}

/// 用 CSPRNG 生成 32 字节 WARP 私钥种子。
///
/// # Errors
/// 系统 CSPRNG 不可用（`GetRandomFailed`）。
pub fn generate_warp_seed() -> Result<[u8; 32], String> {
    let mut seed = [0u8; 32];
    getrandom::fill(&mut seed).map_err(|_| "系统随机源不可用，无法生成 WARP 密钥".to_string())?;
    Ok(seed)
}

/// 装配一个 WARP 服务（注入真实 HTTP + 给定种子的 keypair + 日志）。
///
/// register 路径传 [`generate_warp_seed`] 出的真种子；applyLicense 路径不触碰 keypair（`WarpService::apply_license`
/// 从不调 `generate_keypair`），故可传占位种子 `[0u8; 32]`（永不被用到）。
#[must_use]
pub fn warp_service(
    http: Arc<HttpRuntime>,
    seed: [u8; 32],
) -> WarpService<HttpWarpAdapter, SeededWarpKeypair, LogWarpLog> {
    WarpService::new(
        HttpWarpAdapter(http),
        SeededWarpKeypair { seed },
        LogWarpLog,
    )
}

/// 标准 base64 编码（带 padding）。WARP 的 32 字节私钥/公钥 → 44 字符 base64。
/// 单一用途 32→44，`base64` crate 已在图中但避免升级为直接依赖（禁引新依赖）→ 最小实现。
/// Tailcat 客户端密钥对（`commands::server::tailcat_keypair`）同为 32→44，复用本函数。
pub(crate) fn base64_encode(input: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = u32::from(chunk[0]);
        let b1 = u32::from(*chunk.get(1).unwrap_or(&0));
        let b2 = u32::from(*chunk.get(2).unwrap_or(&0));
        let n = (b0 << 16) | (b1 << 8) | b2;
        out.push(T[((n >> 18) & 0x3f) as usize] as char);
        out.push(T[((n >> 12) & 0x3f) as usize] as char);
        out.push(if chunk.len() > 1 {
            T[((n >> 6) & 0x3f) as usize] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            T[(n & 0x3f) as usize] as char
        } else {
            '='
        });
    }
    out
}

/// 当前 unix 毫秒（对齐 上游 `Date.now()`）。时钟异常 → 0（不 panic）。
fn now_millis() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .ok()
        .and_then(|d| u64::try_from(d.as_millis()).ok())
        .unwrap_or(0)
}

/// deviceId 日志前缀（绝不打全 id/token）。
fn id_prefix(device_id: &str) -> String {
    device_id.chars().take(8).collect()
}

/// drain 计划 + 各 Eligible 条目的注销结果 → 应出队条目集（纯逻辑，便于变异测试）。
///
/// - `Expire`：超龄放弃，出队；
/// - `Eligible` 且 `Done`/`Drop`：注销成功或凭据死，出队；
/// - `Eligible` 且 `Retry`：留队（不入移除集）。
///
/// `eligible_results` 与 plan 中 `Eligible` 条目**按序一一对应**（drain 顺序遍历产出）。缺项兜底 `Retry`（留队，
/// 宁可多试一次不误删）。
fn plan_removals(
    plan: &[DrainPlanItem],
    eligible_results: &[DeregisterResult],
) -> Vec<PendingDeregisterEntry> {
    let mut remove = Vec::new();
    let mut ri = 0usize;
    for item in plan {
        match item.action {
            DrainAction::Expire => remove.push(item.entry.clone()),
            DrainAction::Eligible => {
                let result = eligible_results
                    .get(ri)
                    .copied()
                    .unwrap_or(DeregisterResult::Retry);
                ri += 1;
                if matches!(result, DeregisterResult::Done | DeregisterResult::Drop) {
                    remove.push(item.entry.clone());
                }
            }
        }
    }
    remove
}

/// 从当前队列剔除已解决（出队）条目，保留其余（含 Retry + 网络期间的并发新入队）。精确条目匹配
/// （`PendingDeregisterEntry` 全字段 `Eq`，含 `enqueued_at`）→ 不误删同 device 的另一次入队。
fn retain_unresolved(
    current: Vec<PendingDeregisterEntry>,
    removed: &[PendingDeregisterEntry],
) -> Vec<PendingDeregisterEntry> {
    current
        .into_iter()
        .filter(|e| !removed.contains(e))
        .collect()
}

// Readback for a legacy Core retiring its own scoped routes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg(any(target_os = "macos", test))]
struct MacosUtunSocket {
    pid: u32,
    generation: u64,
}

#[cfg(target_os = "macos")]
async fn read_macos_utun_sockets() -> Option<BTreeMap<String, MacosUtunSocket>> {
    let output = run_command_stdout("/usr/sbin/netstat", &["-anv", "-f", "system"]).await?;
    parse_macos_utun_sockets(&output)
}

/// The kernel detaches a scoped default with its owning utun. Confirm that
/// the reaped Core has no utun control sockets; do not delete by interface name.
#[cfg(target_os = "macos")]
pub(super) async fn verify_macos_utun_retired(pid: u32) -> bool {
    read_macos_utun_sockets()
        .await
        .is_some_and(|sockets| sockets.values().all(|socket| socket.pid != pid))
}

#[cfg(any(target_os = "macos", test))]
fn parse_macos_utun_sockets(stdout: &str) -> Option<BTreeMap<String, MacosUtunSocket>> {
    let mut lines = stdout
        .lines()
        .skip_while(|line| *line != "Active kernel control sockets");
    lines.next()?;
    let header: Vec<_> = lines.next()?.split_whitespace().collect();
    let column = |name| header.iter().position(|column| *column == name);
    let (pid, generation, unit, name) = (
        column("process:pid")?,
        column("gencnt")?,
        column("unit")?,
        column("name")?,
    );
    let mut sockets = BTreeMap::new();
    for line in lines.take_while(|line| !line.starts_with("Active ")) {
        if line.starts_with("Some ") {
            return None; // The kernel reported a changing socket inventory.
        }
        let fields: Vec<_> = line.split_whitespace().collect();
        if !fields.ends_with(&["com.apple.net.utun_control"]) {
            continue;
        }
        if fields.len() != header.len() || fields[name] != "com.apple.net.utun_control" {
            return None;
        }
        let pid = fields[pid].rsplit_once(':')?.1.parse().ok()?;
        let generation = u64::from_str_radix(fields[generation], 16).ok()?;
        // XNU if_utun.c names this interface after its control socket's unit minus one.
        let index = fields[unit].parse::<u32>().ok()?.checked_sub(1)?;
        if generation == 0
            || sockets
                .insert(format!("utun{index}"), MacosUtunSocket { pid, generation })
                .is_some()
        {
            return None;
        }
    }
    Some(sockets)
}

// Parse only successful, structured inventories. Unknown shapes remain cleanup debt.
#[cfg(any(target_os = "linux", test))]
fn linux_exit_route_inventory_absent(
    routes: &serde_json::Value,
    rules: &serde_json::Value,
    iface: &str,
    cidrs: &[String],
) -> bool {
    let (Some(routes), Some(rules)) = (routes.as_array(), rules.as_array()) else {
        return false;
    };
    let numeric_table = |table: &serde_json::Value| {
        table
            .as_u64()
            .or_else(|| {
                table.as_str().and_then(|value| {
                    if value.is_empty() || !value.bytes().all(|byte| byte.is_ascii_digit()) {
                        None
                    } else {
                        value.parse::<u64>().ok()
                    }
                })
            })
            .filter(|table| *table <= u64::from(u32::MAX))
    };
    for route in routes {
        let Some(object) = route.as_object() else {
            return false;
        };
        let destination = object.get("dst").and_then(serde_json::Value::as_str);
        let relevant = object.get("dev").and_then(serde_json::Value::as_str) == Some(iface)
            || destination.is_some_and(|destination| {
                cidrs.iter().any(|cidr| {
                    cidr == destination
                        || (destination == "default" && (cidr == "0.0.0.0/0" || cidr == "::/0"))
                })
            });
        match object.get("table").and_then(&numeric_table) {
            Some(7732) => {
                if destination.is_none() || relevant {
                    return false;
                }
            }
            Some(_) => {} // A known different table cannot contain our route.
            None if relevant => return false,
            None => {} // Unrelated inventory does not establish or disprove our ownership.
        }
    }
    for rule in rules {
        let Some(object) = rule.as_object() else {
            return false;
        };
        if object.get("oif").and_then(serde_json::Value::as_str) != Some(iface) {
            continue;
        }
        match object.get("table").and_then(&numeric_table) {
            Some(7732) | None => return false,
            Some(_) => {} // Only a verified different numeric table may be ignored.
        }
    }
    true
}

// Keep all-table inventory: an absent dedicated table may make a targeted dump
// fail rather than return []. Numeric details distinguish relevant table identities.
#[cfg(any(target_os = "linux", test))]
fn linux_exit_route_inventory_args(family: &str) -> [Vec<&str>; 2] {
    [
        vec![
            family, "-j", "-N", "-details", "route", "show", "table", "all",
        ],
        vec![family, "-j", "-N", "-details", "rule", "show"],
    ]
}

// A failed, oversized or timed-out query is unknown, never proof of cleanup.
#[cfg(target_os = "linux")]
async fn read_linux_exit_route_inventory(
    mut command: tokio::process::Command,
) -> Option<serde_json::Value> {
    use std::process::Stdio;
    use tokio::io::AsyncReadExt;

    const MAX_BYTES: u64 = 4 * 1024 * 1024;
    let mut child = command
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .ok()?;
    let stdout = child.stdout.take()?;
    let query = async {
        let mut bytes = Vec::new();
        stdout
            .take(MAX_BYTES + 1)
            .read_to_end(&mut bytes)
            .await
            .ok()?;
        if bytes.len() as u64 > MAX_BYTES || !child.wait().await.ok()?.success() {
            return None;
        }
        serde_json::from_slice(&bytes).ok()
    };
    let result = tokio::time::timeout(std::time::Duration::from_secs(2), query).await;
    // kill_on_drop also covers cancellation by the caller. On normal failure,
    // kill and reap explicitly; do not leave a producer blocked on a full pipe.
    if !matches!(result, Ok(Some(_))) {
        let _ = child.kill().await;
    }
    result.ok().flatten()
}

// The previous generated file survives a cold host or orphan sweep. Its
// legacy Tailscale endpoint only authorizes readback of the reserved table.
#[cfg(target_os = "linux")]
pub(super) fn legacy_linux_exit_may_remain(config_path: &Path) -> bool {
    use std::io::Read;

    let Ok(file) = std::fs::File::open(config_path) else {
        return false;
    };
    let mut bytes = Vec::new();
    if file
        .take(4 * 1024 * 1024 + 1)
        .read_to_end(&mut bytes)
        .is_err()
        || bytes.len() > 4 * 1024 * 1024
    {
        return false;
    }
    serde_json::from_slice::<serde_json::Value>(&bytes).is_ok_and(|config| {
        config.get("endpoints").and_then(serde_json::Value::as_array).is_some_and(|endpoints| {
            endpoints.iter().any(|endpoint| {
                endpoint.get("type").and_then(serde_json::Value::as_str) == Some("tailscale")
                    && polaris_config_engine::builder::system_interfaces::raw_endpoint_requests_system_interface(endpoint)
            })
        })
    })
}

#[cfg(target_os = "linux")]
pub(super) async fn verify_linux_exit_route_absent() -> bool {
    // These names and prefixes identify the routes of the retired implementation.
    let defaults = ["0.0.0.0/0", "::/0"].map(str::to_owned);
    for family in ["-4", "-6"] {
        let mut inventories = Vec::new();
        for args in linux_exit_route_inventory_args(family) {
            let mut command = tokio::process::Command::new("ip");
            command.env("LC_ALL", "C").args(args);
            let Some(value) = read_linux_exit_route_inventory(command).await else {
                return false;
            };
            inventories.push(value);
        }
        if !linux_exit_route_inventory_absent(
            &inventories[0],
            &inventories[1],
            "polaris-ts",
            &defaults,
        ) {
            return false;
        }
    }
    true
}

#[cfg(target_os = "macos")]
async fn run_command_stdout(program: &str, args: &[&str]) -> Option<String> {
    let mut command = tokio::process::Command::new(program);
    let out = command
        .kill_on_drop(true)
        .env("LC_ALL", "C")
        .args(args)
        .output();
    let out = tokio::time::timeout(Duration::from_secs(2), out)
        .await
        .ok()?
        .ok()?;
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).into_owned())
}

#[cfg(test)]
mod tests;

#[cfg(test)]
#[path = "mesh/audit_tests.rs"]
mod audit_tests;
