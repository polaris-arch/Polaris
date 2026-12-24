//! Stream desktop and Android updates to disk and report the final length and digest.

use std::future::Future;
use std::sync::Arc;
use std::time::Duration;

use polaris_updater::traits::DownloadError;

use super::{
    collect_headers, subscription_transport, BodyReadError, HttpResolutionMode, HttpRuntime,
    SystemDnsLookup, RESPONSE_TIMEOUT, STALL_TIMEOUT,
};

/// [`CoreDownloader`] 构造时的**缺省**体积闸（16 MiB）。
///
/// 它只是缺省值，**不是生产腿的闸**：应用安装包腿按清单声明体积派生、封顶 512 MiB，经
/// [`CoreDownloader::with_max_bytes`] 注入。
pub(super) const MAX_DOWNLOAD_BYTES: usize = 16 * 1024 * 1024;

/// 下载路径的重定向上限（GitHub release 资产必然 302 到 objects.githubusercontent.com）。
const MAX_DOWNLOAD_REDIRECTS: usize = 5;

/// 下载进度回调：`(已收字节, Content-Length)`。`None` = 服务端没给长度 ⇒ **算不出百分比**
/// （调用方须保持 indeterminate，不许拿已收字节瞎凑一个分母）。
///
/// `Send + Sync`：回调在 [`CoreDownloader::try_candidates`] spawn 出的 tokio task 里跑，
/// 而调用方在 blocking 线程等结果 —— 跨线程边界。
pub type DownloadProgressFn = dyn Fn(u64, Option<u64>) + Send + Sync;

/// [`super::read_body_capped`] 的**落盘版姊妹函数**：字节直接进 `sink`，不在内存里攒，另带逐 chunk
/// 进度回调。服务应用安装包的流式下载。
///
/// 与内存版对齐的三项语义（漂了就是两条读法的失败面分叉）：
///  - 停滞看门狗：`tokio::time::timeout(stall, resp.chunk())`，**每个 chunk 单独计时**；
///  - 超限判定：`已收 + 本 chunk > limit` 即 [`BodyReadError::TooLarge`] 并**中断连接**
///    （drop `resp`），绝不把已写出的部分当成功 —— 由调用方负责删残件；
///  - 进度回调时机：每个 chunk **落定之后**以累计 `received` + 调用方注入的 `expected`
///    （`Content-Length`，与完整性比对用同一个值）触发。
///
/// 写盘失败是 [`BodyReadError::Sink`]，它**不能**折叠进 [`BodyReadError::Io`]：后者在已知
/// Content-Length 时会被还原成 [`DownloadError::Incomplete`]，而磁盘满不是「下载不完整」。
///
/// 返回累计写出的字节数（内存版返回 `Vec` 的位置）。
pub(super) async fn read_body_to_sink_with_progress(
    resp: &mut reqwest::Response,
    max: Option<usize>,
    stall: Duration,
    expected: Option<u64>,
    on_progress: Option<&DownloadProgressFn>,
    // `+ Send`：本函数的 future 要被 spawn 到 tokio runtime（见 `try_candidates`），
    // 跨 await 持有的引用必须 Send。
    sink: &mut (dyn std::io::Write + Send),
) -> Result<u64, BodyReadError> {
    let mut received: usize = 0;
    loop {
        // 每个 chunk 单独计时 = 停滞看门狗（整请求超时管不了「极慢但有数据」）。
        let next = tokio::time::timeout(stall, resp.chunk())
            .await
            .map_err(|_| BodyReadError::Stalled)?;
        match next.map_err(|e| BodyReadError::Io {
            received,
            message: e.to_string(),
        })? {
            None => return Ok(received as u64),
            Some(chunk) => {
                if let Some(limit) = max {
                    if chunk.len() > limit.saturating_sub(received) {
                        // 中断连接（drop resp 即断）+ Err —— **不把已写出的部分当成功**。
                        return Err(BodyReadError::TooLarge(limit));
                    }
                }
                sink.write_all(&chunk)
                    .map_err(|source| BodyReadError::Sink { received, source })?;
                received += chunk.len();
                if let Some(cb) = on_progress {
                    cb(received as u64, expected);
                }
            }
        }
    }
}

