//! generateSingBoxConfig 编排逻辑 —— 上游 `ProxyManager.generateSingBoxConfig`（L3470-3637）1:1 移植。
//!
//! 装配六 builder（log/dns/inbounds/outbounds/route）+ experimental.cache_file + 1.14 services
//! （management API / dashboard）。纯函数 + 依赖注入：Polaris 所有 `this.*` 实例态经 `GenerateConfigDeps`
//! 注入（node_dns_decoy_override / probe 端口 / lanResolverForDns / hasCronet / hasManagementApi / FS 路径 …）。
//!
//! 装配顺序（Polaris 时序严格保持）：
//!  1. 使用保存配置原值；原生节点 DNS 不依赖本地服务端口。
//!  2. selectedServer 校验：isDirect 跳过；naive 缺 libcronet → Err。
//!  3. buildOutbounds（先）→ 产 pendingEndpoints / pendingRuleSelectors（route/dns 消费）。
//!  4. buildLogConfig / buildDnsConfig / buildInbounds / buildRouteConfig（消费 pendingEndpoints）。
//!  5. 装配顶层 SingBoxConfig（log/dns/inbounds/outbounds/route/experimental.cache_file）。
//!  6. endpoints 注入顶层（pendingEndpoints 非空）。
//!  7. services 注入（has_management_api 门控：api service + 可选 dashboard）。
//!  8. fixRouteDeadReferences（route 死引用兜底）。

#![forbid(unsafe_code)]

use std::collections::{BTreeMap, BTreeSet};

use polaris_helper_proto::Platform;
use serde::{Deserialize, Serialize};

use crate::builder::custom_rules::{resolve_resource_rule_set, CustomRulesDeps};
use crate::builder::dns::{
    build_dns_config, default_region_dns_geo_tags, node_domains, DnsConfigDeps,
    NODE_DOMAINS_RULE_SET_TAG,
};
use crate::builder::helpers::{build_id_to_tag_map, ServerLike};
use crate::builder::inbounds::{build_inbounds, InboundsDeps};
use crate::builder::log::{build_log_config, LogBuildDeps, LogConfigInput};
use crate::builder::network_env::{
    apply_network_canaries, builder_skipped_rules, prune_invalid_env_condition_refs,
    NetworkCanaryPlan, NetworkEnv, ProbeFacts, PrunedEnvRule,
};
use crate::builder::orchestration::fix_route_dead_references;
use crate::builder::outbounds::OutboundsDeps;
use crate::builder::route::{
    add_local_geo_rule_set, build_route_config_with_report, collect_refs,
    uses_private_domain_bypass, RouteConfigDeps,
};
use crate::singbox::{
    ApiDashboard, ApiService, CacheFile, DnsConfig, DnsRule, Experimental, HttpClient, OneOrMany,
    RouteConfig, RouteRule, RuleSet, SingBoxConfig,
};
use crate::user_config::app_config::UserConfig;
use crate::user_config::builtin_geo_rulesets::{find_builtin, PRIVATE_DOMAIN_DIRECT_TAG};
use crate::user_config::dns_constants::{
    is_block_selection, is_direct_selection, is_sentinel_selection,
};
use crate::user_config::log_level::LogLevel;
use crate::user_config::server_config::Protocol;

/// cache_id 品牌归一化值（§D.2）：上游 用 上游的 dns cache_id，Polaris 改 'polaris-dns-v2'。
///
/// `store_dns` 把 DNS 应答持久化，bump 本值令旧条目不可达（逻辑清库）。
///
/// # 射程边界：**bump 它对 `store_fakeip` 无效**
///
/// 这里原本写的是「store_dns/store_fakeip 把投毒条目持久化，bump cache_id 令旧条目不可达」，
/// 从 上游 逐字继承（那边同样的话写在 `ProxyManager.ts` 的 cache_id bump 注释里）。**对 fakeip
/// 那半句不成立**：内核的 `experimental/cachefile/fakeip.go` 全程直操作 `fakeip_address` /
/// `fakeip_domain4` / `fakeip_domain6` 三个**顶层 bucket**，不经 `cacheID` 命名空间；`cache.go` 的
/// 前缀白名单还把它们从清理里豁免掉。⇒ 换 cache_id 清得掉 DNS 缓存，清不掉 FakeIP 的地址表与计数器。
///
/// 留这段是因为「换个 cache_id 就能把 FakeIP 投毒/错配洗掉」是个很自然、且**试了也不会报错**的
/// 猜想 —— 它只是静默无效。FakeIP 错配的实际缓解在 `builder::dns` 的 `FAKEIP_REWRITE_TTL`。
///
/// **已对随包内核亲验**（2026-08-10，此前标注的「未重新验证」可撤）：首次核于 v1.14.0-beta.7
/// （`3001f038`），抬核到 v1.14.0-beta.12（`426c5faf`）后复核 `experimental/cachefile/cache.go`
/// 在两版之间**逐字未变**，故下述行号与判据在随包核上继续成立。
/// `experimental/cachefile/cache.go:215` 的启动清理判据逐字是
/// `if !(common.Contains(bucketNameList, bucketName) || strings.HasPrefix(bucketName, fakeipBucketPrefix))`
/// —— fakeip 前缀被**显式豁免**，且 `bucketNameList` 本就不含它们。三个桶是顶层桶，不经 `cacheID`。
const CACHE_ID: &str = "polaris-dns-v2";

/// Built-in sets used by the default DNS and LAN rules, regardless of whether
/// their files are currently available. Regional traffic policies are separate.
pub fn implicit_builtin_rule_tags(config: &UserConfig) -> BTreeSet<String> {
    let mut tags: BTreeSet<_> = default_region_dns_geo_tags(config).into_iter().collect();
    if uses_private_domain_bypass(config) {
        tags.insert(PRIVATE_DOMAIN_DIRECT_TAG.to_owned());
    }
    tags
}

/// 选中节点不可用（naive 缺 libcronet）的用户可见原因。上游 `naiveUnavailableReason`。
///
/// 移植为纯函数：Polaris 读 resourceManager.getCronetLibStatus()（'copy-failed' 分支）+ process.platform。
/// 此处注入 has_cronet（恒 false 触发）+ platform + 可选 copy_failed 标志（对拍/生产可省）。
fn naive_unavailable_reason(server_name: &str, copy_failed: bool, platform: &str) -> String {
    if copy_failed {
        return format!(
            "选中的节点「{server_name}」是 NaiveProxy：libcronet 核心库已内置，但拷贝到核心目录失败\
             （可能是权限/磁盘空间/杀软占用）。请重启应用重试或检查目录权限；如仍失败，请改用其它协议的节点。"
        );
    }
    if platform.eq_ignore_ascii_case("darwin") {
        return format!(
            "选中的节点「{server_name}」是 NaiveProxy，但当前 macOS 核心未内置 cronet\
             （暂无官方预编译库）。请选择其它协议的节点。"
        );
    }
    format!(
        "选中的节点「{server_name}」是 NaiveProxy，但未找到 libcronet 核心库。请选择其它协议的节点。"
    )
}

