//! 节点（server）类 command（上游 `server-handlers.ts`）。
//!
//! 映射 channel：
//! - `server:add` → [`server_add`]
//! - 原生批量导入先校验整批，再走节点编辑事务。
//! - `server:update` → [`server_update`]
//! - `server:delete` → [`server_delete`]
//! - `server:deleteBatch` → [`server_delete_batch`]
//! - 主窗和系统托盘共用切换节点事务。
//! - `auto_select_enable` / `auto_select_switch_now` / `auto_select_status` → 自动选择的意图、
//!   立即切换与状态
//! - 节点分享通过保存版本检查后生成标准协议链接。
//! - Tailcat 客户端密钥对由本地节点表单按需生成。
//! - WARP 注册、许可与撤销使用原生编辑器的设备归属。
//! - `tailscale:login` / `loginCancel` / `logout` / `stateExists` / `getStatus` → tailscale_* （mesh crate）
//!
//! 节点 CRUD 先经 Core Plan 再按结果原子写（含 WARP 凭据的新增仍先落盘）+ 广播 event:configChanged。
//! DIRECT_SERVER_ID 哨兵 + 删选中节点的兜底出口逻辑对齐 Polaris（D4/F-1）。

use std::sync::Arc;

use serde::Serialize;
use serde_json::{json, Map, Value};

use polaris_config_engine::user_config::app_config::UserConfig;
use polaris_config_engine::user_config::dns_constants::BLOCK_SERVER_ID;
use polaris_config_engine::user_config::server_config::ServerConfig;
use polaris_config_engine::user_config::ProxyMode;
use polaris_mesh::warp::WarpWireGuardDraft;
use polaris_mesh::warp_http::RegisterOptions;

use crate::response::ApiResponse;
#[cfg(test)]
use crate::runtime::auto_select::{self, Cause, Decision, Gate, Leg, SwitchRecord};
use crate::runtime::config::{
    warp_credentials, ConfigManager, Decision as ConfigDecision, PreparedConfigEdit,
};
use crate::runtime::proxy::runtime_config::{HotConfigEditOutcome, StagedSaveOwner};
use crate::runtime::proxy::ProxyRuntime;
use crate::runtime::proxy::{code, ExitSelectionSource, SwitchOutcome};
#[cfg(test)]
use crate::runtime::subscription_scheduler::now_ms;
use crate::runtime::tailscale_login_core::{StartLoginOutcome, DEFAULT_LOGIN_TIMEOUT};
use crate::runtime::unlock::selected_exit_changed;
use crate::runtime::AppRuntime;

/// Polaris 直接选择哨兵（`shared/direct-selection.ts DIRECT_SERVER_ID`）。
const DIRECT_SERVER_ID: &str = "__direct__";

/// 编辑 revision 由整份配置共用，geo 元数据、订阅与规则集调度、TS 凭据等后台写入都会推进它。冲突时在最新配置上
/// 重跑一次编辑，与暂存保存的冲突重试（`staged-config-store.ts` 的 `retryOnConflict`）对齐。不复用
/// `RUNTIME_APPLY_REPLANS`：那是同一份候选对 Core 源刷新的重新 Plan，不重读配置。
const SERVER_EDIT_CONFLICT_RETRIES: u8 = 1;

/// Supply an ID for new nodes before normalization.
///
/// 此前 `server_add` 直接 push 原值不补 id → `store::sanitize` 丢弃 id 缺失/空的节点（要求 id 非空字符串）
/// → 克隆 / 手动加的节点产出不可用、不持久。非对象入参不动（随后由新增校验拒绝）。
fn ensure_server_id(mut server: Value) -> Value {
    if let Some(obj) = server.as_object_mut() {
        let has_id = obj
            .get("id")
            .and_then(Value::as_str)
            .is_some_and(|s| !s.is_empty());
        if !has_id {
            obj.insert("id".to_string(), json!(new_uuid()));
        }
    }
    server
}

/// 用 ConfigStore 同一套规则校验/规范化新增记录，避免被清洗掉却向调用者报成功。
fn normalized_add_server(server: Value) -> Result<Value, String> {
    let cleaned = polaris_store::sanitize_config(&json!({"servers": [server]}).to_string())
        .map_err(|_| "新增节点校验失败".to_string())?;
    let normalized = cleaned["servers"]
        .as_array()
        .and_then(|servers| servers.first())
        .cloned()
        .ok_or_else(|| "新增节点缺少必填字段或协议配置无效".to_string())?;
    // The store deliberately preserves unknown/optional fields. A wrong-typed known field
    // (for example tlsSettings as a string) must still be rejected before a successful add.
    serde_json::from_value::<ServerConfig>(normalized.clone())
        .map_err(|_| "新增节点协议配置字段类型无效".to_string())?;
    Ok(normalized)
}

/// 补 id + 校验 + 原子落盘。同 id 同规范化内容重试不再写入；冲突不覆盖既有节点。
#[cfg(test)]
fn server_add_core(config: &ConfigManager, server: Value) -> Result<Value, String> {
    let server = normalized_add_server(ensure_server_id(server))?;
    let (result, saved) = config
        .update(|cfg| append_normalized_server(cfg, &server))
        .map_err(|e| format!("{e}"))?;
    result.map(|unchanged| saved.unwrap_or(unchanged))
}

fn append_normalized_server(
    cfg: &mut Value,
    server: &Value,
) -> ConfigDecision<Result<Value, String>> {
    let id = server["id"].as_str().expect("sanitize 保证非空 id");
    let Some(servers) = cfg.get("servers").and_then(Value::as_array) else {
        return ConfigDecision::Skip(Err("节点列表不可用".to_string()));
    };
    if let Some(existing) = servers.iter().find(|node| node["id"].as_str() == Some(id)) {
        return if normalized_add_server(existing.clone()).as_ref() == Ok(server) {
            ConfigDecision::Skip(Ok(cfg.clone()))
        } else {
            ConfigDecision::Skip(Err("节点标识已存在且内容不同".to_string()))
        };
    }
    // 检查集合级清洗约束；仅在副本上验证，不把清洗后的集合写回旧节点。
    let mut proposed = servers.clone();
    proposed.push(server.clone());
    let cleaned = match polaris_store::sanitize_config(&json!({"servers": proposed}).to_string()) {
        Ok(cleaned) => cleaned,
        Err(_) => return ConfigDecision::Skip(Err("新增节点校验失败".to_string())),
    };
    if !cleaned["servers"]
        .as_array()
        .is_some_and(|nodes| nodes.iter().any(|node| node["id"].as_str() == Some(id)))
    {
        return ConfigDecision::Skip(Err("新增节点与现有节点配置冲突".to_string()));
    }
    cfg["servers"].as_array_mut().unwrap().push(server.clone());
    ConfigDecision::Write(Ok(Value::Null))
}

#[derive(Serialize)]
#[serde(tag = "status", rename_all = "camelCase")]
pub enum TailscaleProfileSave {
    Saved {
        #[serde(skip)]
        revision: u64,
    },
    RuntimePending,
    Deferred {
        reason: &'static str,
    },
}

async fn save_tailscale_login_profile(
    state: &AppRuntime,
    server: Value,
    attempt_id: &str,
    expected_revision: u64,
) -> ApiResponse<Option<TailscaleProfileSave>> {
    use TailscaleProfileSave::{RuntimePending, Saved};

    let server = match normalized_add_server(ensure_server_id(server)) {
        Ok(server) if server["protocol"] == "tailscale" => server,
        Ok(_) => return ApiResponse::err("Expected a Tailscale profile"),
        Err(error) => return ApiResponse::err(error),
    };
    let server_id = server["id"].as_str().expect("validated server ID");
    let mesh = state.mesh();
    let Some(attempt) = mesh.provisional_tailscale_draft_attempt(server_id, attempt_id) else {
        return ApiResponse::err("Login request was cancelled or expired");
    };
    let Some(draft) = attempt.draft.as_ref() else {
        return ApiResponse::err("Login request has no draft owner");
    };
    if !attempt.wait_for_profile_save(DEFAULT_LOGIN_TIMEOUT).await {
        return ApiResponse::ok(Some(TailscaleProfileSave::Deferred {
            reason: "tailscaleLoginInFlight",
        }));
    }
    let write = draft.write.lock().await;
    if attempt.cancelled() {
        return ApiResponse::err("Login request was cancelled");
    }
    let provisional_browser = server["tailscaleSettings"]["authKey"]
        .as_str()
        .is_none_or(str::is_empty);
    let vacant = if provisional_browser {
        let _gate = mesh.tailscale_state_gate().await;
        mesh.tailscale_state_dir(server_id).is_ok_and(|directory| {
            std::fs::symlink_metadata(directory)
                .is_err_and(|error| error.kind() == std::io::ErrorKind::NotFound)
        })
    } else {
        false
    };
    let config = state.config();
    let proxy = &state.proxy;
    let (result, edit) = match config.prepare_config_edit(|cfg| {
        if config.saved_revision() != expected_revision {
            return ConfigDecision::Skip(Err("The saved Tailscale configuration changed.".into()));
        }
        append_normalized_server(cfg, &server)
    }) {
        Ok(prepared) => prepared,
        Err(error) => return ApiResponse::err(error.to_string()),
    };
    if let Err(error) = result {
        return ApiResponse::err(error);
    }
    let stopped = || !proxy.tailscale_writer_alive() && !proxy.core_lifecycle_busy();
    let Some(mut edit) = edit else {
        // The exact profile already exists. An idempotent retry cannot apply an
        // earlier writer's pending graph or infer its terminal from D.
        return ApiResponse::ok(Some(if stopped() {
            Saved {
                revision: expected_revision,
            }
        } else {
            RuntimePending
        }));
    };
    let watch = if vacant {
        config.bind_provisional_tailscale_edit(&mut edit, server_id, None)
    } else {
        None
    };
    let save_only = || {
        // Only this exact append may be written. The native login path
        // still owns independent or main-Core authorization admission.
        config
            .commit_prepared_config_edit(&edit, || true, |_| {})
            .map(|committed| committed.map(|revision| (revision, Saved { revision }, None)))
    };
    let owner = StagedSaveOwner::capture(proxy, edit.revision);
    let mut ready_generation = (!stopped()).then_some(owner.generation);
    let result = match Box::pin(proxy.apply_hot_config_edit(&edit)).await {
        Ok(HotConfigEditOutcome::Saved {
            runtime_apply,
            revision,
            ..
        }) => {
            let ready = match runtime_apply.as_ref() {
                Some(receipt) => {
                    receipt.status == "hotApplied" && receipt.configuration_durable == Some(true)
                }
                None => stopped(),
            };
            Ok(Some((
                revision,
                if ready {
                    Saved { revision }
                } else {
                    RuntimePending
                },
                runtime_apply,
            )))
        }
        Ok(HotConfigEditOutcome::NeedsManual(_)) => save_only(),
        Ok(HotConfigEditOutcome::BlockedByPending) if !cfg!(target_os = "ios") => save_only(),
        Ok(HotConfigEditOutcome::BlockedByPending) => {
            return ApiResponse::err_with_code(
                "A saved change needs to be applied first",
                "configurationPending",
            );
        }
        Ok(
            HotConfigEditOutcome::Retryable
            | HotConfigEditOutcome::HostOwnershipChanged(_)
            | HotConfigEditOutcome::Conflict,
        ) => {
            return ApiResponse::err_with_code(
                "Tailscale profile save can be retried",
                "readyUnknown",
            );
        }
        Ok(HotConfigEditOutcome::Rejected(_)) => {
            return ApiResponse::err("Tailscale profile was rejected")
        }
        Err(error) => Err(error),
    };
    let (revision, mut disposition, runtime_apply) = match result {
        Ok(Some(saved)) => saved,
        Ok(None) => {
            return ApiResponse::err_with_code(
                "Tailscale profile save was superseded",
                "readyUnknown",
            );
        }
        Err(error) => return ApiResponse::err(error.to_string()),
    };
    if let Some(watch) = watch {
        draft.record_saved_watch(attempt_id, watch);
    }
    drop(write);
    proxy.push_pending_changes();
    let mut owner = StagedSaveOwner { revision, ..owner };
    if let Some(receipt) = runtime_apply.as_ref() {
        if let (Some(generation), Some(intent)) = (
            receipt.runtime_generation,
            receipt.selection_intent_generation,
        ) {
            owner = StagedSaveOwner {
                generation,
                intent,
                revision,
            };
            if receipt.status == "hotApplied" && receipt.configuration_durable == Some(true) {
                ready_generation = Some(generation);
            }
        }
    }
    if let Some(receipt) = runtime_apply.as_deref().filter(|receipt| {
        receipt.status == "deferred"
            || receipt.auto_rebuilt
            || receipt.transaction_id.is_some()
                && (receipt.status == "unconfirmed" || receipt.awaits_app_durability())
    }) {
        let saved_server = edit.candidate["servers"]
            .as_array()
            .and_then(|nodes| nodes.iter().find(|node| node["id"] == server_id))
            .expect("the prepared edit includes the normalized profile");
        if let Some(generation) = Box::pin(proxy.await_tailscale_profile_apply(
            saved_server,
            owner,
            receipt,
            Some(attempt.as_ref()),
        ))
        .await
        {
            ready_generation = Some(generation);
            disposition = Saved { revision };
        }
    }
    if config.saved_revision() != revision {
        disposition = RuntimePending;
    }
    if let (Saved { .. }, Some(generation)) = (&disposition, ready_generation) {
        attempt.record_saved_profile(revision, generation);
    }
    ApiResponse::ok(Some(disposition))
}

