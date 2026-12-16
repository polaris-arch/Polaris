//! 接管/释放状态机：marker 生命周期 + 防自指 + 失败兜底回滚 + 崩溃恢复。
//!
//! `enable`/`disable`/`recover_from_marker`/`ensure_cleared` 与 `points_to_us` 是同一个
//! marker 事务的 owner（设计文档 T1），整体留在本模块，不拆。

use super::model::{PreparedProxyEffect, ProxyEnableRequest, TakeoverOutcome, TakeoverReceipt};
use super::ops::{ProxySnapshotRelation, SystemProxyOps};
use crate::error::SystemIntegrationError;
use crate::proxy::{
    MarkerFs, ProxyMarker, ProxyMarkerBeginOutcome, ProxyMarkerData, ProxyMarkerMutationOutcome,
    ProxyMarkerPhase, ProxyMarkerRead, ProxyMarkerReplaceOutcome, ProxyOriginalSettings,
    ProxyTransactionSnapshot, SystemProxyStatus,
};
use std::time::Instant;

// ── 接管/释放状态机（marker + 防自指 + 失败兜底 + 崩溃恢复）──

/// 系统代理控制器：编排 enable/disable + marker 生命周期。
/// 1:1 移植 上游 `SystemProxyBase` + 三平台 enable/disable 的 marker 编排逻辑。
pub struct SystemProxyController<Ops: SystemProxyOps, Fs: MarkerFs> {
    pub(super) ops: Ops,
    pub(super) marker: ProxyMarker<Fs>,
    /// enable 前保存的原始代理快照（disable 恢复用）。
    original: Option<ProxyOriginalSettings>,
}

impl<Ops: SystemProxyOps, Fs: MarkerFs> SystemProxyController<Ops, Fs> {
    pub fn new(ops: Ops, marker: ProxyMarker<Fs>) -> Self {
        Self {
            ops,
            marker,
            original: None,
        }
    }

    /// 当前保存的原始代理快照（测试 / 诊断用）。
    pub fn original_snapshot(&self) -> Option<&SystemProxyStatus> {
        self.original
            .as_ref()
            .and_then(|snapshot| snapshot.fallback.as_ref())
    }

    /// 完整快照（macOS 原生事务测试/诊断用）。
    pub fn complete_original_snapshot(&self) -> Option<&ProxyOriginalSettings> {
        self.original.as_ref()
    }

    /// Synchronous read-only preparation. Live acceptance requires exact platform
    /// compare/apply/restore; an unavailable capability never falls back to CLI.
    pub fn prepare_effect(
        &self,
        request: Option<&ProxyEnableRequest>,
    ) -> Result<PreparedProxyEffect, SystemIntegrationError> {
        if !self.ops.exact_transaction_available()? {
            return Err(SystemIntegrationError::UnsupportedPlatform(
                "live proxy effect requires exact compare/apply/restore".into(),
            ));
        }
        let before = self.ops.capture_transaction_snapshot()?;
        let mut original_now = None;
        let marker = match self.marker.read_checked() {
            ProxyMarkerRead::Missing => None,
            ProxyMarkerRead::CurrentValidated(marker)
                if marker.phase == ProxyMarkerPhase::Owned =>
            {
                let (Some(original), Some(base), Some(applied)) = (
                    &marker.exact_original,
                    &marker.exact_apply_base,
                    &marker.exact_applied,
                ) else {
                    return Err(SystemIntegrationError::proxy(
                        "live proxy marker lacks exact snapshots",
                    ));
                };
                original_now = Some(self.original_after_edits(original, base, applied, &before)?);
                validate_restore_scope(original, applied, &before)?;
                Some(marker)
            }
            other => {
                return Err(SystemIntegrationError::proxy(format!(
                    "live proxy marker is not settled: {other:?}"
                )))
            }
        };
        let target = match request {
            Some(request) => self.ops.build_applied_snapshot(request, &before)?,
            None => original_now.unwrap_or_else(|| before.clone()),
        };
        Ok(PreparedProxyEffect {
            marker_path: self.marker.path().to_owned(),
            marker,
            before,
            target,
            request: request.cloned(),
        })
    }

    /// 停止时应还原的值。用户只改过例外清单时地址仍是我们的，热应用照常进行并保留他的清单。
    pub(super) fn original_after_edits(
        &self,
        original: &ProxyTransactionSnapshot,
        base: &ProxyTransactionSnapshot,
        applied: &ProxyTransactionSnapshot,
        current: &ProxyTransactionSnapshot,
    ) -> Result<ProxyTransactionSnapshot, SystemIntegrationError> {
        if self.ops.snapshot_relation(base, applied, current) == ProxySnapshotRelation::Exact {
            return Ok(original.clone());
        }
        let edited = with_live_bypass(applied, current);
        if self.ops.snapshot_relation(base, &edited, current) != ProxySnapshotRelation::Exact {
            return Err(SystemIntegrationError::ProxyOwnershipChanged);
        }
        Ok(owned_restore_target(original, applied, current, false)?
            .unwrap_or_else(|| original.clone()))
    }

    pub fn effect_facts_match(
        &self,
        prepared: &PreparedProxyEffect,
    ) -> Result<bool, SystemIntegrationError> {
        if prepared.marker_path != self.marker.path() || !self.ops.exact_transaction_available()? {
            return Ok(false);
        }
        let expected = prepared
            .marker
            .clone()
            .map(ProxyMarkerRead::CurrentValidated)
            .unwrap_or(ProxyMarkerRead::Missing);
        if self.marker.read_checked() != expected {
            return Ok(false);
        }
        let current = self.ops.capture_transaction_snapshot()?;
        Ok(self
            .ops
            .snapshot_relation(&prepared.before, &prepared.before, &current)
            == ProxySnapshotRelation::Exact)
    }

    fn check_prepared_values(
        &self,
        prepared: Option<&PreparedProxyEffect>,
        before: &ProxyTransactionSnapshot,
        target: &ProxyTransactionSnapshot,
    ) -> Result<(), SystemIntegrationError> {
        if prepared.is_some_and(|p| {
            self.ops.snapshot_relation(&p.before, &p.before, before) != ProxySnapshotRelation::Exact
                || self.ops.snapshot_relation(&p.target, &p.target, target)
                    != ProxySnapshotRelation::Exact
        }) {
            return Err(SystemIntegrationError::proxy(
                "live proxy recipe changed before mutation",
            ));
        }
        Ok(())
    }

