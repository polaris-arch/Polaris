//! 路由规则类型（上游 `shared/types/rules.ts` Rule/RuleCondition/RuleAction/RuleType 1:1 移植）。
//!
//! buildCustomRules + buildRouteConfig 的主输入类型。对齐 sing-box route rule 常用全集。

#![forbid(unsafe_code)]

use serde::{Deserialize, Serialize};

use crate::user_config::dns_policy::{DestinationResolution, DnsPolicyAction};

fn default_true() -> bool {
    true
}

/// 规则动作：proxy=走代理 / direct=直连 / block=拒绝。上游 `RuleAction`。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RuleAction {
    #[default]
    Proxy,
    Direct,
    Block,
}

/// DNS 解析效果使用的解析器。`inherit` 按流量动作选择：代理→代理 DNS，其余→直连 DNS。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum RuleDnsResolver {
    #[default]
    Inherit,
    Direct,
    Proxy,
}

/// DNS 应答形态。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum RuleDnsAnswerMode {
    #[default]
    Real,
    FakeIp,
}

/// 统一规则里的流量效果。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RuleRouteEffect {
    /// route 平面独立启停；缺省 true 兼容第一阶段数据。
    #[serde(default = "default_true")]
    pub enabled: bool,
    pub action: RuleAction,
    #[serde(rename = "targetServerId", skip_serializing_if = "Option::is_none")]
    pub target_server_id: Option<String>,
    #[serde(
        rename = "targetAutoSelect",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub target_auto_select: Option<super::auto_select::AutoSelectTarget>,
    /// v1-v3 兼容字段；schema v4 起连接解析由 `dnsDefaults.connectionResolution` 全局拥有。
    #[serde(
        rename = "destinationResolution",
        skip_serializing_if = "Option::is_none"
    )]
    pub destination_resolution: Option<DestinationResolution>,
    /// v1-v3 兼容字段：仅执行目标解析，不生成终结流量动作；schema v4 迁移会删除该影子规则。
    #[serde(
        rename = "resolutionOnly",
        default,
        skip_serializing_if = "std::ops::Not::not"
    )]
    pub resolution_only: bool,
}

/// 统一规则里的 DNS 解析效果。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RuleDnsEffect {
    /// DNS 平面独立启停；缺省 true 兼容第一阶段数据。
    #[serde(default = "default_true")]
    pub enabled: bool,
    /// v2 一等 DNS 动作。缺省时读取 resolver/answerMode 兼容镜像。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub action: Option<DnsPolicyAction>,
    /// v1-v3 兼容标记：第一阶段 DNS-only 曾隐式生成 route resolve。
    #[serde(rename = "migratedImplicitResolve", default)]
    pub migrated_implicit_resolve: bool,
    #[serde(default)]
    pub resolver: RuleDnsResolver,
    #[serde(rename = "answerMode", default)]
    pub answer_mode: RuleDnsAnswerMode,
}

/// 规则效果容器。v4 写入门要求 trafficRules 只有 route、dnsRules 只有 dns；双字段仅供旧配置迁移。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RuleEffects {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub route: Option<RuleRouteEffect>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dns: Option<RuleDnsEffect>,
}

/// 自定义规则条件类型（sing-box route rule 常用全集，去冗余）。上游 `RuleType`。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum RuleType {
    #[default]
    Domain,
    DomainSuffix,
    DomainKeyword,
    DomainRegex,
    IpCidr,
    SourceIpCidr,
    Port,
    SourcePort,
    /// sing-box 1.14 源设备识别（按 MAC 分流；仅 Linux/macOS）。
    SourceMac,
    SourceHostname,
    ProcessName,
    ProcessPath,
    Geosite,
    Geoip,
    RuleSet,
}