/// Commit an authorized prepared node edit through the existing Core and idle gates.
pub(crate) async fn commit_server_edit<R>(
    config: &ConfigManager,
    proxy: &Arc<ProxyRuntime>,
    prepare: impl Fn() -> Result<(Result<R, String>, Option<PreparedConfigEdit>), String>,
) -> Result<(R, Option<PreparedConfigEdit>), String> {
    let conflict = || "节点配置已变化，请重试".to_owned();
    let store_error = |error: polaris_store::StoreError| error.to_string();
    let mut retries = 0;
    loop {
        let (result, edit) = prepare()?;
        let result = result?;
        let Some(edit) = edit else {
            return Ok((result, None));
        };
        let owner = StagedSaveOwner::capture(proxy, edit.revision);
        match Box::pin(proxy.apply_hot_config_edit(&edit))
            .await
            .map_err(&store_error)?
        {
            HotConfigEditOutcome::Saved { .. } => {}
            HotConfigEditOutcome::NeedsManual(_) => {
                proxy
                    .commit_manual_resource_edit(&edit, owner)
                    .await
                    .map_err(&store_error)?
                    .ok_or_else(conflict)?;
            }
            HotConfigEditOutcome::BlockedByPending if !cfg!(target_os = "ios") => {
                let _serial = proxy.lock_config_write().await.ok_or_else(conflict)?;
                config
                    .commit_prepared_config_edit(&edit, || true, |_| {})
                    .map_err(&store_error)?
                    .ok_or_else(conflict)?;
            }
            HotConfigEditOutcome::BlockedByPending => {
                return Err("有待应用的配置变更，请先处理后重试".into());
            }
            HotConfigEditOutcome::Retryable | HotConfigEditOutcome::HostOwnershipChanged(_) => {
                return Err("内核暂时无法更新节点，请重试".into())
            }
            HotConfigEditOutcome::Rejected(_) => return Err("内核拒绝了节点修改".into()),
            HotConfigEditOutcome::Conflict if retries < SERVER_EDIT_CONFLICT_RETRIES => {
                retries += 1;
                continue;
            }
            HotConfigEditOutcome::Conflict => return Err(conflict()),
        }
        return Ok((result, Some(edit)));
    }
}

/// Batch import is atomic: validate every record before touching stored nodes.
/// Successful imports retain the existing `{ added: input.len() }` contract; malformed
/// input rejects the whole request, so the UI never celebrates silently discarded nodes.
#[cfg(test)]
fn server_add_bulk_core(
    config: &ConfigManager,
    servers: Vec<Value>,
) -> Result<(Result<usize, String>, Option<PreparedConfigEdit>), String> {
    let servers = normalize_bulk_import(servers)?;
    config
        .prepare_config_edit(|cfg| append_bulk_import(cfg, servers))
        .map_err(|e| format!("{e}"))
}

fn normalize_bulk_import(servers: Vec<Value>) -> Result<Vec<Value>, String> {
    let now = current_iso();
    servers
        .into_iter()
        .enumerate()
        .map(|(index, mut server)| {
            let obj = server
                .as_object_mut()
                .ok_or_else(|| format!("导入节点 {} 必须是对象", index + 1))?;
            obj.insert("id".into(), json!(new_uuid()));
            obj.remove("subscriptionId");
            obj.remove("providerName");
            obj.entry("createdAt").or_insert_with(|| json!(now));
            obj.insert("updatedAt".into(), json!(now));
            normalized_add_server(server)
                .map_err(|error| format!("导入节点 {}：{error}", index + 1))
        })
        .collect()
}

fn append_bulk_import(
    cfg: &mut Value,
    servers: Vec<Value>,
) -> ConfigDecision<Result<usize, String>> {
    if servers.is_empty() {
        return ConfigDecision::Skip(Ok(0));
    }
    let Some(arr) = cfg.get_mut("servers").and_then(Value::as_array_mut) else {
        return ConfigDecision::Skip(Err("节点列表不可用".to_string()));
    };
    let added = servers.len();
    arr.extend(servers);
    ConfigDecision::Write(Ok(added))
}

/// Validate the full node and saved revision before replacing a stored profile.
fn server_update_core(
    config: &ConfigManager,
    server: Value,
    expected_revision: u64,
) -> Result<(Result<(), String>, Option<PreparedConfigEdit>), String> {
    let id = server
        .get("id")
        .and_then(Value::as_str)
        .filter(|id| !id.is_empty())
        .ok_or_else(|| "server.id required".to_string())?
        .to_string();
    let server = normalized_add_server(server)?;
    config
        .prepare_config_edit(|cfg| {
            if config.saved_revision() != expected_revision {
                return ConfigDecision::Skip(Err("The saved node changed.".into()));
            }
            let found = cfg
                .get_mut("servers")
                .and_then(Value::as_array_mut)
                .and_then(|servers| {
                    servers
                        .iter_mut()
                        .find(|node| node["id"].as_str() == Some(&id))
                });
            let Some(existing) = found else {
                return ConfigDecision::Skip(Err(format!("服务器不存在: {id}")));
            };
            *existing = server;
            ConfigDecision::Write(Ok(()))
        })
        .map_err(|error| error.to_string())
}

/// 删选中节点后的新 `selectedServerId`（D4）：兜底出口须**存活于删除后的 `cfg.servers`** 才采用，否则回落直连
/// 哨兵（**不可置 null**：0 节点重启会 throw）。
///
/// 单删 / 批删共用同一份 viable 校验——此前批删压根没有 `fallback_selected_id` 形参、恒落直连，与单删口径分叉。
fn resolve_fallback_selected(cfg: &Value, fallback_selected_id: Option<&str>) -> String {
    let viable = fallback_selected_id.is_some_and(|fb| {
        cfg.get("servers")
            .and_then(Value::as_array)
            .is_some_and(|arr| {
                arr.iter()
                    .any(|s| s.get("id").and_then(Value::as_str) == Some(fb))
            })
    });
    match fallback_selected_id {
        Some(fb) if viable => fb.to_string(),
        _ => DIRECT_SERVER_ID.to_string(),
    }
}

/// 删节点后更新选中出口（单删 / 批删 / 删订阅共用）：选中节点落在删除集内（`selected_removed`）→
/// 兜底出口（存活候选或直连哨兵），否则不动。`cfg` 须为**已剔除被删节点后**的配置（viable 校验看删后 servers）。
///
/// 这里只记录下次生效的退出。已运行连接的重探等同代实际出口回执。
pub(super) fn apply_selection_fallback(
    cfg: &mut Value,
    selected_removed: bool,
    fallback_selected_id: Option<&str>,
) {
    if selected_removed {
        let next = resolve_fallback_selected(cfg, fallback_selected_id);
        if let Some(obj) = cfg.as_object_mut() {
            obj.insert("selectedServerId".to_string(), json!(next));
        }
    }
}

fn remove_server_row(cfg: &mut Value, server_id: &str) -> Option<Value> {
    let servers = cfg.get_mut("servers")?.as_array_mut()?;
    let index = servers
        .iter()
        .position(|server| server["id"].as_str() == Some(server_id))?;
    Some(servers.remove(index))
}

fn is_ordinary_manual_server(row: &Value) -> bool {
    use polaris_config_engine::user_config::server_config::{lands_in_endpoints, Protocol};

    row["id"].as_str().is_some_and(|id| !id.is_empty())
        && row["subscriptionId"].as_str().is_none_or(str::is_empty)
        && serde_json::from_value::<Protocol>(row["protocol"].clone())
            .is_ok_and(|p| p != Protocol::Custom && !lands_in_endpoints(p))
}