/// 上游 `isNodeUsable`：naive 需要 libcronet，缺库不可用（其余恒可用）。
fn is_node_usable(
    server: &crate::user_config::server_config::ServerConfig,
    has_cronet: bool,
) -> bool {
    // !(naive && !has_cronet) ⟺ naive != Naive || has_cronet。
    server.protocol != Protocol::Naive || has_cronet
}

/// The Web Dashboard is available only on desktop with an explicit opt-in.
pub fn dashboard_enabled_on(platform: Platform, enabled: Option<bool>) -> bool {
    match platform {
        Platform::Mac | Platform::Win | Platform::Linux => enabled == Some(true),
        Platform::Android | Platform::Ios | Platform::Other => false,
    }
}

/// dashboard 的显式 HTTP client：`detour` 取 `route.final`。
///
/// **为什么是 `route.final`（而非 direct，也非顶层 `http_clients` + `route.default_http_client`）**：
///
/// 1. **等价性**：被替换掉的隐式回落在核里是 `DefaultOutbound = true`（`box.go` 的
///    `httpClientManager.Initialize` 回落工厂）→ `NewDefaultOutboundDetour(outboundManager)`
///    → `outboundManager.Default()`，而默认出站正是 `route.final` 指的那个 tag。写死 `direct`
///    会把 dashboard 的下载腿从「走代理」改成「走直连」——在 `dashboard_serve_dir=None` 的
///    联网兜底路径上，这是**用户可见的行为回退**（GitHub 直连在墙内拉不动）。
/// 2. **不选顶层 `http_clients` + `route.default_http_client`**：那是上游文档给的通用写法，但
///    (a) 它给**每一份**配置都加顶层键，而本仓 37 例金样无一含 `services`，等于为零消费者付
///    全量夹具 delta；(b) `httpclient.Manager.Start()` 在 `defaultTag != ""` 时**急切**解析默认
///    transport——dashboard 关着（本仓默认 `singboxDashboard=false`）的用户本来一个 transport
///    都不建，加了反而白建一个。作用域收到真实消费点上，两笔成本都不付。
///
/// `route.final` 缺省（理论上不可达：`build_route_config` 恒 `Some`）时回落 `"direct"` ——
/// 空 `detour` 会让核把 `http_client` 判成 `IsEmpty()` 而**重新落回隐式默认**，等于本改动失效，
/// 故必须给非空 tag 而不是留空。
fn dashboard_http_client(singbox: &SingBoxConfig) -> HttpClient {
    let detour = singbox
        .route
        .as_ref()
        .and_then(|r| r.final_outbound.clone())
        .unwrap_or_else(|| "direct".to_string());
    HttpClient { detour }
}

/// generateSingBoxConfig 依赖注入：Polaris 所有 `this.*` 实例态。
///
/// 对拍：FS 路径注入固定假路径（如 "/fake/cache.db"），回调为 no-op。生产由 ProxyManager 等价层填真值。
///
/// 可落盘：移动端接管系统起的核时要用起核当时的同一份输入。回调不落盘，读回的一方重新填。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GenerateConfigDeps {
    /// The exact selected desktop Core accepts the local-only LAN safeguard.
    pub neighbor_dns_fallback: bool,
    /// The selected Core can restrict family answers by TUN destination.
    #[serde(default)]
    pub proxy_dns_by_route: bool,
    #[serde(default)]
    pub encrypted_dns_fallback: bool,
    /// Runtime selected Linux Helper execution as the resolved owner. False for
    /// exported configs and non-Helper paths; not a successful takeover receipt.
    pub linux_resolved_external: bool,
    /// process.platform（neighbor match / log output 谓词）。
    pub platform: String,
    /// 编译目标 arch（outbound tls_spoof 门控）。
    pub arch: String,
    /// Optional replacement decoy CIDR file contents, loaded by the caller.
    pub node_dns_decoy_override: Option<String>,
    pub probe_direct_port: Option<u16>,
    pub probe_proxy_port: Option<u16>,
    pub update_in_port: Option<u16>,
    pub subscription_update_in_port: Option<u16>,
    /// 回环探针/更新入站的一次性凭据（见 [`InboundsDeps::loopback_auth`]）。
    /// 只在 `loopback_inbounds_require_auth(platform)` 为真的平台被读；那种平台上传 `None` ⇒ 这批入站不发射。
    pub loopback_auth: Option<crate::singbox::InboundUser>,
    /// §15 主核测速探测池：K 个 probe-selector-k 端口。空 = 不注入池。
    pub probe_pool_ports: Vec<u16>,
    pub lan_resolver_for_dns: Option<String>,
    /// libcronet 库已内置（naive 协议可用性）。has_cronet=false 时选中 naive 节点 → Err。
    pub has_cronet: bool,
    /// libcronet 拷贝失败（copy-failed 状态）：naive_unavailable_reason 选对应文案。
    pub cronet_copy_failed: bool,
    /// sing-box 1.14 management API 可用（coreVersionAtLeast 1.14）。false → 不注入 services。
    pub has_management_api: bool,
    /// privacyProvider()：隐私模式（buildLogConfig 抬 ≥warn）。
    pub privacy_mode: bool,
    /// buildLogConfig 输入：解析后的日志级别。UserConfig 保留原值用于比较生成投影。
    pub log_level: crate::user_config::LogLevel,
    /// buildLogConfig 输入：解析后的日志写盘开关。UserConfig 保留原值用于比较生成投影。
    pub disable_log_file: bool,
    /// sing-box 核心 dashboard 服务目录解析结果（resolveDashboardServeDir）。None = 不注入 dashboard.path。
    /// Polaris resolveDashboardServeDir 返回 override 或 bundled 或 null（两者皆无）。
    pub dashboard_serve_dir: Option<String>,
    /// tailscale management API 监听端口（`services[0].listen_port`）。
    pub tailscale_api_port: u16,
    /// experimental.cache_file.path（Polaris getCachePath = `<userData>`/cache.db）。
    pub cache_path: String,
    /// TUN 模式 sing-box 日志文件路径（buildLogConfig output）。None = TUN 时 output 留空。
    pub log_file_path: Option<String>,
    // ── FS/路径注入（子 builder 共用，对拍固定假路径）──
    pub runtime_rules_dir: String,
    pub rule_resources_path: String,
    pub custom_rules_dir: String,
    /// tailnet rule-set 文件目录（`builder::route` 块 0c 的 `tailnet-<serverId>.json` 前缀）。
    ///
    /// **必须是独立目录，不得复用 [`custom_rules_dir`](Self::custom_rules_dir)**：后者有孤儿
    /// 对账清扫（`custom_rule_files::is_custom_rule_orphan_file` + 起核前 unlink 腿），凡不在
    /// 本轮期望集里的文件都删；tailnet 文件不在那个期望集里，放进去每次起核先被删一遍。
    pub tailnet_rules_dir: String,
    pub tailscale_state_dir_prefix: String,
    /// FS 存在性 + SRS 魔数检查（dns/route geo rule_set fail-closed）。对拍 fixture 注入固定 true/false。
    #[serde(skip, default = "unset_srs_check")]
    pub is_valid_srs_fn: fn(&str) -> bool,
    /// 本机所有非回环接口 CIDR（buildInbounds own_lan_cidrs）。Polaris getOwnLanCidrs。
    pub own_lan_cidrs: Vec<String>,
    /// 本次会话 dhcp transport（`dns-netenv`）已被运行时剔除：起核报 `missing monitor for auto DHCP`
    /// 后兜底重试一次时置 `true`。引用内置 `builtin-netenv-dhcp` 的 DNS 规则不生成并进报告。
    pub netenv_dhcp_suppressed: bool,
    /// 网络场景 canary 探针的回环 UDP 端口（spec §6.3 方案 2）。`None` = 不生成 canary；`Some` 也只在
    /// 有可出 canary 的场景时才生成入站与规则（[`crate::builder::network_env::apply_network_canaries`]），
    /// 无场景的配置逐字节不变。
    pub network_canary_port: Option<u16>,
    /// 运行期观测到的 tailnet 地址（serverId → 裸地址）。
    /// 见 [`crate::builder::endpoint_routes::ObservedTailnetAddresses`]。
    ///
    /// 空 map = 本轮无观测 ⇒ 产出与观测面存在之前逐字节相同。**所有构造点都要显式给出这个空值**
    /// （字段无默认值，编译器会逼每个构造点表态），不许靠"省略即旧行为"。
    pub observed_tailnet_addresses: crate::builder::endpoint_routes::ObservedTailnetAddresses,
    /// 日志回调（子 builder log）。Polaris (level, message) => this.logToManager —— 此处降级为单参 message。
    #[serde(skip, default = "unset_log")]
    pub log: fn(LogLevel, &str),
    /// customRuleFiles 降级回调（route onDegraded）。Polaris () => this.customRuleFilesDegraded = true。
    #[serde(skip, default = "unset_on_degraded")]
    pub on_degraded: fn(),
}

