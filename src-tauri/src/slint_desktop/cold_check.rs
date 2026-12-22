//! Invokes the same process-owned Slint read boundary without a window or
//! renderer. This is a real AppRuntime *cold* fixture: no process start or
//! network takeover. It does not attest connected-Core traffic.
use std::{io, time::Duration};

use super::SlintDesktopHost;
use tokio::{
    runtime::Handle,
    time::{sleep, timeout},
};

fn require(value: bool, field: &str) -> Result<(), io::Error> {
    if value {
        Ok(())
    } else {
        Err(io::Error::other(field.to_owned()))
    }
}

/// Exercise the real cold desktop owner without a GUI or Core startup.
///
/// # Errors
/// Reports an unexpected config, Core status, or subscription receipt.
pub async fn verify_cold_wiring(
    host: &SlintDesktopHost,
    executor: &Handle,
) -> Result<(), Box<dyn std::error::Error>> {
    let cfg = host.config()?;
    require(
        cfg["success"].as_bool() == Some(true) && cfg["data"]["servers"].is_array(),
        "config receipt must contain the real effective profile",
    )?;
    require(
        cfg["data"].get("privacyPassword").is_none()
            && cfg["data"].get("privacyPasswordHash").is_none(),
        "legacy privacy fields must never escape the existing projection",
    )?;
    println!("1/4 config: effective, projected isolated profile");

    let before = host.status().await?;
    let stamp = before["data"]["mainGeneration"]
        .as_u64()
        .ok_or_else(|| io::Error::other("missing Core generation"))?;
    require(
        before["success"].as_bool() == Some(true)
            && before["data"]["running"].as_bool() == Some(false)
            && !before["data"]["starting"].as_bool().unwrap_or(false),
        "real cold status must be acknowledged as stopped",
    )?;
    let home = host.home_snapshot().await;
    require(
        home.core == (super::SlintHomeObservation::Stopped { generation: stamp })
            && !home.waiting_for_network,
        "the typed cold receipt must match the actual stopped identity without claiming network wait",
    )?;
    println!("2/4 status: actual cold receipt and generation");

    for index in 0..2 {
        require(
            host.status_viewers() == 0,
            "unexpected existing status viewer",
        )?;
        let view = host.attach_stats(executor)?;
        require(
            host.status_viewers() == 1,
            "one subscription must be registered",
        )?;
        require(
            host.attach_stats(executor).is_err(),
            "second viewer must not acquire a lease",
        )?;
        require(
            view.take_latest()?.is_none(),
            "new hidden viewer must not see old frames",
        )?;
        view.set_visible(true);
        let data = timeout(Duration::from_secs(4), async {
            loop {
                if let Some(frame) = view.take_latest()? {
                    return Ok::<_, serde_json::Error>(frame);
                }
                sleep(Duration::from_millis(15)).await;
            }
        })
        .await??;
        require(
            data.get("trafficSample")
                .is_some_and(serde_json::Value::is_null),
            "cold frame is not a measured traffic sample",
        )?;
        drop(view);
        require(
            host.status_viewers() == 0,
            "dropping this exact lease must release the viewer",
        )?;
        let after = host.status().await?;
        require(
            after["success"].as_bool() == Some(true)
                && after["data"]["mainGeneration"].as_u64() == Some(stamp)
                && after["data"]["running"].as_bool() == Some(false),
            "cold reattach changed the process-owned runtime",
        )?;
        if index == 0 {
            println!("3/4 stats: actual cold relay, exclusive subscription");
        }
    }
    println!("4/4 detach/reopen: 1→0→1→0 and stable cold Core generation");
    println!("scope: AppRuntime cold fixture only; connected Core and GUI not exercised");
    Ok(())
}