impl RuleType {
    /// 稳定 camelCase id（上游 `RULE_TYPE_IDS` 的元素；与本枚举 `serde rename_all = "camelCase"` 一致）。
    /// 供值校验（按类型字符串分派）与 `rule_validate::RULE_TYPE_IDS` 复用，杜绝手抄字符串漂移。
    #[must_use]
    pub fn as_id(self) -> &'static str {
        match self {
            RuleType::Domain => "domain",
            RuleType::DomainSuffix => "domainSuffix",
            RuleType::DomainKeyword => "domainKeyword",
            RuleType::DomainRegex => "domainRegex",
            RuleType::IpCidr => "ipCidr",
            RuleType::SourceIpCidr => "sourceIpCidr",
            RuleType::Port => "port",
            RuleType::SourcePort => "sourcePort",
            RuleType::SourceMac => "sourceMac",
            RuleType::SourceHostname => "sourceHostname",
            RuleType::ProcessName => "processName",
            RuleType::ProcessPath => "processPath",
            RuleType::Geosite => "geosite",
            RuleType::Geoip => "geoip",
            RuleType::RuleSet => "ruleSet",
        }
    }

    /// 首版 DNS 解析效果可安全复用的匹配类型。
    ///
    /// DNS 选择发生在应答前，目的 IP/端口/GeoIP 不在同一阶段；来源设备/进程的 route-resolve
    /// 元数据覆盖面尚未完成全平台验收，先 fail-closed。
    #[must_use]
    pub fn supports_dns_effect(self) -> bool {
        matches!(
            self,
            RuleType::Domain
                | RuleType::DomainSuffix
                | RuleType::DomainKeyword
                | RuleType::DomainRegex
                | RuleType::Geosite
                | RuleType::RuleSet
        )
    }
}

/// 单个匹配条件（type + values）。上游 `RuleCondition`。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RuleCondition {
    #[serde(rename = "type")]
    pub type_field: RuleType,
    pub values: Vec<String>,
}

impl RuleCondition {
    pub fn resource_ids(&self) -> impl Iterator<Item = &str> + '_ {
        self.values
            .iter()
            .filter(|_| self.type_field == RuleType::RuleSet)
            .filter_map(|value| value.trim().strip_prefix("res:"))
    }

    /// 依赖本地规则集文件的条件（`res:` 资源、内置 Geosite/GeoIP）。文件不可用时
    /// 路由与 DNS 都暂停整条规则，不只去掉这一个分支。
    pub fn depends_on_rule_set_files(&self) -> bool {
        matches!(self.type_field, RuleType::Geosite | RuleType::Geoip)
            || self.resource_ids().next().is_some()
    }
}

/// 多条件组合：or(默认，命中任一) / and(全部命中)。上游 `Rule.combineMode`。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CombineMode {
    And,
    #[default]
    Or,
}

/// 自定义路由规则。上游 `Rule`。
///
/// `type`/`values` = 首条件镜像（向后兼容）；`conditions` = 多条件（≥2 时存在）。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Rule {
    pub id: String,
    /// 首条件镜像（恒与 `conditions[0]` 一致）。
    #[serde(rename = "type")]
    pub type_field: RuleType,
    pub values: Vec<String>,
    /// 多条件共存（≥2 条件时存在）。空/缺省 = 单条件规则。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub conditions: Option<Vec<RuleCondition>>,
    #[serde(rename = "combineMode", skip_serializing_if = "Option::is_none")]
    pub combine_mode: Option<CombineMode>,
    pub action: RuleAction,
    /// 效果模型。缺省 = 存量流量规则，route 回退到 action/targetServerId，
    /// legacy DNS bypass 回退到 bypassFakeIP。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub effects: Option<RuleEffects>,
    pub enabled: bool,
    /// 绕过 FakeIP（仅 domain/domainSuffix/domainKeyword 有效）。
    #[serde(rename = "bypassFakeIP", skip_serializing_if = "Option::is_none")]
    pub bypass_fakeip: Option<bool>,
    /// 目标代理服务器 ID（仅 action=proxy 时有效）。
    #[serde(rename = "targetServerId", skip_serializing_if = "Option::is_none")]
    pub target_server_id: Option<String>,
    #[serde(
        rename = "targetAutoSelect",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub target_auto_select: Option<super::auto_select::AutoSelectTarget>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub remarks: Option<String>,
    /// TLS spoof（P3a 抗审查，sing-box 1.14）：伪造 ClientHello SNI。
    #[serde(rename = "tlsSpoof", skip_serializing_if = "Option::is_none")]
    pub tls_spoof: Option<String>,
    #[serde(rename = "tlsSpoofMethod", skip_serializing_if = "Option::is_none")]
    pub tls_spoof_method: Option<String>,
    /// 仅在该网络场景（`UserConfig.networkProfiles[].id`）下生效。缺省 = 任何网络。
    ///
    /// 与 `conditions`/`combineMode` 正交、恒为 AND；场景不存在/停用/本机探测源不可用 ⇒ 本规则**不生成**，
    /// 绝不退化成无条件规则（`builder::network_env`）。
    #[serde(rename = "networkProfileId", skip_serializing_if = "Option::is_none")]
    pub network_profile_id: Option<String>,
}