    /// Caller holds its existing controller mutex and generation/intent admission.
    /// V2 marker CAS remains the sole durable owner; late callers cannot clear a new txn.
    pub fn apply_effect(
        &mut self,
        prepared: &PreparedProxyEffect,
        operation_id: &str,
    ) -> TakeoverReceipt {
        let failure = |outcome, marker_id, reason| {
            TakeoverReceipt::new(operation_id, outcome, marker_id, reason)
        };
        if operation_id.trim().is_empty() {
            return failure(
                TakeoverOutcome::FailedUnchanged,
                None,
                Some("empty host operation identity".into()),
            );
        }
        match self.effect_facts_match(prepared) {
            Ok(true) => {}
            Ok(false) => {
                return failure(
                    TakeoverOutcome::Superseded,
                    None,
                    Some("proxy facts or marker changed".into()),
                )
            }
            Err(error) => {
                return failure(
                    TakeoverOutcome::FailedUnchanged,
                    None,
                    Some(error.to_string()),
                )
            }
        }
        if prepared.request.is_none() && prepared.marker.is_none()
            || prepared.marker.is_some()
                && prepared.request.is_some()
                && self
                    .ops
                    .snapshot_relation(&prepared.before, &prepared.target, &prepared.before)
                    == ProxySnapshotRelation::Exact
        {
            return failure(
                TakeoverOutcome::Unchanged,
                prepared.marker.as_ref().and_then(|m| m.txn_id.clone()),
                None,
            );
        }
        let result = if let Some(request) = &prepared.request {
            let marker = prepared
                .marker
                .clone()
                .map(ProxyMarkerRead::CurrentValidated)
                .unwrap_or(ProxyMarkerRead::Missing);
            self.enable_exact(request, marker, Some(prepared))
        } else {
            let marker = prepared
                .marker
                .as_ref()
                .expect("release without marker handled above");
            let txn_id = marker
                .txn_id
                .as_deref()
                .expect("strict V2 marker has txn_id");
            (|| {
                validate_restore_scope(&prepared.target, &prepared.before, &prepared.before)?;
                match self.marker.begin_restore(
                    txn_id,
                    ProxyMarkerPhase::Owned,
                    &prepared.before,
                    Some(&prepared.target),
                ) {
                    ProxyMarkerMutationOutcome::Updated => {}
                    _ => {
                        return Err(SystemIntegrationError::proxy(
                            "live release restore-anchor CAS failed",
                        ))
                    }
                }
                let mut restoring = marker.clone();
                restoring.phase = ProxyMarkerPhase::Restoring;
                restoring.plan_version = crate::proxy::PROXY_TRANSACTION_PLAN_VERSION;
                restoring.exact_original = Some(prepared.target.clone());
                restoring.exact_restore_base = Some(prepared.before.clone());
                if self.marker.read_checked()
                    != ProxyMarkerRead::CurrentValidated(restoring.clone())
                {
                    return Err(SystemIntegrationError::proxy(
                        "live release marker changed before OS write",
                    ));
                }
                self.ops
                    .restore_transaction(&prepared.target, &prepared.before)?;
                let current = self.ops.capture_transaction_snapshot()?;
                if self
                    .ops
                    .snapshot_relation(&prepared.before, &prepared.target, &current)
                    != ProxySnapshotRelation::Exact
                {
                    return Err(SystemIntegrationError::proxy(
                        "live release read-back mismatch",
                    ));
                }
                if self.marker.read_checked()
                    != ProxyMarkerRead::CurrentValidated(restoring.clone())
                {
                    return Err(SystemIntegrationError::proxy(
                        "live release marker changed during OS restore",
                    ));
                }
                self.advance_current_phase(
                    txn_id,
                    ProxyMarkerPhase::Restoring,
                    ProxyMarkerPhase::RestoredPendingClear,
                )?;
                restoring.phase = ProxyMarkerPhase::RestoredPendingClear;
                if self.marker.read_checked() != ProxyMarkerRead::CurrentValidated(restoring) {
                    return Err(SystemIntegrationError::proxy(
                        "live release settlement marker changed",
                    ));
                }
                self.clear_current_marker(txn_id, ProxyMarkerPhase::RestoredPendingClear)?;
                self.original = None;
                Ok(())
            })()
        };
        let after = self.marker.read_checked();
        let marker_id = match &after {
            ProxyMarkerRead::CurrentValidated(marker) => marker.txn_id.clone(),
            _ => prepared.marker.as_ref().and_then(|m| m.txn_id.clone()),
        };
        match result {
            Ok(()) => failure(TakeoverOutcome::Applied, marker_id, None),
            Err(error) => {
                let expected = prepared
                    .marker
                    .clone()
                    .map(ProxyMarkerRead::CurrentValidated)
                    .unwrap_or(ProxyMarkerRead::Missing);
                let unchanged = after == expected
                    && self
                        .ops
                        .capture_transaction_snapshot()
                        .is_ok_and(|current| {
                            self.ops
                                .snapshot_relation(&prepared.before, &prepared.before, &current)
                                == ProxySnapshotRelation::Exact
                        });
                failure(
                    if unchanged {
                        TakeoverOutcome::FailedUnchanged
                    } else {
                        TakeoverOutcome::RecoveryPending
                    },
                    marker_id,
                    Some(error.to_string()),
                )
            }
        }
    }

    /// 启用系统代理（接管）。exact-capable 平台使用 V2 marker + whole-marker CAS；没有
    /// exact capability 的部署走 legacy 命令路径。自己留下的可读记录先结清，读不懂的才拒绝。
    pub fn enable(&mut self, req: &ProxyEnableRequest) -> Result<(), SystemIntegrationError> {
        let exact = self.ops.exact_transaction_available()?;
        let marker = self.settle_previous_takeover(exact)?;
        if exact {
            self.enable_exact(req, marker, None)
        } else {
            self.enable_legacy(req, marker)
        }
    }

    /// 现状仍完全等于上次写入时由 [`Self::enable_exact`] 原地替换；其余先按停止时的规则恢复。
    fn settle_previous_takeover(
        &mut self,
        exact: bool,
    ) -> Result<ProxyMarkerRead, SystemIntegrationError> {
        let marker = self.marker.read_checked();
        let previous = match &marker {
            ProxyMarkerRead::Legacy(previous) | ProxyMarkerRead::CurrentValidated(previous) => {
                previous
            }
            _ => return Ok(marker),
        };
        if exact {
            let current = self.ops.capture_transaction_snapshot()?;
            if let (ProxyMarkerPhase::Owned, Some(base), Some(applied)) = (
                previous.phase,
                &previous.exact_apply_base,
                &previous.exact_applied,
            ) {
                if self.ops.snapshot_relation(base, applied, &current)
                    == ProxySnapshotRelation::Exact
                {
                    return Ok(marker);
                }
            }
        }
        self.reconcile_marker(&mut false)?;
        Ok(self.marker.read_checked())
    }

