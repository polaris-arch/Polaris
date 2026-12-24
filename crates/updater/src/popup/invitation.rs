//! Shared invitation facts from an already successful update check.
//! The caller still owns the release metadata, popup presentation, and any
//! independent background download policy.

use serde_json::Value;

use super::UpdatePopupState;

#[derive(Debug)]
pub struct PopupInvitation<'a> {
    version: &'a str,
    current: String,
    include_prerelease: bool,
}

#[derive(Debug, PartialEq, Eq)]
pub struct MissingPopupVersion;

impl<'a> PopupInvitation<'a> {
    /// Preserve the existing check result contract: only boolean true means
    /// an update, and the advertised version must be a string. Do not alter
    /// the release record or normalize the version shown to the user.
    ///
    /// # Errors
    /// A result reporting an update had no string at `updateInfo.version`.
    pub fn from_successful_check(
        data: Option<&'a Value>,
        current: String,
        include_prerelease: bool,
    ) -> Result<Option<Self>, MissingPopupVersion> {
        let Some(data) =
            data.filter(|data| data.get("hasUpdate").and_then(Value::as_bool) == Some(true))
        else {
            return Ok(None);
        };
        let version = data
            .pointer("/updateInfo/version")
            .and_then(Value::as_str)
            .ok_or(MissingPopupVersion)?;
        Ok(Some(Self {
            version,
            current,
            include_prerelease,
        }))
    }

    #[must_use]
    pub const fn version(&self) -> &str {
        self.version
    }

    #[must_use]
    pub fn into_state(self) -> UpdatePopupState {
        UpdatePopupState::remind_with_channel(self.version, self.current, self.include_prerelease)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn same_success_yields_same_popup_without_consuming_download_metadata() {
        let input = json!({
            "hasUpdate": true,
            "updateInfo": {
                "version": "v4.0.0-beta+rc",
                "downloadUrl": "https://example.invalid/polaris",
                "sha256": "unchanged"
            }
        });
        let baseline = input.clone();
        let tray_response = Some(input.clone());
        let startup = PopupInvitation::from_successful_check(Some(&input), "3.9.0".into(), true)
            .unwrap()
            .unwrap();
        let tray =
            PopupInvitation::from_successful_check(tray_response.as_ref(), "3.9.0".into(), true)
                .unwrap()
                .unwrap();
        assert_eq!(startup.version(), "v4.0.0-beta+rc");
        let startup = startup.into_state();
        let tray = tray.into_state();
        assert_eq!(startup, tray);
        assert_eq!(
            startup,
            UpdatePopupState::remind_with_channel("v4.0.0-beta+rc", "3.9.0", true)
        );
        assert_eq!(input, baseline);
        assert_eq!(tray_response.as_ref(), Some(&baseline));
    }

    #[test]
    fn check_result_without_boolean_true_never_creates_an_invitation() {
        for data in [
            None,
            Some(json!(null)),
            Some(json!({})),
            Some(json!({ "hasUpdate": false, "updateInfo": { "version": "v4" } })),
            Some(json!({ "hasUpdate": "true", "updateInfo": { "version": "v4" } })),
        ] {
            assert!(
                PopupInvitation::from_successful_check(data.as_ref(), "3".into(), false)
                    .unwrap()
                    .is_none()
            );
        }
    }

    #[test]
    fn update_without_string_version_is_distinct_from_no_update() {
        for data in [
            json!({ "hasUpdate": true }),
            json!({ "hasUpdate": true, "updateInfo": { "version": 4 } }),
            json!({ "hasUpdate": true, "updateInfo": { "version": null } }),
        ] {
            assert!(matches!(
                PopupInvitation::from_successful_check(Some(&data), "3".into(), false),
                Err(MissingPopupVersion),
            ));
        }
    }

    #[test]
    fn advertised_version_and_selected_check_channel_are_not_inferred() {
        for version in ["", " v4 ", "v4.0.0-preview"] {
            let data = json!({ "hasUpdate": true, "updateInfo": { "version": version } });
            let offer = PopupInvitation::from_successful_check(Some(&data), "v3".into(), false)
                .unwrap()
                .unwrap();
            assert_eq!(
                offer.into_state(),
                UpdatePopupState::remind_with_channel(version, "v3", false)
            );
        }
    }
}