fn unset_srs_check() -> fn(&str) -> bool {
    |_| false
}
fn unset_log() -> fn(LogLevel, &str) {
    |_, _| {}
}
fn unset_on_degraded() -> fn() {
    || {}
}

/// sing-box 配置生成。上游 `ProxyManager.generateSingBoxConfig`（L3470-3637）1:1 移植。
///
/// 纯函数 + 依赖注入：所有实例态经 `deps` 传入。返回完整 `SingBoxConfig` 或用户可见错误（选中节点
/// 不存在 / naive 缺 libcronet / detour 死引用命中选中节点）。
///
/// **与 Polaris 的有意差异**：
/// - cache_id = "polaris-dns-v2"（Polaris "polaris-dns-v2"）—— §D.2 品牌归一化。
/// - 不写回 `this.currentIdToTagMap` / `this.pendingRuleSelectors` / `this.currentRuleTargetMap`：
///   这些是 ProxyManager 实例态（热切换用），config-engine 是纯库无实例态。调用方（Polaris ProxyManager
///   等价层）从返回的 SingBoxConfig + idToTagMap 自行维护。本函数仅返回最终 config。
/// - `currentRuleTargetMap` 回填逻辑（L3618-3628，过滤 liveSelectorTags）属热切换态，不在此移植。
pub fn generate_sing_box_config(
    config: &UserConfig,
    resolved_ips: &BTreeMap<String, String>,
    deps: &GenerateConfigDeps,
) -> Result<SingBoxConfig, String> {
    generate_sing_box_config_with_report(config, resolved_ips, deps).map(|o| o.config)
}

/// 启动 gate 剔除的单个非法节点（前端 `InvalidNodeInfo` 的 1:1 镜像）。
///
/// 仅会话内存语义：每次起核重判，换核自动复活（对齐前端契约注释）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct InvalidNode {
    /// 节点 id（`ServerConfig.id`）。
    pub id: String,
    /// 该节点在生成集合里本该占的 outbound tag（**剔除前**的 tag，供日志/tooltip 对人可读）。
    pub tag: String,
    /// 成因判别符，取值见 [`crate::builder::outbounds::INVALID_REASON_DETOUR_CASCADE`] 等同级 const。
    pub reason: &'static str,
}

/// [`generate_sing_box_config_with_report`] 的产物：最终 config + 本次 gate 的剔除报告。
#[derive(Debug, Clone)]
pub struct GenerateOutcome {
    /// 生成的 sing-box config（与 [`generate_sing_box_config`] 返回值逐字节相同）。
    pub config: SingBoxConfig,
    /// 本次最终 route builder 块 0c 的只读发射审计。
    pub mesh_route_candidates: Vec<crate::builder::endpoint_routes::MeshRouteEmissionCandidate>,
    pub mesh_route_total_candidate_count: usize,
    pub mesh_route_diagnostics_limited: bool,
    /// 最终 DNS 产物中的单个 tailscale owner；与 force-route claimant 是否参与无关。
    pub mesh_route_dns_owner_server_id: Option<String>,
    /// 本次生成被 gate 剔除的节点。**空 Vec 是有意义的值**（= 本次无非法节点 → 渲染端据此清陈旧标灰），
    /// 调用方不得因「空就跳过」而吞掉它。
    pub invalid_nodes: Vec<InvalidNode>,
    /// 因本地 `.srs` 缺失/损坏被 fail-closed 剪枝的 rule_set tag（见 [`crate::builder::route::RouteConfigOutcome`]）。
    ///
    /// **空 = 规则集完整**。非空 ⟺ 本次生成真的丢了分流规则 → 运行时层据此发用户可见信号
    /// （`RULE_RESOURCES_MISSING`）并收紧出口自证白名单。资源齐全时恒空 ⇒ 不产生噪音。
    pub pruned_rule_set_tags: Vec<String>,
    /// 本次生成时剔除的网络场景规则及原因。构建时跳过的规则带有 `rule_id`，
    /// 生成后因无效环境引用移除的规则没有 ID。
    pub pruned_env_rules: Vec<PrunedEnvRule>,
    /// 本次写进配置的网络场景 canary（端口 + 场景 → 查询域名）。`None` = 没有 canary 入站与规则；
    /// 运行时据此探测「当前是否处在该网络」。
    pub network_canary: Option<NetworkCanaryPlan>,
}

/// [`generate_sing_box_config`] + 剔除报告。
///
/// **为什么另开一个入口而非改原签名**：`generate_sing_box_config` 有 202/202 golden 对拍
/// （`tests/golden_config_snapshot.rs`）+ 多处调用方，改返回类型会把纯粹的「多返回一个副产物」
/// 变成全仓签名 churn。原函数保留为本函数的薄 wrapper（同一条代码路径，绝无第二份生成逻辑
/// → 不存在「两个入口算出不同 config」的分叉面）。
pub fn generate_sing_box_config_with_report(
    config: &UserConfig,
    resolved_ips: &BTreeMap<String, String>,
    deps: &GenerateConfigDeps,
) -> Result<GenerateOutcome, String> {
    generate_sing_box_config_with_report_and_runtime_bindings(
        config,
        resolved_ips,
        deps,
        &BTreeMap::new(),
    )
}