    fn enable_exact(
        &mut self,
        req: &ProxyEnableRequest,
        marker: ProxyMarkerRead,
        prepared: Option<&PreparedProxyEffect>,
    ) -> Result<(), SystemIntegrationError> {
        let (original, apply_base, applied, transaction) = match marker {
            ProxyMarkerRead::Missing => {
                let current = self.ops.capture_transaction_snapshot()?;
                let applied = self.ops.build_applied_snapshot(req, &current)?;
                self.check_prepared_values(prepared, &current, &applied)?;
                let begun =
                    self.marker
                        .begin_if_absent(&req.our_host_port(), &current, &current, &applied);
                let ProxyMarkerBeginOutcome::Begun(transaction) = begun else {
                    return Err(SystemIntegrationError::proxy(match begun {
                        ProxyMarkerBeginOutcome::Occupied(_) => {
                            "系统代理 marker 在接管前已被并发事务占用"
                        }
                        ProxyMarkerBeginOutcome::PersistFailed => {
                            "持久化系统代理 V2 恢复 marker 失败，已在修改系统前终止"
                        }
                        ProxyMarkerBeginOutcome::Begun(_) => unreachable!(),
                    }));
                };
                (current.clone(), current, applied, transaction)
            }
            ProxyMarkerRead::CurrentValidated(previous)
                if previous.phase == ProxyMarkerPhase::Owned =>
            {
                let Some(old_txn_id) = previous.txn_id.as_deref() else {
                    return Err(SystemIntegrationError::proxy(
                        "系统代理 V2 marker 缺少事务身份",
                    ));
                };
                let (Some(original), Some(old_apply_base), Some(old_applied)) = (
                    previous.exact_original.as_ref(),
                    previous.exact_apply_base.as_ref(),
                    previous.exact_applied.as_ref(),
                ) else {
                    return Err(SystemIntegrationError::proxy(
                        "系统代理 V2 marker 缺少 exact 快照",
                    ));
                };
                let current = self.ops.capture_transaction_snapshot()?;
                let original_now =
                    self.original_after_edits(original, old_apply_base, old_applied, &current)?;
                // Do not launder newly added PAC/unowned fields into replacement authority.
                validate_restore_scope(original, old_applied, &current)?;
                let applied = self.ops.build_applied_snapshot(req, &current)?;
                self.check_prepared_values(prepared, &current, &applied)?;
                let replaced = self.marker.replace_if_current(
                    old_txn_id,
                    &req.our_host_port(),
                    &original_now,
                    &current,
                    &applied,
                );
                let ProxyMarkerReplaceOutcome::Replaced(transaction) = replaced else {
                    return Err(SystemIntegrationError::proxy(match replaced {
                        ProxyMarkerReplaceOutcome::Mismatch => {
                            "系统代理 marker 在重接管前已变化，拒绝陈旧写入"
                        }
                        ProxyMarkerReplaceOutcome::PersistFailed => {
                            "持久化系统代理重接管 marker 失败，已在修改系统前终止"
                        }
                        ProxyMarkerReplaceOutcome::Replaced(_) => unreachable!(),
                    }));
                };
                (original_now, current, applied, *transaction)
            }
            ProxyMarkerRead::CurrentValidated(_) => {
                return Err(SystemIntegrationError::proxy(
                    "系统代理 V2 marker 尚未处于 Owned，拒绝开启新写入",
                ));
            }
            other => {
                return Err(SystemIntegrationError::proxy(format!(
                    "系统代理 marker 不允许开启 V2 接管：{other:?}"
                )));
            }
        };

        if prepared.is_some()
            && (transaction.exact_original.as_ref() != Some(&original)
                || transaction.exact_apply_base.as_ref() != Some(&apply_base)
                || transaction.exact_applied.as_ref() != Some(&applied)
                || self.marker.read_checked()
                    != ProxyMarkerRead::CurrentValidated(transaction.clone()))
        {
            return Err(SystemIntegrationError::proxy(
                "live proxy claimed marker differs from prepared authority",
            ));
        }
        self.original = original.original_settings();
        let txn_id = transaction
            .txn_id
            .as_deref()
            .expect("validated V2 marker always has txn_id");
        if let Err(apply_error) = self.ops.apply_transaction(req, &apply_base) {
            // Live pointer replacement may follow Core retirement of the old listener.
            // Only the legacy startup path may automatically restore that old pointer.
            if prepared.is_none() {
                self.rollback_failed_exact_apply(txn_id, &apply_base, &applied);
            }
            return Err(apply_error);
        }
        if prepared.is_some() {
            let current = self.ops.capture_transaction_snapshot()?;
            if self.ops.snapshot_relation(&apply_base, &applied, &current)
                != ProxySnapshotRelation::Exact
            {
                return Err(SystemIntegrationError::proxy(
                    "live proxy target read-back mismatch; Applying marker retained",
                ));
            }
            if self.marker.read_checked() != ProxyMarkerRead::CurrentValidated(transaction.clone())
            {
                return Err(SystemIntegrationError::proxy(
                    "live proxy marker changed during OS mutation",
                ));
            }
        }

        match self.marker.update_current_phase(
            txn_id,
            ProxyMarkerPhase::Applying,
            ProxyMarkerPhase::Owned,
        ) {
            ProxyMarkerMutationOutcome::Updated => {
                if prepared.is_some() {
                    let mut owned = transaction.clone();
                    owned.phase = ProxyMarkerPhase::Owned;
                    if self.marker.read_checked() != ProxyMarkerRead::CurrentValidated(owned) {
                        return Err(SystemIntegrationError::proxy(
                            "live proxy Owned receipt changed before settlement",
                        ));
                    }
                }
                Ok(())
            }
            ProxyMarkerMutationOutcome::Mismatch => Err(SystemIntegrationError::proxy(
                "系统代理已应用，但 marker 阶段 CAS 已失效；保留现有 marker 供恢复",
            )),
            ProxyMarkerMutationOutcome::PersistFailed => Err(SystemIntegrationError::proxy(
                "系统代理已应用，但持久化 Owned 阶段失败；保留 Applying marker 供恢复",
            )),
        }
    }

    fn rollback_failed_exact_apply(
        &self,
        txn_id: &str,
        apply_base: &ProxyTransactionSnapshot,
        applied: &ProxyTransactionSnapshot,
    ) {
        if !matches!(
            self.marker.read_checked(),
            ProxyMarkerRead::CurrentValidated(ref marker)
                if marker.txn_id.as_deref() == Some(txn_id)
                    && marker.phase == ProxyMarkerPhase::Applying
        ) {
            log::warn!("系统代理接管失败后 marker 已变化，拒绝陈旧回滚");
            return;
        }
        let current = match self.ops.capture_transaction_snapshot() {
            Ok(current) => current,
            Err(error) => {
                log::warn!("系统代理接管失败后无法捕获当前状态，保留 Applying marker：{error}");
                return;
            }
        };
        match self.ops.snapshot_relation(apply_base, applied, &current) {
            ProxySnapshotRelation::Exact | ProxySnapshotRelation::Prefix => {
                if let Err(error) =
                    validate_restore_scope(apply_base, applied, &current).and_then(|()| {
                        match self.marker.begin_apply_rollback(txn_id, &current) {
                            ProxyMarkerMutationOutcome::Updated => {}
                            _ => {
                                return Err(SystemIntegrationError::proxy(
                                    "持久化 immediate rollback anchor 失败或事务已变化，停止写入",
                                ))
                            }
                        }
                        self.ops.restore_transaction(apply_base, &current)
                    })
                {
                    log::warn!(
                        "系统代理接管失败后的 exact 回滚也失败，保留 Applying marker：{error}"
                    );
                }
            }
            // 没有 mutation 成员落地；保留 Applying marker，让统一恢复状态机按 fresh apply 与
            // System→System replacement 的不同 original/apply_base 语义收口。
            ProxySnapshotRelation::Unchanged => {}
            ProxySnapshotRelation::Foreign => {
                log::warn!("系统代理接管失败后检测到外部改动，拒绝回滚并保留 Applying marker");
            }
        }
    }

