//! Bounded handoff of the single durable Web Logs display preference.
//! Wire validity is not authorization: an eventual receiver must obtain this
//! from the already-authorized legacy Web owner for the same profile. There is
//! no transport, persistence, login or log delivery in this module.

use serde::Deserialize;

use super::LogMaskPolicy;

const MAX_HANDOFF_BYTES: usize = 128;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum LegacyLogMaskPreference {
    AlwaysMask,
    MaskWhenLocked,
    Missing,
    Unavailable,
    Invalid,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct WireHandoff<'a> {
    schema: &'a str,
    preference: &'a str,
}

#[derive(Clone, Copy)]
pub struct LegacyLogMaskHandoff {
    preference: LegacyLogMaskPreference,
}

impl LegacyLogMaskHandoff {
    /// Validate shape and schema only. Reject oversize, extra fields, malformed
    /// values and other versions without returning any raw bytes or error detail.
    pub fn decode(payload: &[u8]) -> Option<Self> {
        if payload.len() > MAX_HANDOFF_BYTES || payload.first() != Some(&b'{') {
            return None;
        }
        let WireHandoff { schema, preference } = serde_json::from_slice(payload).ok()?;
        if schema != "polaris.log-mask.v1" {
            return None;
        }
        let preference = match preference {
            "always-mask" => LegacyLogMaskPreference::AlwaysMask,
            "mask-when-locked" => LegacyLogMaskPreference::MaskWhenLocked,
            "missing" => LegacyLogMaskPreference::Missing,
            "unavailable" => LegacyLogMaskPreference::Unavailable,
            "invalid" => LegacyLogMaskPreference::Invalid,
            _ => return None,
        };
        Some(Self { preference })
    }

    pub fn preference(self) -> LegacyLogMaskPreference {
        self.preference
    }

    /// Use a fresh lock receipt from the actual Rust privacy owner. Explicit
    /// off is retained for preference custody, not taken as authorization for
    /// unmasked display or copy. Unknown values do not become false.
    pub fn masked_policy(self, locked: Option<bool>) -> LogMaskPolicy {
        let always_mask = match self.preference {
            LegacyLogMaskPreference::AlwaysMask => Some(true),
            LegacyLogMaskPreference::MaskWhenLocked => Some(false),
            _ => None,
        };
        LogMaskPolicy::from_host_flags(locked, always_mask)
    }
}

#[cfg(test)]
mod tests {
    use crate::log_presentation::project_masked_log_text;

    use super::*;

    #[test]
    fn web_wire_states_remain_distinct_and_cannot_authorize_unmasked_text() {
        let states = [
            ("always-mask", LegacyLogMaskPreference::AlwaysMask),
            ("mask-when-locked", LegacyLogMaskPreference::MaskWhenLocked),
            ("missing", LegacyLogMaskPreference::Missing),
            ("unavailable", LegacyLogMaskPreference::Unavailable),
            ("invalid", LegacyLogMaskPreference::Invalid),
        ];
        let log = "peer example.test";
        for (wire, preference) in states {
            let payload = format!(r#"{{"schema":"polaris.log-mask.v1","preference":"{wire}"}}"#);
            let accepted = LegacyLogMaskHandoff::decode(payload.as_bytes()).unwrap();
            assert_eq!(accepted.preference(), preference);
            assert!(project_masked_log_text(log, accepted.masked_policy(None)).is_none());
            let masked = project_masked_log_text(log, accepted.masked_policy(Some(true))).unwrap();
            assert_eq!(masked.as_str(), "peer •••");
            let unlocked = project_masked_log_text(log, accepted.masked_policy(Some(false)));
            assert_eq!(
                unlocked.as_ref().map(|text| text.as_str()),
                (preference == LegacyLogMaskPreference::AlwaysMask).then_some("peer •••")
            );
        }
    }

    #[test]
    fn only_the_known_schema_and_state_field_are_accepted() {
        for bad in [
            r#"{"schema":"polaris.log-mask.v2","preference":"always-mask"}"#,
            r#"{"schema":"polaris.log-mask.v1","preference":false}"#,
            r#"{"schema":"polaris.log-mask.v1","preference":"unmask"}"#,
            r#"{"schema":{"polaris.log-mask.v1":null},"preference":"missing"}"#,
            r#"{"schema":"polaris.log-mask.v1","preference":{"always-mask":null}}"#,
            r#"{"schema":"polaris.log-mask.v1","preference":"missing","raw":"opaque"}"#,
            r#"{"schema":"polaris.log-mask.v1","preference":"missing","preference":"always-mask"}"#,
            r#"{"preference":"always-mask"}"#,
            r#"["polaris.log-mask.v1","always-mask"]"#,
        ] {
            assert!(LegacyLogMaskHandoff::decode(bad.as_bytes()).is_none());
        }
        let padded = r#"{"schema":"polaris.log-mask.v1","preference":"always-mask"}"#.to_owned()
            + &" ".repeat(MAX_HANDOFF_BYTES);
        assert!(LegacyLogMaskHandoff::decode(padded.as_bytes()).is_none());
        assert!(LegacyLogMaskHandoff::decode(&[0xFF]).is_none());
    }
}
