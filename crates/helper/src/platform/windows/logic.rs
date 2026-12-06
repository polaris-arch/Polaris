//! 协议层纯逻辑（跨平台，移植自 `helper-win/helper.go` + `helper-win/winproc.go` 的纯函数部分）。
//!
//! 这里集中所有**无副作用、无 syscall** 的判定与解析逻辑 —— 它们在 Linux 上可单测，生产侧（Windows FFI）
//! 与协议分派（[`crate::platform::windows::helper`]）共用。与 [`polaris_helper_proto::codec`] 的安全约束（单一真值）互补：
//! - iface / cidr / sha256 白名单 → 复用 `helper-proto`（不重复定义，消灭 drift）。
//! - winproc 特有的端口解析、镜像匹配、basename、路径归一化 → 本模块（Go `winproc.go` 对应）。

use polaris_helper_proto::{codec, command, Request};

/// Windows 接口白名单（移植自 `helper.go:50-60` 的 `ifaceAllowed`）。
///
/// 仅允许 `polaris-` 前缀 + 小写字母/数字/连字符，长度 ≤ 24，杜绝任意接口名注入 route/netsh 命令。
///
/// 本函数是 [`codec::is_win_iface_allowed`] 的薄封装（单一真值在 helper-proto），保留本入口便于
/// helper-win 内部按 Go 源命名就近调用 + 未来加 Windows 特定加固点。
#[must_use]
pub fn iface_allowed(s: &str) -> bool {
    codec::is_win_iface_allowed(s)
}

/// cfg 路径白名单（移植自 `helper.go:86-93` 的 `cfgAllowed`）。
///
/// cfg 必须位于 `conf_dir` 内（清洗后前缀匹配，Windows 路径大小写不敏感），防止越权指定任意路径作 SYSTEM 配置。
///
/// `conf_dir` 为空 → 拒绝一切。它是 SYSTEM helper 的文件系统白名单，配置缺失必须
/// fail-closed，不能退化成「持 token 用户可让 SYSTEM 读/写任意路径」。
///
/// # Windows 路径大小写不敏感
///
/// Go 源用 `strings.HasPrefix(strings.ToLower(clean), strings.ToLower(base))` —— 本实现等价：
/// 清洗（`normalize_path`）+ 小写前缀比对。
#[must_use]
pub fn cfg_allowed(cfg: &str, conf_dir: &str) -> bool {
    if !ordinary_absolute_path(cfg) || !ordinary_absolute_path(conf_dir) {
        return false;
    }
    let clean = normalize_path(cfg);
    // base = cleaned conf_dir + 分隔符（Go: filepath.Clean(confDir) + string(os.PathSeparator)）
    let mut base = normalize_path(conf_dir);
    if !base.ends_with('\\') && !base.ends_with('/') {
        base.push('\\');
    }
    let clean_l = clean.to_ascii_lowercase();
    let base_l = base.to_ascii_lowercase();
    clean_l.starts_with(&base_l)
}

/// Accept only ordinary drive-absolute paths. This is an early syntax gate,
/// not an object-confinement proof; production must also retain verified objects.
fn ordinary_absolute_path(path: &str) -> bool {
    let bytes = path.as_bytes();
    if bytes.len() < 3
        || !bytes[0].is_ascii_alphabetic()
        || bytes[1] != b':'
        || !matches!(bytes[2], b'\\' | b'/')
        || path.contains(['\0', '\r', '\n'])
    {
        return false;
    }
    path[3..]
        .split(['\\', '/'])
        .filter(|part| !part.is_empty())
        .all(|part| {
            if part == "."
                || part == ".."
                || part.ends_with(['.', ' '])
                || part.contains([':', '*', '?', '"', '<', '>', '|'])
            {
                return false;
            }
            let stem = part.split('.').next().unwrap_or("").to_ascii_uppercase();
            !matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL")
                && !(stem.len() == 4
                    && (stem.starts_with("COM") || stem.starts_with("LPT"))
                    && stem.as_bytes()[3].is_ascii_digit())
        })
}