/// Only a deletion may carry the resulting fallback selection and history cleanup.
/// Existing manual endpoints may also change their routing without replacing the endpoint.
pub(crate) fn is_manual_server_edit(before: &Value, after: &Value) -> bool {
    let (Some(old), Some(new)) = (before["servers"].as_array(), after["servers"].as_array()) else {
        return false;
    };
    let mut expected = before.clone();
    if old.len() > new.len() {
        let kept: std::collections::HashSet<_> =
            new.iter().filter_map(|row| row["id"].as_str()).collect();
        let removed = old
            .iter()
            .filter_map(|row| {
                let id = row["id"].as_str()?;
                (!kept.contains(id) && is_ordinary_manual_server(row)).then_some(id)
            })
            .collect();
        remove_batch_manual_nodes(&mut expected, &removed);
        apply_selection_fallback(
            &mut expected,
            before["selectedServerId"]
                .as_str()
                .is_some_and(|id| removed.contains(id)),
            after["selectedServerId"].as_str(),
        );
        prune_recent_server_ids_to_existing(&mut expected);
    } else {
        // Add, clone and bulk import append. An edit preserves the row's identity.
        if new.len() > old.len() {
            if !new.starts_with(old) || !new[old.len()..].iter().all(is_ordinary_manual_server) {
                return false;
            }
        } else {
            let mut edits = old.iter().zip(new).filter(|(a, b)| a != b);
            let Some((a, b)) = edits.next() else {
                return false;
            };
            if a["id"] != b["id"]
                || edits.next().is_some()
                || !(is_ordinary_manual_server(a) && is_ordinary_manual_server(b)
                    || is_mesh_route_edit(a, b))
            {
                return false;
            }
        }
        expected["servers"] = after["servers"].clone();
    }
    // ConfigManager retires invalid pins while preparing the edit.
    if before.get("autoSelectPins") != after.get("autoSelectPins") {
        crate::runtime::proxy::native_auto::invalidate_changed_pins(before, &mut expected);
    }
    expected == *after
}

/// Let Core plan a route edit for an existing endpoint over the live listener ports.
/// Preserve the endpoint's identity and all settings outside the route edit.
fn is_mesh_route_edit(before: &Value, after: &Value) -> bool {
    use polaris_config_engine::user_config::server_config::{
        declares_mesh_routes, lands_in_endpoints, Protocol,
    };

    let Ok(protocol) = serde_json::from_value::<Protocol>(before["protocol"].clone()) else {
        return false;
    };
    if !lands_in_endpoints(protocol)
        || before["protocol"] != after["protocol"]
        || before["id"].as_str().is_none_or(str::is_empty)
        || before["subscriptionId"]
            .as_str()
            .is_some_and(|id| !id.is_empty())
    {
        return false;
    }

    let endpoint_settings = |node: &Value| {
        let mut node = node.as_object()?.clone();
        node.remove("meshInboundPolicy");
        if declares_mesh_routes(protocol) {
            node.remove("meshRoutes");
        }
        // Only normalize values the existing editors omit or materialize without changing behavior.
        let key = match protocol {
            Protocol::Tailscale => "tailscaleSettings",
            Protocol::Wireguard => "wireguardSettings",
            Protocol::Openconnect => "openconnectSettings",
            Protocol::OpenvpnClient => "openvpnClientSettings",
            Protocol::MasqueClient => "masqueClientSettings",
            Protocol::Ikev2Client => "ikev2ClientSettings",
            _ => return Some(node),
        };
        if let Some(settings) = node.get_mut(key).and_then(Value::as_object_mut) {
            polaris_config_engine::builder::endpoints::strip_vpn_interface_fields(settings);
            settings.retain(|field, value| match (protocol, field.as_str()) {
                (Protocol::Tailscale | Protocol::Wireguard, "alwaysRouteSubnets")
                | (Protocol::Tailscale, "routes" | "acceptRoutes" | "advertiseRoutes")
                | (Protocol::Wireguard, "allowedIPs") => false,
                (
                    Protocol::Tailscale,
                    "ephemeral"
                    | "sshServer"
                    | "exitNodeAllowLanAccess"
                    | "resolveByName"
                    | "acceptDefaultResolvers",
                )
                | (Protocol::Openconnect, "no_udp" | "pfs" | "allow_insecure_crypto") => {
                    value.as_bool() != Some(false)
                }
                (Protocol::Wireguard, "allowInternet") => value.as_bool() != Some(true),
                _ => true,
            });
            if settings.is_empty() {
                node.remove(key);
            }
        }
        Some(node)
    };
    endpoint_settings(before)
        .zip(endpoint_settings(after))
        .is_some_and(|(before, after)| before == after)
}

/// Individual-node batch actions never remove subscription-managed rows. Source
/// ownership is rechecked inside the config transaction, including stale UI calls.
fn remove_batch_manual_nodes(
    cfg: &mut Value,
    requested: &std::collections::HashSet<&str>,
) -> Vec<Value> {
    match cfg.get_mut("servers").and_then(Value::as_array_mut) {
        Some(arr) => {
            let (keep, removed) = arr.drain(..).partition(|server| {
                server
                    .get("subscriptionId")
                    .and_then(Value::as_str)
                    .is_some_and(|id| !id.is_empty())
                    || !requested.contains(server.get("id").and_then(Value::as_str).unwrap_or(""))
            });
            *arr = keep;
            removed
        }
        None => Vec::new(),
    }
}

mod manual_edit;
pub(crate) mod mesh_native;
pub(crate) mod warp_native;
pub(super) use manual_edit::validate_delete_targets;
pub(crate) use manual_edit::{
    cloneable_server, edit_manual_server, merge_fields as merge_manual_fields, BatchDraftRemoval,
    ManualServerEdit, ManualServerEditReceipt, ManualServerEditStatus, NODE_EDIT_CONFLICT,
    NODE_EDIT_PENDING,
};

/// 最近连接节点入队（托盘「节点·最近」MRU，原型 `pickNode`：
/// `st.mru = [name, ...st.mru.filter(x=>x!==name)].slice(0,3)` 同款语义）：去重后插入队首，上限 3
/// （与原型的 `.slice(0,3)` 对齐，前端再叠加「当前节点置顶」渲染，见 TrayMenu.tsx recentItems）。
///
/// 只在用户选真实节点时调用。选直连、阻断同样经共用切换事务（界面与托盘选任何出口都只走
/// 这一条命令），只是哨兵不进这份历史 —— 与原型 `pickDirectExit` 不碰 `st.mru` 对齐。自动选择的
/// 落点是系统代选，也不进。存量配置无 `recentServerIds` 字段 → 视作空历史，非结构错误。
fn push_recent_server_id(obj: &mut Map<String, Value>, server_id: &str) {
    let mut recent: Vec<String> = obj
        .get("recentServerIds")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|v| v.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default();
    recent.retain(|id| id != server_id);
    recent.insert(0, server_id.to_string());
    recent.truncate(3);
    obj.insert("recentServerIds".to_string(), json!(recent));
}

/// 从托盘 MRU 历史剔除已删除节点的 id（单删 / 批删共用的纯 `Value` 变换）。
///
/// # 为什么必须剔
///
/// `TrayMenu` 渲染「节点·最近」时按 id 反查 `ServerConfig`，**查不到即跳过且不回填**
/// （`ids.map(id => servers.find(...)).filter(Boolean)`）⇒ 一个指向已删节点的死 id 会永久占住
/// `truncate(3)` 的三个槽位之一，表现为「最近节点恒少显示一条」。删除节点是这份 MRU 的所有者
/// （后端）唯一能观察到「该 id 已失效」的时机 —— 前端对该字段无写入权，剔不了也不该剔。
///
/// 无 `recentServerIds` 键（存量配置）→ 空操作，不凭空建键。剔后为空 → 落空数组（不删键，
/// 保持形状稳定；空数组与缺键对读侧 `?? []` 等价）。
fn prune_recent_server_ids(cfg: &mut Value, is_removed: impl Fn(&str) -> bool) {
    let Some(obj) = cfg.as_object_mut() else {
        return;
    };
    let Some(arr) = obj.get_mut("recentServerIds").and_then(Value::as_array_mut) else {
        return;
    };
    arr.retain(|v| v.as_str().is_some_and(|id| !is_removed(id)));
}

/// 按当前 `servers` 真值清理 MRU。供专用删除命令与全量 `config:save` 共用：后者是暂存删除的落盘腿，
/// 不经过 `server_delete`，若不在保存边界复用同一不变量，普通节点暂存删除后会留下永久占槽的死 id。
pub(crate) fn prune_recent_server_ids_to_existing(cfg: &mut Value) {
    let Some(servers) = cfg.get("servers").and_then(Value::as_array) else {
        // 没有节点真值时不能把「未知」解释成「空集合」：最小补丁/迁移配置可能只带后端权威 MRU，
        // 此时清空它会反向破坏 `enforce_backend_authoritative_fields` 的保留契约。
        return;
    };
    let existing: std::collections::HashSet<String> = servers
        .iter()
        .filter_map(|server| server.get("id").and_then(Value::as_str).map(str::to_string))
        .collect();
    prune_recent_server_ids(cfg, |id| !existing.contains(id));
}

/// `server:switch` 的原子读改写核心。快速连点会并发到达 command 线程；必须复用
/// [`ConfigManager::update`] 把「验证节点 → 取旧出口 → 改选中/MRU → 落盘」圈成一个动作，
/// 否则两个请求都基于同一份旧配置写回，较慢者会覆盖较新的选择与 MRU。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ServerSwitchError {
    InterfaceUnavailable(String),
    Other(String),
}

impl std::fmt::Display for ServerSwitchError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::InterfaceUnavailable(message) | Self::Other(message) => f.write_str(message),
        }
    }
}

