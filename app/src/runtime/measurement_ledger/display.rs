//! Read-only UI projection of the one measurement ledger. Purpose, instance and URL
//! remain separate; a numeric event is never an independent source of currentness.
use std::collections::{BTreeMap, BTreeSet};

use serde_json::{json, Value};

use super::{global, ledger_stale, LedgerEntry, LedgerStale, MeasurementLedger, ReadContext};
use crate::commands::{
    config::{apply_frontend_view, config_content_hash_from_canonical},
    speedtest::{CoreInstance, MeasurePath, StaleReason},
};
use crate::response::ApiResponse;
use crate::runtime::{
    config::ConfigManager,
    measurement_scheduler::{
        self, freshness_period_index, indexed_entry_freshness_cap_ms, LedgerView,
    },
    proxy::ProxyRuntime,
    AppRuntime,
};

fn stale_code(reason: LedgerStale) -> &'static str {
    match reason {
        LedgerStale::Identity(StaleReason::Instance) => "instanceChanged",
        LedgerStale::Identity(StaleReason::NodeFingerprint) => "nodeChanged",
        LedgerStale::Identity(StaleReason::NetworkEpoch) => "networkChanged",
        LedgerStale::Expired => "expired",
        LedgerStale::ForegroundEpoch => "foregroundChanged",
    }
}

#[derive(Clone)]
pub(super) struct Skipped {
    pub(super) reason: &'static str,
    pub(super) identity: crate::commands::speedtest::ResultIdentity,
    connection_digest: String,
    ios_measurement_epoch: Option<String>,
}

impl MeasurementLedger {
    pub(crate) fn has_display_records(&self) -> bool {
        let inner = self.lock();
        !inner.entries.is_empty() || !inner.display_skipped.is_empty()
    }