/// 解析 freeport 的端口行（移植自 `helper.go:298-307` 的 port 校验）。
///
/// Go 源：`port == "" || strings.IndexFunc(port, 非数字) >= 0` → bad-port；`pnum <= 0 || pnum > 65535` → bad-port。
/// 本函数返回 `Some(u16)` 仅当 port 是纯 ASCII 数字且 ∈ (0, 65535]，否则 `None`（对应 `ERR bad-port`）。
#[must_use]
pub fn parse_port(port: &str) -> Option<u16> {
    let trimmed = port.trim();
    if trimmed.is_empty() {
        return None;
    }
    // Go 源：strings.IndexFunc(port, c < '0' || c > '9') >= 0 → 非「全数字」即拒。
    if !trimmed.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    // Go 源 strconv.Atoi + pnum <= 0 || pnum > 65535。u16 解析天然拒绝 >65535。
    let n: u32 = trimmed.parse().ok()?;
    if n == 0 || n > 65535 {
        return None;
    }
    Some(n as u16)
}

/// 判映像路径是否为安装时锁定的 sing-box 二进制（移植自 `winproc.go:173-178` 的 `isLockedSingbox`）。
///
/// Windows 路径大小写不敏感 → Go `strings.EqualFold`。镜像 macOS「只杀锁定二进制」：客户端不可指定，
/// 杜绝误杀外部同名进程。
#[must_use]
pub fn is_locked_singbox(image: &str, singbox_bin: &str) -> bool {
    if image.is_empty() || singbox_bin.is_empty() {
        return false;
    }
    eq_ignore_ascii_case_path(image, singbox_bin)
}

/// Windows 路径大小写不敏感比对（移植自 Go `strings.EqualFold`）。
///
/// 用于 `is_locked_singbox` / `kill_all_singbox` 的 basename 粗筛。比 `eq_ignore_ascii_case` 更贴近 Go 语义
///（Go EqualFold 处理 ASCII + 部分 Unicode，本协议路径仅 ASCII，ascii 足够）。
#[must_use]
pub fn eq_ignore_ascii_case_path(a: &str, b: &str) -> bool {
    a.eq_ignore_ascii_case(b)
}

/// 轻量 basename（移植自 `winproc.go:248-254` 的 `filepathBase`）。
///
/// 取路径末段（`/` 与 `\` 均作分隔符），用于 `kill_all_singbox` 按 ExeFile basename 粗筛。
/// 避免为取末段引 std::path（Windows 上 `\` 与 `/` 都是合法分隔，std::path 在 Linux 测试会只认 `/`）。
#[must_use]
pub fn filepath_base(p: &str) -> &str {
    let trimmed = p.trim_end_matches(['\\', '/']);
    match trimmed.rfind(['\\', '/']) {
        Some(i) => &trimmed[i + 1..],
        None => trimmed,
    }
}

/// 轻量 dirname（[`filepath_base`] 的对偶）。
///
/// 取路径除末段外的前缀（`/` 与 `\` 均作分隔符），用途：起核时把子进程 CWD 定到配置文件所在目录。
/// 不引 `std::path` 的理由同 [`filepath_base`] —— `std::path` 在 Linux 上只认 `/`，会把
/// `C:\ProgramData\Polaris\config.json` 整段当成一个文件名而返回「无父目录」，于是本机单测恒绿、
/// 生产恒错。
///
/// - 无分隔符（裸文件名）→ `None`，调用方保持「继承父进程 CWD」的旧行为
/// - 根形态（`C:\cfg.json` / `\cfg.json`）→ **保留尾分隔符**（`C:\` / `\`）。Win32 里 `"C:"` 表示
///   「C 盘的当前目录」而不是 C 盘根，丢掉这个反斜杠会把 CWD 指到完全不同的地方
#[must_use]
pub fn filepath_dir(p: &str) -> Option<&str> {
    let trimmed = p.trim_end_matches(['\\', '/']);
    let i = trimmed.rfind(['\\', '/'])?;
    // `i == 0` → `\file`（根相对）；前一字节是 `:` → `C:\file`（盘符根）。两者都要把分隔符留下。
    // 按字节比对安全：UTF-8 续字节恒 ≥ 0x80，不会等于 b':'，故不会误判多字节字符的中段。
    let end = if i == 0 || trimmed.as_bytes()[i - 1] == b':' {
        i + 1
    } else {
        i
    };
    Some(&trimmed[..end])
}

