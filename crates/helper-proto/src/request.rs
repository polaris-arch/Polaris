//! 协议请求（Polaris 行协议请求侧的全部分类）。
//!
//! 请求帧结构（逐平台对照 Go 源 `handle()`/`readLine(r)` 序列）：
//!
//! **macOS**（`helper/helper.go:403-585`）：
//! ```text
//! 行1: <token>
//! 行2: <command>
//! 行3..: <命令特定参数行>（每行 readLine，含空格的路径整行传递）
//! ```
//!
//! **Windows**（`helper-win/helper.go:167-393`）：同 mac（命名管道 + token 行）。
//!
//! **Linux**（`helper-linux/helper.go:333-482`）：
//! ```text
//! （无 token 行 —— SO_PEERCRED 内核背书对端 uid）
//! 行1: <command>
//! 行2..: <命令特定参数行>
//! ```
//!
//! [`Request`] 枚举每个变体的字段严格对应 Go 源某 `case` 分支读取的参数行。序列化见
//! [`Request::write_args`]（写命令后的参数行，不含 token/command 行——那两行由帧层
//! `crate::codec` 的编帧函数按 [`crate::Platform`] 决定是否加 token 行）。

use crate::command;
use std::num::NonZeroU32;

/// Opaque identity minted once per helper-owned child birth.
///
/// This type only carries bytes. The helper must mint them from an OS random source;
/// PID, clocks, addresses, and `Arc` identity are not birth tokens.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct HelperBirthToken([u8; 16]);

impl HelperBirthToken {
    /// Wrap bytes obtained from the helper's OS random source.
    #[must_use]
    pub const fn from_bytes(bytes: [u8; 16]) -> Self {
        Self(bytes)
    }

    /// Parse exactly 32 lowercase hex digits. No trimming or aliases are accepted.
    #[must_use]
    pub fn parse_wire(wire: &str) -> Option<Self> {
        if wire.len() != 32 {
            return None;
        }
        let mut bytes = [0; 16];
        for (index, pair) in wire.as_bytes().as_chunks::<2>().0.iter().enumerate() {
            let digit = |byte| match byte {
                b'0'..=b'9' => Some(byte - b'0'),
                b'a'..=b'f' => Some(byte - b'a' + 10),
                _ => None,
            };
            bytes[index] = (digit(pair[0])? << 4) | digit(pair[1])?;
        }
        Some(Self(bytes))
    }

    /// Canonical 32-character lowercase hex wire token.
    #[must_use]
    pub fn to_wire(self) -> String {
        const HEX: &[u8; 16] = b"0123456789abcdef";
        let mut out = String::with_capacity(32);
        for byte in self.0 {
            out.push(HEX[(byte >> 4) as usize] as char);
            out.push(HEX[(byte & 0x0f) as usize] as char);
        }
        out
    }
}

impl std::fmt::Debug for HelperBirthToken {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("HelperBirthToken(..)")
    }
}

/// A PID alone is insufficient to name a helper-owned child across PID reuse.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct HelperBirthTarget {
    pub pid: NonZeroU32,
    pub birth: HelperBirthToken,
}

impl HelperBirthTarget {
    /// Parse exactly one canonical decimal PID and one birth token.
    #[must_use]
    pub fn parse_wire(pid: &str, birth: &str) -> Option<Self> {
        if pid.is_empty() || !pid.bytes().all(|byte| byte.is_ascii_digit()) {
            return None;
        }
        let parsed = pid.parse::<NonZeroU32>().ok()?;
        (parsed.to_string() == pid).then_some(Self {
            pid: parsed,
            birth: HelperBirthToken::parse_wire(birth)?,
        })
    }
}

/// Strict decoder for the complete `stop-birth-safe` argument list.
///
/// A missing, duplicate, or extra identity line is invalid. In particular it
/// must never become legacy `Stop(None)` or `LinuxStop { pid: None }`.
#[must_use]
pub fn parse_linux_birth_stop_args(lines: &[&str]) -> Option<HelperBirthTarget> {
    let [pid, birth] = lines else {
        return None;
    };
    HelperBirthTarget::parse_wire(pid, birth)
}

