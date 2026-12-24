use std::sync::OnceLock;
use tokio::runtime::Handle;

/// The admitted process owns the executor. Synchronous platform callbacks
/// can use its handle without entering a new runtime.
#[derive(Default)]
pub(super) struct TaskExecutor(OnceLock<Handle>);

impl TaskExecutor {
    pub(super) fn bind(&self, executor: &Handle) -> Result<(), &'static str> {
        self.0
            .set(executor.clone())
            .map_err(|_| "proxy task executor already bound")
    }

    pub(super) fn handle(&self) -> Handle {
        self.0.get().cloned().unwrap_or_else(Handle::current)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    #[test]
    fn synchronous_callback_spawns_on_the_admitted_executor() {
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let expected = runtime.handle().id();
        let owner = Arc::new(TaskExecutor::default());
        owner.bind(runtime.handle()).unwrap();
        let task = std::thread::spawn(move || {
            assert!(Handle::try_current().is_err());
            owner.handle().spawn(async { Handle::current().id() })
        })
        .join()
        .unwrap();
        assert_eq!(runtime.block_on(task).unwrap(), expected);
    }
}