/// Windows 路径归一化（移植自 Go `filepath.Clean` 的最小子集，覆盖本协议用到的形态）。
///
/// Go `filepath.Clean` 做的事很多（`./` `../` 折叠、重复分隔符合并、去尾分隔符）。本协议 cfg 路径由客户端
///（Tauri 侧）下发，通常是绝对路径；本函数做最小必要清洗：合并重复分隔符 + 去尾分隔符，足以支撑
/// [`cfg_allowed`] 的前缀比对。`cfg_allowed` 在归一化前明确拒绝 dot segments、设备路径和别名；归一化本身不是安全边界。
#[must_use]
pub fn normalize_path(p: &str) -> String {
    // 把正斜杠统一成反斜杠（Windows 接受两者，但前缀比对须一致），合并连续分隔符，去尾分隔符。
    let mut out = String::with_capacity(p.len());
    let mut prev_sep = false;
    for c in p.chars() {
        let is_sep = c == '\\' || c == '/';
        if is_sep {
            if prev_sep {
                continue; // 合并连续分隔符
            }
            out.push('\\');
            prev_sep = true;
        } else {
            out.push(c);
            prev_sep = false;
        }
    }
    // 去尾分隔符，但保留盘符根 `X:\`（去之会让 `C:\` 退化成 `C:`，前缀比对失配）。
    // 判根：长度 3、形如 `<letter>:\`。Go Clean 同样保留盘符根的尾分隔符。
    let is_drive_root = out.len() == 3
        && out.as_bytes()[0].is_ascii_alphabetic()
        && out.as_bytes()[1] == b':'
        && out.as_bytes()[2] == b'\\';
    if !is_drive_root {
        while out.len() > 1 && out.ends_with('\\') {
            out.pop();
        }
    }
    out
}

/// 命名管道实例的 `dwOpenMode`：**只有第一个实例**才带 `FILE_FLAG_FIRST_PIPE_INSTANCE`。
///
/// # 为什么不能每个实例都带
///
/// Win32 契约：该 flag 下「若同名管道**已存在任何实例**，再建即 `ERROR_ACCESS_DENIED`」。
/// accept 循环是「建实例 → 阻塞等连接 → 把已连接实例交给工作线程 → 回头再建一个」，
/// 而工作线程处理期间那个实例仍然存在 ⇒ 带着 flag 回头建**必然失败**，循环只能
/// 每 200ms 重试一次并刷错误日志。后果是：**整个连接处理期间没有任何监听实例**
/// （起核那条要等 15s 就绪，就是 15s 无监听），期间任何并发 helper 命令直接连接失败；
/// 而客户端零重试（`helper-client` 的 `send` 默认不重试），失败会被上层读成
/// 「helper 未安装或未运行」⇒ 报 `needs_repair` 或「起核通信失败」。
///
/// 首实例保留该 flag 是有意义的：它防的是**另一个进程抢占同名管道**（服务重复启动 /
/// 冒名服务端），这正是 flag 的设计用途。被移植的 Go 侧 `winio.ListenPipe` 也是同一口径
/// —— 只给首个实例带。
///
/// # 位值为什么硬编码
///
/// 本模块在 Linux 上（`cfg(any(target_os = "windows", test))`）也编译，好让这类纯逻辑有门可跑；
/// 而 `windows-sys` 是 `[target.'cfg(windows)'.dependencies]`，Linux 上根本不在依赖图里。
/// 故此处用 winbase.h 的字面位值，并在 `service::win` 里加一条 **windows-only 的编译期断言**
/// 钉住「字面值 == `windows-sys` 常量」——两边一动就编不过。
#[must_use]
pub const fn pipe_open_mode(first: bool) -> u32 {
    /// winbase.h `PIPE_ACCESS_DUPLEX`。
    const ACCESS_DUPLEX: u32 = 0x0000_0003;
    /// winbase.h `FILE_FLAG_FIRST_PIPE_INSTANCE`。
    const FIRST_PIPE_INSTANCE: u32 = 0x0008_0000;
    if first {
        ACCESS_DUPLEX | FIRST_PIPE_INSTANCE
    } else {
        ACCESS_DUPLEX
    }
}