    fn enable_legacy(
        &mut self,
        req: &ProxyEnableRequest,
        marker: ProxyMarkerRead,
    ) -> Result<(), SystemIntegrationError> {
        if marker != ProxyMarkerRead::Missing {
            return Err(SystemIntegrationError::proxy(format!(
                "系统代理 marker 已存在或不可严格读取，legacy 接管拒绝覆盖：{marker:?}"
            )));
        }
        let total_started = Instant::now();
        let marker_read_ms = 0;

        // 1. 保存原始（防自指）。macOS 生产路径以稳定 service ID 捕获所有
        // 已启用网络服务的完整 Proxies property-list；Win/Linux 与跨平台模拟仍复用
        // `capture_original_status` 投影。二者的分工见 trait 方法文档。
        let capture_started = Instant::now();
        match self.ops.capture_original_settings() {
            Ok(snapshot) => {
                let snapshot =
                    snapshot.strip_self(&req.address, req.http_port, req.socks_port, None, None);
                self.original = (!snapshot.is_empty()).then_some(snapshot);
            }
            Err(error) => {
                // macOS 原生逐服务写必须可逆：快照失败时还没有修改系统，立即失败，
                // 绝不写入一份无法原样恢复的配置。
                if self.ops.requires_original_snapshot() {
                    log::info!(
                        "系统代理接管分段耗时：marker读取={marker_read_ms}ms，原值捕获失败于{}ms，\
                         端到端={}ms",
                        capture_started.elapsed().as_millis(),
                        total_started.elapsed().as_millis()
                    );
                    return Err(error);
                }
                // 其他平台保持既有兼容语义：无原始快照仍接管，释放时只关闭。
                log::warn!("捕获系统代理原始配置失败，将在释放时只关闭 Polaris 代理：{error}");
            }
        }
        let capture_ms = capture_started.elapsed().as_millis();

        // 2. marker 必须早于系统修改。锁竞争、IO 或持久化失败都必须在任何 OS 写前终止；
        // 无 marker 的接管无法在崩溃后安全恢复，不能再沿用历史 best-effort 写入。
        let marker_write_started = Instant::now();
        let mac_applied = self
            .original
            .as_ref()
            .filter(|snapshot| !snapshot.mac_services.is_empty())
            .map(|_| req.mac_applied_status());
        let marker = match self.marker.begin_legacy_if_absent(
            &req.our_host_port(),
            self.original.as_ref(),
            mac_applied,
        ) {
            ProxyMarkerBeginOutcome::Begun(marker) => marker,
            ProxyMarkerBeginOutcome::Occupied(_) => {
                self.original = None;
                return Err(SystemIntegrationError::proxy(
                    "系统代理 marker 在 legacy 接管前已被并发事务占用",
                ));
            }
            ProxyMarkerBeginOutcome::PersistFailed => {
                self.original = None;
                let marker_write_ms = marker_write_started.elapsed().as_millis();
                log::info!(
                    "系统代理接管分段耗时：marker读取={marker_read_ms}ms，原值捕获={capture_ms}ms，\
                     marker写入失败于{marker_write_ms}ms，端到端={}ms",
                    total_started.elapsed().as_millis()
                );
                return Err(SystemIntegrationError::proxy(
                    "持久化系统代理恢复 marker 失败，已在修改系统前终止",
                ));
            }
        };
        let marker_write_ms = marker_write_started.elapsed().as_millis();

        // 3. 设代理。
        let set_started = Instant::now();
        let set_result = self
            .ops
            .set_proxy_from_snapshot(req, self.original.as_ref());
        let set_ms = set_started.elapsed().as_millis();
        if let Err(e) = set_result {
            // 4. 失败兜底复用停机恢复，只处理本轮仍持有的 marker。
            if self.marker.read_checked() == ProxyMarkerRead::Legacy(marker.clone()) {
                if let Err(rollback_error) = self.reconcile_legacy_marker(marker, &mut false) {
                    // rollback 也失败时保留 marker + 完整快照；删掉它会让下一次启动失去唯一恢复依据。
                    log::warn!(
                        "系统代理接管失败后的回滚也失败，保留 marker 供重试：{rollback_error}"
                    );
                }
            }
            log::info!(
                "系统代理接管分段耗时：marker读取={marker_read_ms}ms，原值捕获={capture_ms}ms，\
                 marker写入={marker_write_ms}ms，系统写入失败于{set_ms}ms，端到端={}ms",
                total_started.elapsed().as_millis()
            );
            return Err(e);
        }

        log::info!(
            "系统代理接管分段耗时：marker读取={marker_read_ms}ms，原值捕获={capture_ms}ms，\
             marker写入={marker_write_ms}ms，系统写入={set_ms}ms，端到端={}ms",
            total_started.elapsed().as_millis()
        );
        Ok(())
    }

    /// 禁用系统代理（释放）。所有释放入口都复用严格 marker 状态机；Missing 是幂等 no-op。
    pub fn disable(&mut self) -> Result<(), SystemIntegrationError> {
        let mut restored_os = false;
        self.reconcile_marker(&mut restored_os).map(|_| ())
    }

    /// **维度7 #8：marker 崩溃恢复**。
    /// 启动时调用：读 marker，若存在（上次崩溃/强杀残留）→ 清除残留代理（防死端口断网）→ 清 marker。
    /// 返回 `Ok(Some(marker))` 表示恢复成功，`Ok(None)` 表示无残留；恢复失败显式返回错误并保留 marker。
    /// 只剩当前不可用的 macOS 网络服务时也返回 `Ok(None)`：marker 仍保留，但不为此挡住退出。
    ///
    /// Polaris 启动恢复路径（marker 残留 → disableProxy 清理）。本方法是 #8 的可测入口。
    pub fn recover_from_marker(
        &mut self,
    ) -> Result<Option<ProxyMarkerData>, SystemIntegrationError> {
        let mut restored_os = false;
        self.reconcile_marker(&mut restored_os).or_else(|error| {
            log::warn!("恢复系统代理失败，保留 marker 供后续重试：{error}");
            match error {
                SystemIntegrationError::NetworkServiceUnavailable(_) => Ok(None),
                error => Err(error),
            }
        })
    }