impl Rule {
    /// 生效中的流量动作。`effects` 一旦存在即为权威，route 缺省表示本规则不属于流量平面。
    #[must_use]
    pub fn route_action(&self) -> Option<RuleAction> {
        match &self.effects {
            Some(effects) => effects
                .route
                .as_ref()
                .filter(|route| route.enabled && !route.resolution_only)
                .map(|route| route.action),
            None => Some(self.action),
        }
    }

    /// 生效中的流量目标节点。
    #[must_use]
    pub fn route_target_server_id(&self) -> Option<&str> {
        match &self.effects {
            Some(effects) => effects
                .route
                .as_ref()
                .filter(|route| route.enabled && !route.resolution_only)
                .and_then(|route| route.target_server_id.as_deref()),
            None => self.target_server_id.as_deref(),
        }
    }

    pub fn route_target_auto_select(&self) -> Option<&super::auto_select::AutoSelectTarget> {
        if self.route_action() != Some(RuleAction::Proxy) {
            return None;
        }
        match &self.effects {
            Some(effects) => effects
                .route
                .as_ref()
                .filter(|r| r.enabled && !r.resolution_only)
                .and_then(|r| r.target_auto_select.as_ref()),
            None => self.target_auto_select.as_ref(),
        }
    }

    /// 生效中的 DNS 解析效果。存量 bypassFakeIP 迁移为 real + inherit。
    #[must_use]
    pub fn dns_effect(&self) -> Option<RuleDnsEffect> {
        match &self.effects {
            Some(effects) => effects.dns.as_ref().filter(|dns| dns.enabled).cloned(),
            None if self.bypass_fakeip == Some(true) => Some(RuleDnsEffect {
                enabled: true,
                action: None,
                migrated_implicit_resolve: false,
                resolver: RuleDnsResolver::Inherit,
                answer_mode: RuleDnsAnswerMode::Real,
            }),
            None => None,
        }
    }
}

/// 已下载规则资源（.srs）。上游 `RuleResource`。
///
/// **逐字段 rename 不可省**（本结构无 `rename_all`）：config.json 侧是 camelCase
/// （`sourceUrl`/`fileName`/`downloadedAt`，见 `ui/src/shared/types/rules.ts:105`）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RuleResource {
    pub id: String,
    pub name: String,
    pub category: String,
    #[serde(rename = "sourceUrl")]
    pub source_url: String,
    #[serde(rename = "fileName")]
    pub file_name: String,
    pub format: RuleResourceFormat,
    pub size: u64,
    #[serde(rename = "downloadedAt")]
    pub downloaded_at: String,
    /// 条件 GET 验证器（同订阅 `etag` / `lastModified`），只记原址 `sourceUrl` 的响应。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub etag: Option<String>,
    #[serde(
        rename = "lastModified",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub last_modified: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RuleResourceFormat {
    Binary,
    Source,
}

/// Maximum size of a downloaded rule resource.
pub const RULE_RESOURCE_MAX_BYTES: usize = 16 * 1024 * 1024;

