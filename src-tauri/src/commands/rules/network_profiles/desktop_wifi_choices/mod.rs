#[cfg(target_os = "linux")]
#[path = "linux.rs"]
mod platform;
#[cfg(target_os = "windows")]
#[path = "windows.rs"]
mod platform;

use polaris_config_engine::user_config::network_profile::is_valid_wifi_ssid;

use super::{WifiChoices, WifiReadIssue};

pub(super) fn wifi_choices() -> WifiChoices {
    let mut choices = platform::wifi_choices();
    for names in [&mut choices.connected, &mut choices.saved] {
        names.retain(|ssid| is_valid_wifi_ssid(ssid));
        names.sort_unstable();
        names.dedup();
    }
    choices
}

fn collect_ssids<T>(
    entries: Result<impl IntoIterator<Item = T>, WifiReadIssue>,
    mut read: impl FnMut(T) -> Result<Option<String>, WifiReadIssue>,
) -> (Vec<String>, Option<WifiReadIssue>) {
    let entries = match entries {
        Ok(entries) => entries,
        Err(issue) => return (Vec::new(), Some(issue)),
    };
    let mut names = Vec::new();
    let mut issue = None;
    for entry in entries {
        match read(entry) {
            Ok(Some(name)) => names.push(name),
            Ok(None) => {}
            Err(error) => issue = issue.max(Some(error)),
        }
    }
    (names, issue)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wifi_read_errors_do_not_discard_names_or_turn_into_empty_success() {
        let entries = [
            Ok(Some("Office".to_owned())),
            Ok(None),
            Err(WifiReadIssue::ReadFailed),
            Err(WifiReadIssue::AccessDenied),
        ];
        assert_eq!(
            collect_ssids(Ok(entries), |entry| entry),
            (vec!["Office".to_owned()], Some(WifiReadIssue::AccessDenied)),
        );
        assert_eq!(collect_ssids(Ok([()]), |()| Ok(None)), (Vec::new(), None),);
        assert_eq!(
            collect_ssids(Err::<[(); 0], _>(WifiReadIssue::ServiceUnavailable), |()| {
                Ok(None)
            }),
            (Vec::new(), Some(WifiReadIssue::ServiceUnavailable)),
        );
    }
}
