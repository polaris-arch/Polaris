#[cfg(target_os = "linux")]
#[path = "linux.rs"]
mod platform;
#[cfg(target_os = "windows")]
#[path = "windows.rs"]
mod platform;

pub(super) use platform::wifi_choices;

use super::{WifiChoices, WifiReadIssue};

fn collect_ssids<T, S: IntoIterator<Item = String>>(
    entries: Result<impl IntoIterator<Item = T>, WifiReadIssue>,
    mut read: impl FnMut(T) -> Result<S, WifiReadIssue>,
) -> (Vec<String>, Option<WifiReadIssue>) {
    let entries = match entries {
        Ok(entries) => entries,
        Err(issue) => return (Vec::new(), Some(issue)),
    };
    let mut names = Vec::new();
    let mut issue = None;
    for entry in entries {
        match read(entry) {
            Ok(ssids) => names.extend(ssids),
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