/// 把出口选到 `server_id`：校验目标 → 改 `selectedServerId` → 取得 selector 所有权。在调用方的
/// 配置写事务里对 `cfg` 就地操作；返回 `Err` 时调用方须放弃这次写（`cfg` 可能已被改了一半）。
///
/// 用户点节点经 [`server_switch_core_with_owner`] 调用，随后清选择意图。测试侧保留旧显式自动落点
/// 的事务不变量；生产自动选择只走原生 URLTest。返回（出口是否真变, selector 意图代次）。
fn select_in_place(
    cfg: &mut Value,
    server_id: &str,
    validate_candidate: impl FnOnce(&UserConfig) -> Result<(), String>,
    register_intent: impl FnOnce() -> u64,
) -> Result<(bool, u64), ServerSwitchError> {
    crate::runtime::config::validate_server_identities(cfg)
        .map_err(|error| ServerSwitchError::Other(error.to_string()))?;
    let exists = cfg
        .get("servers")
        .and_then(Value::as_array)
        .is_some_and(|arr| {
            arr.iter()
                .any(|s| s.get("id").and_then(Value::as_str) == Some(server_id))
        });
    if !exists && server_id != DIRECT_SERVER_ID && server_id != BLOCK_SERVER_ID {
        return Err(ServerSwitchError::Other(format!(
            "服务器不存在: {server_id}"
        )));
    }
    // A7：出口节点 identity 是否真变（用于切换后作废旧出口的解锁缓存）。取覆盖前的旧值比对。
    let exit_changed = selected_exit_changed(
        cfg.get("selectedServerId").and_then(Value::as_str),
        Some(server_id),
    );
    if let Some(obj) = cfg.as_object_mut() {
        obj.insert("selectedServerId".to_string(), json!(server_id));
    }
    let candidate = serde_json::from_value::<UserConfig>(cfg.clone()).map_err(|error| {
        ServerSwitchError::Other(format!("配置解析失败（UserConfig）: {error}"))
    })?;
    // Block is emitted as reject routes, not as a selector member. A running
    // direct-mode core cannot honor a saved block selection.
    if server_id == BLOCK_SERVER_ID && candidate.proxy_mode == ProxyMode::Direct {
        return Err(ServerSwitchError::Other(
            "直连模式下不能选择阻断".to_string(),
        ));
    }
    validate_candidate(&candidate).map_err(ServerSwitchError::InterfaceUnavailable)?;
    // 必须在 ConfigManager 的写事务内取得 selector 所有权：若先写 D、解锁后才 bump，auto
    // rollback 可在间隙内看到“D 仍等于候选”并覆盖一次同目标的用户新意图。
    Ok((exit_changed, register_intent()))
}

/// `server:switch` 的落盘：出口选到 `server_id`，并把选择意图清回手动（用户点了节点、直连或阻断，
/// 即退出自动选择；再次点某订阅的「自动选择」才恢复）。两件事在同一次写里完成。
///
/// 返回（已落盘配置, 出口是否真变, selector 意图代次, 是否清掉了一个自动意图）。
#[cfg(test)]
pub(crate) fn server_switch_core<F>(
    config: &ConfigManager,
    server_id: &str,
    validate_candidate: impl FnOnce(&UserConfig) -> Result<(), String>,
    register_intent: F,
) -> Result<(Value, bool, u64, bool), ServerSwitchError>
where
    F: FnOnce() -> u64,
{
    server_switch_core_with_owner(
        config,
        server_id,
        None,
        validate_candidate,
        register_intent,
        |_| (),
    )
    .map(|(cfg, changed, intent, cleared, ())| (cfg, changed, intent, cleared))
}

fn server_switch_core_with_owner<F, O>(
    config: &ConfigManager,
    server_id: &str,
    expected_revision: Option<u64>,
    validate_candidate: impl FnOnce(&UserConfig) -> Result<(), String>,
    register_intent: F,
    own: impl FnOnce(u64) -> O,
) -> Result<(Value, bool, u64, bool, O), ServerSwitchError>
where
    F: FnOnce() -> u64,
{
    let (outcome, saved) = config
        .update(|cfg| {
            if expected_revision.is_some_and(|revision| config.saved_revision() != revision) {
                return ConfigDecision::Skip(Err(ServerSwitchError::Other(
                    "节点配置已变化，请重试".into(),
                )));
            }
            let (exit_changed, intent_generation) =
                match select_in_place(cfg, server_id, validate_candidate, register_intent) {
                    Ok(selected) => selected,
                    Err(error) => return ConfigDecision::Skip(Err(error)),
                };
            let mut intent_cleared = false;
            if let Some(obj) = cfg.as_object_mut() {
                if server_id != DIRECT_SERVER_ID && server_id != BLOCK_SERVER_ID {
                    push_recent_server_id(obj, server_id);
                }
                intent_cleared = obj.remove(polaris_store::SELECTION_INTENT_KEY).is_some();
            }
            let owner = own(intent_generation);
            ConfigDecision::Write(Ok((exit_changed, intent_generation, intent_cleared, owner)))
        })
        .map_err(|e| ServerSwitchError::Other(format!("{e}")))?;
    let (exit_changed, intent_generation, intent_cleared, owner) = outcome?;
    let cfg = saved.expect("server_switch 的 Write 腿必须返回已落盘配置");
    Ok((cfg, exit_changed, intent_generation, intent_cleared, owner))
}

/// Closed owner result; native presenters do not parse the renderer's wire strings.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) enum ServerSwitchStatus {
    Applied,
    Pending,
    NotRunning,
    Unconfirmed,
    Deferred,
    Rejected,
    Superseded,
}

/// 保存选择与实际运行态分开回执；只有严格读回才报告 applied。
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ServerSwitchReceipt {
    status: ServerSwitchStatus,
    #[serde(skip_serializing_if = "Option::is_none")]
    reason: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    selection_intent_generation: Option<u64>,
}

impl ServerSwitchReceipt {
    pub(crate) fn status(&self) -> ServerSwitchStatus {
        self.status
    }

    #[cfg(any(desktop, test))]
    pub(crate) fn tracks_rejection(&self) -> bool {
        self.selection_intent_generation.is_some()
    }

    pub(crate) fn pending_reconciliation_intent(&self) -> Option<u64> {
        self.selection_intent_generation
    }

    fn from_outcome(outcome: Option<SwitchOutcome>, intent_generation: u64) -> Self {
        let (status, reason) = match outcome {
            Some(SwitchOutcome::HotSwitched | SwitchOutcome::NoOp | SwitchOutcome::Unchanged) => {
                (ServerSwitchStatus::Applied, None)
            }
            Some(SwitchOutcome::Pending | SwitchOutcome::PendingReconciliation) => {
                (ServerSwitchStatus::Pending, None)
            }
            Some(SwitchOutcome::NotRunning) => (ServerSwitchStatus::NotRunning, None),
            Some(SwitchOutcome::SelectionUnconfirmed { .. }) => {
                (ServerSwitchStatus::Unconfirmed, None)
            }
            Some(SwitchOutcome::Deferred) => {
                (ServerSwitchStatus::Deferred, Some("nodeRequiresApply"))
            }
            Some(SwitchOutcome::Rejected { .. }) => (ServerSwitchStatus::Rejected, None),
            None => (ServerSwitchStatus::Superseded, None),
        };
        Self {
            status,
            reason,
            selection_intent_generation: (outcome == Some(SwitchOutcome::PendingReconciliation))
                .then_some(intent_generation),
        }
    }
}

/// Use the one admitted runtime for a manual selection. The host may enqueue
/// a saved-config notice, but must not reenter this transaction, present UI
/// inline or apply unrelated desired settings while the intent is in custody.
#[cfg(desktop)]
pub(crate) async fn server_switch_with_saved_signal(
    state: &AppRuntime,
    server_id: &str,
    source: ExitSelectionSource,
    signal_saved_config: impl FnOnce() + Send,
) -> Result<ApiResponse<ServerSwitchReceipt>, ()> {
    server_switch_with_optional_revision(state, server_id, source, None, signal_saved_config).await
}

pub(crate) async fn server_switch_with_expected_revision(
    state: &AppRuntime,
    server_id: &str,
    source: ExitSelectionSource,
    expected_revision: u64,
    signal_saved_config: impl FnOnce() + Send,
) -> Result<ApiResponse<ServerSwitchReceipt>, ()> {
    server_switch_with_optional_revision(
        state,
        server_id,
        source,
        Some(expected_revision),
        signal_saved_config,
    )
    .await
}

async fn server_switch_with_optional_revision(
    state: &AppRuntime,
    server_id: &str,
    source: ExitSelectionSource,
    expected_revision: Option<u64>,
    signal_saved_config: impl FnOnce() + Send,
) -> Result<ApiResponse<ServerSwitchReceipt>, ()> {
    let generation = state.proxy().automatic_selection_generation();
    let saved = server_switch_core_with_owner(
        state.config(),
        server_id,
        expected_revision,
        |candidate| {
            state
                .proxy()
                .validate_selected_server_candidate_blocking(candidate)
        },
        || state.proxy().register_selector_intent(),
        |intent| {
            state
                .proxy()
                .own_automatic_selection(server_id, intent, generation, source)
        },
    );
    if saved.is_err() {
        // A durable write may fail after publication. Report the real diff
        // after the provisional owner has been released.
        state.proxy().push_pending_changes();
    }
    match saved {
        Ok((_cfg, _exit_changed, intent_generation, intent_cleared, mut automatic)) => {
            if let Some(owner) = automatic.as_mut() {
                owner.mark_committed();
            }
            if intent_cleared {
                log::info!("自动选择：用户手动选了出口，意图回到手动");
                state.proxy().auto_select_disarmed();
            }
            // 只发磁盘变更信号：显式选择在下方等待受限 R 投影的结果，不能再让普通广播
            // 后台把完整 D（含此前保存未 Apply 的 DNS/规则）送入运行核。
            signal_saved_config();
            let starting_generation = state.proxy().core_generation();
            // Box：热切 future 达数百 KiB，Windows 主线程（1MB 栈）按值构造命令 future 会栈溢出。
            let result = Box::pin(
                state
                    .proxy
                    .switch_selected_server_if_current(server_id, intent_generation),
            )
            .await;
            drop(automatic);
            match result {
                Ok(outcome) => {
                    let outcome = state.proxy().settle_selected_switch_receipt(
                        outcome,
                        starting_generation,
                        intent_generation,
                    );
                    // 保存 D 本身未改变出口；热切成功由 runtime 按 R 作废，重启就绪由
                    // start/reassert 续延作废。Pending/Deferred 时旧核仍跑旧出口，缓存仍有效。
                    Ok(ApiResponse::ok(ServerSwitchReceipt::from_outcome(
                        outcome,
                        intent_generation,
                    )))
                }
                Err(error) => Ok(ApiResponse::err(error)),
            }
        }
        Err(ServerSwitchError::InterfaceUnavailable(message)) => Ok(ApiResponse::err_with_code(
            message,
            code::OUTBOUND_INTERFACE_UNAVAILABLE,
        )),
        Err(ServerSwitchError::Other(message))
            if message
                == format!(
                    "config validation failed: {}",
                    crate::runtime::config::IDENTITY_AMBIGUOUS
                ) =>
        {
            Ok(ApiResponse::err_with_code(
                message,
                crate::runtime::config::IDENTITY_AMBIGUOUS,
            ))
        }
        Err(ServerSwitchError::Other(message)) => Ok(ApiResponse::err(message)),
    }
}