/// Native cache flush caller budget; timeout does not cancel the single native worker.
/// Less than the App's 5s IPC budget, matching its 3s local API wait.
pub const FLUSH_DNS_TIMEOUT_MS: u32 = 3_000;

/// GetExtendedTcpTable 的 LocalPort 网络字节序解析（移植自 `winproc.go:294-298` 的 `localPortFromNetOrder`）。
///
/// GetExtendedTcpTable 返回的 LocalPort 是「主机内存中按网络序排布的 32 位」，低 16 位是端口。
/// 端口 = 高字节<<8 | 次高字节（取低 16 位的两字节做 ntohs）。
///
/// # 示例
///
/// 端口 9090 = 0x2382。网络序两字节 = `[0x23, 0x82]`。GetExtendedTcpTable 存为 32 位 `0x82230000`？
/// —— 非，Go 源取 `byte(p)`（低字节 = 0x82）作网络序高位、`byte(p>>8)` 作网络序低位：
/// `port = 0x82 << 8 | 0x23 = 0x8223`？不对，应为 `0x2382 = 9090`。
/// 正解：LocalPort 字段把端口的网络序两字节存进 32 位低 16 位（小端主机），故 `byte(p)` = 网络序首字节（端口高位）。
#[must_use]
pub fn local_port_from_net_order(p: u32) -> u16 {
    let b0 = p as u8; // 低字节（网络序高位）
    let b1 = (p >> 8) as u8; // 次低字节（网络序低位）
    u16::from(b0) << 8 | u16::from(b1)
}

/// LISTEN 状态码（移植自 `winproc.go:284`，`MIB_TCP_STATE_LISTEN = 2`）。
pub const MIB_TCP_STATE_LISTEN: u32 = 2;

/// AF_INET（`winproc.go:283`，`AF_INET = 2`）。
pub const AF_INET: u32 = 2;

/// AF_INET6（`winproc.go:283`，`AF_INET6 = 23`）。
pub const AF_INET6: u32 = 23;

/// TCP_TABLE_OWNER_PID_LISTENER（`winproc.go:281`，`= 3`）。
pub const TCP_TABLE_OWNER_PID_LISTENER: u32 = 3;

/// 一条 LISTEN 持有者记录（IPv4 与 IPv6 合一，字段同 Go `collect` 的闭包返回）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ListenEntry {
    /// 持有者 pid。
    pub pid: u32,
    /// LISTEN 端口（主机序）。
    pub port: u16,
}

/// 从「原始 LISTEN 行（pid + 网络序 port + state）」中过滤出目标端口（移植自 Go `collect` 闭包的核心）。
///
/// Go 源 `collect` 对 IPv4/IPv6 表逐行检查 `state == MIB_TCP_STATE_LISTEN` + `port == target`。
/// 本函数抽出该纯逻辑（解耦 Windows 字节布局与过滤），供 [`crate::platform::windows::ops::NetTableOps`] 的生产实现与 mock 共用。
///
/// # 参数
///
/// - `rows`：原始行（pid、网络序 port、state）。
/// - `target`：目标端口（主机序）。
///
/// # 返回
///
/// 匹配的 pid 列表（去重，保序）。
#[must_use]
pub fn filter_listen_pids(rows: &[ListenEntry], target: u16) -> Vec<u32> {
    let mut seen = std::collections::HashSet::new();
    let mut out = Vec::new();
    for e in rows {
        if e.port == target && !seen.contains(&e.pid) {
            seen.insert(e.pid);
            out.push(e.pid);
        }
    }
    out
}