/// GitHub 域名表（镜像回退的判定面）。
///
/// **注意**：审计 §C9 裁决 gh-proxy 的 URL 重写（5 域名表 + 前缀拼接）应归 net-stack
/// 纯函数模块，消费方为本适配器。那个模块**尚未落地**（全仓 grep 零命中）。`ghProxyPrefix` 现经通用
/// config 保存路径落盘（`update({ghProxyPrefix})` → config_save）。故此处**只做最小可用的镜像前缀拼接**，且刻意不建第二份 5 域名表 ——
/// §A3 血证：`RuleResourceManager` 曾有 2 份 `GITHUB_HOSTS` 副本漂移，令三级兜底自相矛盾。
/// gh-proxy 模块落地后，本函数应改为调它，见任务报告边界声明。
const GITHUB_ASSET_HOSTS: [&str; 2] = ["github.com", "objects.githubusercontent.com"];

/// 该 URL 是否是可经 gh 镜像加速的 GitHub 资产地址。
fn is_github_asset(url: &str) -> bool {
    reqwest::Url::parse(url)
        .ok()
        .and_then(|u| u.host_str().map(str::to_string))
        .is_some_and(|h| GITHUB_ASSET_HOSTS.contains(&h.as_str()))
}

/// 把 HTTP 状态映射为下载错误；2xx → `None`。**纯函数**（可单测，无 IO）。
///
/// 403 限流分类：GitHub 在限流时返 403 且 `x-ratelimit-remaining: 0`。它与「403 无权限」
/// 表象相同但处置相反（前者等一会就好，后者永远不好），故消息里带出来 ——
/// 变体仍用 [`DownloadError::HttpStatus`]（枚举无专用限流变体，**不新造**：
/// trait 是 updater 的，接线批不改编排）。
pub(super) fn classify_download_status(
    status: u16,
    headers: &[(String, String)],
) -> Option<DownloadError> {
    if (200..300).contains(&status) {
        return None;
    }
    if status == 403 {
        let rate_limited = headers
            .iter()
            .any(|(k, v)| k.eq_ignore_ascii_case("x-ratelimit-remaining") && v.trim() == "0");
        if rate_limited {
            return Some(DownloadError::Other(
                "GitHub API 限流（x-ratelimit-remaining=0）：稍后重试或配置 gh 加速前缀".into(),
            ));
        }
    }
    Some(DownloadError::HttpStatus(status))
}

/// body 读取失败 → 下载错误的**唯一**映射：
///  - `Stalled` → [`DownloadError::Stalled`]（看门狗间隔，非请求超时）；
///  - `TooLarge` → [`DownloadError::Other`]（带上限数字）；
///  - `Io` + 已知 Content-Length → [`DownloadError::Incomplete`]。hyper 会先于我们发现
///    「连接早于 Content-Length 关闭」并报成解码错，故靠 received + expected 还原成结构化
///    Incomplete，而非泛化 Other；长度未知时才回落 Other。
///  - `Sink` → [`DownloadError::Io`]（**写盘失败原样透传**，不冒充「下载不完整」）。
///
/// **纯函数**（无 IO）⇒ 可单测。
pub(super) fn map_body_error(e: BodyReadError, expected: Option<u64>) -> DownloadError {
    match e {
        BodyReadError::Stalled => DownloadError::Stalled(STALL_TIMEOUT.as_millis() as u64),
        BodyReadError::TooLarge(limit) => {
            DownloadError::Other(format!("下载体积超过上限 {limit} 字节，已中断"))
        }
        BodyReadError::Io { received, message } => match expected {
            Some(n) => DownloadError::Incomplete {
                received: received as u64,
                expected: n,
            },
            None => DownloadError::Other(
                subscription_transport::classify_transport_failure(false, false, &message)
                    .to_string(),
            ),
        },
        // `received` 在此**真被消费**（不是死字段）：磁盘满的诊断价值一半在「写到第几字节才满」，
        // 而 `DownloadError::Io` 只装得下一个 `io::Error` ⇒ 把它并进消息里，
        // `kind` 原样保留（上层若按 kind 分流不受影响）。
        BodyReadError::Sink { received, source } => DownloadError::Io(std::io::Error::new(
            source.kind(),
            format!("写入下载文件失败（已写出 {received} 字节）: {source}"),
        )),
    }
}

