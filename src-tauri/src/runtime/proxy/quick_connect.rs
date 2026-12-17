//! 系统的快捷入口（磁贴、小组件、控制中心）不打开 App 就能连接：沿用上次的内核配置。
//! 那时 Rust 不一定在跑，能不能沿用由这里在每次配置或内核变化后先判好，写进配置目录的两份文件。
//!
//! - `quick-connect.json`：给平台侧读，字段见 [`QuickConnect`]。点击时 `config.json` 的 SHA-256
//!   等于 `configDigest` 才能直接连；不等、没有这个字段或文件读不出，都打开 App。
//! - `quick-connect-applied.json`：只给本模块读，是上次确认过的内核所用的用户配置。停核后
//!   内存里没有可比的配置，之后的保存靠它判断。内容与 `config.json` 同样敏感，不许进系统备份：
//!   Android 由两份备份规则排除，iOS 在每次写入后标记。
//!
//! iOS 的配置目录就是 App 与扩展共用的 App Group 目录，小组件和 PacketTunnel 直接读这里的文件，
//! 规则在 `VpnEvidence.swift` 的 `vpnQuickStart`。

use polaris_store::fs::{ConfigFs, StdFs};
use polaris_store::StoreError;
use serde_json::Value;

use super::pending_changes::{pending_exit, same_connection, PendingChangesSummary, PendingExit};
use super::ProxyRuntime;

pub(super) const QUICK_CONNECT_FILE: &str = "quick-connect.json";
pub(super) const APPLIED_CONFIG_FILE: &str = "quick-connect-applied.json";

#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct QuickConnect {
    /// 上次连接所用节点的名字；自动选择或没有节点时不写。
    #[serde(skip_serializing_if = "Option::is_none")]
    node: Option<String>,
    /// 上次连接用的是自动选择。
    auto: bool,
    /// 上次连接的分流策略：`smart`、`global` 或 `direct`。
    proxy_mode: String,
    /// 与上次连接效果相同的 `config.json` 的 SHA-256；有改动还没生效时不写。
    #[serde(skip_serializing_if = "Option::is_none")]
    config_digest: Option<String>,
}

impl ProxyRuntime {
    /// `saved` 是 `config.json` 的原文，须在算出 `summary` 之前读。
    pub(super) fn update_quick_connect(
        &self,
        saved: &[u8],
        summary: &PendingChangesSummary,
    ) -> Result<(), StoreError> {
        let applied_path = self.config.join(APPLIED_CONFIG_FILE);
        let running = self
            .startup_snapshot
            .read()
            .is_ok_and(|snapshot| snapshot.is_some());
        let (applied, reusable) = if running {
            let Some(applied) = self.current_config_snapshot() else {
                return Ok(());
            };
            // 差集不含 App 正在应用的那次编辑；内核起来时会先用缓存里的旧选择，要读回一次才算数。
            let (executing, selecting, _) =
                self.config_edit_pending_observation(self.config.published_config().as_ref());
            let confirmed = executing.is_none()
                && !selecting
                && self
                    .selector_reconcile
                    .is_calibrated(self.gate.generation());
            if confirmed {
                write_if_changed(&applied_path, &serde_json::to_string(&applied)?)?;
                // 原子替换会换掉文件本身，标记跟着旧文件走，所以写一次标一次。
                #[cfg(target_os = "ios")]
                if let Err(error) = tauri_plugin_polaris_ios::exclude_from_backup(&applied_path) {
                    StdFs.remove(&applied_path)?;
                    return Err(StoreError::Io(error));
                }
            } else {
                StdFs.remove(&applied_path)?;
            }
            (applied, confirmed && !summary.pending_apply)
        } else {
            // 没有可比的就不动旧摘要：`config.json` 再改过一次，它自然对不上。
            let Some(applied) = StdFs
                .read_optional(&applied_path)?
                .and_then(|text| serde_json::from_str::<Value>(&text).ok())
            else {
                return Ok(());
            };
            let same = serde_json::from_slice(saved)
                .is_ok_and(|saved| same_connection(&applied, &saved, self.helper.platform()));
            (applied, same)
        };
        let exit = pending_exit(&applied);
        let node = matches!(exit, PendingExit::Node { .. })
            .then(|| {
                let id = applied.get("selectedServerId")?;
                let servers = applied.get("servers")?.as_array()?;
                let server = servers.iter().find(|server| server.get("id") == Some(id))?;
                server.get("name")?.as_str().map(str::to_owned)
            })
            .flatten();
        let quick = QuickConnect {
            node,
            auto: exit == PendingExit::Auto,
            proxy_mode: applied
                .get("proxyMode")
                .and_then(Value::as_str)
                .unwrap_or("smart")
                .to_owned(),
            config_digest: reusable.then(|| polaris_updater::sha256_hex(saved)),
        };
        write_if_changed(
            &self.config.join(QUICK_CONNECT_FILE),
            &serde_json::to_string(&quick)?,
        )
    }
}

/// 与 `config.json` 同一种写法（原子替换，0600）。先删旧的：写失败时留下旧内容会被当成仍然有效。
fn write_if_changed(path: &std::path::Path, content: &str) -> Result<(), StoreError> {
    if StdFs.read_optional(path)?.as_deref() == Some(content) {
        return Ok(());
    }
    StdFs.remove(path)?;
    StdFs.write_atomic(path, content)
}