// ===== 线协议解码（命名管道一帧 → token / 命令 / Request）=====
//
// 住这里而不是 `service/win.rs`：那个文件整模块 `cfg(windows)`，本机 `cargo test` 碰不到。解码器与
// 分派表（[`crate::platform::windows::helper::WinHelper::handle`]）之间的缝就是生产路径 —— 批一
// `flush-dns`、批三 `install-core` 两次都是「分派加了、解码没加」，而测试直接喂 `Request` 绕过了解码，
// 全绿。判据要落在 Linux 上跑得到的地方。

/// 一帧请求切出来的三段（Platform::Win 帧结构：行1=token，行2=command，行3..=args）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Frame<'a> {
    /// 行1：客户端 token（未验）。
    pub token: &'a str,
    /// 行2：命令名。
    pub command: &'a str,
    /// 行3..：命令特定参数行。
    pub args: Vec<&'a str>,
}

/// 把一次 `ReadFile` 读回的整帧按行切成 [`Frame`]。连 token 行 + 命令行都凑不齐 ⇒ `None`。
///
/// `str::lines` 同时剥 `\n` 与 `\r\n`，与客户端 `codec::frame_to_bytes`（每行尾 `\n`）对偶。
#[must_use]
pub fn split_frame(raw: &str) -> Option<Frame<'_>> {
    let mut lines = raw.lines();
    let token = lines.next()?;
    let command = lines.next()?;
    Some(Frame {
        token,
        command,
        args: lines.collect(),
    })
}

/// 解析 command + arg lines 为 Request（对应 Go handle() 各 case 的 readLine 序列）。
///
/// 缺行一律按 Go `readLine` 的 EOF 语义取 `""`；参数值是否合法由各分派腿自己判（例如
/// Retired content-upload and unpinned Start commands never decode.
/// `ERR bad-args`），解码层不重复造判据。返回 `None` = 不认识的命令（或参数连类型都解不出）。
#[must_use]
pub fn parse_request(cmd: &str, args: &[&str]) -> Option<Request> {
    let mut iter = args.iter();
    let mut next_line = || iter.next().copied().unwrap_or("");
    Some(match cmd {
        command::common::PREPARE_HELPER_UPGRADE if args.is_empty() => Request::PrepareHelperUpgrade,
        command::common::CANCEL_HELPER_UPGRADE if args.is_empty() => Request::CancelHelperUpgrade,
        command::common::CORE_STATUS if args.len() == 1 => Request::CoreStatus {
            id: polaris_helper_proto::core_manifest::CoreId::parse(args[0]).ok()?,
        },
        command::common::INSTALL_BUNDLED_CORE if args.len() == 1 => Request::InstallBundledCore {
            id: polaris_helper_proto::core_manifest::CoreId::parse(args[0]).ok()?,
        },
        command::common::INSTALL_TRUSTED_RELEASE_CORE if args.len() == 2 => {
            use polaris_helper_proto::core_manifest::{trusted_release_core_stage_name, CoreId};
            let id = CoreId::parse(args[0]).ok()?;
            trusted_release_core_stage_name(&id, args[1])?;
            Request::InstallTrustedReleaseCore {
                id,
                stage_nonce: args[1].to_owned(),
            }
        }
        command::common::NATIVE_START_PINNED_BIRTH => Request::NativeStartPinned(
            polaris_helper_proto::core_protocol::PinnedStartParams::parse(
                &args
                    .iter()
                    .map(|line| (*line).to_owned())
                    .collect::<Vec<_>>(),
            )
            .filter(|params| params.runtime_directory.is_none())?,
        ),
        command::common::PING => Request::Ping,
        command::common::VERSION => Request::Version,
        command::common::STATUS => Request::Status,
        command::common::NATIVE_STATUS_BIRTH if args.is_empty() => Request::NativeStatusBirth,
        command::common::NATIVE_STOP_BIRTH => Request::NativeStopBirth {
            target: polaris_helper_proto::parse_native_birth_stop_args(args)?,
        },
        command::common::NATIVE_START_BIRTH => {
            return None;
        }

        // stop 的受管 pid 身份行可选：旧客户端不发 → next_line() 返 "" → None（旧语义）。
        command::common::STOP => Request::Stop {
            pid: polaris_helper_proto::parse_stop_pid(next_line()),
        },
        command::common::CLEANUP => Request::Cleanup,
        command::common::HELPER_LOGS if args.is_empty() => Request::HelperLogs,
        command::common::FREEPORT => {
            let port = parse_port(next_line())?;
            Request::FreePort { port }
        }
        command::common::START => {
            return None;
        }
        command::common::ROUTE_ADD => Request::RouteAdd(parse_route_params(&mut next_line)),
        command::common::ROUTE_DEL => Request::RouteDel(parse_route_params(&mut next_line)),
        command::win::UNINSTALL => Request::Uninstall,
        // D4：flush-dns 无参数行。**解码侧漏了这一格，分派侧的新分支就永远够不着** ——
        // parse_request 返 None 时 serve 循环直接回 ERR unknown，压根不进 `WinHelper::handle`。
        command::mac::FLUSH_DNS => Request::FlushDns,
        command::win::FLUSH_DNS_NATIVE if args.is_empty() => Request::WindowsFlushDnsNative,
        // P4：src 行 + wantHash 行（与编码侧 `Request::write_args` 同序；与 mac `decode_request`
        // 同形：src 原样、hash trim）。批三只加了分派没加这一格 ⇒ 真机 0 字节 / 233。
        command::mac::INSTALL_CORE => {
            return None;
        }
        command::win::IFACE_METRIC => {
            let iface = next_line().to_owned();
            let metric: u16 = next_line().parse().ok()?;
            Request::IfaceMetric { iface, metric }
        }
        _ => return None, // ERR unknown
    })
}

