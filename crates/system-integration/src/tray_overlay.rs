//! Native tray placement and destinations. Slint owns the popup lifecycle.

pub mod placement;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TrayMainTarget {
    Nodes,
    Settings,
    HelperRecovery,
}
