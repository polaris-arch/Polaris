use std::ffi::OsString;
use std::io;
use std::path::PathBuf;
use std::process::{Command, Stdio};

pub(super) struct RestartLaunch {
    executable: PathBuf,
    args: Vec<OsString>,
}

impl RestartLaunch {
    pub(super) fn current() -> io::Result<Self> {
        let executable = std::env::current_exe()?;
        #[cfg(target_os = "linux")]
        let executable = linux_executable(
            executable,
            &std::env::temp_dir(),
            std::env::var_os("APPDIR").map(PathBuf::from).as_deref(),
            std::env::var_os("APPIMAGE").map(PathBuf::from),
        )?;
        if !executable.is_file() {
            return Err(io::Error::new(
                io::ErrorKind::NotFound,
                "Polaris executable is unavailable",
            ));
        }
        Ok(Self {
            executable,
            args: std::env::args_os().skip(1).collect(),
        })
    }

    pub(super) fn start(self) -> io::Result<()> {
        #[cfg(target_os = "macos")]
        if let Some(bundle) =
            crate::runtime::update_install::mac_app_bundle_from_exe(&self.executable)
        {
            // LaunchServices gives the new host its own application session.
            if Command::new("/usr/bin/open")
                .args(["-n", "-g"])
                .arg(bundle)
                .arg("--args")
                .args(&self.args)
                .stdin(Stdio::null())
                .output()
                .is_ok_and(|output| output.status.success())
            {
                return Ok(());
            }
        }
        let mut launch = Command::new(self.executable);
        launch
            .args(self.args)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        #[cfg(unix)]
        std::os::unix::process::CommandExt::process_group(&mut launch, 0);
        launch.spawn().map(|_| ())
    }
}

#[cfg(target_os = "linux")]
fn linux_executable(
    executable: PathBuf,
    temp_dir: &std::path::Path,
    app_dir: Option<&std::path::Path>,
    image: Option<PathBuf>,
) -> io::Result<PathBuf> {
    let mounted = executable.strip_prefix(temp_dir).ok().is_some_and(|tail| {
        tail.components().count() > 1
            && tail.components().next().is_some_and(|component| {
                component
                    .as_os_str()
                    .as_encoded_bytes()
                    .starts_with(b".mount_")
            })
    });
    if !mounted {
        return Ok(executable);
    }
    match (app_dir, image) {
        (Some(mount), Some(image))
            if mount.parent() == Some(temp_dir)
                && executable.starts_with(mount)
                && image.is_absolute()
                && !image.starts_with(mount) =>
        {
            Ok(image)
        }
        _ => Err(io::Error::new(
            io::ErrorKind::NotFound,
            "Polaris AppImage launcher is unavailable",
        )),
    }
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;
    use std::path::Path;

    #[test]
    fn restart_uses_the_image_only_from_its_registered_mount() {
        let temp = Path::new("/tmp");
        let mount = Path::new("/tmp/.mount_Polaris123");
        let image = PathBuf::from("/home/polaris/Polaris.AppImage");
        let bundled = mount.join("usr/bin/polaris");
        assert_eq!(
            linux_executable(bundled.clone(), temp, Some(mount), Some(image.clone())).unwrap(),
            image
        );
        assert!(linux_executable(bundled.clone(), temp, None, Some(image.clone())).is_err());
        assert!(linux_executable(bundled, temp, Some(mount), Some(mount.join("nested"))).is_err());

        let installed = PathBuf::from("/usr/bin/polaris");
        assert_eq!(
            linux_executable(installed.clone(), temp, Some(mount), Some(image)).unwrap(),
            installed
        );
    }
}
