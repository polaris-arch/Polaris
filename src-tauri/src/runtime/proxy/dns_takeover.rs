//! C7 系统 DNS 接管 owner：接管/还原/热插拔重灌的同步核与 async 包装、OS DNS 缓存刷新、
//! `takeoverSystemDns` 用户开关的三态读取。
//!
//! 底层操作（mac `networksetup`/`scutil`、Linux helper→`resolvectl`、Windows no-op）由
//! system-integration/helper 承担；本模块是**接线**层（L1，只依赖 façade 定义与 `set_nonfatal_error`）。

use std::sync::Arc;

use super::runtime_config::host_effects::{
    HostEffectExecution, HostEffectKind, HostEffectOutcome, HostEffectPlan, HostEffectPreview,
    HostEffectReceipt, HostEffectResult, HostEffectStrategy,
};
use super::runtime_config::{RuntimeApplyReason, RuntimeApplyResult};
use polaris_config_engine::user_config::{app_config::UserConfig, ProxyModeType};
use polaris_helper_proto::Platform;
use polaris_system_integration::dns_ops::PreparedDnsEffect;
use polaris_system_integration::error::SystemIntegrationError;
use polaris_system_integration::linux_resolved::PreparedLinuxDnsEffect;
use polaris_system_integration::proxy_ops::{
    PreparedProxyEffect, TakeoverOutcome, TakeoverReceipt,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::{code, ProxyRuntime};

pub(super) const HOST_OWNERSHIP_CHANGED: &str = "HOST_OWNERSHIP_CHANGED";

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct RuntimeHostRecipe {
    generation: u64,
    intent: u64,
    desired_digest: String,
    physical: Value,
    dns: Option<PreparedDnsEffect>,
    linux_dns: Option<PreparedLinuxDnsEffect>,
    proxy: Option<PreparedProxyEffect>,
    proxy_port: Option<u16>,
}

pub(super) fn runtime_dns_plan_prior_owner(plan: &HostEffectPlan) -> Option<String> {
    let recipe: RuntimeHostRecipe = serde_json::from_value(plan.recipe.clone()).ok()?;
    recipe
        .dns
        .as_ref()
        .and_then(PreparedDnsEffect::prior_marker_operation_id)
        .or_else(|| {
            recipe
                .linux_dns
                .as_ref()
                .and_then(PreparedLinuxDnsEffect::prior_marker_operation_id)
        })
}

fn host_digest(value: &Value) -> String {
    polaris_updater::sha256_hex(value.to_string().as_bytes())
}

fn host_plan_digest(plan: &HostEffectPlan) -> String {
    host_digest(&serde_json::json!({
        "hostEpoch": plan.host_epoch, "strategy": plan.strategy,
        "physicalFactsDigest": plan.physical_facts_digest,
        "effects": plan.effects, "recipe": plan.recipe,
    }))
}

fn host_rejection(code: &'static str, path: &str) -> RuntimeApplyResult {
    let mut result = RuntimeApplyResult::status("restartRequired");
    result.reasons.push(RuntimeApplyReason {
        code,
        path: path.to_owned(),
    });
    result
}

fn host_prepare_error(
    error: SystemIntegrationError,
    code: &'static str,
    path: &str,
) -> RuntimeApplyResult {
    match error {
        SystemIntegrationError::DnsOwnershipChanged
        | SystemIntegrationError::ProxyOwnershipChanged => {
            let mut result = RuntimeApplyResult::status("conflict");
            result.reasons.push(RuntimeApplyReason {
                code: HOST_OWNERSHIP_CHANGED,
                path: path.to_owned(),
            });
            result
        }
        _ => host_rejection(code, path),
    }
}

fn host_physical_facts(
    deps: &polaris_config_engine::builder::GenerateConfigDeps,
    generation: u64,
) -> Value {
    // Captured before TUN. Do not launder the desired takeover flag into an OS fact.
    serde_json::json!({
        "generation": generation, "platform": deps.platform,
        "lanResolver": deps.lan_resolver_for_dns, "ownLanCidrs": deps.own_lan_cidrs,
    })
}

pub(super) fn merge_runtime_host_projection(
    running: &Value,
    accepted_host: Option<&Value>,
) -> Value {
    let mut merged = running.clone();
    let (Some(target), Some(host)) = (
        merged.as_object_mut(),
        accepted_host.and_then(Value::as_object),
    ) else {
        return merged;
    };
    for key in [
        "proxyModeType",
        "mixedPort",
        "httpPort",
        "bypassLAN",
        "bypassLANList",
    ] {
        match host.get(key) {
            Some(value) => {
                target.insert(key.into(), value.clone());
            }
            None => {
                target.remove(key);
            }
        }
    }
    let takeover = host
        .get("dnsConfig")
        .and_then(|dns| dns.get("takeoverSystemDns"));
    if let Some(value) = takeover {
        let dns = target
            .entry("dnsConfig")
            .or_insert_with(|| serde_json::json!({}));
        if !dns.is_object() {
            *dns = serde_json::json!({});
        }
        dns.as_object_mut()
            .expect("DNS object created above")
            .insert("takeoverSystemDns".into(), value.clone());
    } else if let Some(dns) = target.get_mut("dnsConfig").and_then(Value::as_object_mut) {
        dns.remove("takeoverSystemDns");
    }
    merged
}

pub(super) fn host_result(
    preview: HostEffectPreview,
    expected_operation: &str,
    receipt: TakeoverReceipt,
) -> HostEffectResult {
    if receipt.operation_id != expected_operation
        || receipt.outcome == TakeoverOutcome::Applied
            && receipt.marker_id.as_deref().is_none_or(str::is_empty)
    {
        return HostEffectResult {
            preview,
            outcome: HostEffectOutcome::Unknown,
            receipt_id: None,
            cleanup_pending: true,
            retryable: false,
            reason_code: Some("HOST_RECEIPT_OWNER_MISMATCH".into()),
        };
    }
    if let Some(reason) = &receipt.reason {
        log::warn!(
            "host effect {} {:?} {:?}: {reason}",
            receipt.operation_id,
            preview.kind,
            receipt.outcome
        );
    }
    let outcome = match receipt.outcome {
        TakeoverOutcome::Unchanged => HostEffectOutcome::Unchanged,
        TakeoverOutcome::Applied => HostEffectOutcome::Applied,
        TakeoverOutcome::FailedUnchanged => HostEffectOutcome::FailedUnchanged,
        TakeoverOutcome::FailedRestored => HostEffectOutcome::FailedRestored,
        TakeoverOutcome::RecoveryPending => HostEffectOutcome::RecoveryPending,
        TakeoverOutcome::Unknown => HostEffectOutcome::Unknown,
        TakeoverOutcome::Superseded => HostEffectOutcome::Superseded,
        TakeoverOutcome::Unsupported => HostEffectOutcome::Unsupported,
    };
    HostEffectResult {
        preview,
        outcome,
        receipt_id: receipt
            .marker_id
            .map(|marker| format!("{}:{marker}", receipt.operation_id)),
        cleanup_pending: receipt.cleanup_pending,
        retryable: matches!(
            receipt.outcome,
            TakeoverOutcome::FailedUnchanged | TakeoverOutcome::FailedRestored
        ),
        reason_code: receipt.reason.map(|_| {
            match receipt.outcome {
                TakeoverOutcome::RecoveryPending => "HOST_RECOVERY_PENDING",
                TakeoverOutcome::Unknown => "HOST_WORKER_UNCONFIRMED",
                TakeoverOutcome::Superseded => "HOST_EXECUTION_SUPERSEDED",
                TakeoverOutcome::Unsupported => "HOST_EFFECT_UNSUPPORTED",
                _ => "HOST_EFFECT_FAILED",
            }
            .to_owned()
        }),
    }
}

fn host_leaf_failure(
    execution_id: &str,
    outcome: TakeoverOutcome,
    reason: &str,
) -> TakeoverReceipt {
    TakeoverReceipt {
        operation_id: execution_id.to_owned(),
        outcome,
        marker_id: None,
        cleanup_pending: matches!(
            outcome,
            TakeoverOutcome::Unknown | TakeoverOutcome::RecoveryPending
        ),
        reason: Some(reason.to_owned()),
    }
}

pub(super) fn confirm_mac_dns_restore(
    restored: Result<bool, SystemIntegrationError>,
    retired: bool,
) -> Result<(), String> {
    match restored {
        Ok(_) if retired => Ok(()),
        // Legacy records may lack the stable ID needed to separate the scope.
        // The controller verifies and retains their unavailable recovery record.
        Err(SystemIntegrationError::NetworkServiceUnavailable(_)) => Ok(()),
        Err(error) => Err(format!("DNS restoration unconfirmed: {error}")),
        Ok(_) => Err("DNS restoration marker retirement unconfirmed".into()),
    }
}

#[cfg(test)]
pub(crate) type TestDnsRestore = Arc<dyn Fn() -> Result<(), String> + Send + Sync>;

#[cfg(any(target_os = "macos", test))]
pub(super) async fn watch_deferred_dns_source<F>(
    mut lines: tokio::io::Lines<impl tokio::io::AsyncBufRead + Unpin>,
    mut reconcile: impl FnMut() -> F,
) -> std::io::Result<()>
where
    F: std::future::Future<Output = bool>,
{
    use super::network_monitor::NETWORK_WATCHER_DEBOUNCE_MS;
    use polaris_system_integration::dns_route_events::is_dns_reconcile_trigger_line;
    use std::time::Duration;
    use tokio::time::{sleep_until, Instant};

    // Subscribe before reading so reconciliation also catches a return while
    // the previous route monitor was down.
    if !reconcile().await {
        return Ok(());
    }
    let debounce = Duration::from_millis(NETWORK_WATCHER_DEBOUNCE_MS);
    let follow_ups = [debounce, 2 * debounce];
    let mut deadline = None;
    let mut follow_up = 0;
    let mut source_error = None;
    loop {
        if deadline.is_none() {
            if let Some(error) = source_error.take() {
                return Err(error);
            }
        }
        tokio::select! {
            line = lines.next_line(), if source_error.is_none() => match line {
                Ok(Some(line)) if is_dns_reconcile_trigger_line(&line) => {
                    deadline.get_or_insert_with(|| Instant::now() + debounce);
                    follow_up = 0;
                }
                Ok(Some(_)) => {}
                // Drain the pending checks even after EOF.
                Ok(None) => source_error = Some(std::io::ErrorKind::UnexpectedEof.into()),
                Err(error) => source_error = Some(error),
            },
            () = async {
                match deadline {
                    Some(at) => sleep_until(at).await,
                    None => std::future::pending().await,
                }
            } => {
                if !reconcile().await {
                    return Ok(());
                }
                // Service publication can lag the route event. Recheck over
                // a short window, then wait for another event.
                deadline = follow_ups.get(follow_up).map(|delay| Instant::now() + *delay);
                follow_up += 1;
            }
        }
    }
}

impl ProxyRuntime {
    /// Only captures controller snapshots. No DNS/proxy mutation and no fresh
    /// physical route/resolver probe through the currently active TUN.
    pub(super) fn prepare_runtime_host_effects(
        &self,
        desired: &Value,
        running: &Value,
        generation: u64,
        intent: u64,
        core_changes: bool,
    ) -> Result<HostEffectPlan, Box<RuntimeApplyResult>> {
        if !self.selector_operation_is_current(generation, intent) {
            return Err(Box::new(RuntimeApplyResult::status("conflict")));
        }
        let platform = self.helper.platform();
        let accepted_host = self.runtime_accepted_host_config(generation);
        let mut old_host = merge_runtime_host_projection(running, accepted_host.as_ref());
        if let Some(active) = self.runtime_host_dns_physical_active(generation) {
            if let Some(object) = old_host.as_object_mut() {
                let dns = object
                    .entry("dnsConfig")
                    .or_insert_with(|| serde_json::json!({}));
                if let Some(fields) = dns.as_object_mut() {
                    fields.insert("takeoverSystemDns".into(), Value::Bool(active));
                }
            }
        }
        let before: UserConfig = serde_json::from_value(old_host.clone())
            .map_err(|_| RuntimeApplyResult::status("rejected"))?;
        let after: UserConfig = serde_json::from_value(desired.clone())
            .map_err(|_| RuntimeApplyResult::status("rejected"))?;
        let old_request = super::system_takeover::runtime_system_proxy_request(&before, platform);
        let new_request = super::system_takeover::runtime_system_proxy_request(&after, platform);
        let proxy_changed = old_request != new_request;
        let dns_changed = host_dns_takeover_changed(platform, &old_host, desired)
            || self.runtime_dns_effect_retry_required(generation, intent);
        let host_epoch = self.system_proxy.host_epoch();
        if host_epoch & 1 != 0 {
            return Err(Box::new(RuntimeApplyResult::status("conflict")));
        }
        let strategy = if core_changes {
            HostEffectStrategy::AfterCoreCommit
        } else {
            HostEffectStrategy::HostOnly
        };
        let mut effects = Vec::new();
        let mut recipe = RuntimeHostRecipe {
            generation,
            intent,
            desired_digest: host_digest(desired),
            physical: Value::Null,
            dns: None,
            linux_dns: None,
            proxy: None,
            proxy_port: None,
        };
        if dns_changed || proxy_changed {
            let deps = self.runtime_accepted_host_deps(generation).ok_or_else(|| {
                host_rejection("HOST_PHYSICAL_BASELINE_UNAVAILABLE", "runtime.hostEffects")
            })?;
            recipe.physical = host_physical_facts(&deps, generation);
            if before.proxy_mode_type.effective_on(platform).is_tun()
                != after.proxy_mode_type.effective_on(platform).is_tun()
            {
                return Err(Box::new(host_rejection(
                    "HOST_CARRIER_TRANSITION_REQUIRES_RESTART",
                    "proxyModeType",
                )));
            }
        }
        if dns_changed {
            let target_active = after.proxy_mode_type.effective_on(platform).is_tun()
                && dns_takeover_enabled(desired) != Some(false);
            if platform == Platform::Linux {
                let prepared = self
                    .linux_resolved_controller
                    .lock()
                    .map_err(|_| RuntimeApplyResult::status("unconfirmed"))?
                    .prepare_effect(target_active)
                    .map_err(|error| {
                        host_prepare_error(
                            error,
                            "LINUX_DNS_EXACT_CAPTURE_UNAVAILABLE",
                            "dnsConfig.takeoverSystemDns",
                        )
                    })?;
                effects.push(HostEffectPreview {
                    kind: HostEffectKind::Dns,
                    scope_digest: host_digest(&serde_json::json!({"kind":"linuxDns","marker":prepared.scope(),
                        "birth":prepared.before().target().map(|target| (target.pid.get(), target.birth.to_wire())),
                        "link":prepared.before().link})),
                    before_digest: host_digest(&prepared.before_facts()),
                    target_digest: host_digest(&prepared.target_facts()),
                });
                recipe.linux_dns = Some(prepared);
            } else if platform == Platform::Mac {
                let physical_lan_resolver = self
                    .runtime_accepted_host_deps(generation)
                    .and_then(|deps| deps.lan_resolver_for_dns);
                let prepared = self
                    .dns_controller
                    .lock()
                    .map_err(|_| RuntimeApplyResult::status("unconfirmed"))?
                    .prepare_effect(target_active)
                    .map_err(|error| {
                        host_prepare_error(
                            error,
                            "HOST_DNS_EXACT_CAPTURE_UNAVAILABLE",
                            "dnsConfig.takeoverSystemDns",
                        )
                    })?
                    .with_physical_lan_resolver(physical_lan_resolver);
                effects.push(HostEffectPreview {
                kind: HostEffectKind::Dns,
                scope_digest: host_digest(&serde_json::json!({"kind":"dns","marker":prepared.scope(),"services":prepared.before().keys().collect::<Vec<_>>()})),
                before_digest: host_digest(&serde_json::to_value(prepared.before()).map_err(|_| RuntimeApplyResult::status("rejected"))?),
                target_digest: host_digest(&serde_json::to_value(prepared.target()).map_err(|_| RuntimeApplyResult::status("rejected"))?),
            });
                recipe.dns = Some(prepared);
            } else {
                return Err(Box::new(host_rejection(
                    "HOST_DNS_TAKEOVER_UNSUPPORTED",
                    "dnsConfig.takeoverSystemDns",
                )));
            }
        }
        if proxy_changed {
            let prepared = self
                .system_proxy
                .prepare_host_effect(new_request.as_ref())
                .map_err(|error| {
                    host_prepare_error(error, "HOST_PROXY_EXACT_CAPTURE_UNAVAILABLE", "systemProxy")
                })?;
            if let Some(request) = &new_request {
                recipe.proxy_port = Some(request.http_port);
                // core_changes was established by the real Plan. A different
                // accepted host pointer can be retrying an already-current Core
                // listener; that HostOnly retry must not fabricate another Apply.
            }
            effects.push(HostEffectPreview {
                kind: HostEffectKind::SystemProxy,
                scope_digest: host_digest(&serde_json::json!({"kind":"systemProxy","marker":prepared.scope(),"before":prepared.before()})),
                before_digest: host_digest(&serde_json::to_value(prepared.before()).map_err(|_| RuntimeApplyResult::status("rejected"))?),
                target_digest: host_digest(&serde_json::to_value(prepared.target()).map_err(|_| RuntimeApplyResult::status("rejected"))?),
            });
            recipe.proxy = Some(prepared);
        }
        let physical_facts_digest = host_digest(&recipe.physical);
        let mut plan = HostEffectPlan {
            effect_digest: String::new(),
            physical_facts_digest,
            host_epoch,
            effects,
            strategy,
            recipe: serde_json::to_value(recipe)
                .map_err(|_| RuntimeApplyResult::status("rejected"))?,
        };
        plan.effect_digest = host_plan_digest(&plan);
        if !self.runtime_host_facts_match(&plan) {
            return Err(Box::new(RuntimeApplyResult::status("conflict")));
        }
        Ok(plan)
    }

    pub(super) fn runtime_host_facts_match(&self, plan: &HostEffectPlan) -> bool {
        if host_plan_digest(plan) != plan.effect_digest
            || self.system_proxy.host_epoch() != plan.host_epoch
            || plan.host_epoch & 1 != 0
        {
            return false;
        }
        let Ok(recipe) = serde_json::from_value::<RuntimeHostRecipe>(plan.recipe.clone()) else {
            return false;
        };
        if !self.selector_operation_is_current(recipe.generation, recipe.intent) {
            return false;
        }
        if !plan.effects.is_empty() {
            let Some(deps) = self.runtime_accepted_host_deps(recipe.generation) else {
                return false;
            };
            if host_physical_facts(&deps, recipe.generation) != recipe.physical
                || host_digest(&recipe.physical) != plan.physical_facts_digest
            {
                return false;
            }
        }
        if let Some(prepared) = &recipe.dns {
            if !self
                .dns_controller
                .lock()
                .is_ok_and(|controller| controller.effect_facts_match(prepared).unwrap_or(false))
            {
                return false;
            }
        }
        if let Some(prepared) = &recipe.linux_dns {
            if !self
                .linux_resolved_controller
                .lock()
                .is_ok_and(|controller| controller.effect_facts_match(prepared).unwrap_or(false))
            {
                return false;
            }
        }
        recipe.proxy.as_ref().is_none_or(|prepared| {
            self.system_proxy
                .host_effect_facts_match(prepared, plan.host_epoch)
        })
    }

    /// The detached task owns Arc/runtime, execution and blocking lease. Dropping
    /// an IPC waiter cannot cancel queued/running host mutation. Stop/restore uses
    /// these same controller mutexes; revocation retains custody and does not claim a join.
    pub(super) fn spawn_runtime_host_effects(self: &Arc<Self>, execution: HostEffectExecution) {
        let runtime = self.clone();
        tokio::spawn(async move {
            let worker_runtime = runtime.clone();
            let worker_execution = execution.clone();
            let lease = runtime.config.retain_active_legacy_start_lease();
            let result = tokio::task::spawn_blocking(move || {
                let _lease = lease;
                worker_runtime.execute_runtime_host_effects(&worker_execution)
            })
            .await;
            let receipt = match result {
                Ok(receipt) => receipt,
                Err(_) => HostEffectReceipt {
                    effect_digest: execution.plan.effect_digest.clone(),
                    physical_facts_digest: execution.plan.physical_facts_digest.clone(),
                    host_epoch: execution.plan.host_epoch,
                    effects: execution
                        .plan
                        .effects
                        .iter()
                        .cloned()
                        .map(|preview| {
                            host_result(
                                preview,
                                &execution.execution_id,
                                host_leaf_failure(
                                    &execution.execution_id,
                                    TakeoverOutcome::Unknown,
                                    "host worker failed",
                                ),
                            )
                        })
                        .collect(),
                },
            };
            runtime.record_runtime_host_effect_result(&execution, receipt);
        });
    }

    fn execute_runtime_mac_dns_effect(
        &self,
        execution: &HostEffectExecution,
        prepared: &PreparedDnsEffect,
    ) -> TakeoverReceipt {
        let mut after_restore = false;
        if prepared.needs_prior_restore() {
            let (owner, restored) = match self.dns_controller.lock() {
                Ok(mut controller)
                    if self.runtime_host_execution_is_current(execution)
                        && controller.effect_facts_match(prepared).unwrap_or(false) =>
                {
                    let owner = controller.exact_marker_operation_id();
                    controller.restore_dns();
                    (owner, !controller.has_active_marker())
                }
                _ => {
                    return host_leaf_failure(
                        &execution.execution_id,
                        TakeoverOutcome::Superseded,
                        "prior DNS cleanup scope changed",
                    )
                }
            };
            if let Some(owner) = &owner {
                self.record_runtime_dns_restore_result(owner, restored);
            }
            if !restored {
                let mut result = host_leaf_failure(
                    &execution.execution_id,
                    TakeoverOutcome::RecoveryPending,
                    "prior DNS owner restoration is unconfirmed",
                );
                result.marker_id = owner;
                return result;
            }
            after_restore = true;
        }
        match self.dns_controller.lock() {
            Ok(mut controller) if self.runtime_host_execution_is_current(execution) => {
                let next;
                let prepared = if after_restore {
                    next = match controller.prepare_after_restore(prepared) {
                        Ok(next) => next,
                        Err(_) => {
                            return host_leaf_failure(
                                &execution.execution_id,
                                TakeoverOutcome::FailedRestored,
                                "DNS scope changed after confirmed prior-owner restoration",
                            )
                        }
                    };
                    &next
                } else {
                    prepared
                };
                let mut result = controller.apply_effect(prepared, &execution.execution_id);
                if result.cleanup_pending {
                    result.marker_id = controller.exact_marker_operation_id();
                }
                if after_restore
                    && matches!(
                        result.outcome,
                        TakeoverOutcome::Superseded | TakeoverOutcome::FailedUnchanged
                    )
                {
                    result.outcome = TakeoverOutcome::FailedRestored;
                }
                result
            }
            _ => host_leaf_failure(
                &execution.execution_id,
                if after_restore {
                    TakeoverOutcome::FailedRestored
                } else {
                    TakeoverOutcome::Superseded
                },
                "DNS owner superseded",
            ),
        }
    }

    fn execute_runtime_linux_dns_effect(
        &self,
        execution: &HostEffectExecution,
        prepared: &PreparedLinuxDnsEffect,
    ) -> TakeoverReceipt {
        let mut after_restore = false;
        if prepared.needs_prior_restore() {
            let (owner, restored) = match self.linux_resolved_controller.lock() {
                Ok(mut controller)
                    if self.runtime_host_execution_is_current(execution)
                        && controller.effect_facts_match(prepared).unwrap_or(false) =>
                {
                    let owner = controller.exact_marker_operation_id();
                    let result = controller.restore_with_change();
                    (owner, result.is_ok() && !controller.has_marker())
                }
                _ => {
                    return host_leaf_failure(
                        &execution.execution_id,
                        TakeoverOutcome::Superseded,
                        "prior Linux DNS cleanup scope changed",
                    )
                }
            };
            if let Some(owner) = &owner {
                self.record_runtime_dns_restore_result(owner, restored);
            }
            if !restored {
                let mut result = host_leaf_failure(
                    &execution.execution_id,
                    TakeoverOutcome::RecoveryPending,
                    "prior Linux DNS restoration is unconfirmed",
                );
                result.marker_id = owner;
                return result;
            }
            after_restore = true;
        }
        match self.linux_resolved_controller.lock() {
            Ok(mut controller) if self.runtime_host_execution_is_current(execution) => {
                let next;
                let prepared = if after_restore {
                    next =
                        match controller.prepare_after_restore(prepared) {
                            Ok(next) => next,
                            Err(_) => return host_leaf_failure(
                                &execution.execution_id,
                                TakeoverOutcome::FailedRestored,
                                "Linux DNS birth/link/baseline changed after confirmed restoration",
                            ),
                        };
                    &next
                } else {
                    prepared
                };
                let mut result = controller.apply_effect(prepared, &execution.execution_id);
                if result.cleanup_pending {
                    result.marker_id = controller.exact_marker_operation_id();
                }
                if after_restore
                    && matches!(
                        result.outcome,
                        TakeoverOutcome::Superseded | TakeoverOutcome::FailedUnchanged
                    )
                {
                    result.outcome = TakeoverOutcome::FailedRestored;
                }
                result
            }
            _ => host_leaf_failure(
                &execution.execution_id,
                if after_restore {
                    TakeoverOutcome::FailedRestored
                } else {
                    TakeoverOutcome::Superseded
                },
                "Linux DNS owner superseded",
            ),
        }
    }

    fn execute_runtime_host_effects(&self, execution: &HostEffectExecution) -> HostEffectReceipt {
        let mut receipt = HostEffectReceipt {
            effect_digest: execution.plan.effect_digest.clone(),
            physical_facts_digest: execution.plan.physical_facts_digest.clone(),
            host_epoch: execution.plan.host_epoch,
            effects: Vec::new(),
        };
        let recipe =
            serde_json::from_value::<RuntimeHostRecipe>(execution.plan.recipe.clone()).ok();
        let valid = recipe.as_ref().is_some_and(|recipe| {
            recipe.generation == execution.generation
                && recipe.intent == execution.intent
                && recipe.desired_digest == host_digest(&execution.desired)
        }) && self.runtime_host_execution_is_current(execution)
            && self.runtime_host_facts_match(&execution.plan);
        for preview in &execution.plan.effects {
            let mut result = host_leaf_failure(
                &execution.execution_id,
                TakeoverOutcome::Superseded,
                "host recipe superseded",
            );
            if valid && self.runtime_host_execution_is_current(execution) {
                if let Some(recipe) = &recipe {
                    match preview.kind {
                        HostEffectKind::Dns => {
                            if let Some(prepared) = &recipe.linux_dns {
                                result = self.execute_runtime_linux_dns_effect(execution, prepared);
                            } else if let Some(prepared) = &recipe.dns {
                                result = self.execute_runtime_mac_dns_effect(execution, prepared);
                            }
                        }
                        HostEffectKind::SystemProxy => {
                            if let Some(prepared) = &recipe.proxy {
                                let target_ready = recipe.proxy_port.is_none_or(|port| {
                                    self.runtime_host_listener_ready(execution, port)
                                });
                                if target_ready {
                                    result = self.system_proxy.apply_host_effect_when(
                                        prepared,
                                        &execution.execution_id,
                                        execution.plan.host_epoch,
                                        || {
                                            self.runtime_host_execution_is_current(execution)
                                                && recipe.proxy_port.is_none_or(|port| {
                                                    self.runtime_host_listener_ready(
                                                        execution, port,
                                                    )
                                                })
                                        },
                                    );
                                } else {
                                    result = host_leaf_failure(
                                        &execution.execution_id,
                                        TakeoverOutcome::FailedUnchanged,
                                        "committed listener not confirmed ready",
                                    );
                                }
                            }
                        }
                    }
                }
            }
            receipt.effects.push(host_result(
                preview.clone(),
                &execution.execution_id,
                result,
            ));
        }
        receipt
    }

    // ── C7 系统 DNS 接管/还原/刷缓存（装配 + 命令收口 + 生命周期接线）─────────────────────────
    //
    // 底层操作（mac `networksetup`/`scutil`、Linux helper→`resolvectl`、Windows no-op）由
    // system-integration/helper 承担。本层是**接线**：控制器装配 + 命令/生命周期收口。

    /// 尝试接管系统 DNS 并提交回执。若调用方会在清理后报告启动失败，此处只记录诊断。
    pub(crate) fn set_system_dns_locked(&self, failure_rejects_start: bool) -> bool {
        let generation = self.gate.generation();
        let intent = self.selector_reconcile.intent_generation();
        let operation_id = format!("dns-startup:{}", uuid::Uuid::new_v4());
        if !self.begin_runtime_cold_dns(generation, intent, &operation_id) {
            return false;
        }
        // Only this pre-TUN captured resolver fact is reused; the startup target
        // takeover bit is never accepted as H.
        let physical_lan_resolver = self
            .runtime_accepted_host_deps(generation)
            .and_then(|deps| deps.lan_resolver_for_dns);
        let receipt = match self.helper.platform() {
            Platform::Linux => {
                let prepared = self
                    .linux_resolved_controller
                    .lock()
                    .map_err(|_| "Linux DNS controller poisoned".to_string())
                    .and_then(|controller| {
                        controller
                            .prepare_effect(true)
                            .map_err(|error| error.to_string())
                    });
                match prepared {
                    Ok(prepared)
                        if self.bind_runtime_cold_dns_marker(
                            &operation_id,
                            prepared.prior_marker_operation_id(),
                        ) =>
                    'cold: {
                        let after_restore = prepared.needs_prior_restore();
                        if after_restore {
                            let (owner, restored) = match self.linux_resolved_controller.lock() {
                                Ok(mut controller)
                                    if self.selector_operation_is_current(generation, intent)
                                        && controller
                                            .effect_facts_match(&prepared)
                                            .unwrap_or(false) =>
                                {
                                    let owner = prepared.prior_marker_operation_id();
                                    let restored = controller.restore().is_ok()
                                        && controller
                                            .read_marker_checked()
                                            .is_ok_and(|marker| marker.is_none());
                                    (owner, restored)
                                }
                                _ => {
                                    let mut pending = host_leaf_failure(
                                        &operation_id,
                                        TakeoverOutcome::RecoveryPending,
                                        "cold Linux DNS prior cleanup scope changed",
                                    );
                                    pending.marker_id = prepared.prior_marker_operation_id();
                                    break 'cold pending;
                                }
                            };
                            // Controller mutation locks are released before the
                            // App owner ledger observes exact prior restoration.
                            if let Some(owner) = &owner {
                                self.record_runtime_dns_restore_result(owner, restored);
                            }
                            if !restored {
                                let mut pending = host_leaf_failure(
                                    &operation_id,
                                    TakeoverOutcome::RecoveryPending,
                                    "cold Linux DNS prior restoration is unconfirmed",
                                );
                                pending.marker_id = owner;
                                break 'cold pending;
                            }
                            if !self.bind_runtime_cold_dns_marker(&operation_id, None) {
                                break 'cold host_leaf_failure(
                                    &operation_id,
                                    TakeoverOutcome::FailedRestored,
                                    "cold Linux DNS replacement reservation retired after restoration",
                                );
                            }
                        }
                        match self.linux_resolved_controller.lock() {
                            Ok(mut controller)
                                if self.selector_operation_is_current(generation, intent) =>
                            {
                                let next;
                                let prepared = if after_restore {
                                    next = match controller.prepare_after_restore(&prepared) {
                                        Ok(next) => next,
                                        Err(_) => break 'cold host_leaf_failure(
                                            &operation_id,
                                            TakeoverOutcome::FailedRestored,
                                            "cold Linux DNS scope changed after confirmed restoration",
                                        ),
                                    };
                                    &next
                                } else {
                                    &prepared
                                };
                                let mut receipt = controller.apply_effect(prepared, &operation_id);
                                if after_restore
                                    && matches!(
                                        receipt.outcome,
                                        TakeoverOutcome::Superseded
                                            | TakeoverOutcome::FailedUnchanged
                                    )
                                {
                                    receipt.outcome = TakeoverOutcome::FailedRestored;
                                }
                                if receipt.outcome == TakeoverOutcome::Unchanged {
                                    receipt.marker_id = controller
                                        .checked_owned_receipt()
                                        .ok()
                                        .flatten()
                                        .and_then(|checked| checked.marker_id);
                                } else if receipt.cleanup_pending {
                                    receipt.marker_id = controller.exact_marker_operation_id();
                                }
                                receipt
                            }
                            _ => host_leaf_failure(
                                &operation_id,
                                if after_restore {
                                    TakeoverOutcome::FailedRestored
                                } else {
                                    TakeoverOutcome::Superseded
                                },
                                "cold Linux DNS owner changed before write",
                            ),
                        }
                    }
                    Ok(_) => host_leaf_failure(
                        &operation_id,
                        TakeoverOutcome::Superseded,
                        "cold Linux DNS reservation retired before write",
                    ),
                    Err(error) => {
                        host_leaf_failure(&operation_id, TakeoverOutcome::FailedUnchanged, &error)
                    }
                }
            }
            Platform::Mac => {
                let prepared = self
                    .dns_controller
                    .lock()
                    .map_err(|_| "DNS controller poisoned".to_string())
                    .and_then(|controller| {
                        controller
                            .prepare_effect(true)
                            .map(|prepared| {
                                prepared.with_physical_lan_resolver(physical_lan_resolver)
                            })
                            .map_err(|error| error.to_string())
                    });
                match prepared {
                    Ok(prepared)
                        if self.bind_runtime_cold_dns_marker(
                            &operation_id,
                            prepared.prior_marker_operation_id(),
                        ) =>
                    'cold: {
                        let after_restore = prepared.needs_prior_restore();
                        if after_restore {
                            let (owner, restored) = match self.dns_controller.lock() {
                                Ok(mut controller)
                                    if self.selector_operation_is_current(generation, intent)
                                        && controller
                                            .effect_facts_match(&prepared)
                                            .unwrap_or(false) =>
                                {
                                    let owner = prepared.prior_marker_operation_id();
                                    controller.restore_dns();
                                    let restored = !controller.has_active_marker();
                                    (owner, restored)
                                }
                                _ => {
                                    let mut pending = host_leaf_failure(
                                        &operation_id,
                                        TakeoverOutcome::RecoveryPending,
                                        "cold DNS prior cleanup scope changed",
                                    );
                                    pending.marker_id = prepared.prior_marker_operation_id();
                                    break 'cold pending;
                                }
                            };
                            // Controller mutation locks are released before the
                            // App owner ledger observes exact prior restoration.
                            if let Some(owner) = &owner {
                                self.record_runtime_dns_restore_result(owner, restored);
                            }
                            if !restored {
                                let mut pending = host_leaf_failure(
                                    &operation_id,
                                    TakeoverOutcome::RecoveryPending,
                                    "cold DNS prior restoration is unconfirmed",
                                );
                                pending.marker_id = owner;
                                break 'cold pending;
                            }
                            if !self.bind_runtime_cold_dns_marker(&operation_id, None) {
                                break 'cold host_leaf_failure(
                                    &operation_id,
                                    TakeoverOutcome::FailedRestored,
                                    "cold DNS replacement reservation retired after restoration",
                                );
                            }
                        }
                        match self.dns_controller.lock() {
                            Ok(mut controller)
                                if self.selector_operation_is_current(generation, intent) =>
                            {
                                let next;
                                let prepared = if after_restore {
                                    next = match controller.prepare_after_restore(&prepared) {
                                        Ok(next) => next,
                                        Err(_) => break 'cold host_leaf_failure(
                                            &operation_id,
                                            TakeoverOutcome::FailedRestored,
                                            "cold DNS scope changed after confirmed restoration",
                                        ),
                                    };
                                    &next
                                } else {
                                    &prepared
                                };
                                let mut receipt = controller.apply_effect(prepared, &operation_id);
                                if !receipt.cleanup_pending
                                    && matches!(
                                        receipt.outcome,
                                        TakeoverOutcome::Applied | TakeoverOutcome::Unchanged
                                    )
                                    && controller.has_deferred_dns_restore()
                                {
                                    // Close a return that happened between the old
                                    // watcher stopping and this run subscribing.
                                    if let Err(error) = controller.restore_deferred_dns(true) {
                                        receipt.reason.get_or_insert_with(|| error.to_string());
                                    }
                                }
                                if after_restore
                                    && matches!(
                                        receipt.outcome,
                                        TakeoverOutcome::Superseded
                                            | TakeoverOutcome::FailedUnchanged
                                    )
                                {
                                    receipt.outcome = TakeoverOutcome::FailedRestored;
                                }
                                if receipt.outcome == TakeoverOutcome::Unchanged {
                                    receipt.marker_id = controller
                                        .checked_owned_receipt()
                                        .ok()
                                        .flatten()
                                        .and_then(|checked| checked.marker_id);
                                } else if receipt.cleanup_pending {
                                    receipt.marker_id = controller.exact_marker_operation_id();
                                }
                                let displaced = controller.displaced_resolvers();
                                if !displaced.is_empty() {
                                    log::warn!("系统 DNS 接管挤掉了 {} 个非公网解析器（可能属于其它 VPN/组网客户端）：{}",displaced.len(),displaced.join(", "));
                                }
                                receipt
                            }
                            _ => host_leaf_failure(
                                &operation_id,
                                if after_restore {
                                    TakeoverOutcome::FailedRestored
                                } else {
                                    TakeoverOutcome::Superseded
                                },
                                "cold DNS owner changed before write",
                            ),
                        }
                    }
                    Ok(_) => host_leaf_failure(
                        &operation_id,
                        TakeoverOutcome::Superseded,
                        "cold DNS reservation retired before write",
                    ),
                    Err(error) => {
                        host_leaf_failure(&operation_id, TakeoverOutcome::FailedUnchanged, &error)
                    }
                }
            }
            Platform::Win | Platform::Other | Platform::Android | Platform::Ios => {
                host_leaf_failure(
                    &operation_id,
                    TakeoverOutcome::Unsupported,
                    "platform has no checked system DNS adapter",
                )
            }
        };
        let accepted = !receipt.cleanup_pending
            && receipt.marker_id.is_some()
            && matches!(
                receipt.outcome,
                TakeoverOutcome::Applied | TakeoverOutcome::Unchanged
            );
        if !accepted {
            let message = format!(
                "系统 DNS 接管未确认：{}",
                receipt
                    .reason
                    .as_deref()
                    .unwrap_or("checked DNS result unavailable")
            );
            if failure_rejects_start {
                log::error!("{message}");
            } else {
                self.publish_dns_reconcile_failure(generation, Some(&message));
            }
        } else if let Some(reason) = receipt.reason.as_deref() {
            self.publish_dns_reconcile_failure(generation, Some(reason));
        }
        // Preparation binding and H/cleanup callbacks run outside controller locks.
        self.record_runtime_cold_dns_result(generation, intent, receipt);
        accepted
            && self.selector_operation_is_current(generation, intent)
            && self.accepted_host_dns_takeover() == Some(true)
    }

    /// 本次接管挤掉的非公网解析器（快照拷贝；锁中毒/未接管 → 空）。
    ///
    /// 只读，供 `dns_takeover_report` 命令回给设置页。Linux 走 `linux_resolved` 那条腿，
    /// 不经本控制器，故恒空 —— 与 `takeover_supported` 的平台面一致。
    pub(crate) fn displaced_dns_resolvers(&self) -> Vec<String> {
        match self.dns_controller.lock() {
            Ok(c) => c.displaced_resolvers().to_vec(),
            Err(error) => {
                log::error!("dns_controller 锁中毒: {error} → 无法读取被挤掉的解析器");
                Vec::new()
            }
        }
    }

    /// C7：系统 DNS 还原的同步核（持锁 → `restore_dns` → 报告 marker 是否已清）。
    fn restore_system_dns_confirmed_locked(&self) -> Result<(), String> {
        #[cfg(test)]
        {
            let restore = self
                .test_dns_restore
                .lock()
                .map_err(|_| "DNS test port poisoned")?
                .clone();
            if let Some(restore) = restore {
                return restore();
            }
        }
        if Platform::current() == Platform::Linux {
            let (owner, result, retired) = {
                let mut controller = self
                    .linux_resolved_controller
                    .lock()
                    .map_err(|error| format!("Linux DNS controller poisoned: {error}"))?;
                let owner = controller.exact_marker_operation_id();
                let result = controller.restore_with_change();
                let retired = result.is_ok() && !controller.has_marker();
                (owner, result, retired)
            };
            if let Some(owner) = owner {
                self.record_runtime_dns_restore_result(&owner, retired);
            }
            result?;
            return if retired {
                Ok(())
            } else {
                Err("Linux DNS restoration marker remains".into())
            };
        }
        let (owner, restored, retired) = {
            let mut controller = self
                .dns_controller
                .lock()
                .map_err(|error| format!("DNS controller poisoned: {error}"))?;
            let owner = controller.exact_marker_operation_id();
            let restored = controller.restore_dns_with_change();
            (owner, restored, !controller.has_active_marker())
        };
        if let Some(owner) = owner {
            self.record_runtime_dns_restore_result(&owner, retired);
        }
        confirm_mac_dns_restore(restored, retired)
    }

    /// Strict exit/account retirement must retain any unresolved recovery authority.
    pub(super) async fn restore_system_dns_confirmed(self: &Arc<Self>) -> Result<(), String> {
        let this = Arc::clone(self);
        let generation = self.gate.generation();
        let blocking_lease = self.config.retain_active_legacy_start_lease();
        let result = tokio::task::spawn_blocking(move || {
            let _blocking_lease = blocking_lease;
            this.restore_system_dns_confirmed_locked()
        })
        .await
        .map_err(|error| format!("DNS restore worker failed: {error}"))?;
        self.spawn_deferred_dns_watcher(generation);
        result
    }

    pub(super) async fn restore_system_takeover_confirmed(self: &Arc<Self>) -> Result<(), String> {
        let dns = self.restore_system_dns_confirmed().await;
        let proxy = self.restore_system_proxy_for_exit().await;
        let errors: Vec<String> = [dns, proxy].into_iter().filter_map(Result::err).collect();
        if errors.is_empty() {
            Ok(())
        } else {
            Err(errors.join("; "))
        }
    }

    #[cfg(test)]
    pub(crate) fn set_test_dns_restore(&self, restore: TestDnsRestore) {
        *self.test_dns_restore.lock().unwrap() = Some(restore);
    }

    /// Whether system DNS still has a current takeover owner.
    #[must_use]
    #[cfg(any(desktop, test))]
    pub(crate) fn system_dns_has_marker(&self) -> bool {
        if Platform::current() == Platform::Linux {
            return self
                .linux_resolved_controller
                .lock()
                .map(|controller| controller.has_marker())
                .unwrap_or(false);
        }
        self.dns_controller
            .lock()
            .map(|c| c.has_active_marker())
            .unwrap_or(false)
    }

    /// 起核时等待同步控制器的回执（mac exec / Linux helper IPC），控制器锁留在阻塞线程。
    pub(super) async fn set_system_dns_for_start(
        self: &Arc<Self>,
        failure_rejects_start: bool,
    ) -> bool {
        let this = Arc::clone(self);
        let blocking_lease = self.config.retain_active_legacy_start_lease();
        match tokio::task::spawn_blocking(move || {
            let _blocking_lease = blocking_lease;
            this.set_system_dns_locked(failure_rejects_start)
        })
        .await
        {
            Ok(applied) => applied,
            Err(error) => {
                log::error!("系统 DNS 接管 spawn_blocking join 失败: {error}");
                false
            }
        }
    }

    /// C7：停核/启动自愈尾还原系统 DNS（best-effort）。无 marker（fresh / 已还原）→ 惰性。
    pub(super) async fn restore_system_dns_best_effort(self: &Arc<Self>) {
        let _ = self.restore_system_dns_checked().await;
    }

    pub(super) async fn restore_system_dns_checked(self: &Arc<Self>) -> bool {
        match self.restore_system_dns_confirmed().await {
            Ok(()) => true,
            Err(error) => {
                log::error!("系统 DNS 恢复未确认: {error}");
                false
            }
        }
    }

    /// row33：DNS 热插拔重灌的门控判定（纯逻辑，便于单测 + 变异）。`should_reconcile_dns` 的运行时适配：
    /// 仅当前配置仍 TUN 模式（切走 TUN → 虽 marker 在也不再重灌）+ **用户未关 `takeoverSystemDns`** +
    /// 有接管 marker 才放行。三条与起核尾的接管门（[`dns_takeover_enabled`] + `is_tun`）同口径。
    #[cfg(any(desktop, test))]
    pub(super) fn dns_reconcile_should_run(
        is_tun: bool,
        takeover: Option<bool>,
        has_marker: bool,
    ) -> bool {
        polaris_system_integration::dns_watcher::should_reconcile_dns(
            if is_tun { Some("tun") } else { None },
            takeover,
            has_marker,
        )
    }

    /// 同步完成 DNS 写入和回执记账。Ok(false) 表示没有新回执，不能清掉上一次失败。
    /// 恢复首拍时桌面仍显示离线，真实错误交给 watcher 在确认在线后发布。
    #[cfg(any(desktop, test))]
    pub(super) fn reconcile_system_dns_locked(&self, generation: u64) -> Result<bool, String> {
        if self.gate.generation() != generation
            || self.runtime_host_execution_in_flight()
            || self.gate.is_busy()
            || !self.core_running()
        {
            return Ok(false);
        }
        let intent = self.selector_reconcile.intent_generation();
        let raw = self.current_config_snapshot();
        let is_tun = raw
            .clone()
            .and_then(|value| serde_json::from_value::<UserConfig>(value).ok())
            .is_some_and(|config| {
                config
                    .proxy_mode_type
                    .effective_on(self.helper.platform())
                    .is_tun()
            });
        // Both published R and accepted H must permit a watcher write. A failed
        // disable must not admit new services under the old H policy.
        let takeover = self
            .accepted_host_dns_takeover()
            .or_else(|| raw.as_ref().and_then(dns_takeover_enabled));
        if raw.as_ref().and_then(dns_takeover_enabled) == Some(false)
            || !Self::dns_reconcile_should_run(is_tun, takeover, self.system_dns_has_marker())
        {
            if Platform::current() == Platform::Mac {
                self.retry_deferred_system_dns(generation)?;
            }
            return Ok(false);
        }
        let current = || {
            !self.runtime_host_execution_in_flight()
                && !self.gate.is_busy()
                && self.core_running()
                && self.selector_operation_is_current(generation, intent)
        };
        let observed = if Platform::current() == Platform::Linux {
            match self.linux_resolved_controller.lock() {
                Ok(mut controller) if current() => controller.reconcile_checked(),
                _ => return Ok(false),
            }
        } else {
            match self.dns_controller.lock() {
                Ok(mut controller) if current() => Ok(controller.reconcile_dns_checked()),
                _ => return Ok(false),
            }
        };
        // Never take the H ledger while retaining the controller lock.
        match observed {
            Ok(Some(receipt)) => {
                let success = !receipt.cleanup_pending
                    && matches!(
                        receipt.outcome,
                        TakeoverOutcome::Applied | TakeoverOutcome::Unchanged
                    );
                let reason = receipt.reason.clone().or_else(|| {
                    (!success).then(|| "DNS exact reconcile remains unconfirmed".into())
                });
                self.record_runtime_dns_reconcile_result(generation, intent, receipt);
                reason.map_or(Ok(true), Err)
            }
            Ok(None) => Ok(false), // 旧接口没有本次确认
            Err(error) => Err(format!("DNS reconcile failed: {error}")),
        }
    }

    pub(super) fn publish_dns_reconcile_failure(&self, generation: u64, reason: Option<&str>) {
        if self.gate.generation() != generation || (reason.is_some() && self.network_offline()) {
            return;
        }
        let Ok(mut last) = self.dns_reconcile_failures.lock() else {
            return;
        };
        if last.0 != generation || reason.is_none() {
            *last = (generation, Default::default());
        }
        let Some(reason) = reason else {
            return;
        };
        if !last.1.insert(reason.to_owned()) {
            return;
        }
        drop(last);
        self.set_nonfatal_error(reason, code::SYSTEM_DNS_TAKEOVER_FAILED);
    }

    #[cfg(any(desktop, test))]
    fn retry_deferred_system_dns(&self, generation: u64) -> Result<bool, String> {
        let (result, waiting) = {
            let Ok(mut controller) = self.dns_controller.lock() else {
                return Ok(false);
            };
            if self.gate.generation() != generation || !controller.has_deferred_dns_restore() {
                return Ok(false);
            }
            let result = controller.restore_deferred_dns(false);
            (result, controller.has_deferred_dns_restore())
        };
        result.map_err(|error| error.to_string())?;
        if !waiting {
            self.publish_dns_reconcile_failure(generation, None);
        }
        Ok(waiting)
    }

    #[cfg(target_os = "macos")]
    fn deferred_dns_watcher_is_current(&self, generation: u64) -> bool {
        self.gate.generation() == generation
            && !self.core_running()
            && self.desktop_shutdown.lock().is_ok_and(|closing| !*closing)
    }

    #[cfg(target_os = "macos")]
    fn deferred_dns_watcher_has_work(&self, generation: u64) -> bool {
        self.deferred_dns_watcher_is_current(generation)
            && self.dns_controller.lock().is_ok_and(|controller| {
                controller.has_deferred_dns_restore() && !controller.has_active_marker()
            })
    }

    #[cfg(target_os = "macos")]
    pub(super) async fn reconcile_deferred_dns_after_subscribe(self: &Arc<Self>, generation: u64) {
        use super::network_monitor::NETWORK_WATCHER_DEBOUNCE_MS;
        use std::time::Duration;

        let runtime = Arc::clone(self);
        if !tokio::task::spawn_blocking(move || {
            runtime
                .dns_controller
                .lock()
                .is_ok_and(|controller| controller.has_deferred_dns_restore())
        })
        .await
        .unwrap_or(false)
        {
            return;
        }
        self.wait_for_network_settled().await;
        // An outer Restart can still be publishing after its Start settles.
        if self.gate.is_busy()
            && self
                .sleep_unless_superseded(
                    generation,
                    Duration::from_millis(NETWORK_WATCHER_DEBOUNCE_MS),
                )
                .await
        {
            return;
        }
        let dns = self.reconcile_system_dns_best_effort(generation).await;
        self.finish_network_observation(generation, false, dns);
    }

    #[cfg(any(target_os = "macos", test))]
    pub(super) async fn follow_deferred_dns_generations<F>(
        &self,
        mut generation: u64,
        mut watch: impl FnMut(u64) -> F,
    ) where
        F: std::future::Future<Output = ()>,
    {
        use polaris_core_supervisor::lifecycle_gate::LifecycleKind;
        loop {
            tokio::select! {
                biased;
                () = self.wait_for_main_generation_change(generation) => {}
                () = async {
                    self.wait_for_network_settled().await;
                    watch(generation).await;
                } => {
                    if self.gate.generation() == generation {
                        return;
                    }
                }
            }
            let (current, owner, _) = self.gate.generation_state();
            if owner != Some(LifecycleKind::Start) {
                return;
            }
            // Keep this slot when Start fails or is cancelled. Successful
            // Start installs the running watcher in the same slot.
            generation = current;
        }
    }

    /// A stopped Core has no route watcher. Keep the existing watcher slot
    /// only while a macOS service still has deferred restoration evidence.
    pub(super) fn spawn_deferred_dns_watcher(self: &Arc<Self>, generation: u64) {
        #[cfg(target_os = "macos")]
        if !cfg!(test) && self.deferred_dns_watcher_has_work(generation) {
            if let Ok(mut slot) = self.network_watcher.lock() {
                if slot.as_ref().is_none_or(|owner| owner.is_finished()) {
                    let runtime = Arc::clone(self);
                    *slot = Some(tokio::spawn(async move {
                        runtime.watch_deferred_dns(generation).await;
                    }));
                }
            }
        }
        #[cfg(not(target_os = "macos"))]
        let _ = generation;
    }

    #[cfg(target_os = "macos")]
    async fn watch_deferred_dns(self: &Arc<Self>, generation: u64) {
        use super::network_monitor::{network_watcher_restart_delay, spawn_route_monitor};
        use tokio::io::{AsyncBufReadExt, BufReader};
        use tokio::time::{sleep, Duration, Instant};

        self.follow_deferred_dns_generations(generation, |generation| async move {
            let reconcile = || async {
                let runtime = Arc::clone(self);
                tokio::task::spawn_blocking(move || {
                    if !runtime.deferred_dns_watcher_is_current(generation) {
                        return false;
                    }
                    match runtime.retry_deferred_system_dns(generation) {
                        Ok(waiting) => waiting,
                        Err(error) => {
                            runtime.publish_dns_reconcile_failure(generation, Some(&error));
                            true
                        }
                    }
                })
                .await
                .unwrap_or(false)
            };
            let mut failures = 0u32;
            loop {
                let runtime = Arc::clone(self);
                let waiting = tokio::task::spawn_blocking(move || {
                    runtime.deferred_dns_watcher_has_work(generation)
                })
                .await
                .unwrap_or(false);
                if !waiting || !self.deferred_dns_watcher_is_current(generation) {
                    return;
                }
                let started = Instant::now();
                let result = match spawn_route_monitor() {
                    Ok((mut child, program)) => match child.stdout.take() {
                        Some(stdout) => {
                            let lines = BufReader::new(stdout).lines();
                            watch_deferred_dns_source(lines, reconcile)
                                .await
                                .map_err(|error| format!("{program}: {error}"))
                        }
                        None => Err(format!("{program} did not provide stdout")),
                    },
                    Err(error) => {
                        // Check once if the source cannot start, then retry
                        // only the subscription until it comes back.
                        if failures == 0 && !reconcile().await {
                            return;
                        }
                        Err(error)
                    }
                };
                let Err(error) = result else {
                    return;
                };
                failures = if started.elapsed() >= Duration::from_secs(60) {
                    1
                } else {
                    failures.saturating_add(1)
                };
                let delay = network_watcher_restart_delay(failures);
                log::warn!("Deferred DNS route monitor ended: {error}; retrying in {delay:?}");
                sleep(delay).await;
            }
        })
        .await;
    }

    /// row33：DNS 热插拔重灌（async 包装，spawn_blocking 持锁；锁绝不跨 await）。watcher 去抖后调。
    #[cfg(desktop)]
    pub(super) async fn reconcile_system_dns_best_effort(
        self: &Arc<Self>,
        generation: u64,
    ) -> Result<bool, String> {
        let this = Arc::clone(self);
        tokio::task::spawn_blocking(move || this.reconcile_system_dns_locked(generation))
            .await
            .unwrap_or_else(|e| {
                log::error!("DNS 热插拔重灌 spawn_blocking join 失败: {e}");
                Ok(false)
            })
    }

    /// C7：核 start/stop 尾刷 OS DNS 缓存（fire-and-forget、best-effort、永不阻塞代理生命周期）。
    ///
    /// 语义对齐 上游 `flushOsDnsCacheBestEffort`：mac 优先 root helper（`flush-dns`：dscacheutil + HUP
    /// mDNSResponder 两层全清）→ 不可用降级用户级 `dscacheutil`；win 原生 DNS API；Linux 仅刷运行中的
    /// systemd-resolved。动机：核 start/stop 跨越「系统解析器受控/还原」边界时清缓存里残留另一侧记录（TUN+FakeIP
    /// 会话期假 IP 停核后仍命中 → 直连撞墙，反向同理）。
    ///
    /// **真机门**：真刷宿主 DNS 缓存**触碰宿主**——故仅在**真跑 app** 时发生，
    /// 单测也会走 start/stop；测试执行器只记录语义结果，绝不执行宿主命令。
    pub(super) fn flush_os_dns_cache_best_effort(
        self: &Arc<Self>,
        startup_generation: Option<u64>,
    ) {
        let this = Arc::clone(self);
        tokio::task::spawn_blocking(move || {
            let platform = Platform::current();
            let linux = platform == Platform::Linux;
            let context = if startup_generation.is_some() {
                "start"
            } else {
                "stop"
            };
            let log_level = if linux {
                log::Level::Warn
            } else {
                log::Level::Info
            };
            let mut on_warn =
                |message: &str| log::log!(log_level, "[dns-flush:{context}] {message}");
            // 特权 helper flush 通道（mac root / win SYSTEM；linux 不经此腿，见 `flush_os_dns_cache`
            // 平台分派）。helper 未装/旧 helper 不认这条命令时该调用回 `ok:false`，由分派腿就地降级。
            let helper_flush = || this.helper.flush_dns();
            // Windows 腿的前置判据（spec §3.1「if helper ready」，见 `flush_os_dns_cache` 头注）：
            // 没装 helper 的机器结构上就没有特权通道，每次起停核都发一条「不可用」是纯噪音。
            // 取 token 在位这条**零副作用**的判据而非 `status().ready`，理由见
            // [`HelperRuntime::client_token_present`]。
            let helper_ready = this.helper.client_token_present();
            #[cfg(not(test))]
            let flushed = polaris_system_integration::production_flush_os_dns_cache(
                Some(&helper_flush),
                helper_ready,
                &mut on_warn,
            );
            #[cfg(test)]
            let flushed = polaris_system_integration::dns_flush::flush_os_dns_cache(
                platform,
                &super::tests::TestDnsFlushExec,
                Some(&helper_flush),
                helper_ready,
                &mut on_warn,
            );
            if linux && !flushed {
                this.publish_linux_dns_cache_flush_failure(startup_generation);
            }
        });
    }

    pub(super) fn publish_linux_dns_cache_flush_failure(&self, startup_generation: Option<u64>) {
        let Some(generation) = startup_generation else {
            // The flush already logged the failure. Checked DNS restoration owns Stop's result.
            return;
        };
        let _publication = self.gate.lock_generation_publication();
        if self.gate.generation() == generation && self.core_running() {
            self.set_nonfatal_error(
                "Linux 系统 DNS 缓存刷新失败，系统可能继续使用缓存中的旧解析结果",
                code::SYSTEM_DNS_CACHE_FLUSH_FAILED,
            );
        }
    }
}