    /// **维度7 #8：终态统一清系统代理**（`ensureSystemProxyCleared` 等价物）。
    ///
    /// ## 不变量（为什么必须有）
    ///
    /// 重启 / 切模式 / 起核失败时，**旧会话的系统代理仍指向现已死的端口 → 全网断**。
    /// 故所有「核已死」终态点都必须过这里。上游 `ProxyManager.ts:592-607`：start 的 public 包装
    /// catch 腿统一收口，覆盖全部 start 入口（IPC / 托盘 / 自动连接）与 restart 的 start 腿。
    ///
    /// ## 门控（三层，缺一不可）
    ///
    /// 1. **marker 在**才动手 —— 杜绝误清**用户自配**的代理（marker = 「这代理是我们设的」的唯一凭证）。
    /// 2. **实查仍指向我们**（`points_to_us`：精确 `host:port` 或 `host` 匹配 —— 后者兜 mac
    ///    socks 端口与 http 端口不同的情形）才 disable；否则只清失真 marker。
    ///    无服务 ID 的 macOS 旧 marker 只能只读核对，确有残留时保留记录供处理。
    /// 3. **marker 删除竞态防护**：清失真 marker 前重读，若期间已被新一轮 enable 写了**新** marker
    ///    （`our_host_port` 变了）则保留 —— 否则会删掉新会话的 marker 致其兜底全瞎（上游 C1）。
    ///
    /// ## 幂等
    ///
    /// 无 marker → no-op（**fresh start 无 marker，故正常启动路径调它零副作用**）。
    /// 已清过 → marker 已删 → 再调仍 no-op。故可在每个终态点无脑调，重复调用安全。
    ///
    /// ## 边界：`stopping` 守卫不在此
    ///
    /// 上游 `ensureSystemProxyCleared` 首行是 `if (this.stopping) return`（主动停止/重启中跳过，
    /// 避免清了又被 start reconcile 设回的 C1 竞态）。那是 **lifecycle 状态**，属调用方
    /// （`ProxyRuntime` / `LifecycleGate`）的知识，本 crate 不持有 → **调用方须在非 stopping 语境调用**。
    /// 同理「单飞」（上游 `clearingSystemProxy`）也属调用方：本方法自身幂等，重复调用只是多读一次
    /// marker，不会重复 disable（第一次已清 marker → 第二次门控 1 即返）。
    ///
    /// 返回 `true` = 真的执行了 disable（曾指向我们）；`false` = 无需动作 / 仅清失真 marker。
    pub fn ensure_cleared(&mut self) -> bool {
        let mut restored_os = false;
        if let Err(error) = self.reconcile_marker(&mut restored_os) {
            log::warn!("终态清理系统代理失败，保留 marker 供重试：{error}");
        }
        restored_os
    }

    /// 是否存在接管 marker（终态清理门控用）。
    pub fn has_marker(&self) -> bool {
        !matches!(self.marker.read_checked(), ProxyMarkerRead::Missing)
    }

    /// 检测「**不是我们设的**系统代理」，返回其 `host:port`（无则 `None`）。
    ///
    /// TUN 模式下另有系统代理开着 → 遵循系统代理的应用会绕开 TUN 走那个代理（它可能是别的工具设的、
    /// 也可能是用户自配的），表现为「连上了但部分应用异常」。上层据此发一次性提示（**只提示不动手**：
    /// 动手清用户自配的代理正是 marker 门控立意要禁的 stomp）。
    ///
    /// 判定与 [`ensure_cleared`](Self::ensure_cleared) 的门控 1 **互补而非重复**：
    /// - 有 marker → 系统代理是我们设的 → 不是「别人的」，`None`（此时该管的是 `ensure_cleared`）。
    /// - 无 marker + 实查确有代理 → 别人的，报出去。
    ///
    /// 读不到状态（exec 失败）→ `None`：**宁可不提示，也不拿猜测吓用户**。
    pub fn detect_foreign_proxy(&self) -> Option<String> {
        if !matches!(self.marker.read_checked(), ProxyMarkerRead::Missing) {
            return None;
        }
        let status = self.ops.get_proxy_status().ok()?;
        // `enabled` 与 `has_any_proxy()` **都要**：三平台 get_proxy_status 目前已各自早退（Win 的
        // ProxyEnable=0 / mac 的 !st.enabled / Linux 的三 host 全空），故此处理论上冗余——但那是
        // **它们的**不变式，不是本函数的。显式再判一次，将来任一腿改成「回填 server 但 enabled=false」
        // （Win 注册表 ProxyServer 在 ProxyEnable=0 时依然留值，正是这个形态）也不会退化成误报。
        if !status.enabled || !status.has_any_proxy() {
            return None;
        }
        // 展示优先级 http → https → socks（与 marker 记 `address:http_port` 同口径，取首个非空即可）。
        status
            .http_proxy
            .or(status.https_proxy)
            .or(status.socks_proxy)
    }

    /// disable/recover/ensure 的唯一释放状态机。`restored_os` 只在一次 OS restore/clear 真正成功后置位，
    /// 因而 ensure 的 bool 不会把 marker-only 清理或失败尝试误报成系统写入。
    fn reconcile_marker(
        &mut self,
        restored_os: &mut bool,
    ) -> Result<Option<ProxyMarkerData>, SystemIntegrationError> {
        match self.marker.read_checked() {
            ProxyMarkerRead::Missing => Ok(None),
            ProxyMarkerRead::Legacy(marker) => self.reconcile_legacy_marker(marker, restored_os),
            ProxyMarkerRead::CurrentValidated(marker) => {
                self.reconcile_current_marker(marker, restored_os)
            }
            ProxyMarkerRead::UnsupportedVersion(version) => Err(SystemIntegrationError::proxy(
                format!("系统代理 marker 版本 {version} 不受支持，拒绝恢复"),
            )),
            ProxyMarkerRead::Invalid(error) => Err(SystemIntegrationError::proxy(format!(
                "系统代理 marker 无效，拒绝恢复：{error}"
            ))),
            ProxyMarkerRead::IoError(error) => Err(SystemIntegrationError::proxy(format!(
                "读取系统代理 marker 失败，拒绝恢复：{error}"
            ))),
        }
    }

    fn reconcile_legacy_marker(
        &mut self,
        marker: ProxyMarkerData,
        restored_os: &mut bool,
    ) -> Result<Option<ProxyMarkerData>, SystemIntegrationError> {
        if let Some(restored) = self.ops.reconcile_legacy_proxy_marker(&marker)? {
            *restored_os = restored;
            self.finish_legacy_marker(&marker)?;
            self.original = None;
            return Ok(Some(marker));
        }
        let status = self.ops.get_proxy_status()?;
        if points_to_us(Some(&status), &marker.our_host_port) {
            self.original = marker.original_snapshot();
            match self.original.as_ref() {
                Some(original) => self.ops.restore_original_settings(original)?,
                None => self.ops.clear_proxy()?,
            }
            *restored_os = true;
        } else {
            // A previous native restore may have succeeded before its consumer
            // notification failed. Preserve retry authority until notification settles.
            self.ops.confirm_proxy_settings_changed()?;
        }
        self.finish_legacy_marker(&marker)?;
        self.original = None;
        Ok(Some(marker))
    }