/// 完整性：实收 vs 一个**声明值**（= 上游 `parseExpectedBytes`）。**纯函数**。
///
/// 覆盖「连接干净关闭但字节偏少/偏多」的情形（[`map_body_error`] 的 `Io` 分支覆盖「连接异常断」）。
///
/// **两个消费端共用同一条判据**（各写一份 ⇒ 某一处会少一道完整性门）：
///  1. 下载适配器传实际写出的字节数 vs `Content-Length`；
///  2. App 更新命令（`commands/updater.rs` 的 `check_declared_size`）传实收字节 vs
///     **发布清单声明的 `fileSize`**。两者的信任根不同：`Content-Length` 是
///     「撒谎方自己给的数」，对撒谎方零约束；`fileSize` 来自 GitHub release 清单，
///     镜像/中间人改不动它。故它是无摘要腿（旧 release）唯一有牙的等值判据。
///
/// `pub(crate)`：第 2 个消费端在 `commands/` 层，但判据不该因此复制一份。
pub(crate) fn check_content_length(
    received: u64,
    expected: Option<u64>,
) -> Result<(), DownloadError> {
    if let Some(n) = expected {
        if received != n {
            return Err(DownloadError::Incomplete {
                received,
                expected: n,
            });
        }
    }
    Ok(())
}

/// 流式落盘下载的结果：写出的字节数 + **边写边算**出来的 sha256。
///
/// 摘要随下载一遍算完（不是落盘后再读一遍文件），故「校验」这一步零额外 IO、零额外内存。
#[derive(Debug, Clone)]
pub struct StreamedDownload {
    /// 实际写出的字节数。
    pub bytes: u64,
    /// 全部字节的 sha256（小写 hex）。
    pub sha256_hex: String,
}

/// 建写句柄的工厂：**每个候选 URL 试一次就要一个新句柄**。
///
/// 镜像回退会换一个候选重下，那时已写出的部分必须被丢弃、从头写起 —— 传一个句柄进去做不到
/// （句柄已被写脏），传工厂才能让每次尝试都拿到截断过的干净句柄。
pub type DownloadSinkFactory =
    dyn Fn() -> std::io::Result<Box<dyn std::io::Write + Send>> + Send + Sync;

/// 边写边算 sha256 的写入包装：一遍数据流同时喂给文件与 hasher。
///
/// 落盘后再读回来算摘要 = 把刚省下的那次全量 IO 又花掉；先攒内存再算 = 把刚省下的内存又占回来。
struct HashingSink {
    inner: Box<dyn std::io::Write + Send>,
    hasher: polaris_updater::verify::Sha256Stream,
}

impl HashingSink {
    fn new(inner: Box<dyn std::io::Write + Send>) -> Self {
        Self {
            inner,
            hasher: polaris_updater::verify::Sha256Stream::new(),
        }
    }

    /// flush 底层句柄并交出 `(喂进 hasher 的累计字节数, 摘要)`。
    ///
    /// # `flush` 覆盖什么、**不**覆盖什么（别把它当持久化）
    ///
    /// **必须 flush**：`BufWriter` 之类的包装在 drop 里吞掉写错误，不 flush 就可能出现
    /// 「摘要算对了、盘上少一截」——而后续 rename 会把这个残包提升成 dest。
    ///
    /// 但生产注入的是 `StdFs::open_write` 给的**裸 `std::fs::File`**，对它
    /// `Write::flush` 是 **no-op**（`File` 无用户态缓冲）—— 即这一句在生产路径上什么都没做，
    /// 它守的是「将来有人在中间塞一层带缓冲的包装」。**且本类型全程没有 `sync_all`**：
    /// 字节只到 page cache，随后的 rename 先于数据持久化落地，断电后 dest 可能是半截文件，
    /// 而 `update_install` 只做 `is_file()`、不复核摘要。这条**不是流式落盘引入的回归**
    /// （此前整包写入的落位同样无 fsync），故此处只如实标注、不擅自加 fsync。
    ///
    /// 返回累计字节数是为让调用方与**网络侧**独立维护的 `received` 互校：两个数分别回答
    /// 「网络收了多少」与「sink 真吃下多少」，对不上就说明摘要算在了一份与盘上不同的内容上。
    fn finish(mut self) -> std::io::Result<(u64, String)> {
        self.inner.flush()?;
        let hashed = self.hasher.len();
        Ok((hashed, self.hasher.finish()))
    }
}

impl std::io::Write for HashingSink {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        // 先落盘再喂 hasher：写失败时 hasher 不能已经吃进这段，否则重试路径的摘要会脏。
        let n = self.inner.write(buf)?;
        self.hasher.update(&buf[..n]);
        Ok(n)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        self.inner.flush()
    }
}