/// Strict decoder for macOS/Windows native-birth Stop arguments.
#[must_use]
pub fn parse_native_birth_stop_args(lines: &[&str]) -> Option<HelperBirthTarget> {
    parse_linux_birth_stop_args(lines)
}

/// `start` 命令的参数（三平台同构，`helper.go:508-513` 等）。
///
/// 行序（Go `readLine` 顺序）：
/// - mac/win：`cfg` / `log` / `fwd` / `ppid`（行3-6）
/// - linux：`singbox` / `cfg` / `log` / `fwd` / `ppid`（行2-6，多一个核路径行）
///
/// `ppid` 缺失/空 = 不启父死看护（兼容旧客户端，Go `strconv.Atoi("")` → 0）。
///
/// # macOS / Windows security boundary
///
/// token 与 `conf_dir` 都属于同一登录账户：该账户下的进程能读取 token，也能写入配置及其引用的
/// 相对资源。v1 的路径白名单只约束 helper 自己接收的 cfg/log 操作数，并不沙箱 root/SYSTEM child
/// 对配置内容的消费；因此它不承诺抵抗已经取得同账户执行权的恶意进程。若未来要扩大承诺，必须改为
/// 验证签名 app identity，并由 helper 生成/封存完整 config + resource closure；只 canonicalize 或
/// staging 主 JSON 不构成边界。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StartParams {
    /// 配置文件路径（必须在 confDir 白名单内，mac/win `cfgAllowed`）。
    pub cfg: String,
    /// 日志文件路径（sing-box 早期 stdout/stderr 重定向到此；可空）。
    pub log: String,
    /// allowLan 转发开关（`"0"` / `"1"`，按字符串下发对齐 Go `fwd == "1"`）。
    pub fwd: bool,
    /// 父 app PID（父死看护用；`None` = 不启看护，对应 Go `ppid <= 0` 分支）。
    pub parent_pid: Option<u32>,
}

/// Linux `start-reap-safe` 多一个核路径行（客户端传的 sing-box 路径，必须 == 锁定的 coreDir/sing-box，
/// `helper-linux/helper.go:401,417-420`）。封装为独立字段以便 mac/win 不带它。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LinuxStartParams {
    /// 客户端指定的核路径（helper 校验 == coreBin()，否则 `ERR core-path-denied`）。
    pub singbox_path: String,
    /// 共用 start 参数。
    pub common: StartParams,
}

/// `route-add` / `route-del` 的参数（mac/win，`helper.go:455-456` / `helper-win/helper.go:216-217`）。
///
/// `cidrs` 以逗号分隔下发（Go `strings.Split(cidrsLine, ",")`），每项须过 `net.ParseCIDR` 校验。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RouteParams {
    /// 内核接口名（须过平台 iface 白名单：mac `ifaceAllowed` 允许 polaris-ts/polaris-wg/utunN，
    /// win 允许 polaris-* 前缀）。
    pub iface: String,
    /// CIDR 列表（IPv4 或 IPv6，Go 按 `strings.Contains(c, ":")` 选族）。
    pub cidrs: Vec<String>,
}

/// `install-core` 的参数（mac/linux，`helper.go:583-584` / `helper-linux/helper.go:397-398`）。
///
/// `want_hash` 为 64 字符 hex sha256（Go `len(wantHash) != 64` 校验）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstallCoreParams {
    /// 临时核源目录（app 下载+预检后的用户可写区）。
    pub src_dir: String,
    /// 期望的 sing-box sha256（hex，64 字符）。
    pub want_hash: String,
}

/// Linux systemd-resolved 接管参数（proto v1 兼容扩展）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LinuxDnsSetParams {
    /// 必须是 [`crate::linux_dns::TUN_INTERFACE_NAME`]；helper 侧再次 fail-closed 校验。
    pub interface_name: String,
    /// 必须是 [`crate::linux_dns::CONTROLLED_DNS_IP`]；任意其它地址一律拒绝。
    pub server_ip: String,
}

