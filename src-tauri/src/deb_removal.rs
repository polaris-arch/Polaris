//! The Debian maintainer script and the installed desktop instance share one
//! local request. The connection carries a quit receipt, never user data.

use std::fs::{self, File, Metadata};
use std::future::Future;
use std::io::{self, Read, Write};
use std::os::fd::AsRawFd;
use std::os::linux::net::SocketAddrExt;
use std::os::unix::fs::MetadataExt;
use std::os::unix::net::{SocketAddr, UnixListener, UnixStream};
use std::path::Path;
use std::time::Duration;

use nix::errno::Errno;
use nix::sys::socket::{getsockopt, sockopt::PeerCredentials};
use nix::unistd::Uid;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

use crate::exit_lifecycle::{commit_desktop_exit, prepare_desktop_exit, ExitKind};

pub(crate) const CHECK_ARG: &str = "--prepare-deb-removal";
const INSTALLED_EXE: &str = "/usr/bin/polaris";
const OLD_EXE: &str = "/usr/bin/polaris (deleted)";
const QUIT: u8 = 1;
const CLEAN_EXIT: u8 = 2;

fn address(pid: u32) -> io::Result<SocketAddr> {
    // Keep the package removal protocol independent of the desktop bundle ID.
    SocketAddr::from_abstract_name(format!("com.polaris.app.deb-quit.v1.{pid}"))
}

fn same_inode(left: &Metadata, right: &Metadata) -> bool {
    left.dev() == right.dev() && left.ino() == right.ino()
}

fn installed_executable() -> io::Result<Metadata> {
    let installed = fs::symlink_metadata(INSTALLED_EXE)?;
    let executing = fs::metadata("/proc/self/exe")?;
    if !installed.is_file() || installed.uid() != 0 || !same_inode(&installed, &executing) {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    Ok(installed)
}

pub(crate) fn listen(app: &tauri::AppHandle) {
    let prepare_app = app.clone();
    let exit_app = app.clone();
    if let Some(task) = installed_exit_listener(
        move || {
            let app = prepare_app.clone();
            async move {
                if crate::transfer_blocked(&app) {
                    // Only the migration dialog exists. No runtime or exit marker to commit.
                    Ok(())
                } else {
                    prepare_desktop_exit(&app)
                        .await
                        .and_then(|ready| commit_desktop_exit(&app, ready, ExitKind::Final))
                }
            }
        },
        move || exit_app.exit(0),
    ) {
        tauri::async_runtime::spawn(task);
    }
}

/// The selected host owns this task and supplies its real exit coordinator.
/// A success from `prepare_and_commit` means the host may acknowledge and exit.
pub(crate) fn installed_exit_listener<F>(
    mut prepare_and_commit: impl FnMut() -> F + Send + 'static,
    exit: impl FnOnce() + Send + 'static,
) -> Option<impl Future<Output = ()> + Send + 'static>
where
    F: Future<Output = Result<(), String>> + Send + 'static,
{
    if installed_executable().is_err() {
        return None;
    }
    let listener = address(std::process::id()).and_then(|address| {
        let listener = UnixListener::bind_addr(&address)?;
        listener.set_nonblocking(true)?;
        Ok(listener)
    });
    let listener = match listener {
        Ok(listener) => listener,
        Err(error) => {
            log::warn!("Could not enable Debian package removal coordination: {error}");
            return None;
        }
    };
    Some(async move {
        let Ok(listener) = tokio::net::UnixListener::from_std(listener) else {
            return;
        };
        while let Ok((mut client, _)) = listener.accept().await {
            if !client.peer_cred().is_ok_and(|peer| peer.uid() == 0)
                || !matches!(
                    tokio::time::timeout(Duration::from_secs(1), client.read_u8()).await,
                    Ok(Ok(QUIT))
                )
            {
                continue;
            }
            match prepare_and_commit().await {
                Ok(()) => {
                    // Once committed, quit even if the package manager disconnected.
                    let _ =
                        tokio::time::timeout(Duration::from_secs(1), client.write_u8(CLEAN_EXIT))
                            .await;
                    exit();
                    return;
                }
                Err(error) => log::warn!("Debian package removal could not prepare exit: {error}"),
            }
        }
    })
}

pub(crate) fn prepare() -> io::Result<()> {
    if !Uid::effective().is_root() {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    let installed = installed_executable()?;
    for_each_instance(&installed, |pid, process, exe| {
        request_exit(pid, process, exe, &installed)
    })?;
    // Catch a launch that overlapped closing the observed instances.
    for_each_instance(&installed, |_, _, _| {
        Err(io::Error::other("another Debian instance is running"))
    })
}

fn for_each_instance(
    installed: &Metadata,
    mut visit: impl FnMut(u32, &File, &Path) -> io::Result<()>,
) -> io::Result<()> {
    for entry in fs::read_dir("/proc")? {
        let entry = entry?;
        let Some(pid) = entry
            .file_name()
            .to_str()
            .and_then(|name| name.parse::<u32>().ok())
        else {
            continue;
        };
        if pid == std::process::id() {
            continue;
        }
        // Holding this directory keeps subsequent reads tied to the original
        // process even when its numeric PID is reused.
        let process = match File::open(entry.path()) {
            Ok(process) => process,
            Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
            Err(error) => return Err(error),
        };
        let path = format!("/proc/self/fd/{}", process.as_raw_fd());
        let path = Path::new(&path);
        let exe = path.join("exe");
        let current = match fs::metadata(&exe) {
            Ok(current) => current,
            Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
            Err(error)
                if error.kind() == io::ErrorKind::PermissionDenied
                    && fs::read_to_string(path.join("comm"))
                        .is_ok_and(|name| name.trim_end() != "polaris") =>
            {
                continue;
            }
            Err(error) => return Err(error),
        };
        if same_inode(installed, &current) {
            visit(pid, &process, &exe)?;
        } else if current.uid() == 0
            && fs::read_link(&exe).is_ok_and(|target| target == Path::new(OLD_EXE))
        {
            // Mount namespaces can differ while still sharing the same package
            // directory (for example, systemd's PrivateTmp).
            match fs::metadata(path.join("root/usr/bin/polaris")) {
                Ok(replacement) if !same_inode(installed, &replacement) => {}
                Err(error) if error.kind() == io::ErrorKind::NotFound && !exe.exists() => {}
                _ => return Err(io::Error::other("a previous Debian instance is running")),
            }
        }
    }
    Ok(())
}

fn request_exit(pid: u32, process: &File, exe: &Path, installed: &Metadata) -> io::Result<()> {
    let mut client = UnixStream::connect_addr(&address(pid)?)?;
    let peer = getsockopt(&client, PeerCredentials)?;
    if u32::try_from(peer.pid()).ok() != Some(pid)
        || peer.uid() != process.metadata()?.uid()
        || !same_inode(installed, &fs::metadata(exe)?)
    {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    client.write_all(&[QUIT])?;
    let mut receipt = [0];
    client.read_exact(&mut receipt)?;
    if receipt != [CLEAN_EXIT] {
        return Err(io::ErrorKind::InvalidData.into());
    }
    loop {
        match fs::metadata(exe) {
            Ok(_) => std::thread::sleep(Duration::from_millis(50)),
            // Linux can return ESRCH while this acknowledged process is exiting.
            Err(error)
                if error.kind() == io::ErrorKind::NotFound
                    || error.raw_os_error() == Some(Errno::ESRCH as i32) =>
            {
                return Ok(());
            }
            Err(error) => return Err(error),
        }
    }
}