/// **唯一**的下载适配器：重定向跟随 / UA / Content-Length 完整性 / 停滞看门狗 / 镜像回退 /
/// 体积闸 / 15s 响应超时全部收口于此。**订阅路径不得复制这些**（那正是 上游 双份编排的成因）。
///
/// # 同步入口的 async 桥
///
/// [`Self::download_to_sink_with_progress`] 是**同步**签名，而 reqwest 是 async。桥法：把 future
/// `spawn` 到 tokio runtime，同步线程 `recv` 等结果。
///
/// 从 `spawn_blocking` 调用，避免同步等待下载结果时阻塞界面或异步任务。
///
/// # 为什么 `derive(Clone)` 而不是手抄一个克隆器
///
/// [`Self::try_candidates`] 要把一份自身移进 spawn 出去的 task（`&self` 借用不能跨 spawn）。
/// 原先那份手写的 `for_task` 逐字段抄一遍，四个字段全是 `Clone` —— 手抄版的唯一「能力」
/// 是**漏抄新字段而编译得过**：`max_bytes` 形参化那次就差点漏掉，漏了的话下载会静默地
/// 拿 16 MiB 缺省闸去下几十 MiB 的安装包。
#[derive(Clone)]
pub struct CoreDownloader {
    http: Arc<HttpRuntime>,
    handle: tokio::runtime::Handle,
    /// gh 加速前缀（如 `https://ghproxy.net/`）；空 = 不用镜像。
    gh_proxy_prefix: String,
    /// 单次下载体积硬闸。默认 [`MAX_DOWNLOAD_BYTES`]（仅缺省值），**每条生产腿都由
    /// [`Self::with_max_bytes`] 显式覆盖**。
    max_bytes: usize,
    #[cfg(test)]
    test_transport: bool,
}

/// Executable download policy only. Subscription/resource policies remain independent.
pub(super) async fn guarded_update_target<L: polaris_net_stack::ssrf::DnsLookup>(
    raw: &str,
    lookup: &L,
) -> Result<polaris_net_stack::safe_redirect::GuardedTarget, DownloadError> {
    let url =
        reqwest::Url::parse(raw).map_err(|_| DownloadError::Other("invalid update URL".into()))?;
    if url.scheme() != "https" || !url.username().is_empty() || url.password().is_some() {
        return Err(DownloadError::Other(
            "update downloads require HTTPS without URL credentials".into(),
        ));
    }
    let host = url
        .host_str()
        .ok_or_else(|| DownloadError::Other("update URL has no host".into()))?;
    let addresses = polaris_net_stack::ssrf::resolve_host_allowed(host, lookup, false)
        .await
        .map_err(|_| DownloadError::Other("update host rejected or DNS unavailable".into()))?;
    Ok(polaris_net_stack::safe_redirect::GuardedTarget {
        host: host.to_string(),
        addresses,
    })
}

impl CoreDownloader {
    /// 新建。`handle` 须是活着的 tokio runtime handle（command 层 `Handle::current()`）。
    ///
    /// 体积闸默认取 [`MAX_DOWNLOAD_BYTES`]；生产调用点显式 [`Self::with_max_bytes`] 覆盖。
    #[must_use]
    pub fn new(http: Arc<HttpRuntime>, handle: tokio::runtime::Handle) -> Self {
        Self {
            http,
            handle,
            gh_proxy_prefix: String::new(),
            max_bytes: MAX_DOWNLOAD_BYTES,
            #[cfg(test)]
            test_transport: false,
        }
    }

    /// 设 gh 加速前缀（镜像回退用）。
    // Legacy loopback stream fixtures exercise body/redirect I/O only. Security tests use new().
    #[cfg(test)]
    pub(super) fn with_test_transport(mut self) -> Self {
        self.test_transport = true;
        self
    }

    #[must_use]
    pub fn with_gh_proxy(mut self, prefix: impl Into<String>) -> Self {
        self.gh_proxy_prefix = prefix.into().trim().to_string();
        self
    }

    /// 覆盖单次下载的体积硬闸。
    ///
    /// **闸值属于「这一次下多大的东西」，不属于传输层**：安装包流式落盘，内存不随包体积长，
    /// 闸管的是盘；调用方按「服务端声明的体积」注入并封顶。
    #[must_use]
    pub fn with_max_bytes(mut self, max_bytes: usize) -> Self {
        self.max_bytes = max_bytes;
        self
    }