pub(crate) struct IdentityRepairReceipt {
    pub(crate) requires_apply: bool,
}

pub(crate) fn repair_server_identities_for_runtime(
    state: &AppRuntime,
    request: &crate::runtime::config::IdentityRepairRequest,
) -> Result<IdentityRepairReceipt, polaris_store::StoreError> {
    state.config().repair_server_identities(request, new_uuid)?;
    // A repair changes the saved document only. Preserve the current Core and
    // let the existing pending view describe any difference.
    state.proxy().push_pending_changes();
    Ok(IdentityRepairReceipt {
        requires_apply: state.proxy().core_running(),
    })
}

// Legacy placement fixtures exercise saved-intent and receipt invariants only.
// Production commands below exclusively use native URLTest groups; these helpers
// must not become a second App-side winner or a fallback for older kernels.

/// 设置意图与立即切换被拒的原因。`code` 是给界面判别的稳定码，文案由界面按码给。
#[cfg(test)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum AutoSelectError {
    /// 源码里的总开关关着。
    SwitchedOff,
    /// 本平台暂未开放。
    PlatformNotOpen,
    SubscriptionNotFound,
    /// 订阅里没有节点。
    SubscriptionEmpty,
    /// 意图不是自动选择（「立即切换」只在自动意图下有意义）。
    NotAuto,
    /// 裁决此刻没有给出落点：出口已是该订阅里该在的那一个，或订阅里没有可换的候选。
    /// 附裁决给的原因（与状态里的原因同一套取值）。
    NoTarget(&'static str),
    Switch(ServerSwitchError),
}

#[cfg(test)]
impl AutoSelectError {
    pub(crate) const fn code(&self) -> &'static str {
        match self {
            Self::SwitchedOff => "AUTO_SELECT_SWITCHED_OFF",
            Self::PlatformNotOpen => "AUTO_SELECT_PLATFORM_NOT_OPEN",
            Self::SubscriptionNotFound => "AUTO_SELECT_SUBSCRIPTION_NOT_FOUND",
            Self::SubscriptionEmpty => "AUTO_SELECT_SUBSCRIPTION_EMPTY",
            Self::NotAuto => "AUTO_SELECT_NOT_AUTO",
            Self::NoTarget(_) => "AUTO_SELECT_NO_TARGET",
            Self::Switch(ServerSwitchError::InterfaceUnavailable(_)) => {
                code::OUTBOUND_INTERFACE_UNAVAILABLE
            }
            Self::Switch(ServerSwitchError::Other(_)) => CODE_AUTO_SELECT_SWITCH_FAILED,
        }
    }
}

/// 落点已落盘、而运行侧没有换成时的稳定码。
#[cfg(test)]
const CODE_AUTO_SELECT_SWITCH_FAILED: &str = "AUTO_SELECT_SWITCH_FAILED";

#[cfg(test)]
impl std::fmt::Display for AutoSelectError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::SwitchedOff => f.write_str("自动选择已停用"),
            Self::PlatformNotOpen => f.write_str("本平台暂未开放自动选择"),
            Self::SubscriptionNotFound => f.write_str("订阅不存在"),
            Self::SubscriptionEmpty => f.write_str("订阅里没有节点"),
            Self::NotAuto => f.write_str("当前不是自动选择"),
            Self::NoTarget(reason) => write!(f, "此刻没有需要切换到的节点（{reason}）"),
            Self::Switch(error) => error.fmt(f),
        }
    }
}

/// 自动选择的显式路径在写事务里落下的一次出口变更。
#[cfg(test)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Placement {
    pub(crate) from: Option<String>,
    pub(crate) to: String,
    pub(crate) latency_ms: u32,
    pub(crate) cause: Cause,
    pub(crate) exit_changed: bool,
    pub(crate) intent_generation: u64,
}

#[cfg(test)]
fn closed_error(closed: Option<Gate>) -> Result<(), AutoSelectError> {
    match closed {
        Some(Gate::PlatformNotOpen) => Err(AutoSelectError::PlatformNotOpen),
        Some(_) => Err(AutoSelectError::SwitchedOff),
        None => Ok(()),
    }
}

#[cfg(test)]
fn selected_of(cfg: &Value) -> Option<String> {
    cfg.get("selectedServerId")
        .and_then(Value::as_str)
        .filter(|id| !id.is_empty())
        .map(str::to_string)
}

/// 用户点某订阅的「自动选择」：把意图置为自动（该订阅）。
///
/// 出口只在一种情形下随之变动：**当前出口不属于该订阅**，且裁决给出了首次落点 —— 那时在同一次
/// 写里把出口换过去（显式操作，与手动点节点同级：允许整核重启）。当前出口已是该订阅的成员时
/// 只写意图、不动出口：它是不是该换，由后台按连胜、驻留那一套去判，不在用户点一下的时候凭
/// 一次读数把出口换掉；反复点也不会让出口动。
///
/// `closed`：自动选择在这里不可用的原因。`decide(cfg, 订阅)`：显式路径的裁决，与后台择优是
/// 同一个函数。落点过不了选择校验（如绑定的网卡不可用）时不落点、只写意图。
#[cfg(test)]
pub(crate) fn auto_select_enable_core(
    config: &ConfigManager,
    subscription_id: &str,
    closed: Option<Gate>,
    decide: impl FnOnce(&Value, &str) -> Decision,
    validate_candidate: impl FnOnce(&UserConfig) -> Result<(), String>,
    register_intent: impl FnOnce() -> u64,
) -> Result<(Value, Option<Placement>), AutoSelectError> {
    closed_error(closed)?;
    let (outcome, saved) = config
        .update(|cfg| {
            let exists = cfg
                .get("subscriptions")
                .and_then(Value::as_array)
                .is_some_and(|subs| {
                    subs.iter()
                        .any(|sub| sub.get("id").and_then(Value::as_str) == Some(subscription_id))
                });
            if !exists {
                return ConfigDecision::Skip(Err(AutoSelectError::SubscriptionNotFound));
            }
            if auto_select::subscription_members(cfg, subscription_id).is_empty() {
                return ConfigDecision::Skip(Err(AutoSelectError::SubscriptionEmpty));
            }
            let from = selected_of(cfg);
            let mut placement = None;
            // 只认首次落点：别的换点原因都意味着当前出口已在订阅内，这里不动它。
            if let Decision::Switch {
                target,
                latency_ms,
                cause: cause @ Cause::FirstPlacement,
            } = decide(cfg, subscription_id)
            {
                // 在副本上落点：过不了校验时这次写只带意图，不带改了一半的出口。
                let mut placed = cfg.clone();
                match select_in_place(&mut placed, &target, validate_candidate, register_intent) {
                    Ok((exit_changed, intent_generation)) => {
                        *cfg = placed;
                        placement = Some(Placement {
                            from,
                            to: target,
                            latency_ms,
                            cause,
                            exit_changed,
                            intent_generation,
                        });
                    }
                    Err(error) => {
                        log::warn!("自动选择：首次落点未通过选择校验（{error}），只写入意图");
                    }
                }
            }
            if let Some(obj) = cfg.as_object_mut() {
                obj.insert(
                    polaris_store::SELECTION_INTENT_KEY.to_string(),
                    polaris_store::selection_intent_auto(subscription_id),
                );
            }
            ConfigDecision::Write(Ok(placement))
        })
        .map_err(|e| AutoSelectError::Switch(ServerSwitchError::Other(format!("{e}"))))?;
    let placement = outcome?;
    Ok((
        saved.expect("auto_select_enable 的 Write 腿必须返回已落盘配置"),
        placement,
    ))
}

/// 「立即切换」：自动意图下，把出口换到裁决此刻认定的落点，意图保留。
///
/// 它是给「后台换不了、要用户确认才能换」的情形用的（典型的是候选切过去须整核重启，后台不
/// 重启）：由用户显式发起，走与手动点节点同级的路径。目标是裁决给的 —— 当前出口不在订阅内、
/// 当前出口测速失败或没有新鲜结果，或当前出口已连续几轮被明显胜过。裁决没有给出落点时拒绝且
/// 不动出口：它从不把出口换到一个并不更好的节点上。
#[cfg(test)]
pub(crate) fn auto_select_switch_now_core(
    config: &ConfigManager,
    closed: Option<Gate>,
    decide: impl FnOnce(&Value, &str) -> Decision,
    validate_candidate: impl FnOnce(&UserConfig) -> Result<(), String>,
    register_intent: impl FnOnce() -> u64,
) -> Result<(Value, Placement), AutoSelectError> {
    closed_error(closed)?;
    let (outcome, saved) = config
        .update(|cfg| {
            let Some(subscription) =
                polaris_store::selection_intent_subscription(cfg).map(str::to_string)
            else {
                return ConfigDecision::Skip(Err(AutoSelectError::NotAuto));
            };
            let from = selected_of(cfg);
            let (target, latency_ms, cause) = match decide(cfg, &subscription) {
                Decision::Switch {
                    target,
                    latency_ms,
                    cause,
                } => (target, latency_ms, cause),
                Decision::Hold(hold) => {
                    return ConfigDecision::Skip(Err(AutoSelectError::NoTarget(hold.as_str())));
                }
                Decision::NotEvaluated(gate) => {
                    return ConfigDecision::Skip(Err(AutoSelectError::NoTarget(gate.as_str())));
                }
            };
            match select_in_place(cfg, &target, validate_candidate, register_intent) {
                Ok((exit_changed, intent_generation)) => ConfigDecision::Write(Ok(Placement {
                    from,
                    to: target,
                    latency_ms,
                    cause,
                    exit_changed,
                    intent_generation,
                })),
                Err(error) => ConfigDecision::Skip(Err(AutoSelectError::Switch(error))),
            }
        })
        .map_err(|e| AutoSelectError::Switch(ServerSwitchError::Other(format!("{e}"))))?;
    let placement = outcome?;
    Ok((
        saved.expect("auto_select_switch_now 的 Write 腿必须返回已落盘配置"),
        placement,
    ))
}