fn source_rule_set_version(body: &[u8]) -> serde_json::Result<u8> {
    use serde::de::{Error as _, MapAccess, Visitor};
    use serde::Deserializer;

    struct RuleSetEnvelope;

    impl<'de> Visitor<'de> for RuleSetEnvelope {
        type Value = u8;

        fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str("a source rule-set object")
        }

        fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<u8, A::Error> {
            let mut version = 0;
            // Core 解码按原顺序处理字段和重复键。Go SimpleFold 对这两个字段还把 ſ 与 s 视为等价。
            while let Some(key) = map.next_key::<String>()? {
                // 逐字段保留 Value 的 JSON 字符串检查，包括规则内部和未知字段。
                let value: serde_json::Value = map.next_value()?;
                if key.eq_ignore_ascii_case("version") || key.eq_ignore_ascii_case("verſion") {
                    // Go 的 null 保留已读到的非指针数值。
                    if !value.is_null() {
                        version = value
                            .as_u64()
                            .and_then(|number| u8::try_from(number).ok())
                            .ok_or_else(|| {
                                A::Error::custom("rule-set version must be an unsigned byte")
                            })?;
                    }
                } else if (key.eq_ignore_ascii_case("rules") || key.eq_ignore_ascii_case("ruleſ"))
                    && !value.is_null()
                    && !value.is_array()
                {
                    return Err(A::Error::custom("rule-set rules must be an array or null"));
                }
            }
            Ok(version)
        }
    }

    let mut input = serde_json::Deserializer::from_slice(body);
    let version = input.deserialize_map(RuleSetEnvelope)?;
    input.end()?;
    Ok(version)
}

/// 下载内容的结构检查先于文件替换。Core 加载时负责完整解码、资源预算与规则语义。
pub fn validate_resource_bytes(format: RuleResourceFormat, body: &[u8]) -> Result<(), String> {
    // 与 Core constant.RuleSetVersionCurrent 的已支持版本对齐。
    const SUPPORTED_VERSIONS: std::ops::RangeInclusive<u8> = 1..=5;
    if body.is_empty() {
        return Err("下载内容为空".to_string());
    }
    match format {
        RuleResourceFormat::Binary => {
            // SRS 头占 4 字节，zlib 头尾占 6 字节，压缩至少一字节的规则计数需要 3 字节。
            if body.len() < 13
                || !super::builtin_geo_rulesets::is_valid_srs_bytes([body[0], body[1], body[2]])
            {
                return Err("下载内容缺少完整的 .srs 规则集结构".to_string());
            }
            if !SUPPORTED_VERSIONS.contains(&body[3]) {
                return Err(format!("下载内容的 .srs 版本不受支持: {}", body[3]));
            }
            let zlib_header = u16::from_be_bytes([body[4], body[5]]);
            if body[4] & 0x0f != 8 || body[4] >> 4 > 7 || !zlib_header.is_multiple_of(31) {
                return Err("下载内容的 .srs 压缩头无效".to_string());
            }
        }
        RuleResourceFormat::Source => {
            let version = source_rule_set_version(body)
                .map_err(|e| format!("下载内容的 JSON 源规则集结构无效: {e}"))?;
            if !SUPPORTED_VERSIONS.contains(&version) {
                return Err("下载内容缺少受支持的源规则集版本".to_string());
            }
        }
    }
    Ok(())
}

/// Check the downloaded format before treating a local copy as available.
pub fn resource_file_usable(path: &std::path::Path, format: RuleResourceFormat) -> bool {
    use std::io::Read as _;

    if !path
        .metadata()
        .is_ok_and(|meta| meta.is_file() && meta.len() <= RULE_RESOURCE_MAX_BYTES as u64)
    {
        return false;
    }
    let Ok(mut file) = std::fs::File::open(path) else {
        return false;
    };
    match format {
        RuleResourceFormat::Binary => {
            let mut envelope = [0; 13];
            file.read_exact(&mut envelope).is_ok()
                && validate_resource_bytes(format, &envelope).is_ok()
        }
        RuleResourceFormat::Source => {
            let mut bytes = Vec::new();
            file.take(RULE_RESOURCE_MAX_BYTES as u64 + 1)
                .read_to_end(&mut bytes)
                .is_ok()
                && bytes.len() <= RULE_RESOURCE_MAX_BYTES
                && validate_resource_bytes(format, &bytes).is_ok()
        }
    }
}