    /// 候选 URL 列表：原址优先，GitHub 资产且配了前缀时追加镜像作为**回退**。
    pub(super) fn candidates(&self, url: &str) -> Vec<String> {
        let mut out = vec![url.to_string()];
        if !self.gh_proxy_prefix.is_empty() && is_github_asset(url) {
            let prefix = self.gh_proxy_prefix.trim_end_matches('/');
            out.push(format!("{prefix}/{url}"));
        }
        out
    }

    /// 请求 + 跟随重定向 + 状态分类 + Content-Length 预检；返回**就绪待读**的响应与期望字节数。
    ///
    async fn open_download_response(
        &self,
        url: &str,
    ) -> Result<(reqwest::Response, Option<u64>), DownloadError> {
        let mut current = url.to_string();
        for _ in 0..=MAX_DOWNLOAD_REDIRECTS {
            let resp = tokio::time::timeout(RESPONSE_TIMEOUT, async {
                #[cfg(test)]
                if self.test_transport {
                    return self.http.client().get(&current).send().await.map_err(|e| {
                        DownloadError::Other(subscription_transport::sanitized_reqwest_error(&e))
                    });
                }
                if self.http.resolution_mode != HttpResolutionMode::DirectPinned {
                    return Err(DownloadError::Other(
                        "executable downloads require direct pinned transport".into(),
                    ));
                }
                let target = guarded_update_target(&current, &SystemDnsLookup).await?;
                // Pin the exact admitted addresses for this hop, including mirror/redirect hops.
                let client =
                    subscription_transport::build_direct_pinned_client(&target).map_err(|_| {
                        DownloadError::Other("cannot build guarded update transport".into())
                    })?;
                client.get(&current).send().await.map_err(|e| {
                    DownloadError::Other(subscription_transport::sanitized_reqwest_error(&e))
                })
            })
            .await
            .map_err(|_| DownloadError::Stalled(RESPONSE_TIMEOUT.as_millis() as u64))??;

            let status = resp.status().as_u16();

            // 30x：自己跟随（client 全局关了 redirect，见 HttpRuntime doc）。
            if (300..400).contains(&status) {
                let Some(loc) = resp
                    .headers()
                    .get(reqwest::header::LOCATION)
                    .and_then(|v| v.to_str().ok())
                    .map(str::to_string)
                else {
                    return Err(DownloadError::Other(format!(
                        "HTTP {status} 缺 Location 头"
                    )));
                };
                let base = reqwest::Url::parse(&current)
                    .map_err(|e| DownloadError::Other(format!("invalid redirect base URL: {e}")))?;
                let next = base
                    .join(&loc)
                    .map_err(|e| DownloadError::Other(format!("invalid redirect target: {e}")))?;
                if next.scheme() != "http" && next.scheme() != "https" {
                    return Err(DownloadError::Other(format!(
                        "重定向目标协议不支持（仅 http/https）: {}",
                        next.scheme()
                    )));
                }
                current = next.to_string();
                continue;
            }

            let headers = collect_headers(&resp);
            if let Some(e) = classify_download_status(status, &headers) {
                return Err(e);
            }

            // Content-Length 预检（体积闸的早拒腿：不用先下完才发现超）。
            let expected = resp.content_length();
            if let Some(n) = expected {
                if n > self.max_bytes as u64 {
                    let limit = self.max_bytes;
                    return Err(DownloadError::Other(format!(
                        "下载体积 {n} 字节超过上限 {limit}，已拒绝"
                    )));
                }
            }
            return Ok((resp, expected));
        }
        Err(DownloadError::Other(format!(
            "重定向次数超过上限（{MAX_DOWNLOAD_REDIRECTS}）"
        )))
    }

    /// 真实下载一个 URL **直接写进 `sink`**（字节不在内存里攒）。
    ///
    /// 返回实际写出的字节数。**失败时 sink 里可能已有部分内容**（本函数不知道 sink 是什么，
    /// 清理残件是调用方的责任）。
    async fn download_once_to_sink(
        &self,
        url: &str,
        sink: &mut (dyn std::io::Write + Send),
        on_progress: Option<&DownloadProgressFn>,
    ) -> Result<u64, DownloadError> {
        let (mut resp, expected) = self.open_download_response(url).await?;
        let received = read_body_to_sink_with_progress(
            &mut resp,
            Some(self.max_bytes),
            STALL_TIMEOUT,
            expected,
            on_progress,
            sink,
        )
        .await
        .map_err(|e| map_body_error(e, expected))?;
        check_content_length(received, expected)?;
        Ok(received)
    }