    fn reconcile_current_marker(
        &mut self,
        marker: ProxyMarkerData,
        restored_os: &mut bool,
    ) -> Result<Option<ProxyMarkerData>, SystemIntegrationError> {
        if marker.phase != ProxyMarkerPhase::RestoredPendingClear
            && !self.ops.exact_transaction_available()?
        {
            return Err(SystemIntegrationError::proxy(
                "当前系统代理 marker 需要 exact 恢复能力，但该能力现不可用",
            ));
        }
        let txn_id = marker
            .txn_id
            .as_deref()
            .expect("strict current marker always has txn_id");
        let original = marker
            .exact_original
            .as_ref()
            .expect("strict current marker always has exact_original");
        let apply_base = marker
            .exact_apply_base
            .as_ref()
            .expect("strict current marker always has exact_apply_base");
        let applied = marker
            .exact_applied
            .as_ref()
            .expect("strict current marker always has exact_applied");

        match marker.phase {
            ProxyMarkerPhase::RestoredPendingClear => {
                self.clear_current_marker(txn_id, ProxyMarkerPhase::RestoredPendingClear)?;
            }
            ProxyMarkerPhase::Restoring => {
                let live = self.ops.capture_transaction_snapshot()?;
                let restore_base = marker.exact_restore_base.as_ref().unwrap_or(applied);
                let current = in_service_scope(&live, restore_base);
                // 上次恢复失败后这些值可能又变过：仍停在恢复起点的才写回，其余保留当前值。
                let target = owned_restore_target(original, restore_base, &current, true)?;
                let (from, original) = match &target {
                    Some(target) => (&current, target),
                    None => (restore_base, original),
                };
                match self.ops.snapshot_relation(from, original, &current) {
                    // Commit 可能已成功而 Apply 失败。只读回持久值不能证明系统生效。
                    ProxySnapshotRelation::Exact if original.mac_services.is_empty() => {
                        self.ops.confirm_proxy_settings_changed()?;
                        self.advance_current_phase(
                            txn_id,
                            ProxyMarkerPhase::Restoring,
                            ProxyMarkerPhase::RestoredPendingClear,
                        )?;
                        self.clear_current_marker(txn_id, ProxyMarkerPhase::RestoredPendingClear)?;
                    }
                    ProxySnapshotRelation::Exact
                    | ProxySnapshotRelation::Unchanged
                    | ProxySnapshotRelation::Prefix => {
                        self.restore_current_transaction(
                            &marker,
                            original,
                            &current,
                            &live,
                            restored_os,
                        )?;
                    }
                    ProxySnapshotRelation::Foreign => {
                        return Err(SystemIntegrationError::proxy(
                            "Restoring 系统代理状态已被外部修改，保留 marker 并拒绝覆盖",
                        ));
                    }
                }
            }
            ProxyMarkerPhase::Applying | ProxyMarkerPhase::Owned => {
                let live = self.ops.capture_transaction_snapshot()?;
                let current = in_service_scope(&live, applied);
                let relation = self.ops.snapshot_relation(apply_base, applied, &current);
                let rollback = marker
                    .exact_restore_base
                    .as_ref()
                    .map(|from| self.ops.snapshot_relation(from, apply_base, &current));
                let target = if marker.phase == ProxyMarkerPhase::Owned {
                    owned_restore_target(original, applied, &current, false)?
                } else if rollback.unwrap_or(relation) == ProxySnapshotRelation::Foreign {
                    // 写到一半又被用户改过：先把已写入的值退回 apply_base，再按原值逐项判断。
                    let base = owned_restore_target(apply_base, applied, &current, true)?
                        .unwrap_or_else(|| apply_base.clone());
                    owned_restore_target(original, apply_base, &base, false)?
                        .or_else(|| Some(original.clone()))
                } else {
                    None
                };
                let original = target.as_ref().unwrap_or(original);
                let may_restore = match (&target, rollback) {
                    (Some(target), _) => {
                        self.ops.snapshot_relation(&current, target, &current)
                            != ProxySnapshotRelation::Exact
                    }
                    (None, Some(ProxySnapshotRelation::Exact)) if apply_base == original => {
                        // Registry values may be restored while notification failed.
                        // Do not drop retry authority before that final side effect.
                        self.ops.confirm_proxy_settings_changed()?;
                        false
                    }
                    (None, Some(_)) => true,
                    (None, None) => match relation {
                        ProxySnapshotRelation::Exact => true,
                        ProxySnapshotRelation::Prefix => marker.phase == ProxyMarkerPhase::Applying,
                        ProxySnapshotRelation::Unchanged => {
                            marker.phase == ProxyMarkerPhase::Applying && apply_base != original
                        }
                        ProxySnapshotRelation::Foreign => false,
                    },
                };
                if !may_restore {
                    self.clear_current_marker(txn_id, marker.phase)?;
                } else {
                    validate_restore_scope_with_prior(
                        original,
                        applied,
                        marker.exact_prior_applied.as_ref(),
                        &current,
                    )?;
                    match self
                        .marker
                        .begin_restore(txn_id, marker.phase, &current, target.as_ref())
                    {
                        ProxyMarkerMutationOutcome::Updated => {}
                        ProxyMarkerMutationOutcome::Mismatch => {
                            return Err(SystemIntegrationError::proxy(
                                "系统代理 restore anchor CAS 已失效，停止陈旧恢复",
                            ))
                        }
                        ProxyMarkerMutationOutcome::PersistFailed => {
                            return Err(SystemIntegrationError::proxy(
                                "持久化系统代理 restore anchor 失败，保留 marker 供重试",
                            ))
                        }
                    }
                    self.restore_current_transaction(
                        &marker,
                        original,
                        &current,
                        &live,
                        restored_os,
                    )?;
                }
            }
        }
        self.original = None;
        Ok(Some(marker))
    }

