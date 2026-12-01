//! Wire 命令名常量（Polaris 行协议第二行 `<command>` 的全部取值，逐平台对照 Go 源 `case "<cmd>":` 分支）。
//!
//! 这些常量是 wire 兼容性的硬约束：改名 = 协议破坏（已部署 helper 不识别）。三平台共用的命令定义在
//! [`common`]；平台专属的（mac 的 `flush-dns`/`install-core`/`default-restore`、win 的 `uninstall`/`iface-metric`、
//! linux 的 `install-core`）分别定义在各自模块 —— 调用方据此裁剪（`Command` 平台标记不可做的部分由
//! helper-client / 各 helper crate 的平台 trait 承接）。

#![allow(clippy::module_inception)]

/// 三平台共用的命令名（mac/win/linux 的 `case` 分支同名）。
///
/// 对照：
/// - mac `helper/helper.go:421-444,507,580`：ping/version/start/stop/status/cleanup + freeport/route-add/route-del。
/// - win `helper-win/helper.go:177-211,212-275,295-337,338`：ping/version/start/stop/status/cleanup +
///   freeport/route-add/route-del（注意 win 的 route-add/del 在 mac 后追加，proto v2）。
/// - linux `helper-linux/helper.go:345-482`：ping/version/start/stop/status/cleanup/freeport/install-core。
pub mod common {
    /// `OK pong uid=<n> v<ver> [build=<id>]`（三平台握手；build 为 Polaris 向后兼容扩展）。
    pub const PING: &str = "ping";
    /// `OK <ver>`（mac/win/linux，纯协议版本查询）。
    pub const VERSION: &str = "version";
    pub const CORE_STATUS: &str = "core-status";
    /// `OK installed`: the helper loads the selected Core only from its own
    /// administrator-owned installation directory. No client path or hash is read.
    pub const INSTALL_BUNDLED_CORE: &str = "install-bundled-core";
    /// Optional macOS/Windows admission of an exact Core from the official release.
    pub const INSTALL_TRUSTED_RELEASE_CORE: &str = "install-trusted-release-core";
    pub const PREPARE_HELPER_UPGRADE: &str = "prepare-helper-upgrade";
    pub const CANCEL_HELPER_UPGRADE: &str = "cancel-helper-upgrade";
    pub const NATIVE_START_PINNED_BIRTH: &str = "start-native-pinned-birth-safe";
    /// `OK started <pid>` / `OK already <pid>` / `ERR ...`（启核，参数最多）。
    pub const START: &str = "start";
    /// `OK stopped <pid>` / `OK notrunning`（停核，TERM→等→KILL 后台收割）。
    pub const STOP: &str = "stop";
    /// `OK running <pid>` / `OK stopped`（查核状态）。
    pub const STATUS: &str = "status";
    /// macOS/Windows native admission; legacy helpers reject before spawning.
    pub const NATIVE_START_BIRTH: &str = "start-native-birth-safe";
    /// Read-only native custody capability.
    pub const NATIVE_STATUS_BIRTH: &str = "status-native-birth-safe";
    /// Stop one exact native child birth and complete its platform tail.
    pub const NATIVE_STOP_BIRTH: &str = "stop-native-birth-safe";
    /// `OK cleaned`（兜底清所有锁定二进制实例 + 摘 child）。
    pub const CLEANUP: &str = "cleanup";
    /// `OK helper-logs <json-string>`：只读取 helper 内存日志里属主为调用方或全局的记录。
    /// 兼容扩展，不提升协议版本：旧 helper 回裸 `ERR unknown`。
    pub const HELPER_LOGS: &str = "helper-logs";
    /// `OK free` / `OK killed <pids>` / `OK foreign <names>` / `ERR bad-port`（按端口定位 LISTEN 持有者）。
    pub const FREEPORT: &str = "freeport";
    /// `OK route`（出口托管接口装 ifscope/per-iface 路由，mac proto v7 / win proto v2）。
    pub const ROUTE_ADD: &str = "route-add";
    /// `OK route`（同上的删除侧，幂等 best-effort）。
    pub const ROUTE_DEL: &str = "route-del";
}