/// 一次落点的结果。
#[cfg(test)]
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct AutoSelectPlacement {
    server_id: String,
    /// 与手动选节点的回执同一套取值（`applied` / `pending` / `notRunning` /
    /// `deferred` / `superseded`），另加 `failed`：出口已落盘，运行侧没有换成。
    status: Value,
    /// `deferred` 时的原因；`failed` 时是稳定码 `AUTO_SELECT_SWITCH_FAILED`。
    #[serde(skip_serializing_if = "Option::is_none")]
    reason: Option<&'static str>,
    /// `failed` 时的诊断信息。
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<String>,
}

#[cfg(test)]
fn node_name(cfg: &Value, id: &str) -> Option<String> {
    cfg.get("servers")
        .and_then(Value::as_array)?
        .iter()
        .find(|server| server.get("id").and_then(Value::as_str) == Some(id))
        .and_then(|server| server.get("name").and_then(Value::as_str))
        .map(str::to_string)
}

/// Keep the runtime receipt and bookkeeping together, independently of the IPC shell.
/// Saving a selection alone must not consume dwell or better-switch rate limits.
#[cfg(test)]
pub(crate) async fn finish_placement_core(
    proxy: &Arc<ProxyRuntime>,
    saved: &Value,
    placement: Placement,
) -> AutoSelectPlacement {
    let starting_generation = proxy.core_generation();
    let server_id = placement.to.clone();
    let outcome = proxy
        .switch_selected_server_if_current(&server_id, placement.intent_generation)
        .await;
    match outcome {
        Ok(outcome) => {
            let receipt = ServerSwitchReceipt::from_outcome(
                proxy.settle_selected_switch_receipt(
                    outcome,
                    starting_generation,
                    placement.intent_generation,
                ),
                placement.intent_generation,
            );
            if placement.exit_changed && receipt.status == ServerSwitchStatus::Applied {
                proxy.auto_select_record(SwitchRecord {
                    at: now_ms(),
                    leg: Leg::Select,
                    cause: placement.cause,
                    from_name: placement
                        .from
                        .as_deref()
                        .and_then(|id| node_name(saved, id)),
                    from_id: placement.from,
                    to_name: node_name(saved, &server_id).unwrap_or_else(|| server_id.clone()),
                    to_id: server_id.clone(),
                    from_latency_ms: None,
                    to_latency_ms: Some(placement.latency_ms),
                    unverified: None,
                });
            }
            AutoSelectPlacement {
                server_id,
                status: json!(receipt.status),
                reason: receipt.reason,
                error: None,
            }
        }
        Err(error) => {
            log::warn!("自动选择：落点 {server_id} 已落盘，运行侧没有换成：{error}");
            AutoSelectPlacement {
                server_id,
                status: json!("failed"),
                reason: Some(CODE_AUTO_SELECT_SWITCH_FAILED),
                error: Some(error),
            }
        }
    }
}

/// 上游 `SERVER_GENERATE_URL`：节点 → 真实 share URL（`ProtocolParser.generateUrl` 等价）。
///
/// 反序列化 `ServerConfig` 后走 net-stack [`encode_share_url`](polaris_net_stack::share_link::encode_share_url)
/// —— 即解析器 `parse_share_url` 的**逆**（`vless://…`/`vmess://base64(json)`/`ss://…`/`trojan://…` 等，
/// round-trip 金样测试逐协议锁死）。此前返回的 `polaris://name/<uuid>` 是**假链**（无法被任何客户端导入，
/// 也无法 round-trip）——已替换为真实协议 URI。
///
/// 结构非法（缺字段/端口越界）或**无标准分享链接形态的协议**（WireGuard/Tailscale/SSH/Custom）→ err 信封，
/// 前端据此提示，不吐假链。
fn generate_server_share_url(server: Value) -> Result<String, String> {
    let config: ServerConfig =
        serde_json::from_value(server).map_err(|error| format!("节点结构非法: {error}"))?;
    polaris_net_stack::share_link::encode_share_url(&config)
}

pub(crate) use manual_edit::is_manual_node_editable;

fn read_saved_server_rows(
    state: &AppRuntime,
    revision: u64,
    ids: &[String],
) -> Result<Vec<Value>, String> {
    let config = state.config();
    let (rows, _) = config
        .update(|current| {
            let rows = if config.saved_revision() != revision {
                Err("The node list changed. Reload it before exporting.".to_owned())
            } else {
                current["servers"]
                    .as_array()
                    .ok_or_else(|| "The node list is unavailable.".to_owned())
                    .map(|rows| {
                        ids.iter()
                            .filter_map(|id| {
                                rows.iter()
                                    .find(|row| row["id"].as_str() == Some(id))
                                    .cloned()
                            })
                            .collect()
                    })
            };
            ConfigDecision::Skip(rows)
        })
        .map_err(|error| error.to_string())?;
    rows
}

pub(crate) fn export_saved_server_url(
    state: &AppRuntime,
    revision: u64,
    id: &str,
) -> Result<String, String> {
    let row = read_saved_server_rows(state, revision, &[id.to_owned()])?
        .pop()
        .ok_or_else(|| "The node no longer exists.".to_owned())?;
    generate_server_share_url(row)
}

pub(crate) fn export_saved_server_urls(
    state: &AppRuntime,
    revision: u64,
    ids: &[String],
) -> Result<Vec<String>, String> {
    Ok(read_saved_server_rows(state, revision, ids)?
        .into_iter()
        .filter_map(|row| generate_server_share_url(row).ok())
        .collect())
}

/// `tailcat_keypair`：Tailcat 客户端密钥对（设计 D5）。`private_key` 缺省/空 ⇒ 生成新私钥；给了 ⇒ 只推导它的公钥。
/// 返回 `{privateKey, publicKey}`（标准 base64）。
///
/// 推导照 sing-box `protocol/tailscale/tailcat_key.go`：公钥 = X25519(私钥, 基点 9)；新私钥落盘前按 X25519
/// 裁剪（`clampTailcatPrivateKey`），与 `sing-box generate tailcat-keypair` 打印的私钥同形。disco 密钥由私钥
/// 派生、只在客户端内部使用，服务端 `users` 只认公钥 ⇒ 不返回。**私钥不进日志**：错误文案不回显输入。
pub(crate) fn tailcat_keypair_core(private_key: Option<&str>) -> Result<(String, String), String> {
    use crate::runtime::mesh::{base64_encode, generate_warp_seed};
    let private = match private_key.map(str::trim).filter(|k| !k.is_empty()) {
        Some(k) => decode_tailcat_key(k)
            .ok_or_else(|| "私钥须为 32 字节的标准 base64（44 个字符）".to_string())?,
        None => {
            let mut k =
                generate_warp_seed().map_err(|_| "系统随机源不可用，无法生成密钥".to_string())?;
            k[0] &= 248;
            k[31] = (k[31] & 127) | 64;
            k
        }
    };
    let public = crate::runtime::x25519::x25519_base(&private);
    Ok((base64_encode(&private), base64_encode(&public)))
}

/// 标准 base64 的 32 字节 key（44 字符、恰一个 `=`）→ 字节。形态判据与 config-engine
/// `tailcat_emit_check` 相同：它拒的，这里也拒。
fn decode_tailcat_key(s: &str) -> Option<[u8; 32]> {
    let b = s.as_bytes();
    if b.len() != 44 || b[43] != b'=' {
        return None;
    }
    let mut out = [0u8; 32];
    let (mut acc, mut bits, mut i) = (0u32, 0u32, 0usize);
    for &c in &b[..43] {
        let v = match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => return None,
        };
        acc = (acc << 6) | u32::from(v);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out[i] = (acc >> bits) as u8;
            i += 1;
            acc &= (1 << bits) - 1;
        }
    }
    Some(out)
}

/// 上游 `WARP_REGISTER`：注册匿名 WARP 设备 → WireGuard 草稿（mesh crate WarpService）。
///
/// 装配见 `runtime::mesh::warp_service`：注入 [`HttpRuntime`](crate::runtime::http::HttpRuntime) 的
/// `WarpHttp`（reqwest+rustls）+ ring CSPRNG 种子 + RFC 7748 X25519 公钥（`runtime::x25519`）。
///
/// ⚠️ **TLS 指纹风险 / 本机不可验（留真机）**：CF WAF 校验 TLS 指纹，rustls ClientHello ≠ okhttp
/// → 真实注册可能 1020/403（`runtime/http.rs` WarpHttp impl 文档已登记）。且真实注册有副作用（在 CF 建真
/// 设备）。本批只用 mock 验编排；真实 WARP 可用性未验。失败形态是明确的 `WARP_REGISTER_FAILED` error code
/// （body 携 CF `1020` 时不伪装成功），前端据此提示，而非静默降级。
async fn warp_register_core(
    state: &AppRuntime,
    license_key: Option<String>,
) -> ApiResponse<WarpWireGuardDraft> {
    let seed = match crate::runtime::mesh::generate_warp_seed() {
        Ok(s) => s,
        Err(e) => {
            log::error!("WARP 注册未开始：系统随机源不可用");
            return ApiResponse::err_with_code(e, "WARP_RNG_UNAVAILABLE");
        }
    };
    let svc = crate::runtime::mesh::warp_service(state.http().clone(), seed);
    match svc.register(RegisterOptions { license_key }).await {
        Ok(draft) => ApiResponse::ok(draft),
        Err((e, device)) => {
            log::error!("WARP 注册命令失败");
            if let Some(device) = device {
                if let Err(error) = state
                    .mesh()
                    .try_enqueue_warp_deregister(&device.device_id, &device.token)
                {
                    log::warn!("{error}");
                }
            }
            ApiResponse::err_with_code(e, "WARP_REGISTER_FAILED")
        }
    }
}

