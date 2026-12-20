//! 网络场景（Network Profile）：「仅在某个网络下生效」的可复用判据。
//!
//! 已保存的判据是已连接的 Wi-Fi SSID。规则生成统一经 `builder::network_env`。

#![forbid(unsafe_code)]

use serde::{Deserialize, Deserializer, Serialize};

fn default_true() -> bool {
    true
}

/// DNS 规则动作可引用的内置解析器「当前网络 DHCP 下发的 DNS」（spec D5）。
///
/// 映射到的 transport tag 由 [`crate::user_config::dns_server_tag`] 单点给出（`dns-netenv`）；
/// 该 id 是保留 id，store 写入校验须禁止用户资源占用（N2）。
pub const BUILTIN_NETENV_DHCP_ID: &str = "builtin-netenv-dhcp";

/// 一个网络场景。
///
/// 所有字段都有缺省：缺键不能炸掉整份 `UserConfig`（部分消费腿对反序列化失败用
/// `unwrap_or_default()`，一失败就会把整份配置静默换成默认值；理由同 `dns_config.rs` 的注释）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NetworkProfile {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub name: String,
    /// 停用 = 引用它的规则**永不命中**（不生成），不是「无条件」。
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(rename = "match", default)]
    pub criteria: NetworkProfileCriteria,
}

impl Default for NetworkProfile {
    fn default() -> Self {
        Self {
            id: String::new(),
            name: String::new(),
            enabled: true,
            criteria: NetworkProfileCriteria::default(),
        }
    }
}

/// 匹配任一已连接的 Wi-Fi SSID。旧 DNS 判据不会读入这份配置。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct NetworkProfileCriteria {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub ssids: Vec<String>,
}

/// SSID 的上限是 32 个字节。保留大小写和空白。
#[must_use]
pub fn is_valid_wifi_ssid(ssid: &str) -> bool {
    (1..=32).contains(&ssid.len())
}

/// `networkProfiles` 的容错反序列化：**逐条**解析，坏条目（例如类型不对）与缺 id 的条目
/// 丢弃，整份 `UserConfig` 照常读出；键的值不是数组时视为空。
///
/// 丢弃是 fail-closed 的：引用被丢条目的规则找不到场景 ⇒ 按「引用失效」不生成（spec §3.4-2）。
pub fn deserialize_network_profiles<'de, D>(
    deserializer: D,
) -> Result<Vec<NetworkProfile>, D::Error>
where
    D: Deserializer<'de>,
{
    let raw = serde_json::Value::deserialize(deserializer)?;
    let serde_json::Value::Array(items) = raw else {
        return Ok(Vec::new());
    };
    Ok(items
        .into_iter()
        .filter_map(|item| serde_json::from_value::<NetworkProfile>(item).ok())
        .filter(|profile| !profile.id.trim().is_empty())
        .collect())
}

#[cfg(test)]
mod tests;