/// [`generate_sing_box_config_with_report`] + 会话级、低于用户显式策略的节点网卡绑定。
/// 映射不进入配置 schema，也不持久化；调用方每次起核都从当前 OS 路由重新计算。
pub fn generate_sing_box_config_with_report_and_runtime_bindings(
    config: &UserConfig,
    resolved_ips: &BTreeMap<String, String>,
    deps: &GenerateConfigDeps,
    runtime_bind_interfaces: &BTreeMap<String, String>,
) -> Result<GenerateOutcome, String> {
    let mut outcome = generate_base_config(config, resolved_ips, deps, runtime_bind_interfaces)?;
    // A cold block or direct has no running mode to keep; its DNS stays single-policy.
    if deps.platform == "android"
        && deps.has_management_api
        && !is_sentinel_selection(config.effective_selected_server_id())
    {
        if let Some((normal_id, mesh_id)) = super::mesh_mode::mode_candidates(config) {
            compile_android_mesh_modes(
                config,
                resolved_ips,
                deps,
                runtime_bind_interfaces,
                (normal_id, mesh_id),
                &mut outcome.config,
            );
        }
    }
    prune_unused_builtin_rule_sets(&mut outcome.config, &deps.runtime_rules_dir);
    Ok(outcome)
}

fn compile_android_mesh_modes(
    config: &UserConfig,
    resolved_ips: &BTreeMap<String, String>,
    deps: &GenerateConfigDeps,
    runtime_bind_interfaces: &BTreeMap<String, String>,
    (normal_id, mesh_id): (String, String),
    actual: &mut SingBoxConfig,
) -> bool {
    let mut normal = config.clone();
    normal.selected_server_id = Some(normal_id);
    let mut mesh = config.clone();
    mesh.selected_server_id = Some(mesh_id);
    // Both projections use the same builder and runtime facts. The compiler
    // admits only differences it can express through clash_mode and selectors.
    // The actual selection was already logged; shadow selections must not log.
    let deps = &GenerateConfigDeps {
        log: |_, _| {},
        ..deps.clone()
    };
    let (Ok(normal), Ok(mesh)) = (
        generate_base_config(&normal, resolved_ips, deps, runtime_bind_interfaces),
        generate_base_config(&mesh, resolved_ips, deps, runtime_bind_interfaces),
    ) else {
        return false;
    };
    // Block and direct do not restrict DNS: the selector defaults to direct
    // and only route differs. Keep the DNS compiled for the public candidate,
    // so Core retains the DNS graph and every resource keyed on it.
    if is_sentinel_selection(config.effective_selected_server_id()) {
        let mut compiled = normal.config.clone();
        if !super::mesh_mode::try_compile(
            &mut compiled,
            &normal.config,
            &mesh.config,
            super::mesh_mode::NORMAL,
        ) {
            return false;
        }
        actual.dns = compiled.dns;
        return true;
    }
    super::mesh_mode::try_compile(
        actual,
        &normal.config,
        &mesh.config,
        super::mesh_mode::selected_mode(config),
    )
}

/// Rebuild the graph using the running Android layout and its original mesh
/// profile. A newly added endpoint does not become the active mesh policy.
pub fn generate_running_candidate(
    config: &UserConfig,
    deps: &GenerateConfigDeps,
    runtime_bind_interfaces: &BTreeMap<String, String>,
    running: &SingBoxConfig,
    running_mesh_id: Option<&str>,
) -> Result<GenerateOutcome, String> {
    let resolved_ips = BTreeMap::new();
    if deps.platform != "android" {
        return generate_sing_box_config_with_report_and_runtime_bindings(
            config,
            &resolved_ips,
            deps,
            runtime_bind_interfaces,
        );
    }
    let mut outcome = generate_android_running_candidate(
        config,
        deps,
        runtime_bind_interfaces,
        running,
        running_mesh_id,
    )?;
    prune_unused_builtin_rule_sets(&mut outcome.config, &deps.runtime_rules_dir);
    Ok(outcome)
}

fn generate_android_running_candidate(
    config: &UserConfig,
    deps: &GenerateConfigDeps,
    runtime_bind_interfaces: &BTreeMap<String, String>,
    running: &SingBoxConfig,
    running_mesh_id: Option<&str>,
) -> Result<GenerateOutcome, String> {
    let resolved_ips = BTreeMap::new();
    let mut outcome = generate_base_config(config, &resolved_ips, deps, runtime_bind_interfaces)?;
    let Some((mesh_id, clash_api)) = running_mesh_id.zip(
        running
            .experimental
            .as_ref()
            .and_then(|value| value.clash_api.as_ref()),
    ) else {
        return Ok(outcome);
    };
    if !deps.has_management_api
        || config.servers.iter().any(|server| {
            server.protocol == Protocol::Tailscale
                && server.id != mesh_id
                && config.effective_selected_server_id() == Some(server.id.as_str())
        })
    {
        return Ok(outcome);
    }
    let Some(candidates) = super::mesh_mode::mode_candidates_for_anchor(config, mesh_id) else {
        return Ok(outcome);
    };
    let selected = config.effective_selected_server_id();
    let blocked = is_block_selection(selected);
    // Block and direct keep whichever DNS projection is running: compiled
    // after a mode exit, single-policy otherwise.
    let compiled = (!is_sentinel_selection(selected)
        || running
            .dns
            .as_ref()
            .and_then(|dns| dns.rules.as_ref())
            .is_some_and(|rules| rules.iter().any(|rule| rule.clash_mode.is_some())))
        && compile_android_mesh_modes(
            config,
            &resolved_ips,
            deps,
            runtime_bind_interfaces,
            candidates,
            &mut outcome.config,
        );
    if is_sentinel_selection(selected) || !compiled {
        let single_direct = is_direct_selection(selected)
            && (compiled || !super::mesh_mode::has_compiled_modes(running));
        if !(blocked || single_direct) {
            return Ok(outcome);
        }
        if !compiled
            && outcome
                .config
                .dns
                .as_ref()
                .and_then(|dns| dns.rules.as_ref())
                .is_some_and(|rules| rules.iter().any(|rule| rule.clash_mode.is_some()))
        {
            return Ok(outcome);
        }
        let Some(route) = outcome.config.route.as_mut() else {
            return Ok(outcome);
        };
        if route.rules.iter().any(|rule| rule.clash_mode.is_some()) {
            return Ok(outcome);
        }
        let (insert_at, fallback) = if blocked {
            let reject = RouteRule {
                action: Some("reject".into()),
                ..Default::default()
            };
            if route.rules.last() != Some(&reject) {
                return Ok(outcome);
            }
            (route.rules.len() - 1, reject)
        } else {
            let Some(outbound) = route.final_outbound.clone() else {
                return Ok(outcome);
            };
            (
                route.rules.len(),
                RouteRule {
                    action: Some("route".into()),
                    outbound: Some(outbound),
                    ..Default::default()
                },
            )
        };
        // Core derives its mode inventory from rules. Both modes must use the
        // same single-policy fallback while the dual route and DNS are dormant.
        route.rules.splice(
            insert_at..insert_at,
            [super::mesh_mode::NORMAL, super::mesh_mode::MESH_DIRECT]
                .into_iter()
                .map(|mode| RouteRule {
                    clash_mode: Some(mode.into()),
                    ..fallback.clone()
                }),
        );
    }
    if let Some(experimental) = outcome.config.experimental.as_mut() {
        // The existing Core still owns the Clash control and its immutable
        // startup settings.
        experimental.clash_api = Some(clash_api.clone());
    }
    Ok(outcome)
}

