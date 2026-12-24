//! Pure message projection for foreground Logs display and copy.
//!
//! No window, clipboard, subscription, search, file access, or auth here.
//! The host must supply its current policy under its authorized lease, use the
//! same projected text for display and copy, and discard it on policy or
//! ownership change. Web remains the only registered Logs surface.

use std::borrow::Cow;
use std::sync::OnceLock;

use regex::{Captures, Regex};

mod preference;
pub use preference::{LegacyLogMaskHandoff, LegacyLogMaskPreference};

const MASK: &str = "•••";
const MAX_INPUT_BYTES: usize = 16 * 1024; // Product ring's per-message budget.
                                          // A valid IPv6 suffix needs at most eight colons, including the compressed
                                          // form. Consider one extra colon (its preceding delimiter).
const MAX_SUFFIX_COLONS: usize = 9;

/// Current policy evidence supplied by the foreground host, not by view code.
#[derive(Clone, Copy)]
pub enum LogMaskPolicy {
    Locked,
    AlwaysMask,
    /// Missing authority/preferences or neither flag set. This projection
    /// never authorizes unmasked native display or copy.
    NoMaskReceipt,
}

impl LogMaskPolicy {
    /// Privacy lock dominates the always-mask preference, as on Web.
    /// Missing lock status is not evidence from a live owner.
    pub const fn from_host_flags(locked: Option<bool>, always_mask: Option<bool>) -> Self {
        match (locked, always_mask) {
            (Some(true), _) => Self::Locked,
            (Some(false), Some(true)) => Self::AlwaysMask,
            _ => Self::NoMaskReceipt,
        }
    }
}

/// Masked message only; no original message retained or serialization hook.
pub struct MaskedLogText(String);

impl MaskedLogText {
    /// Use the same text for display and copy. Do not retain across policy or
    /// lease changes.
    pub fn as_str(&self) -> &str {
        &self.0
    }

    pub fn into_string(self) -> String {
        self.0
    }
}

/// Missing policy or oversized input yields no text, not an unmasked row.
/// Address masking follows Web's supported shapes after existing sink-style
/// credential redaction. This is not an anonymizer for arbitrary text.
#[must_use]
pub fn project_masked_log_text(message: &str, policy: LogMaskPolicy) -> Option<MaskedLogText> {
    if matches!(policy, LogMaskPolicy::NoMaskReceipt) || message.len() > MAX_INPUT_BYTES {
        return None;
    }
    let message = crate::redact::redact_log_secrets(message);
    Some(MaskedLogText(mask_addresses(&message)))
}

fn pattern(cell: &'static OnceLock<Regex>, expr: &str) -> &'static Regex {
    cell.get_or_init(|| Regex::new(expr).expect("static log presentation regex"))
}

fn mask_addresses(text: &str) -> String {
    static IPV6: OnceLock<Regex> = OnceLock::new();
    static IPV4: OnceLock<Regex> = OnceLock::new();
    static DOMAIN: OnceLock<Regex> = OnceLock::new();

    let ipv6 = pattern(&IPV6, r"[0-9a-fA-F]*:[0-9a-fA-F:.]*(?:%[a-zA-Z0-9_.~\-]+)?");
    // JS regexes use ASCII word boundaries; Rust's default Unicode boundary
    // would otherwise miss addresses next to Chinese or other non-ASCII text.
    let ipv4 = pattern(&IPV4, r"(?-u:\b)(?:[0-9]{1,3}\.){3}[0-9]{1,3}(?-u:\b)");
    let domain = pattern(
        &DOMAIN,
        r"(?-u:\b)(?:[a-zA-Z0-9](?:[a-zA-Z0-9-]{0,61}[a-zA-Z0-9])?\.)+[a-zA-Z]{2,}(?-u:\b)",
    );

    let text = ipv6.replace_all(text, |captures: &Captures<'_>| mask_ipv6(&captures[0]));
    let text = ipv4.replace_all(&text, MASK);
    domain.replace_all(&text, MASK).into_owned()
}

fn mask_ipv6(candidate: &str) -> String {
    let address = candidate.trim_end_matches('.');
    let punctuation = &candidate[address.len()..];
    if is_ipv6_token(address) {
        return format!("{MASK}{punctuation}");
    }
    // Retry possible suffixes in Web's left-to-right order. Skip earlier
    // delimiters to keep a long malformed colon run bounded.
    let first_possible = address
        .rmatch_indices(':')
        .take(MAX_SUFFIX_COLONS)
        .last()
        .map_or(0, |(colon, _)| colon);
    for (colon, _) in address[first_possible..].match_indices(':') {
        let start = first_possible + colon + 1;
        if is_ipv6_token(&address[start..]) {
            return format!("{}{MASK}{punctuation}", &address[..start]);
        }
    }
    candidate.to_owned()
}

fn is_ipv6_token(token: &str) -> bool {
    let address = token.split_once('%').map_or(token, |(prefix, _)| prefix);
    let address = if address.contains('.') {
        let Some((prefix, tail)) = address.rsplit_once(':') else {
            return false;
        };
        let mut octets = tail.split('.');
        for _ in 0..4 {
            let Some(octet) = octets.next() else {
                return false;
            };
            if octet.is_empty()
                || octet.len() > 3
                || !octet.bytes().all(|byte| byte.is_ascii_digit())
                || octet.parse::<u8>().is_err()
            {
                return false;
            }
        }
        if octets.next().is_some() {
            return false;
        }
        // Web substitutes two hex groups for the embedded IPv4 tail.
        Cow::Owned(format!("{prefix}:0:0"))
    } else {
        Cow::Borrowed(address)
    };

    fn groups(half: &str) -> Option<usize> {
        if half.is_empty() {
            return Some(0);
        }
        let mut count = 0;
        for group in half.split(':') {
            if group.is_empty()
                || group.len() > 4
                || !group.bytes().all(|byte| byte.is_ascii_hexdigit())
            {
                return None;
            }
            count += 1;
        }
        Some(count)
    }

    match address.split_once("::") {
        Some((left, right)) if !right.contains("::") => {
            matches!((groups(left), groups(right)), (Some(l), Some(r)) if l + r < 8)
        }
        Some(_) => false,
        None => groups(&address) == Some(8),
    }
}

#[cfg(test)]
mod tests;
