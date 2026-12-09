use super::*;
// This test-only producer deliberately has no AdmittedPayload or Prepared.
// It exercises lifecycle/cancellation fixtures, never trusted-execution claims.
#[cfg(test)]
pub(crate) struct LifecycleFixtureSpawner;
#[cfg(test)]
pub(crate) use LifecycleFixtureSpawner as TokioSpawner;
#[cfg(test)]
pub(crate) struct FixtureSpawned {
    pub child: crate::runtime::core_child::Child,
}
#[cfg(test)]
impl LifecycleFixtureSpawner {
    pub fn new() -> Self {
        Self
    }
    pub fn spawn(
        &self,
        request: SpawnRequest,
    ) -> Result<FixtureSpawned, polaris_core_supervisor::SpawnError> {
        use std::process::Stdio;
        let mut command = tokio::process::Command::new(&request.binary);
        command.args(request.argv()).stdin(Stdio::null());
        // Windows standalone startup binds the empty directory envelope to -D.
        // The fixture has no PreparedExecution, so argv() does not add it.
        #[cfg(windows)]
        if let Some(directory) = request
            .working_dir
            .as_deref()
            .filter(|dir| dir.is_absolute())
            .and_then(Path::to_str)
            .filter(|directory| {
                request
                    .extra_args
                    .windows(2)
                    .any(|pair| pair[0] == "--resource-directory" && pair[1].as_str() == *directory)
            })
        {
            command.arg("-D").arg(directory);
        }
        if let Some(dir) = request.working_dir {
            command.current_dir(dir);
        }
        match &request.stdio {
            StdioPolicy::Discard => {
                command.stdout(Stdio::null()).stderr(Stdio::null());
            }
            StdioPolicy::Drain(_) => {
                command.stdout(Stdio::piped()).stderr(Stdio::piped());
            }
        }
        #[cfg(windows)]
        command.creation_flags(0x0800_0000);
        let mut child =
            command
                .spawn()
                .map_err(|source| polaris_core_supervisor::SpawnError::Spawn {
                    bin: request.binary,
                    source,
                })?;
        if let StdioPolicy::Drain(sink) = request.stdio {
            sink(
                Box::new(child.stdout.take().expect("fixture stdout")),
                Box::new(child.stderr.take().expect("fixture stderr")),
            );
        }
        Ok(FixtureSpawned {
            child: child.into(),
        })
    }
}