fn generate_base_config(
    config: &UserConfig,
    _resolved_ips: &BTreeMap<String, String>,
    deps: &GenerateConfigDeps,
    runtime_bind_interfaces: &BTreeMap<String, String>,
) -> Result<GenerateOutcome, String> {
    crate::user_config::dns_policy::validate_dns_dependencies(config)?;
    crate::node_dns::upstream::validate_selected_upstreams(config.dns_config.as_ref())?;
    crate::user_config::auto_select::validate_test_url(config.speed_test_url.as_deref())
        .map_err(str::to_owned)?;
    let projected = crate::user_config::rules::project_process_conditions(
        config,
        Platform::parse(&deps.platform),
    );
    let config = projected.as_ref();

    // ── 2. selectedServer 校验（L3475-3487）─────────────────────────────────────
    // direct / block 哨兵都不是节点 id：其出口由 proxy-selector 的 default 直接接到内置出站
    // （`direct` / `block`），没有节点承载 ⇒ 必须豁免存在性与可用性校验，否则 0 节点或纯哨兵
    // 配置会在这里报 "Selected server not found" 而**根本起不了核**。
    let is_sentinel = is_sentinel_selection(config.effective_selected_server_id());
    let is_auto = config.selection_intent.is_some();
    let selected_server = if is_sentinel || is_auto {
        None
    } else {
        config
            .servers
            .iter()
            .find(|s| Some(s.id.as_str()) == config.selected_server_id.as_deref())
    };
    if !is_sentinel && !is_auto {
        let server = selected_server.ok_or_else(|| "Selected server not found".to_string())?;
        if !is_node_usable(server, deps.has_cronet) {
            return Err(naive_unavailable_reason(
                &server.name,
                deps.cronet_copy_failed,
                &deps.platform,
            ));
        }
    }

    // ── 3. idToTagMap（L3495）───────────────────────────────────────────────────
    // 预生成 ID→Tag 唯一映射（节点名作 tag，拓扑/日志友好）。dns/route/outbounds 共用单一真值。
    // ServerLike 包装：build_id_to_tag_map 接受 trait，ServerConfig 需薄包装（与 outbounds.rs 一致）。
    struct SrvLike<'a>(&'a crate::user_config::server_config::ServerConfig);
    impl<'a> ServerLike for SrvLike<'a> {
        fn id(&self) -> &str {
            &self.0.id
        }
        fn name(&self) -> &str {
            &self.0.name
        }
    }
    let wrappers: Vec<SrvLike> = config.servers.iter().map(SrvLike).collect();
    let id_to_tag_map = build_id_to_tag_map(&wrappers);

    // ── 4. buildOutbounds（L3501-3515，先行）────────────────────────────────────
    // 产 pendingEndpoints / pendingRuleSelectors，供 route/dns 消费。
    let mut outbounds_deps = OutboundsDeps {
        platform: deps.platform.clone(),
        arch: deps.arch.clone(),
        gate_invalid_nodes: std::collections::BTreeMap::new(),
        probe_pool_ports: deps.probe_pool_ports.clone(),
        tailscale_state_dir_prefix: deps.tailscale_state_dir_prefix.clone(),
        has_cronet_lib: deps.has_cronet,
        log: deps.log,
    };
    let outbounds_result = crate::builder::outbounds::build_outbounds_with_runtime_bindings(
        config,
        &mut outbounds_deps,
        runtime_bind_interfaces,
    )?;

    // ── 5. buildLogConfig（L3518）───────────────────────────────────────────────
    // proto Platform::parse 兼容 "darwin"/"win32"，未知串 → Other；log builder 视 Other 同 Linux
    // （TUN 下三平台 + Other 均写文件），故与原 `_ => Linux` 行为等价。
    let log_platform = Platform::parse(deps.platform.as_str());
    let log_input = LogConfigInput {
        log_level: deps.log_level,
        disable_log_file: deps.disable_log_file,
        proxy_mode_type: config.proxy_mode_type,
    };
    let log = build_log_config(
        &log_input,
        &LogBuildDeps {
            privacy_mode: deps.privacy_mode,
            platform: log_platform,
            log_file_path: deps.log_file_path.as_deref(),
        },
    );

    // ── 6. buildDnsConfig（L3519-3533）──────────────────────────────────────────
    // selectedServerTag 恒 'proxy-selector'（Polaris L3521 硬编码）。
    let dns_deps = DnsConfigDeps {
        neighbor_dns_fallback: deps.neighbor_dns_fallback,
        proxy_dns_by_route: deps.proxy_dns_by_route,
        encrypted_dns_fallback: deps.encrypted_dns_fallback,
        lan_resolver_for_dns: deps.lan_resolver_for_dns.clone(),
        pending_endpoints: outbounds_result.pending_endpoints,
        log: deps.log,
        // DNS 侧的 detour 必须跟随 route 侧**同一条**出口回退（2026-08-11 修）。
        //
        // 此前这里是字面量 `"proxy-selector"`。选中「关外网的组网节点」时 route 侧整体回退 direct
        // （`route.rs` 的 D4/D7 块），而 selector 的 `default` 仍是那个组网节点 ⇒ `dns-remote`
        // 的 DoH 查询被送进它，再被 WireGuard 的 cryptokey routing 按 `allowed_ips` 丢掉。
        //
        // 实测取证（本地探针，非推断）：该状态下生成的配置里
        //   route.final = "direct"
        //   proxy-selector = { default: "wg1", outbounds: ["wg1","direct"] }
        //   dns-remote     = { server: "dns.google", detour: "proxy-selector" }
        // 而 wg1 的 allowed_ips 是 10.0.0.0/24 —— dns.google 不在该段 ⇒ **每一次远程解析必然超时**。
        //
        // 改为跟随回退**严格不劣于现状**：现状是 100% 丢包；改后只在「DoH 端点本身被直连屏蔽」时失败。
        // 不改 selector 的 `default`（那会让用户在面板/Clash API 里看到自己选的节点被换掉），
        // 只改 DNS 这一处的 detour —— 与 route 侧的回退同源同时机。
        selected_server_tag: if crate::builder::route::mesh_selected_exit_falls_back_to_direct(
            config,
        ) {
            "direct".to_string()
        } else {
            "proxy-selector".to_string()
        },
        node_dns_decoy_override: deps.node_dns_decoy_override.clone(),
        probe_pool_ports: deps.probe_pool_ports.clone(),
        probe_proxy_port: deps.probe_proxy_port,
        platform: deps.platform.clone(),
        custom_rules_dir: deps.custom_rules_dir.clone(),
        runtime_rules_dir: deps.runtime_rules_dir.clone(),
        rule_resources_path: deps.rule_resources_path.clone(),
        is_valid_srs_fn: deps.is_valid_srs_fn,
        // ext JSON source 存在性走 existsSync 等价（生产真 FS）。见 RouteConfigDeps 处同款说明。
        exists_fn: crate::builder::custom_rule_files::ext_rule_file_exists,
        netenv_dhcp_suppressed: deps.netenv_dhcp_suppressed,
    };
    let mut dns = build_dns_config(config, &id_to_tag_map, &dns_deps);
    let mut pending_endpoints = dns_deps.pending_endpoints;
    crate::node_dns::isolate_tailscale_control(&mut dns, &mut pending_endpoints);
    // The configuration graph can be valid while platform gates remove a node used
    // by a DNS transport. Validate actual emitted dependencies before any missing
    // policy action can disappear into the domestic default.
    let dns_tags: std::collections::BTreeSet<&str> = dns
        .servers
        .iter()
        .map(|server| server.tag.as_str())
        .collect();
    let outbound_tags: std::collections::BTreeSet<&str> = outbounds_result
        .outbounds
        .iter()
        .map(|outbound| outbound.tag.as_str())
        .chain(
            pending_endpoints
                .iter()
                .map(|endpoint| endpoint.tag.as_str()),
        )
        .collect();
    for resource in config
        .dns_servers
        .iter()
        .filter(|resource| resource.enabled)
    {
        if !dns_tags.contains(crate::user_config::dns_server_tag(&resource.id).as_str()) {
            return Err(format!(
                "DNS 解析器「{}」无法生成，请检查端点和出口依赖",
                resource.id
            ));
        }
    }
    for server in &dns.servers {
        for resolver in server.domain_resolver.iter().flat_map(|r| r.servers()) {
            if !dns_tags.contains(resolver) {
                return Err(format!(
                    "DNS 解析器「{}」引用的 Bootstrap「{resolver}」未生成",
                    server.tag
                ));
            }
        }
        if let Some(detour) = &server.detour {
            if !outbound_tags.contains(detour.as_str()) {
                return Err(format!(
                    "DNS 解析器「{}」引用的出口「{detour}」不可用",
                    server.tag
                ));
            }
        }
    }

    let network_env = NetworkEnv::new(
        &config.network_profiles,
        &ProbeFacts {
            platform: Platform::parse(deps.platform.as_str()),
            // 接管方式取**本平台生效值**（[`ProxyModeType::effective_on`]，config-engine 全仓无例外的规则）。
            // 对本字段零行为差：`tun` 只在 Linux/Other 的 dhcp 特权判据里起作用（生效值只对移动端分叉，
            // 移动端那一臂在 `dhcp_privileged` 里不看 `tun`）。
            tun: config
                .proxy_mode_type
                .effective_on(Platform::parse(deps.platform.as_str()))
                .is_tun(),
            dhcp_suppressed: deps.netenv_dhcp_suppressed,
        },
    );

    // ── 7. buildInbounds（L3534-3541）───────────────────────────────────────────
    let inbounds_deps = InboundsDeps {
        probe_direct_port: deps.probe_direct_port,
        probe_proxy_port: deps.probe_proxy_port,
        update_in_port: deps.update_in_port,
        subscription_update_in_port: deps.subscription_update_in_port,
        probe_pool_ports: deps.probe_pool_ports.clone(),
        platform: deps.platform.clone(),
        own_lan_cidrs: deps.own_lan_cidrs.clone(),
        log: deps.log,
        observed_tailnet_addresses: deps.observed_tailnet_addresses.clone(),
        loopback_auth: deps.loopback_auth.clone(),
    };
    let mut inbounds = build_inbounds(config, &inbounds_deps);
    for inbound in &mut inbounds {
        inbound.linux_resolved_external = match Platform::parse(&deps.platform) {
            Platform::Linux if inbound.type_field == "tun" && deps.linux_resolved_external => {
                Some(true)
            }
            Platform::Linux
            | Platform::Mac
            | Platform::Win
            | Platform::Android
            | Platform::Ios
            | Platform::Other => None,
        };
    }

    // ── 8. buildRouteConfig（L3543-3557）────────────────────────────────────────
    // 直连例外和解析回退只跟随实际生成的 dns-lan，不带回已排除的系统解析器。
    let has_lan_dns = dns_tags.contains("dns-lan");
    // Darwin 拒绝 direct 回拨自己的 utun 地址。本机服务留在 Core 的原生 HostPort；
    // 具有明确阻止/允许列表的端点仍经入站规则处理。
    let native_host = matches!(log_platform, Platform::Mac | Platform::Ios);
    let route_deps = RouteConfigDeps {
        probe_direct_port: deps.probe_direct_port,
        probe_proxy_port: deps.probe_proxy_port,
        update_in_port: deps.update_in_port,
        subscription_update_in_port: deps.subscription_update_in_port,
        probe_pool_ports: deps.probe_pool_ports.clone(),
        lan_resolver_for_dns: dns_deps.lan_resolver_for_dns.filter(|_| has_lan_dns),
        pending_endpoints: &pending_endpoints,
        outbounds: &outbounds_result.outbounds,
        tun_addresses: inbounds
            .iter()
            .find(|inbound| inbound.type_field == "tun" && !native_host)
            .and_then(|tun| tun.address.as_deref()),
        log: deps.log,
        on_degraded: deps.on_degraded,
        runtime_rules_dir: deps.runtime_rules_dir.clone(),
        rule_resources_path: deps.rule_resources_path.clone(),
        custom_rules_dir: deps.custom_rules_dir.clone(),
        arch: deps.arch.clone(),
        platform: deps.platform.clone(),
        is_valid_srs_fn: deps.is_valid_srs_fn,
        tailnet_rules_dir: deps.tailnet_rules_dir.clone(),
        observed_tailnet_addresses: deps.observed_tailnet_addresses.clone(),
        network_env,
    };
    let route_outcome = build_route_config_with_report(config, &id_to_tag_map, &route_deps);
    let mut route = route_outcome.route;

    // DNS 规则独立于流量模式：global/direct 会裁掉流量规则，但 DNS 仍可引用本地
    // rule_set。故不能再把 `route.rule_set` 当作「流量规则的私有副产物」；以 DNS 已实际
    // 生成的引用为准补齐定义，保证交给 sing-box 的图闭合。无法投影的未知引用则 fail-closed
    // 剪掉对应 DNS 规则，宁可回落默认 DNS 策略也绝不让整核因 `rule-set not found` 退出。
    let dns_pruned_rule_set_tags =
        close_dns_rule_set_graph(config, &mut dns, &mut route, &route_deps);
    let network_env = route_deps.network_env;

    // ── 9. 装配顶层 SingBoxConfig + experimental.cache_file（L3517-3571）────────
    let mut singbox = SingBoxConfig {
        polaris_windows_directory: None,
        log,
        dns: Some(dns),
        inbounds,
        outbounds: outbounds_result.outbounds,
        endpoints: (!pending_endpoints.is_empty()).then_some(pending_endpoints),
        route: Some(route),
        experimental: Some(Experimental {
            cache_file: Some(CacheFile {
                enabled: true,
                path: deps.cache_path.clone(),
                cache_id: Some(CACHE_ID.to_string()),
                store_fakeip: Some(true),
                store_dns: Some(true),
            }),
            clash_api: None,
        }),
        services: None,
    };
    // dns-lan 存在时 direct 拨号解析改走 DNS builder 生成的回退 policy（dns-domestic → dns-lan）。
    if let Some(dns) = singbox.dns.as_ref().filter(|dns| {
        dns.rules.iter().flatten().any(|rule| {
            rule.resolver_policy.as_deref() == Some(crate::builder::dns::DIRECT_LAN_FALLBACK_POLICY)
        })
    }) {
        if let Some(direct) = singbox
            .outbounds
            .iter_mut()
            .find(|outbound| outbound.tag == crate::user_config::dns_constants::DIRECT_TAG)
        {
            direct.domain_resolver = Some(crate::singbox::DomainResolver::Rules {
                mode: "rules".into(),
                policy: crate::builder::dns::DIRECT_LAN_FALLBACK_POLICY.into(),
                strategy: if dns.strategy.as_deref() == Some("prefer_ipv4") {
                    crate::singbox::DomainStrategy::PreferIpv4
                } else {
                    crate::singbox::DomainStrategy::Ipv4Only
                },
                timeout: format!(
                    "{}ms",
                    2 * crate::builder::dns::lan_fallback_timeout_ms(config)
                ),
            });
        }
    }

    // ── 11. services 注入（L3581-3600，has_management_api 门控）──────────────────
    if deps.has_management_api {
        let secret = config.clash_api_secret.clone();
        let mut api_service = ApiService {
            type_field: "api".to_string(),
            listen: "127.0.0.1".to_string(),
            listen_port: deps.tailscale_api_port,
            secret,
            dashboard: None,
        };
        if dashboard_enabled_on(Platform::parse(&deps.platform), config.singbox_dashboard) {
            let http_client = Some(dashboard_http_client(&singbox));
            api_service.dashboard = Some(match &deps.dashboard_serve_dir {
                Some(dir) => ApiDashboard {
                    enabled: true,
                    path: Some(dir.clone()),
                    http_client,
                },
                None => ApiDashboard {
                    enabled: true,
                    path: None,
                    http_client,
                },
            });
        }
        singbox.services = Some(vec![api_service]);
    }

    // ── 12. fixRouteDeadReferences（L3605）──────────────────────────────────────
    // route 规则指向「已被跳过/不存在的出站」→ sing-box "outbound not found" 启动失败。改写为 proxy-selector。
    if let Some(route) = singbox.route.as_mut() {
        fix_route_dead_references(
            &singbox.outbounds,
            singbox.endpoints.as_deref().unwrap_or_default(),
            &mut route.rules,
        );
    }

    // ── 12b. 网络场景：builder 阶段剔除的规则 + 后置剪枝（第二道防线，看最终 JSON）──────────
    // 两类都进报告；运行时据此发非致命信号（N2：`NETWORK_PROFILE_RULES_PRUNED`）。
    let mut pruned_env_rules = builder_skipped_rules(config, &network_env);
    pruned_env_rules.extend(prune_invalid_env_condition_refs(&mut singbox));
    if !pruned_env_rules.is_empty() {
        (deps.log)(
            LogLevel::Warn,
            &format!("网络场景：本次有 {} 条规则未生成", pruned_env_rules.len()),
        );
    }

    // 12c. Observe the running Core Wi-Fi matcher over its isolated DNS inbound.
    let network_canary =
        apply_network_canaries(&mut singbox, &network_env, deps.network_canary_port);
    crate::builder::mesh_inbound::apply_mesh_inbound_policies(
        config,
        &id_to_tag_map,
        &mut singbox,
        native_host,
    )?;
    let mesh_route_dns_owner_server_id = singbox
        .dns
        .as_ref()
        .and_then(|dns| {
            dns.servers
                .iter()
                .find(|server| server.tag == "dns-tailscale")
        })
        .and_then(|server| server.endpoint.as_deref())
        .filter(|tag| {
            singbox
                .endpoints
                .as_ref()
                .is_some_and(|items| items.iter().any(|endpoint| endpoint.tag == *tag))
        })
        .and_then(|tag| {
            id_to_tag_map
                .iter()
                .find(|(_, actual_tag)| actual_tag.as_str() == tag)
                .map(|(id, _)| id.clone())
        });

    // ── 13. 调试日志（L3631-3634）───────────────────────────────────────────────
    let rule_set_count = singbox
        .route
        .as_ref()
        .and_then(|r| r.rule_set.as_ref())
        .map(|v| v.len())
        .unwrap_or(0);
    (deps.log)(
        LogLevel::Info,
        &format!(
            "配置已生成: inbounds={}, outbounds={}, rule_set={}",
            singbox.inbounds.len(),
            singbox.outbounds.len(),
            rule_set_count
        ),
    );

    // ── gate 剔除报告（EVENT_PROXY_INVALID_NODES 的真值源）────────────────────────
    // `build_outbounds` 把被剔的 id 记进 `outbounds_deps.gate_invalid_nodes`（`&mut` 出参）；此前它
    // 随 deps 一起在函数末尾被丢弃 → 「哪些节点被剔」这个真值**产生了却没人拿得到**，渲染端的
    // `invalidNodes` store 因此恒空。此处把它连同 tag/reason 一并交回调用方。
    //
    // tag 取自 `id_to_tag_map`（步骤 3 生成，**剔除前**的全量映射）：`prune_detour_dead_references`
    // 只从它自己的局部 `id_to_tag` 里 remove，不动这份 → 被剔节点的 tag 在此仍查得到，正是 tooltip 要的。
    //
    // reason **随剔除点记录**（`BTreeMap<id, token>`），不在此处写死：成因已不止 detour 级联一种
    // （control_url 非法是第二种），写死会让 tooltip 报出与真实成因无关的那一个。
    let invalid_nodes: Vec<InvalidNode> = outbounds_deps
        .gate_invalid_nodes
        .iter()
        .map(|(id, reason)| InvalidNode {
            id: id.clone(),
            tag: id_to_tag_map.get(id).cloned().unwrap_or_default(),
            reason,
        })
        .collect();

    Ok(GenerateOutcome {
        config: singbox,
        mesh_route_candidates: route_outcome.mesh_route_candidates,
        mesh_route_total_candidate_count: route_outcome.mesh_route_total_candidate_count,
        mesh_route_diagnostics_limited: route_outcome.mesh_route_diagnostics_limited,
        mesh_route_dns_owner_server_id,
        invalid_nodes,
        pruned_rule_set_tags: route_outcome
            .pruned_rule_set_tags
            .into_iter()
            .chain(dns_pruned_rule_set_tags)
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect(),
        pruned_env_rules,
        network_canary,
    })
}