/// 上游 `WARP_APPLY_LICENSE`：对已注册 WARP 节点原地应用 WARP+ license（升级免重建）。
///
/// token/deviceId 服务端按 `server_id` 从 `wireguardSettings.warpDevice` 取，不经前端回传。无凭据的旧节点
/// 返 `{ok:false, error:"no-credentials"}`（真实业务结果，非 stub 假成功——对齐 上游 handler）。
/// 网络/许可失败返 `{ok:false, error}`；成功返 `{ok:true, warpPlus}`。信封恒 success（业务态在 data.ok）。
async fn warp_apply_license_core(
    state: &AppRuntime,
    server_id: &str,
    license: &str,
    expected_revision: Option<u64>,
) -> ApiResponse<Value> {
    let cfg = match state.config().load_full() {
        Ok(c) => c,
        Err(e) => return ApiResponse::err(format!("{e}")),
    };
    if expected_revision.is_some_and(|revision| state.config().saved_revision() != revision) {
        return ApiResponse::err_with_code("The saved WARP device changed.", "WARP_DEVICE_CHANGED");
    }
    // 取该节点已注册的 warpDevice 凭据（deviceId+token）；转 owned 以免借用跨 await。
    let dev = cfg
        .get("servers")
        .and_then(Value::as_array)
        .and_then(|arr| {
            arr.iter()
                .find(|s| s.get("id").and_then(Value::as_str) == Some(server_id))
        })
        .and_then(|s| s.get("wireguardSettings"))
        .and_then(|w| w.get("warpDevice"));
    let device_id = dev
        .and_then(|d| d.get("deviceId"))
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    let token = dev
        .and_then(|d| d.get("token"))
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    if device_id.is_empty() || token.is_empty() {
        log::warn!("WARP+ license 未应用：节点缺少既有设备凭据");
        return ApiResponse::ok(json!({ "ok": false, "error": "no-credentials" }));
    }
    // applyLicense 路径不触碰 keypair（`WarpService::apply_license` 从不调 generate_keypair）→ 占位种子。
    let svc = crate::runtime::mesh::warp_service(state.http().clone(), [0u8; 32]);
    match svc.apply_license(&device_id, &token, license).await {
        Ok(acct) => ApiResponse::ok(json!({ "ok": true, "warpPlus": acct.warp_plus })),
        Err(e) => {
            log::error!("WARP+ license 命令失败");
            ApiResponse::ok(json!({ "ok": false, "error": e }))
        }
    }
}

async fn tailscale_login_core(
    state: &AppRuntime,
    server: Value,
    request: crate::runtime::tailscale_login_core::LoginRequest,
    emitter: Arc<dyn crate::runtime::tailscale_login_core::AuthUrlEmitter>,
    expected_revision: Option<u64>,
    allow_normal_main: bool,
) -> Result<ApiResponse<Value>, ()> {
    if expected_revision.is_some_and(|revision| revision != state.config().saved_revision()) {
        return Ok(ApiResponse::err_with_code(
            "The saved Tailscale node changed.",
            "TAILSCALE_LOGIN_BAD_SERVER",
        ));
    }
    let Ok(mut requested) = serde_json::from_value::<ServerConfig>(server.clone()) else {
        return Ok(ApiResponse::err_with_code(
            "Invalid Tailscale node",
            "TAILSCALE_LOGIN_BAD_SERVER",
        ));
    };
    if requested.id.is_empty()
        || requested.protocol
            != polaris_config_engine::user_config::server_config::Protocol::Tailscale
    {
        return Ok(ApiResponse::err_with_code(
            "Invalid Tailscale node",
            "TAILSCALE_LOGIN_BAD_SERVER",
        ));
    }
    let profile = state
        .mesh()
        .provisional_tailscale_draft_attempt(&requested.id, &request.attempt_id)
        .and_then(|attempt| attempt.saved_profile());
    let action_generation =
        profile.map_or_else(|| state.proxy().core_generation(), |owner| owner.generation);
    let validate_profile = || {
        if let Some(owner) = profile {
            let proxy = state.proxy();
            if proxy.core_generation() != owner.generation
                || !proxy.tailscale_writer_alive()
                || proxy.core_lifecycle_busy()
            {
                return Err("mainCoreChanged".to_owned());
            }
            if state.config().saved_revision() != owner.revision {
                return Err("configurationPending".to_owned());
            }
        }
        Ok(())
    };
    if let Err(reason) = validate_profile() {
        return Ok(ApiResponse::err_with_code(reason, "TAILSCALE_LOGIN_FAILED"));
    }
    let saved = match state.config().current() {
        Ok(saved) => saved,
        Err(_) => {
            return Ok(ApiResponse::err_with_code(
                "Cannot read the saved Tailscale node",
                "TAILSCALE_LOGIN_FAILED",
            ));
        }
    };
    let (server, credential_transaction) =
        match crate::runtime::tailscale_login_core::resolve_tailscale_credential_candidate(
            &saved, &server, &request,
        ) {
            Ok(result) => result,
            Err(reason) => return Ok(ApiResponse::err_with_code(reason, "TAILSCALE_LOGIN_FAILED")),
        };
    requested = match serde_json::from_value(server.clone()) {
        Ok(server) => server,
        Err(_) => {
            return Ok(ApiResponse::err_with_code(
                "invalidCredentialIntent",
                "TAILSCALE_LOGIN_FAILED",
            ));
        }
    };
    let identity_epoch = match saved_tailscale_identity_epoch(&saved, &requested.id) {
        Ok(epoch) => epoch,
        Err(reason) => return Ok(ApiResponse::err_with_code(reason, "TAILSCALE_LOGIN_FAILED")),
    };
    if (cfg!(target_os = "ios") || credential_transaction)
        && request.mode == crate::runtime::tailscale_login_core::LoginMode::Authkey
        && !request.replace_identity
    {
        let existing_identity = state
            .mesh()
            .tailscale_state_dir(&requested.id)
            .and_then(|path| tailscale_state_exists_at(&path, true));
        match existing_identity {
            Ok(false) => {}
            Ok(true) => {
                return Ok(ApiResponse::err_with_code(
                    "Retire the existing Tailscale identity before replacing its authentication key",
                    "TAILSCALE_IDENTITY_RETIREMENT_REQUIRED",
                ));
            }
            Err(_) => {
                return Ok(ApiResponse::err_with_code(
                    "Cannot verify the existing Tailscale identity",
                    "TAILSCALE_STATE_QUERY_FAILED",
                ));
            }
        }
    }
    // Resolve again after the registry takes the TS state gate. A renderer request may have
    // waited through an identity retirement after this command was dispatched.
    let saved_server = || -> Result<ServerConfig, String> {
        validate_profile()?;
        if !credential_transaction
            && expected_revision.is_some_and(|revision| revision != state.config().saved_revision())
        {
            return Err("configurationPending".into());
        }
        let saved = state
            .config()
            .current()
            .map_err(|_| "Cannot read the saved Tailscale node".to_string())?;
        if saved_tailscale_identity_epoch(&saved, &requested.id)? != identity_epoch {
            return Err("Saved Tailscale identity epoch changed".into());
        }
        let nodes = saved
            .get("servers")
            .and_then(Value::as_array)
            .ok_or_else(|| "Saved Tailscale nodes are unavailable".to_string())?;
        let matching: Vec<_> = nodes
            .iter()
            .filter(|node| node.get("id").and_then(Value::as_str) == Some(&requested.id))
            .collect();
        let &[node] = matching.as_slice() else {
            return Err("Saved Tailscale node is absent or duplicated".into());
        };
        let current: ServerConfig = serde_json::from_value(node.clone())
            .map_err(|_| "Saved Tailscale node is invalid".to_string())?;
        if current.protocol
            != polaris_config_engine::user_config::server_config::Protocol::Tailscale
        {
            return Err("Saved Tailscale identity changed".into());
        }
        if let Some(raw_state) = saved.get("meshRouteState") {
            use polaris_config_engine::user_config::mesh_route_state::{
                MeshBindingState, MeshRouteState,
            };
            let state: MeshRouteState = serde_json::from_value(raw_state.clone())
                .map_err(|_| "Saved mesh identity ledger is invalid".to_string())?;
            let active: Vec<_> = state
                .identities
                .iter()
                .filter(|identity| {
                    identity.server_id == requested.id
                        && matches!(
                            identity.binding_state,
                            MeshBindingState::Bound | MeshBindingState::Unbound
                        )
                })
                .collect();
            if active.len() != 1 {
                return Err("Saved Tailscale identity epoch is unavailable".into());
            }
            let authority = current
                .tailscale_settings
                .as_ref()
                .and_then(|settings| settings.control_url.as_deref())
                .filter(|url| !url.is_empty())
                .unwrap_or("https://controlplane.tailscale.com");
            let canonical = polaris_config_engine::user_config::mesh_identity_reconcile::canonical_control_authority(authority)
                .map_err(|_| "Saved Tailscale authority is invalid".to_string())?;
            if canonical != active[0].control_authority {
                return Err("Saved Tailscale identity authority changed".into());
            }
        }
        Ok(current)
    };
    let main_core = || {
        let cfg = state
            .proxy()
            .running_config_snapshot()
            .and_then(|v| serde_json::from_value::<UserConfig>(v).ok());
        crate::runtime::tailscale_login_core::MainLoginSnapshot {
            alive: state.proxy().tailscale_writer_alive(),
            generation: state.proxy().core_generation(),
            api_secret: cfg
                .as_ref()
                .and_then(|c| c.clash_api_secret.clone())
                .unwrap_or_default(),
            api_port: state.proxy().status().clash_api_port,
            http_port: cfg.as_ref().and_then(|c| c.http_port),
            mixed_port: cfg.as_ref().and_then(|c| c.mixed_port),
        }
    };
    let normal_main = cfg!(target_os = "ios") || credential_transaction;
    if normal_main && !allow_normal_main {
        return Ok(ApiResponse::err_with_code(
            "This action needs the normal connection owner",
            "TAILSCALE_NORMAL_MAIN_REQUIRED",
        ));
    }
    let outcome = if normal_main {
        state
            .mesh()
            .start_tailscale_login_with_normal_main(
                emitter,
                &requested,
                request,
                &saved_server,
                &main_core,
                &state.proxy,
                &saved,
                identity_epoch.clone(),
                &server,
                action_generation,
            )
            .await
    } else {
        state
            .mesh()
            .start_tailscale_login(emitter, &requested, request, &saved_server, &main_core)
            .await
    };
    match outcome {
        StartLoginOutcome::Started => Ok(ApiResponse::ok(json!({"started": true}))),
        StartLoginOutcome::InMainCore => Ok(ApiResponse::ok(
            json!({"started": false, "reason": "inMainCore"}),
        )),
        StartLoginOutcome::InMainCorePending => Ok(ApiResponse::ok(
            json!({"started": false, "reason": "inMainCore", "configurationPending": true}),
        )),
        StartLoginOutcome::Cancelled => Ok(ApiResponse::ok(
            json!({"started": false, "reason": "cancelled"}),
        )),
        StartLoginOutcome::AndroidCapacityClosed(error) => Ok(ApiResponse::err_with_code(
            error.to_string(),
            crate::runtime::proxy::code::ANDROID_NATIVE_LEDGER_CAPACITY_CLOSED,
        )),
        StartLoginOutcome::PrerequisiteFailed { reason, code } => {
            Ok(ApiResponse::err_with_code(reason, code))
        }
        StartLoginOutcome::Failed(reason) => {
            Ok(ApiResponse::err_with_code(reason, "TAILSCALE_LOGIN_FAILED"))
        }
    }
}

