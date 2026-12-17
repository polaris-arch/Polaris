//! iOS 的 VPN 进程比 App 活得久。App 离开前台时把显示中的测速值存一份；App 被杀后重开并接管
//! 同一次会话时放回账本。换了会话、节点参数或测速 URL 的值不放回，有效期仍按原测量时刻算。

use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::{BTreeMap, CoreInstance, LedgerEntry, MeasurementLedger, ReadContext, ResultIdentity};
use crate::commands::speedtest::{result_key, MeasurePath, SpeedTestOrigin};

#[derive(Serialize, Deserialize)]
pub(super) struct Saved {
    session: String,
    url_digest: String,
    metered: Option<bool>,
    values: Vec<SavedValue>,
}

#[derive(Serialize, Deserialize)]
struct SavedValue {
    id: String,
    path: MeasurePath,
    connection: String,
    latency: u32,
    measured_at: u64,
}

impl MeasurementLedger {
    /// `rows` 是界面正在显示的那一份：仍有效的、或只是过了有效期的数值。
    pub(super) fn shown_values(
        &self,
        rows: &Value,
        session: String,
        url_digest: String,
        connections: &BTreeMap<String, String>,
    ) -> Saved {
        let mut values = Vec::new();
        for (id, row) in rows.as_object().into_iter().flatten() {
            let Some(connection) = connections.get(id) else {
                continue;
            };
            let native = &row["nativeHttp"];
            let candidate = if native.is_object() {
                native
            } else {
                &row["candidate"]
            };
            for (path, record) in [
                (MeasurePath::Candidate, candidate),
                (MeasurePath::System, &row["system"]),
                (MeasurePath::Selected, &row["selected"]),
            ] {
                let shown = record["state"] == "success" || record["reason"] == "expired";
                if !shown || record["disconnected"] == true || record["bindingMismatch"] == true {
                    continue;
                }
                if let (Some(latency), Some(measured_at)) = (
                    record["latency"]
                        .as_u64()
                        .and_then(|ms| u32::try_from(ms).ok()),
                    record["identity"]["measuredAt"].as_u64(),
                ) {
                    values.push(SavedValue {
                        id: id.clone(),
                        path,
                        connection: connection.clone(),
                        latency,
                        measured_at,
                    });
                }
            }
        }
        Saved {
            session,
            url_digest,
            metered: self.lock().metered,
            values,
        }
    }

    pub(super) fn restore(
        &self,
        saved: Saved,
        session: &str,
        emission_digest: &str,
        context: &ReadContext<'_>,
    ) {
        let Some(generation) = context.main_generation else {
            return;
        };
        if saved.session != session || saved.url_digest != context.url_digest {
            return;
        }
        let mut inner = self.lock();
        for value in saved.values {
            if context.main_connections.get(&value.id) != Some(&value.connection) {
                continue;
            }
            let identity = ResultIdentity {
                // 本进程的运行号从 1 起，任何新结果都取代它。
                run: 0,
                seq: value.measured_at,
                origin: SpeedTestOrigin::Manual,
                scope: None,
                path: value.path,
                url_digest: saved.url_digest.clone(),
                instance: CoreInstance::Main {
                    generation,
                    start_time: None,
                },
                config_digest: Some(emission_digest.to_owned()),
                core_binary_sha256: context.core_binary_sha256.flatten().map(str::to_owned),
                node_fingerprint: context.fingerprints.get(&value.id).cloned(),
                network_epoch: context.network_epoch,
                measured_at: value.measured_at,
                binding: None,
            };
            inner
                .entries
                .entry(result_key(&value.id, &identity))
                .or_insert(LedgerEntry {
                    measured: Ok(value.latency),
                    identity,
                    connection_digest: Some(value.connection),
                    pool_graph: None,
                    ios_measurement_epoch: context.ios_measurement_epoch.map(str::to_owned),
                    foreground_epoch: self.foreground_epoch(),
                    metered: saved.metered,
                    consecutive_failures: 0,
                    last_ok_at: Some(value.measured_at),
                    recorded_mono: super::mono_now_ms(),
                    period_factor: 1,
                });
        }
        drop(inner);
        self.bump();
    }
}

#[cfg(target_os = "ios")]
const FILE: &str = "measurements.json";

#[cfg(target_os = "ios")]
fn session_key(session_id: &str, request_id: &str, extension_generation: u64) -> String {
    format!("{session_id}/{request_id}/{extension_generation}")
}

#[cfg(target_os = "ios")]
fn view(
    config: &Value,
    generation: u64,
    binary_sha256: Option<String>,
) -> crate::runtime::measurement_scheduler::LedgerView {
    crate::runtime::measurement_scheduler::LedgerView::new(
        config,
        Some(generation),
        None,
        polaris_helper_proto::Platform::Ios,
    )
    .with_core_binary_sha256(binary_sha256)
}

/// App 离开前台时调用：被划掉或被系统回收之前必经这一步。
#[cfg(target_os = "ios")]
pub(crate) fn save(app: tauri::AppHandle) {
    tauri::async_runtime::spawn_blocking(move || {
        use tauri::Manager;
        let runtime = app.state::<crate::runtime::AppRuntime>();
        let proxy = runtime.proxy();
        let generation = proxy.core_generation();
        let observed = proxy.ios_observed_read(generation);
        let Some(session) =
            proxy.with_ios_traffic_history_owner(generation, observed.as_deref(), |owner| {
                session_key(
                    &owner.session_id,
                    &owner.request_id,
                    owner.extension_generation,
                )
            })
        else {
            return;
        };
        let (Ok(config), Some(snapshot)) = (
            runtime.config().current_snapshot(),
            super::display::snapshot(&app).data,
        ) else {
            return;
        };
        let view = view(&config, generation, None);
        let saved = super::global().shown_values(
            &snapshot["rows"],
            session,
            view.url_digest.clone(),
            view.main_connections(),
        );
        if saved.values.is_empty() {
            return;
        }
        let written = serde_json::to_string(&saved)
            .map_err(|error| error.to_string())
            .and_then(|text| {
                polaris_store::fs::durable_atomic_write(
                    &runtime.config().dir().join(FILE),
                    &text,
                    "relaunch",
                )
                .map_err(|error| error.to_string())
            });
        if let Err(error) = written {
            log::warn!("测速值未能留给下次打开：{error}");
        }
    });
}

/// 首次接管一个仍在运行的会话时调用。
#[cfg(target_os = "ios")]
pub(crate) fn restore(
    dir: &std::path::Path,
    config: &Value,
    session: &tauri_plugin_polaris_ios::ObservedSessionReceipt,
    (generation, epoch, emission_digest, binary_sha256): (u64, &str, &str, &str),
) {
    let Some(saved) = std::fs::read_to_string(dir.join(FILE))
        .ok()
        .and_then(|text| serde_json::from_str::<Saved>(&text).ok())
    else {
        return;
    };
    let session = session_key(
        session.session_id(),
        session.request_id(),
        session.extension_generation(),
    );
    let view = view(config, generation, Some(binary_sha256.to_owned()));
    let ledger = super::global();
    let cap = |_: &str, _: &LedgerEntry| 0;
    let mut context = view.read(&cap, ledger, 0);
    context.ios_measurement_epoch = Some(epoch);
    ledger.restore(saved, &session, emission_digest, &context);
}
