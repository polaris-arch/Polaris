//! Polaris 特权 helper daemon —— 二进制入口（C6-0 底座）。
//!
//! 单 crate + `cfg(target_os)` 出三平台 daemon 二进制（组织原则见 [`polaris_helper_lib::platform`] 模块文档）：
//! 一次交叉编译一个 target，`main()` 只编到该平台那一支，其余平台分支 `cfg`-out。产物即该平台的
//! root LaunchDaemon(mac) / systemd(linux) / SCM 服务(win) 可执行体。
//!
//! 各平台 `daemon_main` 忠实迁自 上游 Go helper 的 `main()`：
//! - macOS：`helper/helper.go:591-643`（M16：flag + MkdirAll support 0755 + socket 0666 + SIGTERM/SIGINT 收割器）。
//! - Linux：`helper-linux/main.go`（L15：flag + prepare_socket + SIGTERM 收割器 + waitReaps + 退出兜底 setForward(false)）。
//! - Windows：`helper-win/main.go`（W19：flag + MkdirAll support + `--console` 前台 or SCM 服务分支）。
//!
//! **C6-0 边界**：本批只接「flag 解析 + main 骨架 + serve 入口调用」，进程能起、能收信号退出。
//! 连接分派（accept 循环 → `process_connection`/`handle`）、提权拉核（mac spawn / linux AmbientCaps /
//! win 已实现）属 C6-1/2/3。

fn main() -> std::process::ExitCode {
    let args: Vec<_> = std::env::args().skip(1).collect();
    #[cfg(target_os = "linux")]
    if args.first().is_some_and(|arg| arg == "--appimage-relaunch") {
        let [_, image] = args.as_slice() else {
            eprintln!("polaris-helper: expected one AppImage path");
            return std::process::ExitCode::FAILURE;
        };
        return match relaunch_appimage(std::path::Path::new(image)) {
            Ok(_child) => std::process::ExitCode::SUCCESS,
            Err(error) => {
                eprintln!("polaris-helper: AppImage relaunch failed: {error}");
                std::process::ExitCode::FAILURE
            }
        };
    }
    if let Some(exit) = polaris_helper_lib::process_lease::run(&args) {
        return exit;
    }
    if let Some(exit) = polaris_helper_lib::core_cli::run(&args) {
        return exit;
    }
    polaris_helper_lib::log_ring::init();
    #[cfg(target_os = "macos")]
    {
        polaris_helper_lib::platform::macos::daemon_main(std::env::args())
    }
    #[cfg(target_os = "linux")]
    {
        polaris_helper_lib::platform::linux::daemon_main(std::env::args())
    }
    #[cfg(target_os = "windows")]
    {
        polaris_helper_lib::platform::windows::daemon_main(std::env::args())
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
    {
        eprintln!("polaris-helper: unsupported target OS");
        std::process::ExitCode::FAILURE
    }
}

#[cfg(target_os = "linux")]
fn relaunch_appimage(image: &std::path::Path) -> std::io::Result<std::process::Child> {
    use nix::unistd::{getegid, geteuid, getgid, getuid};
    use std::ffi::CString;
    use std::io;
    use std::os::unix::{ffi::OsStrExt, process::CommandExt};
    use std::process::{Command, Stdio};

    if !image.is_absolute() || getuid() != geteuid() || getgid() != getegid() {
        return Err(io::Error::other(
            "expected an absolute AppImage path and unchanged credentials",
        ));
    }
    let executable = CString::new(image.as_os_str().as_bytes())?;
    let mut command = Command::new(image);
    command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    // SAFETY: the path and argv[0] are the same prebuilt NUL-terminated string.
    // The child uses only the async-signal-safe execv and reads errno on failure.
    unsafe {
        command.pre_exec(move || {
            let argv = [executable.as_ptr(), std::ptr::null()];
            nix::libc::execv(executable.as_ptr(), argv.as_ptr());
            Err(io::Error::last_os_error())
        });
    }
    // Command's spawn handshake reports exec errors. execv also avoids execvp's
    // shell fallback on ENOEXEC. The detached installer never waits for App exit.
    command.spawn()
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::relaunch_appimage;
    use std::{fs, os::unix::fs::PermissionsExt};

    #[test]
    fn appimage_relaunch_distinguishes_exec_errors_from_the_started_programs_exit() {
        let directory = tempfile::tempdir().unwrap();
        for (name, bytes, expected_errno) in [
            (
                "missing interpreter",
                "#!/polaris-test-missing-interpreter\nexit 0\n",
                Some(nix::libc::ENOENT),
            ),
            ("invalid format", "exit 0\n", Some(nix::libc::ENOEXEC)),
            ("exits immediately", "#!/bin/sh\nexit 127\n", None),
        ] {
            let image = directory.path().join(name);
            fs::write(&image, bytes).unwrap();
            fs::set_permissions(&image, fs::Permissions::from_mode(0o700)).unwrap();

            match expected_errno {
                Some(errno) => assert_eq!(
                    relaunch_appimage(&image).unwrap_err().raw_os_error(),
                    Some(errno)
                ),
                None => assert_eq!(
                    relaunch_appimage(&image).unwrap().wait().unwrap().code(),
                    Some(127)
                ),
            }
        }
    }
}
