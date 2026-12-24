use polaris_linux_instance::{admit as admit_bus, Admission, AdmissionError};
use tokio::runtime::Runtime;

pub(super) struct Lease(polaris_linux_instance::Lease);

pub(super) fn admit(
    executor: &Runtime,
    identifier: &str,
    recall: impl Fn() -> bool + Send + Sync + 'static,
) -> Result<Option<Lease>, AdmissionError> {
    // Use the installed D-Bus address and wire, but require a live listener
    // and its name before admitting a product workspace.
    let admission = executor.block_on(admit_bus(identifier, recall))?;
    Ok(match admission {
        Admission::Primary(lease) => Some(Lease(lease)),
        Admission::Forwarded => None,
    })
}

impl Lease {
    pub(super) fn release(self, executor: &Runtime) {
        executor.block_on(self.0.release());
    }
}