/// 应用分流规则（映射到内置 geosite/process 规则集）。上游 `AppRule`。
///
/// **`appId` 的 rename 不可省**（本结构无 `rename_all`）：`targetServerId` 有、`app_id` 曾漏 →
/// 整条 appRules 反序列化不出来。见 `app_config.rs` 的 `app_rules` 注释。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppRule {
    #[serde(rename = "appId")]
    pub app_id: String,
    pub action: RuleAction,
    pub enabled: bool,
    #[serde(rename = "targetServerId", skip_serializing_if = "Option::is_none")]
    pub target_server_id: Option<String>,
    #[serde(
        rename = "targetAutoSelect",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub target_auto_select: Option<super::auto_select::AutoSelectTarget>,
}

/// 自定义应用分流预设。上游 `CustomAppPreset`。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CustomAppPreset {
    pub id: String,
    pub name: String,
    pub emoji: String,
    #[serde(rename = "iconUrl", skip_serializing_if = "Option::is_none")]
    pub icon_url: Option<String>,
    #[serde(default, rename = "geositeTags")]
    pub geosite_tags: Vec<String>,
    #[serde(default, rename = "geoipTags", skip_serializing_if = "Vec::is_empty")]
    pub geoip_tags: Vec<String>,
    #[serde(rename = "processNames", skip_serializing_if = "Option::is_none")]
    pub process_names: Option<Vec<String>>,
    /// Android applicationId —— 与 [`Self::process_names`] 是**同一件事的两个平台形态**
    /// （桌面按进程名走 sing-box 的 `process_name` 路由规则，Android 按 applicationId 走
    /// `VpnService.Builder.addDisallowedApplication`）。消费点：
    /// `builder::inbounds::android_exclude_packages`，经 `app_rules_preset::get_app_preset` 转发。
    ///
    /// # 形态取 `Vec` + `default`，不取 `Option<Vec>`（与 `geoip_tags` 同形，不与 `process_names` 同形）
    ///
    /// 「没有包名」是**二态事实**（这条预设贡献不贡献包名），而 `Option<Vec<String>>` 是三态：
    /// `None` 与 `Some(vec![])` 在每一个消费点上都必须被当成同一件事，那个必须就是一条会漂的约定。
    /// `AppPresetDto` 的头注已经为 `geoipTags` 写过同一条理由（「空数组与缺省等价，恒发更简单」）。
    ///
    /// # 迁移口径：**没有迁移**
    ///
    /// 本字段 2026-09-13 新增，`#[serde(default)]` 让**不带这个键的旧配置**原样读进来、
    /// 得到空表 ⇒ 与新增之前的行为逐字相同（`get_app_preset` 此前把它硬写成 `Vec::new()`）。
    /// `skip_serializing_if` 让空表不写回磁盘 ⇒ 没填包名的预设在盘上一个字节都不变，
    /// 降级到旧版本也读得回去。故不需要 `migrate` pass，也不该有 —— 一次性迁移链里多一条
    /// 无事可做的条目，将来读的人得自己核它到底改了什么。
    ///
    /// 坏形态（值不是字符串数组）的处置与同结构体另外三个列表字段**完全一致**：serde 反序列化
    /// 失败 → `store::sanitize` 的 `ensure_array_or_remove("customAppPresets")` 之外没有逐字段清洗
    /// ⇒ 整份 `UserConfig` 回落默认（磁盘原样保留）。这是既有形态，本字段不单独开一条宽容腿：
    /// 四个姊妹字段里只有一个宽容，读代码的人会以为另外三个是故意的。
    #[serde(
        default,
        rename = "packageNames",
        skip_serializing_if = "Vec::is_empty"
    )]
    pub package_names: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub category: Option<String>,
}

#[cfg(test)]
mod tests;
