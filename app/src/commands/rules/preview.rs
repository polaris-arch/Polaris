//! Bounded, read-only regex preview. Reuses the workspace regex engine; this is
//! deliberately a small ASCII RE2-compatible subset, not kernel validation.
//! Save admission uses the actual core checker separately.
use polaris_config_engine::user_config::{
    cidr::{cidrs_overlap, normalize_cidr},
    rule::{RuleCondition, RuleType},
    rule_validate::validate_rule_value,
};

fn preview(patterns: &[String], input: &str) -> Result<Vec<Option<bool>>, &'static str> {
    if patterns.len() > 32 || input.len() > 4096 || patterns.iter().any(|p| p.len() > 1024) {
        return Err("Rule preview input exceeds its limit");
    }
    Ok(patterns
        .iter()
        .map(|pattern| {
            // Rust regex and Go RE2 differ for Unicode classes, escapes, flags and
            // character-class set operators. Do not claim parity for those forms.
            if pattern.is_empty()
                || !input.is_ascii()
                || !pattern.is_ascii()
                || pattern.contains("(?")
                || pattern.contains("&&")
                || pattern.contains("--")
                || pattern.contains("~~")
                || pattern.contains("[[")
                || pattern.contains("[^")
                || pattern.contains("||")
            {
                return None;
            }
            let mut escaped = false;
            let mut in_class = false;
            for ch in pattern.chars() {
                if escaped {
                    if ch.is_ascii_alphanumeric() {
                        return None;
                    }
                    escaped = false;
                } else if ch == '\\' {
                    escaped = true;
                } else if ch == '[' {
                    if in_class {
                        return None;
                    }
                    in_class = true;
                } else if ch == ']' {
                    in_class = false;
                }
            }
            if escaped {
                return None;
            }
            // RE2 rejects repetition counts above 1000; Rust accepts larger counts.
            // Conservative lexical bound: extra rejection is unknown, never false parity.
            for fragment in pattern.split('{').skip(1) {
                let body = fragment.split('}').next()?;
                for bound in body.split(',') {
                    if !bound.is_empty()
                        && bound.bytes().all(|c| c.is_ascii_digit())
                        && bound.parse::<u32>().map_or(true, |n| n > 1000)
                    {
                        return None;
                    }
                }
            }
            let regex = regex::RegexBuilder::new(pattern)
                .unicode(false)
                .size_limit(256 * 1024)
                .dfa_size_limit(256 * 1024)
                .build()
                .ok()?;
            Some(regex.is_match(input))
        })
        .collect())
}

async fn preview_rule_regex(
    patterns: Vec<String>,
    input: String,
) -> Result<Vec<Option<bool>>, &'static str> {
    // Keep compilation off the event loop; a try-acquired slot prevents typing
    // or concurrent renderers from creating an unbounded blocking work queue.
    static BUSY: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    use std::sync::atomic::Ordering;
    if BUSY
        .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
        .is_err()
    {
        return Err("Rule preview is busy");
    }
    tokio::task::spawn_blocking(move || {
        struct Release;
        impl Drop for Release {
            fn drop(&mut self) {
                BUSY.store(false, Ordering::Release);
            }
        }
        let _release = Release;
        preview(&patterns, &input)
    })
    .await
    .map_err(|_| "Rule preview could not complete")?
}

pub(crate) async fn preview_rule_match(
    conditions: Vec<RuleCondition>,
    match_all: bool,
    input: String,
) -> Option<bool> {
    let input = input.trim();
    if input.is_empty()
        || input.len() > 4096
        || conditions.is_empty()
        || conditions.len() > 64
        || conditions.iter().map(|row| row.values.len()).sum::<usize>() > 256
        || conditions
            .iter()
            .flat_map(|row| &row.values)
            .any(|value| value.len() > 1024)
    {
        return None;
    }
    let address = normalize_cidr(input).is_some();
    let regex_values: Vec<_> = if address {
        Vec::new()
    } else {
        conditions
            .iter()
            .filter(|row| row.type_field == RuleType::DomainRegex)
            .flat_map(|row| row.values.iter().cloned())
            .collect()
    };
    let mut regex_matches = if regex_values.is_empty() {
        Vec::new().into_iter()
    } else {
        preview_rule_regex(regex_values, input.to_owned())
            .await
            .ok()?
            .into_iter()
    };
    let mut unknown = false;
    for row in conditions {
        let verdict = if row.type_field == RuleType::DomainRegex && !address {
            merge_matches(regex_matches.by_ref().take(row.values.len()), false)
        } else {
            match_literal_condition(&row, input, address)
        };
        match verdict {
            Some(value) if value != match_all => return Some(value),
            Some(_) => (),
            None => unknown = true,
        }
    }
    (!unknown).then_some(match_all)
}

fn merge_matches(mut matches: impl Iterator<Item = Option<bool>>, match_all: bool) -> Option<bool> {
    let mut known = false;
    let mut unknown = false;
    matches
        .any(|verdict| match verdict {
            Some(value) => {
                known = true;
                value != match_all
            }
            None => {
                unknown = true;
                false
            }
        })
        .then_some(!match_all)
        .or_else(|| (known && !unknown).then_some(match_all))
}

fn match_literal_condition(row: &RuleCondition, input: &str, address: bool) -> Option<bool> {
    let kind = row.type_field;
    if row.values.is_empty()
        || row
            .values
            .iter()
            .any(|value| !validate_rule_value(kind.as_id(), value))
    {
        return None;
    }
    let ip = |value: &String| cidrs_overlap(input, value);
    let lower = input.to_lowercase();
    let domain_values = || row.values.iter().map(|value| value.to_lowercase());
    match (kind, address) {
        (RuleType::IpCidr, true) => Some(row.values.iter().any(ip)),
        (RuleType::Domain, false) => Some(domain_values().any(|value| value == lower)),
        (RuleType::DomainKeyword, false) => {
            Some(domain_values().any(|value| lower.contains(&value)))
        }
        (RuleType::DomainSuffix, false) => Some(domain_values().any(|value| {
            let suffix = value.strip_prefix("*.").unwrap_or(&value);
            lower == suffix
                || lower
                    .strip_suffix(suffix)
                    .is_some_and(|head| head.ends_with('.'))
        })),
        _ => None,
    }
}

#[cfg(test)]
mod tests;