/// 协议请求的全部分类。一个变体对应一个 wire 命令（[`command`] 常量）。
///
/// 序列化纪律：[`Request::write_args`] 只写命令后的参数行。token 行（mac/win）与命令行由
/// 帧层 `crate::codec` 统一加 —— 这样 Request 与鉴权机制解耦，三平台共用同一枚举。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Request {
    /// `ping`（无参数行）。
    Ping,
    /// `version`（无参数行）。
    Version,
    PrepareHelperUpgrade,
    CancelHelperUpgrade,
    /// Read-only verification of one installed content identity.
    CoreStatus {
        id: crate::core_manifest::CoreId,
    },
    /// Install one Core from the helper's administrator-owned installation directory.
    InstallBundledCore {
        id: crate::core_manifest::CoreId,
    },
    /// Install the release Core recorded in the App bundle from the registered caller's fixed stage.
    InstallTrustedReleaseCore {
        id: crate::core_manifest::CoreId,
        stage_nonce: String,
    },
    LinuxStartPinned(crate::core_protocol::PinnedStartParams),
    NativeStartPinned(crate::core_protocol::PinnedStartParams),
    /// `status`（无参数行）。
    Status,
    /// `stop [<pid>]`（受管 pid 身份行可选，见 [`stop_pid_matches`]）。
    ///
    /// `pid: Some(p)` = 「只停 p 这个受管核」；`pid: None` = 旧语义「停你当前受管的那个」
    /// （不发身份行，帧与旧客户端逐字节一致）。
    Stop {
        pid: Option<u32>,
    },
    /// Linux native-reap Stop capability. The distinct command token makes
    /// old helpers reject before mutating their child state.
    LinuxStop {
        pid: Option<u32>,
    },
    /// Linux exact birth Start; carries the same path/config lines as `LinuxStart`.
    LinuxStartBirth(LinuxStartParams),
    /// Linux exact birth Status; no argument lines.
    LinuxStatusBirth,
    /// Linux exact birth Stop; both identity lines are required.
    LinuxStopBirth {
        target: HelperBirthTarget,
    },
    /// macOS/Windows exact native birth Start. Legacy helpers reject this command.
    NativeStartBirth(StartParams),
    /// Read-only native birth capability and custody status.
    NativeStatusBirth,
    /// Stop one exact native birth; both identity lines are mandatory.
    NativeStopBirth {
        target: HelperBirthTarget,
    },
    /// `cleanup`（无参数行）。
    Cleanup,
    /// `helper-logs`（无参数行，只读）。
    HelperLogs,
    /// `freeport <port>`（行3/行2 = 端口字符串）。
    FreePort {
        port: u16,
    },
    /// mac/win：`start <cfg> <log> <fwd> <ppid?>`。
    Start(StartParams),
    /// linux：`start-reap-safe <singbox> <cfg> <log> <fwd> <ppid?>`。
    LinuxStart(LinuxStartParams),
    /// `route-add <iface> <cidrs>`（mac/win）。
    RouteAdd(RouteParams),
    /// `route-del <iface> <cidrs>`（mac/win）。
    RouteDel(RouteParams),
    /// `install-core <srcDir> <wantHash>`（三平台；Windows 侧为 Polaris P4 新增，上游 Go 无）。
    InstallCore(InstallCoreParams),
    /// Linux：`resolved-dns-set <interface> <server-ip>`（proto v1 兼容扩展）。
    LinuxDnsSet(LinuxDnsSetParams),
    /// Read only the current authenticated helper birth and its fixed TUN link.
    LinuxDnsSnapshot,
    /// Strict JSON CompareRequest; no arbitrary interface/DNS setter.
    LinuxDnsCompare {
        payload: String,
    },
    /// Linux：`resolved-dns-revert <interface>`（proto v1 兼容扩展）。
    LinuxDnsRevert {
        interface_name: String,
    },
    /// `default-restore <gateway>`（mac proto v8）。
    DefaultRestore {
        gateway_ipv4: String,
    },
    /// `flush-dns`（mac proto v9，无参数行）。
    FlushDns,
    /// Windows native DNS cache API; separate capability excludes old subprocess helpers.
    WindowsFlushDnsNative,
    /// macOS：`system-proxy-transaction <hex-json>`。兼容 proto v1 的能力扩展；旧 helper
    /// 返回 `ERR unknown`，客户端可在零系统修改时安全回落既有 networksetup 路径。
    MacProxyTransaction {
        payload_hex: String,
    },
    /// macOS compare-and-apply/restore transaction. Separate wire command is intentional: an old
    /// helper must reject before decoding instead of accepting new JSON fields with old semantics.
    MacProxyCompareTransaction {
        payload_hex: String,
    },
    /// macOS compare transaction 的纯能力探测：无 payload、无系统写。
    MacProxyCompareCapability,
    /// `iface-metric <iface> <metric>`（win 退役命令，proto v3-v5）。
    IfaceMetric {
        iface: String,
        metric: u16,
    },
    /// `uninstall`（win，无参数行）。
    Uninstall,
}

