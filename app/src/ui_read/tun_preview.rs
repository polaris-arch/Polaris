use polaris_config_engine::{
    builder::tun_exclusion_preview::{preview_tun_exclusion, TunExclusionPreview},
    user_config::UserConfig,
};
use serde::Deserialize;

use crate::runtime::proxy::platform_contracts;

use super::UiReadDispatch;

pub(crate) struct TunPreview {
    pub(crate) report: TunExclusionPreview,
    #[cfg(desktop)]
    pub(crate) observed_key: u64,
}

impl UiReadDispatch<'_> {
    pub(crate) fn tun_exclusion_preview(&self) -> Result<TunPreview, &'static str> {
        let saved = self
            .owner
            .config()
            .try_with_saved_commit(Clone::clone)
            .map_err(|_| "TUN_EXCLUSION_PREVIEW_UNAVAILABLE")?;
        let config =
            UserConfig::deserialize(&saved).map_err(|_| "TUN_EXCLUSION_PREVIEW_BAD_CONFIG")?;
        let proxy = self.owner.proxy();
        #[cfg(desktop)]
        let (observed_key, observed) = proxy
            .tun_exclusion_inputs(&saved, &config)
            .ok_or("TUN_EXCLUSION_PREVIEW_UNAVAILABLE")?;
        #[cfg(not(desktop))]
        let observed = proxy.observed_tailnet_for_config(&saved);
        Ok(TunPreview {
            report: preview_tun_exclusion(
                &config,
                platform_contracts::platform_tag(),
                platform_contracts::enumerate_own_lan_cidrs(),
                observed,
            ),
            #[cfg(desktop)]
            observed_key,
        })
    }
}
