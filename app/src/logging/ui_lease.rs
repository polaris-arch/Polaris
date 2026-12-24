//! Identity of a privacy incarnation for native telemetry and exports.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct LogPrivacyStamp {
    epoch: u64,
    locked: bool,
}

impl LogPrivacyStamp {
    pub(crate) const fn new(epoch: u64, locked: bool) -> Self {
        Self { epoch, locked }
    }
}