impl Request {
    /// 本请求对应的 wire 命令名（行2，[`command`] 常量之一）。
    #[must_use]
    pub fn command_name(&self) -> &'static str {
        match self {
            Self::Ping => command::common::PING,
            Self::Version => command::common::VERSION,
            Self::PrepareHelperUpgrade => command::common::PREPARE_HELPER_UPGRADE,
            Self::CancelHelperUpgrade => command::common::CANCEL_HELPER_UPGRADE,
            Self::CoreStatus { .. } => command::common::CORE_STATUS,
            Self::InstallBundledCore { .. } => command::common::INSTALL_BUNDLED_CORE,
            Self::InstallTrustedReleaseCore { .. } => command::common::INSTALL_TRUSTED_RELEASE_CORE,
            Self::LinuxStartPinned(_) => command::linux::START_PINNED_BIRTH,
            Self::NativeStartPinned(_) => command::common::NATIVE_START_PINNED_BIRTH,
            Self::Status => command::common::STATUS,
            Self::Stop { .. } => command::common::STOP,
            Self::LinuxStop { .. } => command::linux::STOP_REAP_SAFE,
            Self::LinuxStartBirth(_) => command::linux::START_BIRTH_SAFE,
            Self::LinuxStatusBirth => command::linux::STATUS_BIRTH_SAFE,
            Self::LinuxStopBirth { .. } => command::linux::STOP_BIRTH_SAFE,
            Self::NativeStartBirth(_) => command::common::NATIVE_START_BIRTH,
            Self::NativeStatusBirth => command::common::NATIVE_STATUS_BIRTH,
            Self::NativeStopBirth { .. } => command::common::NATIVE_STOP_BIRTH,
            Self::Cleanup => command::common::CLEANUP,
            Self::HelperLogs => command::common::HELPER_LOGS,
            Self::FreePort { .. } => command::common::FREEPORT,
            Self::Start(_) => command::common::START,
            Self::LinuxStart(_) => command::linux::START_REAP_SAFE,
            Self::RouteAdd(_) => command::common::ROUTE_ADD,
            Self::RouteDel(_) => command::common::ROUTE_DEL,
            Self::InstallCore(_) => command::mac::INSTALL_CORE, // linux 同名（command::linux::INSTALL_CORE == "install-core"）
            Self::LinuxDnsSet(_) => command::linux::RESOLVED_DNS_SET,
            Self::LinuxDnsSnapshot => command::linux::RESOLVED_DNS_SNAPSHOT,
            Self::LinuxDnsCompare { .. } => command::linux::RESOLVED_DNS_COMPARE,
            Self::LinuxDnsRevert { .. } => command::linux::RESOLVED_DNS_REVERT,
            Self::DefaultRestore { .. } => command::mac::DEFAULT_RESTORE,
            Self::FlushDns => command::mac::FLUSH_DNS,
            Self::WindowsFlushDnsNative => command::win::FLUSH_DNS_NATIVE,
            Self::MacProxyTransaction { .. } => command::mac::SYSTEM_PROXY_TRANSACTION,
            Self::MacProxyCompareTransaction { .. } => {
                command::mac::SYSTEM_PROXY_COMPARE_TRANSACTION
            }
            Self::MacProxyCompareCapability => command::mac::SYSTEM_PROXY_COMPARE_CAPABILITY,
            Self::IfaceMetric { .. } => command::win::IFACE_METRIC,
            Self::Uninstall => command::win::UNINSTALL,
        }
    }

    /// 把命令后的参数行（行3..）追加到 `out`。每行不含 `\n`（帧层统一加 `\n`）。
    ///
    /// 严格对照 Go 源 `readLine(r)` 顺序：参数行的**顺序**与**是否有尾随空行**都是 wire 兼容约束
    /// （Go 的 `readLine` 对 EOF 返回 `""`，故少发一行 ≠ 协议错，只是该参数取默认值 —— 如 start 的 ppid）。
    pub fn write_args(&self, out: &mut Vec<String>) {
        match self {
            Self::CoreStatus { id } | Self::InstallBundledCore { id } => {
                out.push(id.as_str().to_owned())
            }
            Self::InstallTrustedReleaseCore { id, stage_nonce } => {
                out.push(id.as_str().to_owned());
                out.push(stage_nonce.clone());
            }
            Self::LinuxStartPinned(params) | Self::NativeStartPinned(params) => {
                out.push(crate::core_protocol::PINNED_EXECUTION_DISCRIMINATOR.to_owned());
                out.push(params.id.as_str().to_owned());
                push_start_args(&params.common, out);
                if let Some(directory) = &params.runtime_directory {
                    if params.common.parent_pid.is_none() {
                        out.push(String::new());
                    }
                    out.push(format!("runtime-root-v1={directory}"));
                }
            }
            Self::Ping
            | Self::PrepareHelperUpgrade
            | Self::CancelHelperUpgrade
            | Self::Version
            | Self::Status
            | Self::LinuxStatusBirth
            | Self::LinuxDnsSnapshot
            | Self::NativeStatusBirth
            | Self::Cleanup
            | Self::HelperLogs
            | Self::FlushDns
            | Self::WindowsFlushDnsNative
            | Self::MacProxyCompareCapability
            | Self::Uninstall => {
                // 无参数行
            }
            Self::Stop { pid } => {
                // 受管 pid 身份行（本协议新增，向后兼容两向）：
                // - `None` → **不发这一行**，帧与旧客户端逐字节一致（旧 helper 的 stop 分支本就不读参数行）。
                // - `Some(p)` → 多发一行 `<pid>`。旧 helper 读完 command 就应答、这一行留在缓冲区里随连接关闭
                //   丢弃（每请求一连接 + 写完 shutdown），故新客户端 + 旧 helper **仍能正常停核**，只是退化成
                //   旧的「停当前受管核」语义 —— 绝不会变成「永远停不掉核」。
                if let Some(p) = pid {
                    out.push(p.to_string());
                }
            }
            Self::LinuxStop { pid } => {
                // Argument shape matches Stop, while the command token is intentionally
                // incompatible: an old Linux helper must reject before it can mutate a child.
                if let Some(p) = pid {
                    out.push(p.to_string());
                }
            }
            Self::LinuxStopBirth { target } | Self::NativeStopBirth { target } => {
                out.push(target.pid.to_string());
                out.push(target.birth.to_wire());
            }
            Self::FreePort { port } => {
                // helper.go:362: port := strings.TrimSpace(readLine(r))
                out.push(port.to_string());
            }
            Self::Start(p) | Self::NativeStartBirth(p) => {
                // mac helper.go:508-513 / win helper-win/helper.go:339-344（无 singbox 行）
                push_start_args(p, out);
            }
            Self::LinuxStart(p) | Self::LinuxStartBirth(p) => {
                // linux helper-linux/helper.go:401-405（多 singbox 行）
                out.push(p.singbox_path.clone());
                push_start_args(&p.common, out);
            }
            Self::RouteAdd(rp) | Self::RouteDel(rp) => {
                // helper.go:455-456: iface 行 + cidrs 行（逗号分隔）
                out.push(rp.iface.clone());
                out.push(rp.cidrs.join(","));
            }
            Self::InstallCore(p) => {
                // helper.go:583-584: src 行 + wantHash 行
                out.push(p.src_dir.clone());
                out.push(p.want_hash.clone());
            }
            Self::LinuxDnsCompare { payload } => out.push(payload.clone()),
            Self::LinuxDnsSet(p) => {
                out.push(p.interface_name.clone());
                out.push(p.server_ip.clone());
            }
            Self::LinuxDnsRevert { interface_name } => {
                out.push(interface_name.clone());
            }
            Self::DefaultRestore { gateway_ipv4 } => {
                // helper.go:485: gw 行（IPv4）
                out.push(gateway_ipv4.clone());
            }
            Self::MacProxyTransaction { payload_hex }
            | Self::MacProxyCompareTransaction { payload_hex } => {
                out.push(payload_hex.clone());
            }
            Self::IfaceMetric { iface, metric } => {
                // helper-win/helper.go:251-252: iface 行 + metric 行
                out.push(iface.clone());
                out.push(metric.to_string());
            }
        }
    }

    /// 便利：返回本请求的全部参数行（命令后的行，不含 token/command 行）。
    #[must_use]
    pub fn args_lines(&self) -> Vec<String> {
        let mut out = Vec::new();
        self.write_args(&mut out);
        out
    }
}

