/// The prototype deliberately imports only solid color tokens. Do not guess
/// fallbacks or create a second theme authority.
pub fn extract(css: &str, selector: &str, name: &str) -> Option<[u8; 3]> {
    let (start, _) = css.split_once(selector)?;
    let block = css.get(start.len() + selector.len()..)?.split_once('}')?.0;
    let key = format!("--{name}:");
    let mut hits = block
        .lines()
        .filter_map(|line| line.trim().strip_prefix(&key));
    let raw = hits.next()?.trim().strip_suffix(';')?;
    if hits.next().is_some() {
        return None;
    }
    let mut parts = raw.split_whitespace();
    let h = parts.next()?.parse::<f64>().ok()?;
    let s = parts.next()?.strip_suffix('%')?.parse::<f64>().ok()? / 100.0;
    let l = parts.next()?.strip_suffix('%')?.parse::<f64>().ok()? / 100.0;
    if parts.next().is_some()
        || !(0.0..=360.0).contains(&h)
        || !(0.0..=1.0).contains(&s)
        || !(0.0..=1.0).contains(&l)
    {
        return None;
    }
    let h = h / 30.0;
    let a = s * l.min(1.0 - l);
    let channel = |n: f64| {
        let k = (n + h).rem_euclid(12.0);
        ((l - a * (k - 3.0).min(9.0 - k).clamp(-1.0, 1.0)) * 255.0).round() as u8
    };
    Some([channel(0.0), channel(8.0), channel(4.0)])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chooses_requested_selector_without_css_fallback() {
        let css = ":root {\n--color: 0 100% 50%;\n}\n:root[data-theme='dark'] {\n--color: 120 100% 50%;\n}";
        assert_eq!(extract(css, ":root {", "color"), Some([255, 0, 0]));
        assert_eq!(
            extract(css, ":root[data-theme='dark'] {", "color"),
            Some([0, 255, 0])
        );
        assert_eq!(extract(css, ":root {", "absent"), None);
    }

    #[test]
    fn rejects_ambiguous_or_nonliteral_tokens() {
        let css =
            ":root {\n--bad: var(--x);\n--dup: 0 0% 0%;\n--dup: 0 100% 100%;\n--nan: NaN 5% 5%;\n}";
        for name in ["bad", "dup", "nan"] {
            assert_eq!(extract(css, ":root {", name), None);
        }
    }
}
