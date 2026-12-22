//! 注销和关机时，SIGTERM 之后几百毫秒内显示服务就会断开并带走本进程，系统代理来不及还原。
//! 注销在 GNOME 或 Xfce 会话管理器登记，关机和重启持 logind 延迟锁，让系统等退出完成。

use futures::StreamExt;
use tauri::Manager;
use zbus::{OwnedFd, OwnedObjectPath};

use crate::exit_lifecycle::{request_quit, ExitCleanupState, LinuxExitCommitRead};

mod dispatch;
pub(crate) use dispatch::SessionExit;
use dispatch::{logout_action, request_session_quit, run_session_legs, LogoutAction};

/// Adapter for the existing managed AppRuntime, not a second quit owner.
struct TauriSessionExit {
    app: tauri::AppHandle,
    commit: Option<LinuxExitCommitRead>,
}

impl SessionExit for TauriSessionExit {
    fn is_committed(&self) -> bool {
        self.commit
            .as_ref()
            .is_some_and(LinuxExitCommitRead::is_committed)
    }

    async fn request_quit(&self) -> Result<(), String> {
        request_quit(&self.app).await
    }
}

pub(crate) fn install(app: &tauri::AppHandle) {
    let identifier = app.config().identifier.clone();
    // Product setup installs this only after publishing the runtime and its
    // paired exit coordinator. Missing state must never count as committed.
    let commit = app
        .try_state::<ExitCleanupState>()
        .map(|state| state.linux_commit_read());
    let exit = TauriSessionExit {
        app: app.clone(),
        commit,
    };
    tauri::async_runtime::spawn(async move {
        run_linux_session_exit(&identifier, &exit).await;
    });
}

/// Run both installed Linux listeners on the host's existing executor.
/// The host supplies the same quit owner as its window and tray.
pub(crate) async fn run_linux_session_exit(identifier: &str, exit: &impl SessionExit) {
    run_session_legs(
        quit_on_logout(identifier, exit),
        quit_on_shutdown(exit),
        |error| {
            // 其他桌面可能没有兼容的会话接口，没有 systemd 的系统没有 logind。
            log::info!("会话结束监听不可用: {error}");
        },
    )
    .await;
}

async fn quit_on_logout(identifier: &str, exit: &impl SessionExit) -> zbus::Result<()> {
    // 两种桌面都用 RegisterClient 登记，并区分询问和真正结束会话。
    let xfce = std::env::var("XDG_CURRENT_DESKTOP").is_ok_and(|value| {
        value
            .split(':')
            .any(|name| name.eq_ignore_ascii_case("xfce"))
    });
    let (service, manager_path, manager_iface, client_iface) = if xfce {
        (
            "org.xfce.SessionManager",
            "/org/xfce/SessionManager",
            "org.xfce.Session.Manager",
            "org.xfce.Session.Client",
        )
    } else {
        (
            "org.gnome.SessionManager",
            "/org/gnome/SessionManager",
            "org.gnome.SessionManager",
            "org.gnome.SessionManager.ClientPrivate",
        )
    };
    let bus = zbus::Connection::session().await?;
    let manager = zbus::Proxy::new(&bus, service, manager_path, manager_iface).await?;
    'register: loop {
        let path: OwnedObjectPath = manager.call("RegisterClient", &(identifier, "")).await?;
        let client = zbus::Proxy::new(&bus, service, path, client_iface).await?;
        let mut signals = client.receive_all_signals().await?;
        while let Some(signal) = signals.next().await {
            let header = signal.header();
            let member = header.member().map(|member| member.as_str());
            match logout_action(member, xfce, || exit.is_committed()) {
                LogoutAction::Ignore => continue,
                LogoutAction::Reply => {}
                LogoutAction::QuitThenReply => quit(exit).await,
                LogoutAction::QuitWithoutReply => {
                    quit(exit).await;
                    continue;
                }
            }
            let response = client
                .call::<_, _, ()>("EndSessionResponse", &(true, ""))
                .await;
            // 其他应用取消注销后，Xfce 会拒绝迟到的答复，却仍在等这个客户结束保存。
            // 撤掉本次登记以结束等待，再登记接收下一次注销。
            if xfce
                && member == Some("QueryEndSession")
                && matches!(&response, Err(zbus::Error::MethodError(name, ..))
                    if name.as_str() == "org.xfce.SessionManager.Error.Failed")
            {
                manager
                    .call::<_, _, ()>("UnregisterClient", &(client.path(),))
                    .await?;
                continue 'register;
            }
            response?;
        }
        return Ok(());
    }
}

async fn quit_on_shutdown(exit: &impl SessionExit) -> zbus::Result<()> {
    let bus = zbus::Connection::system().await?;
    let login = zbus::Proxy::new(
        &bus,
        "org.freedesktop.login1",
        "/org/freedesktop/login1",
        "org.freedesktop.login1.Manager",
    )
    .await?;
    let mut signals = login.receive_signal("PrepareForShutdown").await?;
    // 返回时随 drop 释放，关机随即继续。
    let _delay: OwnedFd = login
        .call(
            "Inhibit",
            &("shutdown", "Polaris", "Restore system proxy", "delay"),
        )
        .await?;
    if signals.next().await.is_some() {
        quit(exit).await;
    }
    Ok(())
}

/// 不走 `queue_quit`：它失败时弹窗，会话结束时没有人能处理。
async fn quit(exit: &impl SessionExit) {
    if let Err(error) = request_session_quit(exit).await {
        log::error!("会话结束，退出准备未完成: {error}");
    }
}