/// 专属管道（各已登记 SID 的，加管理员的那条，见 [`polaris_helper_proto::user_endpoint`]）正在服务的集合，
/// 按登记对账，键是属主（SID 或 [`polaris_helper_proto::user_endpoint::WINDOWS_ADMIN`]）。
///
/// 触发点同 Unix 侧：启动时一次；之后公共管道每来一条连接比一次登记身份戳 `S`，变了才对账。`H` 是服务
/// 循环的停止句柄。管道建不成（资源失败等）就跳过该属主；本轮记为不完整，下次连接再试，同一属主连续
/// 失败只记一次日志。登记读失败（缺失、内容不合法以外）的属主保留现有管道，本轮同样不完整。
pub struct UserPipes<S, H> {
    open: std::collections::BTreeMap<String, H>,
    /// 上一次完整对账时的身份戳；还没完整过为 `None`。
    synced: Option<S>,
    failing: std::collections::BTreeSet<String>,
    /// 上一轮登记读失败已记过日志。
    unreadable: bool,
}

impl<S, H> Default for UserPipes<S, H> {
    fn default() -> Self {
        Self {
            open: std::collections::BTreeMap::new(),
            synced: None,
            failing: std::collections::BTreeSet::new(),
            unreadable: false,
        }
    }
}

/// 一次读登记的结果（[`UserPipes::sync`]）。
#[derive(Debug, Default)]
pub struct Registrations {
    /// 读到且登记有效的属主：缺管道的就建。
    pub owners: Vec<String>,
    /// 登记读不出来的属主：已有的管道原样保留，也不新建。
    pub unknown: Vec<String>,
    /// 连登记列表都没读全：本轮不停任何管道。
    pub partial: bool,
    /// 本轮第一个读错误；读失败持续期间只记一次日志。
    pub error: Option<std::io::Error>,
}