/// 解析 `stop` 的可选身份行（helper 侧解码用）：空/非数字/0 → `None`（旧客户端语义）。
///
/// `0` 归 `None` 而非 `Some(0)`：pid 0 不是合法进程号，`Some(0)` 只会让身份判据恒不匹配 =
/// 停核彻底失效。与 start 的 `ppid` 行同一处置（`filter(|&p| p > 0)`）。
#[must_use]
pub fn parse_stop_pid(line: &str) -> Option<u32> {
    line.trim().parse::<u32>().ok().filter(|&p| p > 0)
}

/// **停核的受管 pid 身份判据**（三平台 helper 的 `stop` 分支共用的唯一真值）。
///
/// `want` = 客户端在 [`Request::Stop`] / [`Request::LinuxStop`] 里声明的「我要停的那个 pid」，
/// `current` = helper 此刻手里受管 child 的 pid。返回 `true` 才允许动手杀。
///
/// **为什么必须有**（根因）：客户端的停核腿是异步的 —— 从它发出 `stop` 到 helper 真执行之间，
/// 可能夹进「用户重装 helper / 重新起核」的一整个新会话。此时 helper 手里的受管 pid 已经换成
/// **新核**，而这条老 stop 腿若按「反正要停就杀当前的」执行，杀掉的正是用户刚连上的那个核
/// （表现为「刚连上就被静默断开」，且现象酷似核自己崩了）。客户端侧的世代守卫够不着这一层，
/// 因为杀进程发生在 helper 进程里。
///
/// `want == None` 保留旧语义（停当前受管核）：那是**尚不知道 pid** 的合法场景 —— 起核 IPC 在飞、
/// pid 未回传时的 racing stop 必须能把 daemon 手里的核收走，否则就留下 root 孤儿。
#[must_use]
pub fn stop_pid_matches(want: Option<u32>, current: u32) -> bool {
    match want {
        None => true,
        Some(p) => p == current,
    }
}

/// 把共用 start 参数（cfg/log/fwd/ppid）追加到 out（mac/win/linux start 的共用尾部）。
fn push_start_args(p: &StartParams, out: &mut Vec<String>) {
    out.push(p.cfg.clone());
    out.push(p.log.clone());
    // fwd：Go 源按 "0"/"1" 字符串比对（helper.go:534: `if fwd == "1"`），下发 "0"/"1" 保 wire 一致。
    out.push(if p.fwd {
        "1".to_owned()
    } else {
        "0".to_owned()
    });
    // ppid：None → 不发该行（Go readLine 在 EOF 返回 ""，Atoi("")=0，不启看护 —— 兼容旧客户端）。
    //         Some → 发 pid 的十进制字符串。
    if let Some(pid) = p.parent_pid {
        out.push(pid.to_string());
    }
}

#[cfg(test)]
mod tests;