fn saved_tailscale_identity_epoch(
    saved: &Value,
    server_id: &str,
) -> Result<Option<String>, String> {
    crate::runtime::tailscale_login_core::saved_tailscale_identity_epoch(saved, server_id)
}

async fn discard_provisional_tailscale_profile(
    state: &AppRuntime,
    server_id: &str,
    attempt_id: &str,
) -> Result<(), String> {
    let mesh = state.mesh();
    let proxy = state.proxy();
    let Some(attempt) = mesh.provisional_tailscale_draft_attempt(server_id, attempt_id) else {
        return Ok(());
    };
    let draft = attempt.draft.as_ref().expect("draft attempt");
    // Wait for this form's in-flight Add without holding either runtime gate.
    let _write = draft.write.lock().await;
    let Some(row) = draft.saved_watch(attempt_id) else {
        draft.retire_watch(attempt_id);
        return Ok(());
    };
    let (config_patch, gate) = loop {
        let config_patch = proxy.lock_config_patch().await;
        if let Some(gate) = mesh.try_tailscale_state_gate() {
            break (config_patch, gate);
        }
        // Let the lifecycle owner settle without holding switch_serial.
        drop(config_patch);
        drop(mesh.tailscale_state_gate().await);
    };
    let may_remove = mesh
        .provisional_tailscale_draft_requires_state(server_id, attempt_id, &gate)
        .is_some_and(|state_required| {
            proxy.tailscale_candidate_absent_from_runtime(server_id)
                && mesh.tailscale_state_dir(server_id).is_ok_and(|directory| {
                    provisional_tailscale_state_allows_discard(&directory, state_required)
                })
        });
    let removed = if may_remove {
        // R has no candidate. Recheck the row under the saved writer and
        // keep unrelated edits from the latest D.
        let (_, saved) = state
            .config()
            .update_deferred_cleanup(|cfg| {
                if !row.load(std::sync::atomic::Ordering::SeqCst)
                    || cfg["selectedServerId"].as_str() == Some(server_id)
                    || remove_server_row(cfg, server_id).is_none()
                {
                    return ConfigDecision::Skip(());
                }
                prune_recent_server_ids_to_existing(cfg);
                ConfigDecision::Write(())
            })
            .map_err(|error| error.to_string())?;
        saved.is_some()
    } else {
        false
    };
    draft.retire_watch(attempt_id);
    drop(gate);
    drop(config_patch);
    if removed {
        proxy.push_pending_changes();
    }
    Ok(())
}

async fn cancel_tailscale_login_for_runtime(
    state: &AppRuntime,
    server_id: &str,
    attempt_id: &str,
    discard_provisional_profile: bool,
) -> Result<(), String> {
    state
        .mesh()
        .cancel_tailscale_login_attempt(server_id, attempt_id)
        .await?;
    if discard_provisional_profile {
        Box::pin(discard_provisional_tailscale_profile(
            state, server_id, attempt_id,
        ))
        .await?;
    }
    Ok(())
}

async fn logout_tailscale_core(
    state: &AppRuntime,
    server_id: String,
    keep_attempt_id: Option<String>,
    expected_revision: Option<u64>,
    expected_generation: Option<u64>,
) -> Result<ApiResponse<Value>, ()> {
    let generation = state.proxy().core_generation();
    if expected_generation.is_some_and(|expected| expected != generation) {
        return Ok(ApiResponse::err_with_code(
            "The main connection changed.",
            "TAILSCALE_LOGOUT_STOP_CHANGED",
        ));
    }
    let config = state.config();
    let saved = match config.with_current(|saved| {
        expected_revision
            .is_none_or(|revision| revision == config.saved_revision())
            .then(|| saved.clone())
    }) {
        Ok(Some(saved)) => saved,
        _ => {
            return Ok(ApiResponse::err_with_code(
                "Cannot confirm the saved Tailscale node.",
                "TAILSCALE_LOGOUT_FAILED",
            ))
        }
    };
    #[cfg(target_os = "ios")]
    {
        if keep_attempt_id.is_some() {
            return Ok(ApiResponse::err_with_code(
                "A standalone iOS logout cannot consume another login request",
                "TAILSCALE_LOGOUT_FAILED",
            ));
        }
        let id_valid = saved
            .get("servers")
            .and_then(Value::as_array)
            .is_some_and(|nodes| {
                nodes
                    .iter()
                    .filter(|node| {
                        node.get("id").and_then(Value::as_str) == Some(&server_id)
                            && node.get("protocol").and_then(Value::as_str) == Some("tailscale")
                    })
                    .count()
                    == 1
            });
        if !id_valid {
            return Ok(ApiResponse::err_with_code(
                "Invalid Tailscale node",
                "TAILSCALE_LOGOUT_INVALID_SERVER_ID",
            ));
        }
        Ok(
            match state
                .mesh()
                .logout_tailscale_with_normal_main(&server_id, &state.proxy, &saved, generation)
                .await
            {
                Ok(()) => ApiResponse::ok(json!({ "runningNeedsRestart": false })),
                Err((reason, code)) => ApiResponse::err_with_code(reason, code),
            },
        )
    }
    #[cfg(not(target_os = "ios"))]
    {
        match state
            .mesh()
            .logout_tailscale_with_credentials(
                &server_id,
                &state.proxy,
                &saved,
                generation,
                keep_attempt_id.as_deref(),
            )
            .await
        {
            Ok(true) => {}
            Ok(false) => {
                log::info!(
                    "Tailscale 登出被拒：主连接正持有节点 {server_id:?}（TAILSCALE_LOGOUT_MAIN_CORE）"
                );
                return Ok(ApiResponse::err_with_code(
                    "Stop the main connection before signing this node out",
                    "TAILSCALE_LOGOUT_MAIN_CORE",
                ));
            }
            Err(error) => {
                return Ok(ApiResponse::err_with_code(
                    "Cannot clear Tailscale state",
                    tailscale_logout_error_code(error.kind()),
                ));
            }
        }
        // Compatibility response field: a running owner is rejected above, so success never needs restart.
        Ok(ApiResponse::ok(json!({ "runningNeedsRestart": false })))
    }
}
/// The renderer shows a specific message for each code; the error text never reaches it.
#[cfg(any(not(target_os = "ios"), test))]
fn tailscale_logout_error_code(kind: std::io::ErrorKind) -> &'static str {
    match kind {
        std::io::ErrorKind::InvalidInput => "TAILSCALE_LOGOUT_INVALID_SERVER_ID",
        // A login core left by an earlier run still writes this node's state.
        std::io::ErrorKind::ResourceBusy => "TAILSCALE_LOGOUT_STALE_LOGIN_CORE",
        _ => "TAILSCALE_LOGOUT_FAILED",
    }
}

/// Physical existence and evidence of a cached session have different meanings.
/// Neither grants authority to skip an owned stop or proves a live connection.
fn tailscale_state_exists_at(
    path: &std::path::Path,
    cached_session_only: bool,
) -> std::io::Result<bool> {
    if !cached_session_only {
        return match std::fs::metadata(path) {
            Ok(metadata) => Ok(metadata.is_dir()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
            Err(error) => Err(error),
        };
    }
    let Some(bytes) = read_tailscale_state_file(path)? else {
        return Ok(false);
    };
    polaris_mesh::tailscale_state::cached_session_exists_for_presentation(&bytes)
        .map_err(|error| std::io::Error::new(std::io::ErrorKind::InvalidData, error))
}

fn provisional_tailscale_state_allows_discard(
    path: &std::path::Path,
    state_required: bool,
) -> bool {
    if !state_required {
        // A directory that appeared despite no confirmed child dispatch has unknown ownership.
        return std::fs::symlink_metadata(path)
            .is_err_and(|error| error.kind() == std::io::ErrorKind::NotFound);
    }
    read_tailscale_state_file(path).is_ok_and(|bytes| {
        bytes.is_some_and(|bytes| polaris_mesh::tailscale_state::is_prelogin_state(&bytes))
    })
}

fn read_tailscale_state_file(path: &std::path::Path) -> std::io::Result<Option<Vec<u8>>> {
    use std::io::Read;
    const MAX_STATE_BYTES: u64 = 4 * 1024 * 1024;
    let unknown = || {
        std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "Cannot verify Tailscale state",
        )
    };
    let directory = match std::fs::symlink_metadata(path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    if !directory.is_dir() || directory.file_type().is_symlink() {
        return Err(unknown());
    }
    let state_root = path.parent().ok_or_else(unknown)?;
    let config_root = state_root.parent().ok_or_else(unknown)?.canonicalize()?;
    let state_root = state_root.canonicalize()?;
    let target = path.canonicalize()?;
    if !state_root.starts_with(&config_root)
        || !target.starts_with(&state_root)
        || target == state_root
    {
        return Err(unknown());
    }
    let file_path = path.join("tailscaled.state");
    let metadata = match std::fs::symlink_metadata(&file_path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    if !metadata.is_file() || metadata.file_type().is_symlink() || metadata.len() > MAX_STATE_BYTES
    {
        return Err(unknown());
    }
    let file = std::fs::File::open(file_path)?;
    let metadata = file.metadata()?;
    if !metadata.is_file() || metadata.len() > MAX_STATE_BYTES {
        return Err(unknown());
    }
    let mut bytes = Vec::new();
    file.take(MAX_STATE_BYTES + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_STATE_BYTES {
        return Err(unknown());
    }
    Ok(Some(bytes))
}

/// ISO8601 当前时间（上游 `new Date().toISOString()`）。
fn current_iso() -> String {
    // 复用 stats-engine 的 created_at_to_rfc3339（无 chrono/time 依赖的 civil 算法）；旧实现把整个 epoch 秒
    // 塞进秒字段产出非法 ISO（前端 Invalid Date），改为真 epoch-millis→RFC3339。时钟异常 → 空串，不 panic。
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .ok()
        .and_then(|d| i64::try_from(d.as_millis()).ok())
        .and_then(polaris_stats_engine::created_at_to_rfc3339)
        .unwrap_or_default()
}

/// UUID v4 生成（无 uuid crate 依赖时用伪随机占位——满足 id 唯一性语义）。
fn new_uuid() -> String {
    use std::time::{SystemTime, UNIX_EPOCH};
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    format!("pol-{nanos:032x}")
}

#[cfg(test)]
mod tests;