    fn restore_current_transaction(
        &self,
        marker: &ProxyMarkerData,
        original: &ProxyTransactionSnapshot,
        current: &ProxyTransactionSnapshot,
        live: &ProxyTransactionSnapshot,
        restored_os: &mut bool,
    ) -> Result<(), SystemIntegrationError> {
        let txn_id = marker
            .txn_id
            .as_deref()
            .expect("strict current marker always has txn_id");
        let applied = marker
            .exact_applied
            .as_ref()
            .expect("strict current marker always has exact_applied");
        validate_restore_scope_with_prior(
            original,
            applied,
            marker.exact_prior_applied.as_ref(),
            current,
        )?;
        // Helper 要求目标与现状的服务集合一致：新增服务的目标就是它的当前值，不会被写。
        // 现状里一个服务都没有时无从写起，直接核对下面的不可管理服务。
        if original.mac_services.is_empty() || !live.mac_services.is_empty() {
            self.ops
                .restore_transaction(&in_service_scope(original, live), live)?;
            *restored_os = true;
        }
        for service in &applied.mac_services {
            let listed =
                |now: &crate::proxy::MacProxyServiceSnapshot| now.service_id == service.service_id;
            if !live.mac_services.iter().any(listed) && self.ops.mac_service_holds_proxy(service)? {
                return Err(SystemIntegrationError::NetworkServiceUnavailable(
                    service.service_name.clone(),
                ));
            }
        }
        self.advance_current_phase(
            txn_id,
            ProxyMarkerPhase::Restoring,
            ProxyMarkerPhase::RestoredPendingClear,
        )?;
        self.clear_current_marker(txn_id, ProxyMarkerPhase::RestoredPendingClear)
    }

    fn advance_current_phase(
        &self,
        txn_id: &str,
        expected: ProxyMarkerPhase,
        next: ProxyMarkerPhase,
    ) -> Result<(), SystemIntegrationError> {
        match self.marker.update_current_phase(txn_id, expected, next) {
            ProxyMarkerMutationOutcome::Updated => Ok(()),
            ProxyMarkerMutationOutcome::Mismatch => Err(SystemIntegrationError::proxy(
                "系统代理 marker 阶段 CAS 已失效，停止陈旧恢复",
            )),
            ProxyMarkerMutationOutcome::PersistFailed => Err(SystemIntegrationError::proxy(
                "持久化系统代理恢复阶段失败，保留 marker 供重试",
            )),
        }
    }

    fn clear_current_marker(
        &self,
        txn_id: &str,
        expected: ProxyMarkerPhase,
    ) -> Result<(), SystemIntegrationError> {
        match self.marker.clear_current(txn_id, expected) {
            ProxyMarkerMutationOutcome::Updated => Ok(()),
            ProxyMarkerMutationOutcome::Mismatch => Err(SystemIntegrationError::proxy(
                "系统代理 marker 清理 CAS 已失效，停止陈旧清理",
            )),
            ProxyMarkerMutationOutcome::PersistFailed => Err(SystemIntegrationError::proxy(
                "删除系统代理 marker 失败，保留 marker 供重试",
            )),
        }
    }

    fn finish_legacy_marker(&self, marker: &ProxyMarkerData) -> Result<(), SystemIntegrationError> {
        match self.marker.clear_legacy_if_current(marker) {
            ProxyMarkerMutationOutcome::Updated => Ok(()),
            ProxyMarkerMutationOutcome::Mismatch => Err(SystemIntegrationError::proxy(
                "legacy 系统代理 marker 已变化，停止陈旧清理",
            )),
            ProxyMarkerMutationOutcome::PersistFailed => Err(SystemIntegrationError::proxy(
                "删除 legacy 系统代理 marker 失败，保留 marker 供重试",
            )),
        }
    }
}

/// `ours` 换上现状里的例外清单，其余不变。
fn with_live_bypass(
    ours: &ProxyTransactionSnapshot,
    current: &ProxyTransactionSnapshot,
) -> ProxyTransactionSnapshot {
    let mut ours = ours.clone();
    if let (Some(ours), Some(now)) = (&mut ours.windows_registry, &current.windows_registry) {
        ours.proxy_override.clone_from(&now.proxy_override);
    }
    if let (Some(ours), Some(now)) = (&mut ours.linux_gsettings, &current.linux_gsettings) {
        ours.ignore_hosts.clone_from(&now.ignore_hosts);
    }
    for service in &mut ours.mac_services {
        if let Some(now) = current.mac_services.iter().find(|now| {
            now.service_id == service.service_id
                && now.protocol_enabled == service.protocol_enabled
                && now.matches_except_bypass(service)
        }) {
            service.clone_from(now);
        }
    }
    ours
}

// `ours` 是仍归 Polaris 的值：与它相同的写回原值，其余保留当前值。
// `partial` 表示上次写入可能只完成一半，已经等于原值的也算 Polaris 写回的，不当成用户改动。
// 已核对相同的 service ID 集。每个端点的开关、主机和端口必须一起保留，
// 否则会把用户的主机和 Polaris 的端口拼成一个从未配置过的代理。
fn owned_restore_target(
    original: &ProxyTransactionSnapshot,
    ours: &ProxyTransactionSnapshot,
    current: &ProxyTransactionSnapshot,
    partial: bool,
) -> Result<Option<ProxyTransactionSnapshot>, SystemIntegrationError> {
    if let (Some(ours), Some(now)) = (&ours.windows_registry, &current.windows_registry) {
        if now == ours {
            return Ok(None);
        }
        let mut target = original.clone();
        let dest = target
            .windows_registry
            .as_mut()
            .expect("validated registry");
        let edited = now.proxy_server != ours.proxy_server
            && !(partial && now.proxy_server == dest.proxy_server);
        if edited {
            dest.proxy_server.clone_from(&now.proxy_server);
        }
        // 用户换成自己的地址时开关随之保留，不能按接管前的状态替他关掉。
        if edited || now.proxy_enable != ours.proxy_enable {
            dest.proxy_enable = now.proxy_enable;
        }
        if now.proxy_override != ours.proxy_override {
            dest.proxy_override.clone_from(&now.proxy_override);
        }
        return Ok(Some(target));
    }
    if let (Some(ours), Some(now)) = (&ours.linux_gsettings, &current.linux_gsettings) {
        if now == ours {
            return Ok(None);
        }
        let (ours, now) = (ours.raw_values(), now.raw_values());
        let mut target = original.clone();
        let mut dest = target
            .linux_gsettings
            .as_mut()
            .expect("validated gsettings")
            .raw_values_mut();
        // HTTP、HTTPS、SOCKS 各自的主机和端口一起保留。
        let endpoints = [0..3, 3..5, 5..7];
        let edited = endpoints.clone().map(|mut endpoint| {
            endpoint.any(|key| now[key] != ours[key] && !(partial && now[key] == *dest[key]))
        });
        let any_edited = edited.contains(&true);
        // 为用户的新地址保留 manual 时，原先没在用的旧地址不能随之生效。
        let clear_idle = any_edited && now[8] == "'manual'" && *dest[8] != "'manual'";
        for (endpoint, edited) in endpoints.into_iter().zip(edited) {
            if edited {
                for key in endpoint {
                    *dest[key] = now[key].to_owned();
                }
            } else if clear_idle {
                *dest[endpoint.start] = "''".into();
            }
        }
        let [.., ignore_hosts, mode] = &mut dest;
        if now[7] != ours[7] {
            **ignore_hosts = now[7].to_owned();
        }
        // 同 Windows：换成自己的地址并在用时，模式随之保留。
        if any_edited || now[8] != ours[8] {
            **mode = now[8].to_owned();
        }
        return Ok(Some(target));
    }
    if current.mac_services.is_empty() {
        return Ok(None);
    }
    let mut target = original.clone();
    let mut changed = false;
    for service in &mut target.mac_services {
        let by_id = |s: &&crate::proxy::MacProxyServiceSnapshot| s.service_id == service.service_id;
        let owned = ours
            .mac_services
            .iter()
            .find(by_id)
            .expect("validated applied service");
        let now = current
            .mac_services
            .iter()
            .find(by_id)
            .expect("validated current service");
        if now.touched == owned.touched {
            continue;
        }
        changed = true;
        if !now.had_proxy_protocol {
            service.clone_from(now);
            continue;
        }
        if service.clear_on_restore {
            return Err(SystemIntegrationError::ProxyOwnershipChanged);
        }
        let live = now.touched.as_ref().expect("validated live members");
        let ours = owned.touched.as_ref().expect("validated applied members");
        let dest = service
            .touched
            .as_mut()
            .expect("validated original members");
        let before_present = service.had_proxy_protocol;
        if !before_present {
            service.had_proxy_protocol = true;
            service
                .configuration_plist
                .clone_from(&now.configuration_plist);
            dest.protocol_present = true;
        }
        if live.protocol_enabled != ours.protocol_enabled || !before_present {
            service.protocol_enabled = now.protocol_enabled;
            dest.protocol_enabled = live.protocol_enabled;
        }
        if (&live.http_enabled, &live.http_host, &live.http_port)
            != (&ours.http_enabled, &ours.http_host, &ours.http_port)
        {
            dest.http_enabled.clone_from(&live.http_enabled);
            dest.http_host.clone_from(&live.http_host);
            dest.http_port.clone_from(&live.http_port);
        }
        if (&live.https_enabled, &live.https_host, &live.https_port)
            != (&ours.https_enabled, &ours.https_host, &ours.https_port)
        {
            dest.https_enabled.clone_from(&live.https_enabled);
            dest.https_host.clone_from(&live.https_host);
            dest.https_port.clone_from(&live.https_port);
        }
        if (&live.socks_enabled, &live.socks_host, &live.socks_port)
            != (&ours.socks_enabled, &ours.socks_host, &ours.socks_port)
        {
            dest.socks_enabled.clone_from(&live.socks_enabled);
            dest.socks_host.clone_from(&live.socks_host);
            dest.socks_port.clone_from(&live.socks_port);
        }
        if live.exceptions != ours.exceptions {
            dest.exceptions.clone_from(&live.exceptions);
        }
    }
    Ok(changed.then_some(target))
}