/// **C7 用户开关**：原始 config JSON 的 `dnsConfig.takeoverSystemDns` 三态读取（纯函数）。
///
/// **为何从裸 JSON 读**：该字段不在 config-engine 的 `DnsConfig` 结构体里（前端契约
/// `ui/src/contracts/types.ts:324` 有、Rust 侧无建模），与 `restartOnNodeChange` / `autoSwitchNode` /
/// `meshLoginFallbackDirect` 同法 —— 不为一个纯运行期开关去改共享的配置结构体（那会波及 norm/生成/快照
/// 四条链）。宿主接管效果由独立的有效意图比较进入待应用，不伪装成 Core DNS 字段。
///
/// 返回**三态**而非 bool：调用方一律按 上游的 `!== false` 口径判（`Some(false)` 才算关），
/// 缺省与非布尔都等价于「未显式关」。若在此折成 bool，`None`（缺省=开）与 `Some(true)` 的区别就没了，
/// 下游想改默认方向时会误把「用户没表态」当成「用户选了开」。
pub(super) fn dns_takeover_enabled(config: &Value) -> Option<bool> {
    config
        .get("dnsConfig")
        .and_then(|d| d.get("takeoverSystemDns"))
        .and_then(Value::as_bool)
}

/// Host DNS is outside typed Core configuration. Compare effective intent on
/// both sides so save-only cannot accept an unapplied host effect as a NoOp.
pub(super) fn host_dns_takeover_changed(platform: Platform, old: &Value, new: &Value) -> bool {
    if !matches!(platform, Platform::Mac | Platform::Linux) {
        return false;
    }
    let active = |config: &Value| {
        let mode = config
            .get("proxyModeType")
            .cloned()
            .and_then(|value| serde_json::from_value::<ProxyModeType>(value).ok())
            .unwrap_or_default();
        mode.effective_on(platform).is_tun() && dns_takeover_enabled(config) != Some(false)
    };
    active(old) != active(new)
}
