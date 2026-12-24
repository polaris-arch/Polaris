//! The confirmed takeover save hands the existing Apply path the revision
//! from that same configuration transaction, not a fresh read of the store.

use std::cell::Cell;

use polaris_config_engine::user_config::ProxyModeType;
use polaris_store::StoreError;
use serde_json::Value;

use crate::runtime::{proxy::runtime_config::TakeoverApplyOwner, AppRuntime};

use super::{config_edit_with_revision, write_takeover_config};

pub(crate) struct SavedTakeover {
    pub(crate) old_selected: Option<String>,
    pub(crate) config: Value,
    pub(crate) changed: bool,
    pub(crate) corrected: bool,
    pub(crate) apply_owner: TakeoverApplyOwner,
}

/// The host calls this only after a user confirmed the same mode and preview.
/// The preview stamp is a concurrency fence, not proof of consent. A
/// cancelled/dismissed preview never calls this function. Neither Apply nor
/// host effects are run here; the host publishes the original save receipt
/// before separately dispatching the original Apply action.
pub(crate) fn save_after_confirmation(
    state: &AppRuntime,
    mode: ProxyModeType,
    expected: TakeoverApplyOwner,
) -> Result<Option<SavedTakeover>, StoreError> {
    let config = state.config();
    let corrected = Cell::new(false);
    let committed = config_edit_with_revision(
        config,
        |_| {
            config.saved_revision() == expected.saved_revision
                && state.proxy().takeover_owner_is_live(expected)
        },
        |next| {
            corrected.set(write_takeover_config(next, mode));
            true
        },
    )?;
    Ok(
        committed.map(|(old_selected, config, changed, revision)| SavedTakeover {
            old_selected,
            config,
            changed,
            corrected: corrected.get(),
            apply_owner: TakeoverApplyOwner {
                saved_revision: revision,
                ..expected
            },
        }),
    )
}