/// 按 `scope` 的网络服务取 `values`；`values` 里没有的服务沿用 `scope` 的值。
fn in_service_scope(
    values: &ProxyTransactionSnapshot,
    scope: &ProxyTransactionSnapshot,
) -> ProxyTransactionSnapshot {
    let missing_from = |services: &[crate::proxy::MacProxyServiceSnapshot], id: &str| {
        !services.iter().any(|service| service.service_id == id)
    };
    let mut aligned = values.clone();
    aligned
        .mac_services
        .retain(|value| !missing_from(&scope.mac_services, &value.service_id));
    aligned.mac_services.extend(
        scope
            .mac_services
            .iter()
            .filter(|service| missing_from(&values.mac_services, &service.service_id))
            .cloned(),
    );
    aligned
}

/// Removing or disabling a macOS Proxies protocol also affects unowned keys.
/// Compare with persisted applied authority, never with a fresh live capture.
/// Recovery may also use the prior Owned applied snapshot persisted during replacement.
/// Existing protocols restore only touched members and keep concurrent PAC changes.
fn validate_restore_scope(
    original: &ProxyTransactionSnapshot,
    applied: &ProxyTransactionSnapshot,
    current: &ProxyTransactionSnapshot,
) -> Result<(), SystemIntegrationError> {
    validate_restore_scope_with_prior(original, applied, None, current)
}

fn validate_restore_scope_with_prior(
    original: &ProxyTransactionSnapshot,
    applied: &ProxyTransactionSnapshot,
    prior_applied: Option<&ProxyTransactionSnapshot>,
    current: &ProxyTransactionSnapshot,
) -> Result<(), SystemIntegrationError> {
    for original in original
        .mac_services
        .iter()
        .filter(|service| !service.protocol_enabled && !service.clear_on_restore)
    {
        let live = current
            .mac_services
            .iter()
            .find(|service| service.service_id == original.service_id)
            .ok_or_else(|| {
                SystemIntegrationError::proxy("macOS restore live service scope missing")
            })?;
        if !live.had_proxy_protocol || (original.had_proxy_protocol && !live.protocol_enabled) {
            continue;
        }
        let owned = applied
            .mac_services
            .iter()
            .find(|service| service.service_id == original.service_id)
            .ok_or_else(|| {
                SystemIntegrationError::proxy("macOS restore applied service scope missing")
            })?;
        let matches_owned = |owned: &crate::proxy::MacProxyServiceSnapshot| {
            live.protocol_enabled == owned.protocol_enabled
                && (live.configuration_plist == owned.configuration_plist
                    || (original.had_proxy_protocol && live.matches_except_bypass(owned)))
        };
        let matches_prior = prior_applied
            .and_then(|prior| {
                prior
                    .mac_services
                    .iter()
                    .find(|service| service.service_id == original.service_id)
            })
            .is_some_and(matches_owned);
        if !matches_owned(owned) && !matches_prior {
            return Err(SystemIntegrationError::proxy(
                "macOS Proxies protocol 含未归属字段，保留 marker 并拒绝移除或停用",
            ));
        }
    }
    Ok(())
}

/// Legacy web endpoints must match host AND port. A differing web endpoint
/// is a foreign change, even when another protocol still points to us.
/// The old marker lacks a SOCKS port: host-only compatibility is confined to
/// that protocol; it never authorizes a different HTTP/HTTPS port.
pub(super) fn points_to_us(status: Option<&SystemProxyStatus>, marker_host_port: &str) -> bool {
    let Some(status) = status else {
        return false;
    };
    if !status.enabled {
        return false;
    }
    let web = [&status.http_proxy, &status.https_proxy];
    if web
        .iter()
        .any(|endpoint| endpoint.as_deref().is_some_and(|p| p != marker_host_port))
    {
        return false;
    }
    let marker_host = marker_host_port.rsplit_once(':').map(|(host, _)| host);
    let socks = status.socks_proxy.as_deref().is_some_and(|proxy| {
        marker_host.is_some() && proxy.rsplit_once(':').map(|(host, _)| host) == marker_host
    });
    if status.socks_proxy.is_some() && !socks {
        return false;
    }
    web.iter()
        .any(|endpoint| endpoint.as_deref() == Some(marker_host_port))
        || socks
}