/// macOS 专属命令（移植自 `helper/helper.go`）。
pub mod mac {
    /// macOS helper 单个 token/command/argument 行的读取阶段硬上限。
    pub const MAX_WIRE_LINE_BYTES: usize = 256 * 1024;
    /// `OK installed` / `ERR ...`（把 app 下载+预检的临时核 sha256 校验后 root 写锁定 coreDir + 签名 + 清 quarantine；
    /// mac proto v5）。
    pub const INSTALL_CORE: &str = "install-core";
    /// `OK default-restore` / `ERR bad-gateway`（补回停核后被 sing-tun setRoutes 误删的 en0 全局默认路由；mac proto v8）。
    pub const DEFAULT_RESTORE: &str = "default-restore";
    /// `OK flushed` / `OK flushed-partial ...` / `ERR dscacheutil ...`（root 刷系统 DNS 缓存：
    /// dscacheutil + HUP mDNSResponder；mac proto v9）。
    pub const FLUSH_DNS: &str = "flush-dns";
    /// `OK system-proxy` / `ERR system-proxy <detail>`：由已安装的 root helper 执行一笔
    /// SystemConfiguration 原生代理事务。payload 为 app 侧完整快照状态机生成的 hex(JSON)，
    /// helper 只接受受限的 enable/restore/clear 三类动作。
    pub const SYSTEM_PROXY_TRANSACTION: &str = "system-proxy-transaction";
    /// Compare-and-apply/restore variant. Once selected through the separate read-only capability
    /// probe below, every error is transaction-fatal and the app must not fall back to CLI writes.
    pub const SYSTEM_PROXY_COMPARE_TRANSACTION: &str = "system-proxy-compare-transaction";
    /// Pure capability probe for compare transactions. It has no payload and must never touch
    /// SystemConfiguration; old helpers reject it as `ERR unknown` before any write.
    pub const SYSTEM_PROXY_COMPARE_CAPABILITY: &str = "system-proxy-compare-capability";
}

/// Windows 专属命令（移植自 `helper-win/helper.go`）。
pub mod win {
    /// Native DNS API only. Old helpers reject instead of entering their ipconfig leg.
    pub const FLUSH_DNS_NATIVE: &str = "flush-dns-native";
    /// `OK uninstalling`（自卸载：收割 child → 派生 SYSTEM 旁路停删 SCM 服务 + 删 supportDir 含 helper.exe 自身；
    /// 零 UAC 主路径，`helper-win/helper.go:276-294`）。
    pub const UNINSTALL: &str = "uninstall";
    /// `OK iface-metric` / `ERR iface-denied` / `ERR bad-metric` / `ERR set-metric ...`（退役保留兼容：把内核接口
    /// metric 设高，PowerShell `Set-NetIPInterface`；win proto v3-v5，新客户端 EXPECTED_PROTO 已降回 v1 不再调用）。
    pub const IFACE_METRIC: &str = "iface-metric";
    // 注意：install-core 不在本模块 —— 三平台同名同参，常量取 [`super::mac::INSTALL_CORE`]。
    // （Windows 的 install-core 是 Polaris P4 新增，上游 Go `helper-win` 没有；那边的 `--coredir`
    // 是「接受并忽略」的空壳 flag，Polaris 这侧已删，coreDir 改由 `--support` 派生。）
}

/// Linux 专属命令（移植自 `helper-linux/helper.go`）。
pub mod linux {
    pub const START_PINNED_BIRTH: &str = "start-pinned-birth-safe";
    /// Exact helper-owned birth admission. Old helpers reject before spawning.
    pub const START_BIRTH_SAFE: &str = "start-birth-safe";
    /// Read the exact helper-owned birth, including its opaque birth token.
    pub const STATUS_BIRTH_SAFE: &str = "status-birth-safe";
    /// Stop only the exact helper-owned birth named by PID and birth token.
    pub const STOP_BIRTH_SAFE: &str = "stop-birth-safe";
    /// Atomic capability command for Linux Start under native-reap custody.
    /// A v1 helper does not recognize this token and rejects before mutation.
    pub const START_REAP_SAFE: &str = "start-reap-safe";
    /// Atomic capability command for Linux Stop whose success requires native
    /// reap. A v1 helper rejects it instead of returning an early `stopped`.
    pub const STOP_REAP_SAFE: &str = "stop-reap-safe";
    /// `OK installed` / `ERR ...`（与 mac 同构：临时核 sha256 校验后 root 写锁定 coreDir，逐文件 .new+rename 原子就位；
    /// linux proto v1）。
    pub const INSTALL_CORE: &str = "install-core";
    /// `OK resolved-dns-set` / `ERR ...`：把 systemd-resolved 的 Polaris TUN 链路指向受控 DNS，
    /// 并设置 route-only `~.`、关闭该链路的 DNSSEC/DoT（proto v1 兼容扩展）。
    pub const RESOLVED_DNS_SET: &str = "resolved-dns-set";
    /// `OK resolved-dns-reverted` / `ERR ...`：撤销 Polaris TUN 链路的 resolved 配置（proto v1 兼容扩展）。
    pub const RESOLVED_DNS_REVERT: &str = "resolved-dns-revert";
    /// Read-only exact current-birth/link/settings capture.
    pub const RESOLVED_DNS_SNAPSHOT: &str = "resolved-dns-snapshot-v1";
    /// Fixed-link same-birth/settings compare before set/revert.
    pub const RESOLVED_DNS_COMPARE: &str = "resolved-dns-compare-v1";
    // 注意：Linux **无** route-add/route-del/uninstall —— TUN 路由由核 sing-tun 自己装（CAP_NET_ADMIN 在 ambient set），
    // 卸载走 systemd unit disable+remove（非 socket 命令）。
}

#[cfg(test)]
mod tests;