/// 把 DNS 已发射的 rule_set 引用和顶层 `route.rule_set` 定义闭合。
///
/// sing-box 把 rule_set 定义放在 route 平面，但 DNS 平面也能引用它。流量规则在 global/direct
/// 被刻意裁掉时，DNS 规则仍有效；若定义只由流量侧生成，就会得到「引用在、定义没了」的 FATAL 配置。
/// 这里以**最终 DNS 输出**为唯一需求集：只补它真正引用的本地定义，绝不把无关规则资源预先塞进配置。
fn close_dns_rule_set_graph(
    config: &UserConfig,
    dns: &mut DnsConfig,
    route: &mut RouteConfig,
    route_deps: &RouteConfigDeps<'_>,
) -> Vec<String> {
    let referenced = dns_rule_set_references(dns);
    if referenced.is_empty() {
        return vec![];
    }

    let definitions = route.rule_set.get_or_insert_with(Vec::new);
    let mut defined: BTreeSet<String> = definitions.iter().map(|entry| entry.tag.clone()).collect();
    let custom_deps = CustomRulesDeps {
        runtime_rules_dir: route_deps.runtime_rules_dir.clone(),
        rule_resources_path: route_deps.rule_resources_path.clone(),
        custom_rules_dir: route_deps.custom_rules_dir.clone(),
        arch: route_deps.arch.clone(),
        platform: route_deps.platform.clone(),
        is_valid_srs_fn: route_deps.is_valid_srs_fn,
        exists_fn: crate::builder::custom_rule_files::ext_rule_file_exists,
        log: route_deps.log,
        // 本处只借 `resolve_resource_rule_set` 补 rule_set 定义，不生成规则。
        network_env: NetworkEnv::default(),
    };
    for tag in &referenced {
        if defined.contains(tag) {
            continue;
        }
        if tag == NODE_DOMAINS_RULE_SET_TAG {
            // 与 rule1 同一次构建产生，不落文件：五端同一份配置，不存在定义缺失而被剪枝。
            let domains = node_domains(config);
            let suffix = domains
                .iter()
                .flat_map(|d| [d.clone(), format!(".{d}")])
                .collect();
            definitions.push(RuleSet {
                tag: tag.clone(),
                type_field: "inline".to_string(),
                format: String::new(),
                path: None,
                url: None,
                http_client: None,
                update_interval: None,
                rules: Some(vec![RouteRule {
                    domain: Some(domains),
                    domain_suffix: Some(suffix),
                    ..Default::default()
                }]),
            });
            defined.insert(tag.clone());
        } else if let Some(resource_id) = tag.strip_prefix("local-rs-") {
            if let Some(resolved_tag) = resolve_resource_rule_set(
                resource_id,
                &config.rule_resources,
                definitions,
                &custom_deps,
            ) {
                defined.insert(resolved_tag);
            }
        } else {
            add_local_geo_rule_set(tag, definitions, &mut defined, config, route_deps);
        }
    }

    let pruned = prune_unresolved_dns_rule_sets(dns, &defined);
    if !pruned.is_empty() {
        (route_deps.log)(
            LogLevel::Warn,
            &format!(
                "DNS 规则资源：{} 缺少可用定义，已跳过引用它的 DNS 规则以避免代理启动失败",
                pruned.join(", ")
            ),
        );
    }
    pruned
}

