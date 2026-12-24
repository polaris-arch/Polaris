//! Desktop uninstall attaches the native exit owner and reports each system step.

use std::path::PathBuf;

use crate::commands::helper::with_helper_service_mutation_core_guard;
use crate::i18n::{key, t};
use crate::response::ApiResponse;
use crate::runtime::uninstall::UninstallReport;
use crate::runtime::{uninstall, AppRuntime};

/// Hold the prepared exit through every destructive step. A failed network
/// restoration keeps the recovery profile, and the caller may commit exit
/// only after the full uninstall report certifies completion.
#[cfg(desktop)]
pub(crate) async fn uninstall_desktop(
    product: &crate::slint_host::desktop::Product,
    cache_dir: PathBuf,
    autostart: impl uninstall::AutostartOps + Send + 'static,
) -> ApiResponse<(
    UninstallReport,
    Option<crate::exit_lifecycle::DesktopExitReady>,
)> {
    let state = &product.runtime;
    let lang = crate::i18n::runtime_lang(Some(state));
    let config_dir = state.config().dir().to_path_buf();
    let ready = match product.prepare_exit().await {
        Ok(ready) => ready,
        Err(error) => {
            log::error!("uninstall could not confirm core shutdown and proxy restoration: {error}");
            return ApiResponse::err_with_code(
                t(lang, key::UNINSTALL_RETRY),
                "UNINSTALL_RESTART_REQUIRED",
            );
        }
    };
    let ready = match ready.for_uninstall(&config_dir) {
        Ok(ready) => ready,
        Err(error) => return ApiResponse::err_with_code(error, "UNINSTALL_NETWORK_PENDING"),
    };
    let result = run_system_uninstall(
        state,
        lang,
        config_dir,
        cache_dir,
        crate::desktop_instance::PRODUCT_ID.to_owned(),
        autostart,
    )
    .await;
    ApiResponse::from_result(result.map(|report| {
        let ready = (report.verdict == uninstall::UninstallVerdict::Complete).then_some(ready);
        (report, ready)
    }))
}

async fn run_system_uninstall(
    state: &AppRuntime,
    lang: crate::i18n::Lang,
    config_dir: PathBuf,
    cache_dir: PathBuf,
    bundle_identifier: String,
    autostart: impl uninstall::AutostartOps + Send + 'static,
) -> Result<UninstallReport, String> {
    let helper = state.helper.clone();
    let cache_updates_dir = Some(cache_dir.join(uninstall::CACHE_UPDATES_LEAF));

    // 停核腿 + 全程看门狗与 `helper_uninstall` 共用同一层壳（见
    // `with_helper_service_mutation_core_guard`）。
    // 整条链（提权框 + 两次 remove_dir_all）跑在 spawn_blocking 上：提权框是分钟级原生模态，
    // 直调会把一个 tokio worker 占死。
    let joined = with_helper_service_mutation_core_guard(state, |stop| async move {
        tokio::task::spawn_blocking(move || {
            let ops = uninstall::SystemUninstallOps {
                lang,
                helper: helper.as_ref(),
                autostart: &autostart,
                os: std::env::consts::OS,
                config_dir,
                cache_updates_dir,
                bundle_identifier,
                // 路径**全部由本进程自己算**，没有一段来自前端入参（本命令零参数）。
                exe: std::env::current_exe().ok(),
                appimage: std::env::var_os("APPIMAGE").map(PathBuf::from),
            };
            let mut report =
                uninstall::run_uninstall(lang, &ops, uninstall::stop_core_outcome(lang, stop));
            if let Some(step) = report
                .steps
                .iter_mut()
                .find(|step| step.step == uninstall::UninstallStep::StopCore)
            {
                if matches!(step.outcome, uninstall::StepOutcome::Skipped { .. }) {
                    step.outcome = uninstall::StepOutcome::done(t(lang, key::UNINSTALL_EXIT_READY));
                }
            }
            report
        })
        .await
    })
    .await;

    match joined {
        Ok(report) => {
            log::info!(
                "uninstall finished: verdict={:?} steps={:?}",
                report.verdict,
                report.steps
            );
            Ok(report)
        }
        Err(e) => Err(format!("uninstall task terminated: {e}")),
    }
}