/// 把 `users\` 目录的读取结果分类成 [`Registrations`]（`listing` 是目录项名）：管理员总在 `owners`；
/// 目录不存在 = 无登记；目录或某个目录项读不出 = `partial`；某条登记读不出（`registered` 报错）= 该 SID
/// 进 `unknown`；Windows 以外的身份与无法解析的名字跳过。
pub fn classify_registrations(
    listing: std::io::Result<Vec<std::io::Result<String>>>,
    mut registered: impl FnMut(
        &polaris_helper_proto::core_protocol::CallerIdentity,
    ) -> std::io::Result<bool>,
) -> Registrations {
    use polaris_helper_proto::core_protocol::CallerIdentity;
    let mut found = Registrations {
        owners: vec![polaris_helper_proto::user_endpoint::WINDOWS_ADMIN.to_owned()],
        ..Default::default()
    };
    let entries = match listing {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return found,
        Err(error) => {
            found.partial = true;
            found.error = Some(error);
            return found;
        }
    };
    for entry in entries {
        let name = match entry {
            Ok(name) => name,
            Err(error) => {
                found.partial = true;
                found.error.get_or_insert(error);
                continue;
            }
        };
        let Some(caller @ CallerIdentity::Windows(_)) = crate::user_control::parse_identity(&name)
        else {
            continue;
        };
        let registered = registered(&caller);
        let CallerIdentity::Windows(sid) = caller else {
            continue;
        };
        match registered {
            Ok(true) => found.owners.push(sid),
            Ok(false) => {}
            Err(error) => {
                found.unknown.push(sid);
                found.error.get_or_insert(error);
            }
        }
    }
    found
}

impl<S: PartialEq, H> UserPipes<S, H> {
    /// `stamp` 已对过账就直接返回；否则按 `registered()` 增删：已不在登记里的交 `stop`，缺的交 `open`。
    /// 读不出来的属主（[`Registrations::unknown`]）保持原样，列表没读全（[`Registrations::partial`]）
    /// 时不停任何管道；其余属主照常对账，这样一条坏登记不会拖住别人的管道和管理员管道。
    pub fn sync(
        &mut self,
        stamp: S,
        registered: impl FnOnce() -> Registrations,
        mut open: impl FnMut(&str) -> std::io::Result<H>,
        mut stop: impl FnMut(&str, H),
    ) {
        if self.synced.as_ref() == Some(&stamp) {
            return;
        }
        let read = registered();
        match &read.error {
            Some(error) => {
                if !std::mem::replace(&mut self.unreadable, true) {
                    log::warn!(
                        "registrations partly unreadable; their private pipes kept: {error}"
                    );
                }
            }
            None => self.unreadable = false,
        }
        let wanted: std::collections::BTreeSet<String> = read.owners.into_iter().collect();
        let unknown: std::collections::BTreeSet<String> = read.unknown.into_iter().collect();
        if !read.partial {
            let gone: Vec<String> = self
                .open
                .keys()
                .filter(|owner| !wanted.contains(*owner) && !unknown.contains(*owner))
                .cloned()
                .collect();
            for owner in gone {
                if let Some(handle) = self.open.remove(&owner) {
                    stop(&owner, handle);
                }
            }
        }
        self.failing.retain(|owner| wanted.contains(owner));
        let mut complete = !read.partial && read.error.is_none() && unknown.is_empty();
        for owner in wanted {
            if self.open.contains_key(&owner) {
                continue;
            }
            match open(&owner) {
                Ok(handle) => {
                    self.failing.remove(&owner);
                    self.open.insert(owner, handle);
                }
                Err(error) => {
                    if self.failing.insert(owner.clone()) {
                        log::warn!("private pipe for {owner} skipped: {error}");
                    }
                    complete = false;
                }
            }
        }
        self.synced = complete.then_some(stamp);
    }
}

/// 管道循环对刚建的实例怎么办（[`next_instance`]）。
#[derive(Debug)]
pub enum NextInstance<H> {
    /// 核验通过，是本服务的管道：在它上面监听。
    Listen(H),
    /// 现在建不成（多半是本服务的实例都在用）：等一会儿再建。
    Wait(std::io::Error),
    /// 这个名字已不归本服务：建成的实例加入了别人建的同名管道（属主或 DACL 不符），
    /// 或者本服务一个实例都不剩时仍建不成。专属管道换新名；公共管道换不了，只能记日志后重试。
    Taken(std::io::Error),
}