/// Core validates every declared source. Only send factory sets used by the
/// final route or DNS, after Android's optional two-mode policy has been assembled.
fn prune_unused_builtin_rule_sets(config: &mut SingBoxConfig, runtime_rules_dir: &str) {
    let Some(route) = config.route.as_mut() else {
        return;
    };
    let Some(definitions) = route.rule_set.as_mut() else {
        return;
    };
    if definitions.is_empty() {
        return;
    }
    let mut referenced = config
        .dns
        .as_ref()
        .map(dns_rule_set_references)
        .unwrap_or_default();
    collect_refs(&route.rules, &mut referenced);
    definitions.retain(|entry| {
        if referenced.contains(&entry.tag)
            || entry.type_field != "local"
            || entry.format != "binary"
        {
            return true;
        }
        find_builtin(&entry.tag).is_none_or(|builtin| {
            let factory_path = format!("{runtime_rules_dir}/{}", builtin.file_name);
            entry.path.as_deref() != Some(factory_path.as_str())
        })
    });
    if definitions.is_empty() {
        route.rule_set = None;
    }
}

/// 收集 DNS 规则实际引用的 tag；只看已生成的结果，因而天然遵守 DNS builder 的模式/条件/文件有效性门。
fn dns_rule_set_references(dns: &DnsConfig) -> BTreeSet<String> {
    fn collect(rule: &DnsRule, tags: &mut BTreeSet<String>) {
        match &rule.rule_set {
            Some(OneOrMany::One(tag)) => {
                tags.insert(tag.clone());
            }
            Some(OneOrMany::Many(values)) => tags.extend(values.iter().cloned()),
            None => {}
        }
        for child in rule.rules.iter().flatten() {
            collect(child, tags);
        }
    }
    let mut tags = BTreeSet::new();
    for rule in dns.rules.iter().flatten() {
        collect(rule, &mut tags);
    }
    tags
}