    pub(crate) fn set_display_skipped(
        &self,
        members: &[String],
        skipped: &[(String, &'static str)],
        identity: crate::commands::speedtest::ResultIdentity,
        connections: &BTreeMap<String, String>,
        ios_measurement_epoch: Option<&str>,
    ) {
        let mut inner = self.lock();
        for id in members {
            if inner
                .display_skipped
                .get(id)
                .is_some_and(|old| old.identity.run <= identity.run)
            {
                inner.display_skipped.remove(id);
            }
        }
        for (id, reason) in skipped.iter().take(super::HARD_CAP) {
            let Some(digest) = connections.get(id) else {
                continue;
            };
            if inner
                .display_skipped
                .get(id)
                .is_some_and(|old| old.identity.run > identity.run)
                || inner
                    .entries
                    .iter()
                    .any(|(key, entry)| key.node_id == *id && entry.identity.run > identity.run)
            {
                continue;
            }
            inner.display_skipped.insert(
                id.clone(),
                Skipped {
                    reason,
                    identity: identity.clone(),
                    connection_digest: digest.clone(),
                    ios_measurement_epoch: ios_measurement_epoch.map(str::to_owned),
                },
            );
        }
        while inner.display_skipped.len() > super::HARD_CAP {
            let Some(id) = inner
                .display_skipped
                .iter()
                .min_by_key(|(_, value)| value.identity.run)
                .map(|(id, _)| id.clone())
            else {
                break;
            };
            inner.display_skipped.remove(&id);
        }
        drop(inner);
        self.bump();
    }

    /// At most the ledger's existing hard bound plus bounded skip markers. Missing
    /// nodes are unmeasured in the UI, not failed. All record reads hold one lock.
    pub(crate) fn display_rows(
        &self,
        context: &ReadContext<'_>,
        emission_digest: Option<&str>,
        connections: &crate::runtime::node_fingerprints::MeasurementConnections,
    ) -> Value {
        let inner = self.lock();
        let mut latest: BTreeMap<(&str, MeasurePath), &LedgerEntry> = BTreeMap::new();
        for (key, entry) in &inner.entries {
            if entry.ios_measurement_epoch.as_deref() != context.ios_measurement_epoch
                || !context.fingerprints.contains_key(&key.node_id)
            {
                continue;
            }
            let slot = (key.node_id.as_str(), key.path);
            let rank = |e: &LedgerEntry| {
                (
                    e.identity.url_digest == context.url_digest,
                    e.identity.run,
                    e.identity.seq,
                )
            };
            if latest
                .get(&slot)
                .is_none_or(|previous| rank(entry) > rank(previous))
            {
                latest.insert(slot, entry);
            }
        }
        let mut rows = serde_json::Map::new();
        for ((id, purpose), entry) in latest {
            let wrong_url = entry.identity.url_digest != context.url_digest;
            let incomplete = entry.connection_digest.is_none()
                || entry.identity.node_fingerprint.is_none()
                || matches!(entry.identity.instance, CoreInstance::Main { .. })
                    && emission_digest.is_none();
            let changed_connection = entry.connection_digest.as_ref()
                != connections
                    .for_temp(entry.identity.instance == CoreInstance::Temp)
                    .get(id);
            let changed_config = matches!(entry.identity.instance, CoreInstance::Main { .. })
                && entry.identity.config_digest.as_deref() != emission_digest;
            // Leaving the app does not age a value: only its time window, its identity and
            // a change of network do. The stricter foreground rule is for automatic selection.
            let changed_network = entry
                .metered
                .zip(inner.metered)
                .is_some_and(|(then, now)| then != now);
            let stale = ledger_stale(
                entry,
                id,
                &ReadContext {
                    foreground_epoch: None,
                    ..*context
                },
            );
            let state = if wrong_url
                || incomplete
                || changed_config
                || changed_connection
                || changed_network
                || stale.is_some()
            {
                "expired"
            } else if entry.measured.is_ok() {
                "success"
            } else {
                "failed"
            };
            let reason = if wrong_url {
                Some("urlChanged")
            } else if incomplete {
                Some("identityUnknown")
            } else if changed_config {
                Some("configurationChanged")
            } else if changed_connection {
                Some("connectionChanged")
            } else if changed_network {
                Some("networkChanged")
            } else if stale.is_some() {
                stale.map(stale_code)
            } else {
                None
            };
            let cap = (context.freshness_cap_ms)(id, entry);
            let value = json!({
                "state": state, "reason": reason,
                "latency": entry.measured.ok(), "failure": entry.measured.err().map(|e|e.to_json()),
                "identity": {
                    "run": entry.identity.run.to_string(),
                    "seq": entry.identity.seq,
                    "origin": entry.identity.origin.as_str(),
                    "measuredAt": entry.identity.measured_at,
                },
                "disconnected": entry.identity.instance == CoreInstance::Temp,
                "bindingMismatch": entry.identity.binding == Some(crate::commands::speedtest::BindingVerdict::Mismatch),
                "expiresAt": entry.identity.measured_at.saturating_add(cap),
            });
            rows.entry(id.to_owned()).or_insert_with(|| json!({}))[purpose.as_str()] = value;
        }
        for (id, skip) in &inner.display_skipped {
            if skip.ios_measurement_epoch.as_deref() != context.ios_measurement_epoch {
                continue;
            }
            let valid_instance = match skip.identity.instance {
                CoreInstance::Temp => context.main_generation.is_none(),
                CoreInstance::Main { generation, .. } => {
                    context.main_generation == Some(generation)
                        && skip.identity.config_digest.as_deref() == emission_digest
                        && emission_digest.is_some()
                }
            };
            if connections
                .for_temp(skip.identity.instance == CoreInstance::Temp)
                .get(id)
                == Some(&skip.connection_digest)
                && valid_instance
                && skip.identity.url_digest == context.url_digest
                && skip.identity.network_epoch == context.network_epoch
                && context.now_ms >= skip.identity.measured_at
                && context.now_ms.saturating_sub(skip.identity.measured_at) <= 30 * 60 * 1000
            {
                rows.entry(id.clone()).or_insert_with(|| json!({}))["notIncluded"] =
                    json!(skip.reason);
            }
        }
        Value::Object(rows)
    }
}

/// Configuration and runtime are sampled on both sides. A changing input returns
/// no apparently current rows; the window feed will read again on its next event.
fn snapshot_for_runtime(runtime: &AppRuntime) -> ApiResponse<Value> {
    snapshot_for(runtime.config(), runtime.proxy(), || {
        runtime
            .measurement_scheduler
            .get()
            .map(std::sync::Arc::as_ref)
    })
}

/// Native pages only get a bounded projection of checked ledger values.
/// A missing row in a consistent publication is different from a failed read.
pub(crate) mod native {
    use super::*;

    #[derive(PartialEq, Eq)]
    pub(crate) struct MeasurementSnapshot {
        pub(crate) config_version: String,
        pub(crate) generation: Option<u64>,
        pub(crate) ios_epoch: Option<String>,
        pub(crate) rows: BTreeMap<String, NodeMeasurements>,
    }

    #[derive(PartialEq, Eq)]
    pub(crate) struct NodeMeasurements {
        pub(crate) candidate: Measurement,
        pub(crate) current: Measurement,
    }

    #[derive(PartialEq, Eq)]
    pub(crate) enum Measurement {
        Unmeasured,
        Skipped(String),
        Paused,
        Unconfirmed,
        Expired,
        Failed { timed_out: bool, expires_at: u64 },
        Measured { milliseconds: u32, expires_at: u64 },
    }

    pub(crate) fn snapshot(runtime: &AppRuntime) -> ApiResponse<MeasurementSnapshot> {
        let read = snapshot_for_runtime(runtime);
        match read.data.and_then(project) {
            Some(snapshot) => ApiResponse::ok(snapshot),
            None => ApiResponse::err_with_code(
                read.error
                    .unwrap_or_else(|| "Measurement display is temporarily unavailable.".into()),
                "MEASUREMENT_DISPLAY_UNAVAILABLE",
            ),
        }
    }

    fn project(snapshot: Value) -> Option<MeasurementSnapshot> {
        if snapshot["consistent"].as_bool() != Some(true) {
            return None;
        }
        let now = snapshot["now"].as_u64()?;
        let mut rows = BTreeMap::new();
        for (id, row) in snapshot["rows"].as_object()? {
            let native = row.get("nativeHttp");
            // Native-managed nodes cannot reuse an App candidate while their
            // native owner has not produced its first sample.
            let candidate = match native {
                Some(record) if record.is_null() => Measurement::Unmeasured,
                Some(record) => observation(Some(record), now),
                None => match row["notIncluded"].as_str() {
                    Some(reason) => Measurement::Skipped(reason.to_owned()),
                    None => {
                        let sample = observation(row.get("candidate"), now);
                        // A pause stops scheduled probes, not the manual result just requested.
                        let manual = matches!(
                            sample,
                            Measurement::Measured { .. } | Measurement::Failed { .. }
                        ) && row["candidate"]["identity"]["origin"] == "manual";
                        if row["paused"] == true && !manual {
                            Measurement::Paused
                        } else {
                            sample
                        }
                    }
                },
            };
            // Compare App runs by their sequence; compare native samples by
            // measurement time only after finding the latest App receipt.
            let app = ["candidate", "system", "selected"]
                .into_iter()
                .filter_map(|path| row.get(path))
                .filter_map(|record| {
                    let identity = record.get("identity")?;
                    Some((
                        (
                            identity["run"].as_str()?.parse::<u64>().ok()?,
                            identity["seq"].as_u64()?,
                        ),
                        record,
                    ))
                })
                .max_by_key(|(sequence, _)| *sequence)
                .map(|(_, record)| record);
            let latest = native
                .filter(|record| record["identity"]["measuredAt"].as_u64().is_some())
                .filter(|record| {
                    app.is_none_or(|app| {
                        record["identity"]["measuredAt"].as_u64()
                            >= app["identity"]["measuredAt"].as_u64()
                    })
                })
                .or(app);
            rows.insert(
                id.to_owned(),
                NodeMeasurements {
                    candidate,
                    current: observation(latest, now),
                },
            );
        }
        Some(MeasurementSnapshot {
            config_version: snapshot["configVersion"].as_str()?.to_owned(),
            generation: snapshot["generation"].as_u64(),
            ios_epoch: snapshot["iosMeasurementEpoch"].as_str().map(str::to_owned),
            rows,
        })
    }

    fn observation(record: Option<&Value>, now: u64) -> Measurement {
        let Some(record) = record else {
            return Measurement::Unmeasured;
        };
        let (Some(measured_at), Some(expires_at)) = (
            record["identity"]["measuredAt"].as_u64(),
            record["expiresAt"].as_u64(),
        ) else {
            return Measurement::Unconfirmed;
        };
        if now < measured_at || record["bindingMismatch"].as_bool() == Some(true) {
            return Measurement::Unconfirmed;
        }
        match record["state"].as_str() {
            Some("expired") if record["reason"].as_str() != Some("expired") => {
                Measurement::Unconfirmed
            }
            Some("expired" | "success" | "failed") if now > expires_at => Measurement::Expired,
            Some("expired") => Measurement::Expired,
            Some("success") => record["latency"]
                .as_u64()
                .and_then(|milliseconds| u32::try_from(milliseconds).ok())
                .map_or(Measurement::Unconfirmed, |milliseconds| {
                    Measurement::Measured {
                        milliseconds,
                        expires_at,
                    }
                }),
            Some("failed") => Measurement::Failed {
                timed_out: record["failure"]["kind"].as_str() == Some("timeout"),
                expires_at,
            },
            _ => Measurement::Unconfirmed,
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        fn publication(consistent: bool, rows: Value) -> Value {
            json!({
                "consistent": consistent,
                "generation": 7,
                "configVersion": "same-config",
                "now": 800,
                "rows": rows,
            })
        }

        fn sample(run: u32, milliseconds: u32) -> Value {
            json!({
                "state": "success",
                "expiresAt": 1000,
                "identity": {"run": run.to_string(), "seq": 1, "measuredAt": 750},
                "latency": milliseconds
            })
        }

        #[test]
        fn inconsistent_read_cannot_replace_the_last_valid_rows_with_an_empty_table() {
            assert!(project(publication(false, json!({}))).is_none());
            let valid = project(publication(true, json!({}))).unwrap();
            assert!(valid.rows.is_empty());
            assert_eq!(valid.generation, Some(7));
            assert_eq!(valid.config_version, "same-config");
        }

        #[test]
        fn pause_only_applies_to_scheduled_candidates_without_a_native_owner_or_skip() {
            let config = json!({"servers":[
                {"id":"empty","subscriptionId":"sub"}, {"id":"tested","subscriptionId":"sub"},
                {"id":"skip","subscriptionId":"sub"}, {"id":"native","subscriptionId":"sub"},
                {"id":"other","subscriptionId":"different"}, {"id":"local"},
                {"id":"manual","subscriptionId":"sub"}, {"id":"stale","subscriptionId":"sub"}
            ]});
            let mut manual = sample(3, 57);
            manual["identity"]["origin"] = json!("manual");
            let mut stale = manual.clone();
            stale["expiresAt"] = json!(500);
            let mut rows = json!({
                "tested":{"candidate":sample(1,60),"system":sample(2,32)},
                "manual":{"candidate":manual}, "stale":{"candidate":stale},
                "skip":{"notIncluded":"notInPool"}, "native":{"nativeHttp":null}
            });
            let mut schedule = json!({"state":"waiting","subscriptions":{"sub":{}}});
            mark_paused_candidates(&mut rows, &config, &schedule);
            assert!(rows.get("empty").is_none());
            schedule["state"] = json!("paused");
            mark_paused_candidates(&mut rows, &config, &schedule);
            let snapshot = project(publication(true, rows)).unwrap();
            let rows = snapshot.rows;
            assert_eq!(rows.len(), 6);
            assert!(matches!(
                rows["manual"].candidate,
                Measurement::Measured {
                    milliseconds: 57,
                    ..
                }
            ));
            assert!(matches!(rows["stale"].candidate, Measurement::Paused));
            assert!(matches!(rows["empty"].candidate, Measurement::Paused));
            assert!(matches!(rows["tested"].candidate, Measurement::Paused));
            assert!(matches!(
                rows["tested"].current,
                Measurement::Measured {
                    milliseconds: 32,
                    ..
                }
            ));
            assert!(matches!(rows["skip"].candidate, Measurement::Skipped(_)));
            assert!(matches!(rows["native"].candidate, Measurement::Unmeasured));
        }

        #[test]
        fn keeps_candidate_and_current_paths_and_never_displays_unconfirmed_latency() {
            let mut crossed_path = sample(6, 41);
            crossed_path["bindingMismatch"] = json!(true);
            let snapshot = project(publication(
                true,
                json!({
                    "one": {"candidate": sample(1, 51), "system": sample(2, 27)},
                    "two": {"candidate": sample(3, 44), "nativeHttp": null},
                    "three": {"candidate": crossed_path},
                }),
            ))
            .unwrap();
            assert!(matches!(
                snapshot.rows["one"].candidate,
                Measurement::Measured {
                    milliseconds: 51,
                    expires_at: 1000
                }
            ));
            assert!(matches!(
                snapshot.rows["one"].current,
                Measurement::Measured {
                    milliseconds: 27,
                    expires_at: 1000
                }
            ));
            assert!(matches!(
                snapshot.rows["two"].candidate,
                Measurement::Unmeasured
            ));
            assert!(matches!(
                snapshot.rows["three"].candidate,
                Measurement::Unconfirmed
            ));
        }
    }
}

// A paused subscription can have no sample yet. Keep its current-exit record
// intact and leave native-owned and explicitly skipped candidates alone.
fn mark_paused_candidates(rows: &mut Value, config: &Value, schedule: &Value) {
    if schedule["state"] != "paused" {
        return;
    }
    for server in config["servers"].as_array().into_iter().flatten() {
        let (Some(id), Some(sub)) = (server["id"].as_str(), server["subscriptionId"].as_str())
        else {
            continue;
        };
        if !sub.is_empty()
            && schedule["subscriptions"].get(sub).is_some()
            && rows[id].get("nativeHttp").is_none()
            && rows[id].get("notIncluded").is_none()
        {
            rows[id]["paused"] = Value::Bool(true);
        }
    }
}

pub(super) fn snapshot_for<'a>(
    config_manager: &ConfigManager,
    proxy: &ProxyRuntime,
    scheduler: impl FnOnce() -> Option<&'a measurement_scheduler::MeasurementScheduler>,
) -> ApiResponse<Value> {
    let config = match config_manager.current_snapshot() {
        Ok(config) => config,
        Err(error) => return ApiResponse::err(error.to_string()),
    };
    let before = proxy.status();
    let cold = (!before.running)
        .then(|| proxy.ios_measurement_display_context())
        .flatten();
    let generation = before
        .running
        .then(|| proxy.core_generation())
        .or_else(|| cold.as_ref().map(|(generation, ..)| *generation));
    let network = proxy.network_epoch();
    let ledger = global();
    // For a stopped Core the empty ledger is observed under its lock. A later
    // result belongs to the next refresh, just like after a nonempty read.
    let display_inputs = (before.running || ledger.has_display_records()).then(|| {
        let connections = crate::runtime::node_fingerprints::measurement_connections_json(&config);
        let view = LedgerView::with_main_connections(
            &config,
            generation,
            network,
            polaris_helper_proto::Platform::current(),
            connections.main.clone(),
        )
        .with_core_binary_sha256(
            cold.as_ref()
                .map(|(_, _, _, binary)| binary.clone())
                .or_else(|| proxy.measurement_core_sha256()),
        );
        let auto_scope = config["selectionIntent"]["subscriptionId"]
            .as_str()
            .map_or_else(BTreeSet::new, |id| BTreeSet::from([id.to_owned()]));
        let plan = measurement_scheduler::plan_subscriptions(&config, &auto_scope);
        (view, connections, freshness_period_index(&plan))
    });
    let now = crate::runtime::subscription_scheduler::now_ms();
    let emission_digest = cold
        .as_ref()
        .map(|(_, _, emission, _)| emission.clone())
        .or_else(|| generation.and_then(|generation| proxy.ready_main_emission_digest(generation)));
    let mut rows = if let Some((view, connections, periods)) = display_inputs {
        let cap =
            |id: &str, entry: &LedgerEntry| indexed_entry_freshness_cap_ms(&periods, id, entry);
        let mut context = view.read(&cap, ledger, now);
        context.ios_measurement_epoch = cold.as_ref().map(|(_, epoch, ..)| epoch.as_str());
        // Rows are copied under one ledger lock. Later results belong to the next refresh.
        let mut rows = ledger.display_rows(&context, emission_digest.as_deref(), &connections);
        if before.running {
            // One authoritative UI projector; native samples carry distinct provenance.
            for (id, record) in
                proxy.native_measurement_rows(&config, now, emission_digest.as_deref())
            {
                rows.as_object_mut()
                    .expect("display rows object")
                    .entry(id)
                    .or_insert_with(|| json!({}))["nativeHttp"] = record;
            }
        }
        rows
    } else {
        json!({})
    };
    let config_version = {
        let mut frontend = config.as_ref().clone();
        apply_frontend_view(&mut frontend);
        let text = polaris_config_engine::builder::orchestration::stable_stringify_owned(frontend);
        config_content_hash_from_canonical(&text)
    };
    if before.running {
        mark_paused_candidates(
            &mut rows,
            &config,
            &measurement_scheduler::status_for(proxy, scheduler),
        );
    }
    let after = proxy.status();
    let cold_after = (!after.running)
        .then(|| proxy.ios_measurement_display_context())
        .flatten();
    let consistent = config_manager
        .with_current(|value| value == config.as_ref())
        .unwrap_or(false)
        && before.running == after.running
        && before.start_time == after.start_time
        && generation
            == after
                .running
                .then(|| proxy.core_generation())
                .or_else(|| cold_after.as_ref().map(|(generation, ..)| *generation))
        && cold == cold_after
        && network == proxy.network_epoch()
        && (cold.is_some()
            || emission_digest
                == generation.and_then(|generation| proxy.ready_main_emission_digest(generation)));
    let mut snapshot = json!({
        "configVersion": config_version, "consistent": consistent,
        "generation": generation, "now": now,
    });
    snapshot["rows"] = if consistent { rows } else { json!({}) };
    if let Some((_, epoch, ..)) = cold {
        snapshot["iosMeasurementEpoch"] = json!(epoch);
    }
    ApiResponse::ok(snapshot)
}

#[cfg(test)]
mod tests;