/// 判定新建的实例：建成就在服务端核验属主与 DACL（与客户端同一套，`verify`），不符即名字被占，
/// 实例随之丢弃（关掉）。建不成时看 `held`（本服务是否仍有该名的实例在处理连接）：仍有就是实例已满，
/// 等着；一个都没有还建不成，说明名字被别人的管道占着（它拒绝 SYSTEM 建实例，或实例已满）。
pub fn next_instance<H>(
    created: std::io::Result<H>,
    verify: impl FnOnce(&H) -> std::io::Result<()>,
    held: bool,
) -> NextInstance<H> {
    match created {
        Ok(instance) => match verify(&instance) {
            Ok(()) => NextInstance::Listen(instance),
            Err(error) => NextInstance::Taken(error),
        },
        Err(error) if held => NextInstance::Wait(error),
        Err(error) => NextInstance::Taken(error),
    }
}

/// 专属管道的服务循环外壳：`serve` 在名字上服务，名字被占（[`NextInstance::Taken`]）时返回 `true`，
/// 停止时返回 `false`；被占就用 `reopen`（新随机名建首实例并发布，见 [`open_fresh_pipe`]）换名接着服务。
/// 换名失败每次先 `backoff` 再试，直到成功或 `stopped()`。名字文件只会写入本服务建成并核验过的管道名；
/// 换名完成之前它仍是被占的旧名，此时由客户端的服务端核验兜底，token 不会发出。
pub fn keep_private_pipe<H>(
    mut name: String,
    mut instance: H,
    mut serve: impl FnMut(&str, H) -> bool,
    mut reopen: impl FnMut() -> std::io::Result<(String, H)>,
    stopped: impl Fn() -> bool,
    mut backoff: impl FnMut(&std::io::Error),
) {
    while serve(&name, instance) {
        (name, instance) = loop {
            if stopped() {
                return;
            }
            match reopen() {
                Ok(opened) => break opened,
                Err(error) => backoff(&error),
            }
        };
    }
}

/// 名字被占用时最多换几次名。名字含 128 位随机数，别人猜不到；连撞多次只能是系统异常，交给对账下次再试。
pub const PIPE_NAME_ATTEMPTS: usize = 4;

/// 以新的随机名建 `owner` 的专属管道首实例，成功后才把名字发布出去（写名字文件）。
///
/// 名字已被占用（首实例被拒：ERROR_ACCESS_DENIED，或该名已有实例：ERROR_PIPE_BUSY，或建成后核验不符：
/// PermissionDenied）就立刻换一个新的随机名重建，不加入别人的管道。发布失败时 `created` 随返回的错误
/// 一并丢弃（关掉管道）。
pub fn open_fresh_pipe<H>(
    owner: &str,
    mut nonce: impl FnMut() -> std::io::Result<String>,
    mut create: impl FnMut(&str) -> std::io::Result<H>,
    publish: impl FnOnce(&str) -> std::io::Result<()>,
) -> std::io::Result<(String, H)> {
    const ERROR_ACCESS_DENIED: i32 = 5;
    const ERROR_PIPE_BUSY: i32 = 231;
    let mut taken = None;
    for _ in 0..PIPE_NAME_ATTEMPTS {
        let name = polaris_helper_proto::user_endpoint::windows_pipe_name(owner, &nonce()?);
        match create(&name) {
            Ok(created) => {
                publish(&name)?;
                return Ok((name, created));
            }
            Err(error)
                if error.kind() == std::io::ErrorKind::PermissionDenied
                    || matches!(
                        error.raw_os_error(),
                        Some(ERROR_ACCESS_DENIED | ERROR_PIPE_BUSY)
                    ) =>
            {
                taken = Some(error);
            }
            Err(error) => return Err(error),
        }
    }
    Err(taken.unwrap_or_else(|| std::io::Error::other("no pipe name attempt")))
}

/// 解析 route-add/route-del 的 iface + cidrs 两行。
fn parse_route_params<'a>(next: &mut impl FnMut() -> &'a str) -> polaris_helper_proto::RouteParams {
    let iface = next().to_owned();
    let cidrs_line = next();
    let cidrs = if cidrs_line.is_empty() {
        Vec::new()
    } else {
        cidrs_line.split(',').map(|s| s.trim().to_owned()).collect()
    };
    polaris_helper_proto::RouteParams { iface, cidrs }
}

#[cfg(test)]
mod tests;