    /// 下载编排**单点**：候选列表（原址→镜像）逐个试，首个成功即返；全败返最后一个错。
    ///
    /// `attempt` 收到的是一份可移进 task 的
    /// `self.clone()`（`&self` 借用不能跨 spawn）与该次候选 URL。
    fn try_candidates<T, F, Fut>(&self, url: &str, attempt: F) -> Result<T, DownloadError>
    where
        T: Send + 'static,
        F: Fn(Self, String) -> Fut + Clone + Send + 'static,
        Fut: Future<Output = Result<T, DownloadError>> + Send + 'static,
    {
        let mut last: Option<DownloadError> = None;
        for cand in self.candidates(url) {
            let (tx, rx) = std::sync::mpsc::sync_channel(1);
            let dl = self.clone();
            let attempt = attempt.clone();
            let url_owned = cand.clone();
            self.handle.spawn(async move {
                let _ = tx.send(attempt(dl, url_owned).await);
            });
            match rx.recv() {
                Ok(Ok(v)) => return Ok(v),
                Ok(Err(e)) => {
                    let endpoint = reqwest::Url::parse(&cand)
                        .ok()
                        .map(|_| polaris_net_stack::subscription::redact_url(&cand))
                        .unwrap_or_else(|| "<invalid URL>".into());
                    log::warn!("下载失败（{endpoint}）: {e}");
                    last = Some(e);
                }
                Err(_) => {
                    last = Some(DownloadError::Other(
                        "下载任务被取消（runtime 已关闭？）".into(),
                    ));
                }
            }
        }
        Err(last.unwrap_or_else(|| DownloadError::Other("无可用下载地址".into())))
    }

    /// **流式落盘**下载 + 逐 chunk 进度 + 增量 sha256（见类型文档「同步入口的 async 桥」：
    /// 须在 blocking 线程调用）。
    ///
    /// 每个 chunk 直接写进 `new_sink()` 给出的句柄，内存占用与包体积**解耦**。摘要随写一遍算完（[`HashingSink`]），故校验不需要再读一遍。
    ///
    /// `new_sink` 是**工厂**不是句柄：镜像回退换候选重下时要拿一个截断过的干净句柄，
    /// 否则第二次的字节会接在第一次的残料后面（长度对不上、摘要也对不上）。
    ///
    /// **失败时句柄里可能已有部分内容** —— 本方法不知道 sink 背后是什么，**清理残件是调用方的责任**。
    ///
    /// # Errors
    ///
    /// 网络侧的全部失败形态，外加建句柄/写盘失败（[`DownloadError::Io`]，**不冒充** `Incomplete`）。
    pub fn download_to_sink_with_progress(
        &self,
        url: &str,
        new_sink: Arc<DownloadSinkFactory>,
        on_progress: Arc<DownloadProgressFn>,
    ) -> Result<StreamedDownload, DownloadError> {
        self.try_candidates(url, move |dl, cand| {
            let new_sink = new_sink.clone();
            let cb = on_progress.clone();
            async move {
                // 每个候选各拿一个新句柄（截断已写出的残料）。
                let mut sink = HashingSink::new(new_sink().map_err(DownloadError::Io)?);
                let bytes = dl
                    .download_once_to_sink(&cand, &mut sink, Some(cb.as_ref()))
                    .await?;
                let (hashed, sha256_hex) = sink.finish().map_err(DownloadError::Io)?;
                // 网络侧的 `bytes` 与 hasher 侧的 `hashed` 是**两个独立维护的计数**：前者由
                // `read_body_to_sink_with_progress` 按 chunk 累加，后者由 `HashingSink::write`
                // 按**实际写出的 n** 累加。二者相等才证明「摘要算的就是盘上那份」——不等意味着
                // 某个 `write` 短写了却被当成全写（`write_all` 之外的路径），此时摘要会对着一份
                // 与文件不同的内容成立，而它正是落位前的唯一校验。零成本换一条硬证据。
                if hashed != bytes {
                    return Err(DownloadError::Other(format!(
                        "下载内部不一致：sink 收下 {hashed} 字节、网络侧记 {bytes} 字节"
                    )));
                }
                Ok(StreamedDownload { bytes, sha256_hex })
            }
        })
    }
}