/// 最后一层 fail-closed：若今后 DNS builder 新增了无法投影的引用，也只能丢掉该 DNS 规则，
/// 绝不能把悬空 tag 交给 sing-box 并让整个核心启动失败。
fn prune_unresolved_dns_rule_sets(dns: &mut DnsConfig, defined: &BTreeSet<String>) -> Vec<String> {
    let Some(rules) = dns.rules.as_mut() else {
        return vec![];
    };
    let mut pruned = BTreeSet::new();
    rules.retain_mut(|rule| retain_defined_dns_rule_sets(rule, defined, &mut pruned));
    if !pruned.is_empty() {
        crate::builder::dns::retain_bound_responds(rules);
    }
    pruned.into_iter().collect()
}

fn retain_defined_dns_rule_sets(
    rule: &mut DnsRule,
    defined: &BTreeSet<String>,
    pruned: &mut BTreeSet<String>,
) -> bool {
    if let Some(children) = rule.rules.as_mut() {
        let before = children.len();
        children.retain_mut(|child| retain_defined_dns_rule_sets(child, defined, pruned));
        // Same fail-closed policy as route logical pruning: an incomplete AND cannot
        // become a broader matcher; an empty OR cannot become unconditional.
        if children.is_empty() || (rule.mode.as_deref() == Some("and") && children.len() < before) {
            return false;
        }
    }
    let Some(rule_set) = rule.rule_set.as_ref() else {
        return true;
    };
    let tags: &[String] = match rule_set {
        OneOrMany::One(tag) => std::slice::from_ref(tag),
        OneOrMany::Many(tags) => tags,
    };
    let missing: Vec<&String> = tags.iter().filter(|tag| !defined.contains(*tag)).collect();
    if missing.is_empty() {
        true
    } else {
        pruned.extend(missing.into_iter().cloned());
        false
    }
}

#[cfg(test)]
#[allow(clippy::field_reassign_with_default)]
mod tests;
