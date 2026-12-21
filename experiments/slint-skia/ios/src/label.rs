//! The Swift host passes a length-delimited UTF-8 buffer, not a C string.
pub(crate) const MAX_LABEL_BYTES: usize = 1024;

pub(crate) fn decode_label(bytes: &[u8]) -> Option<&str> {
    if bytes.is_empty() || bytes.len() > MAX_LABEL_BYTES {
        return None;
    }
    std::str::from_utf8(bytes).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chinese_and_mixed_script_arrive_unchanged() {
        for label in [
            "当前连接 · 上海－东京",
            "目前連線：臺灣→香港",
            "节点 Node 07／IPv6［2400::1］ · 24 ms",
            "長節點名：東京～深圳 · e\u{301}／🇭🇰",
        ] {
            let decoded = decode_label(label.as_bytes()).unwrap();
            assert_eq!(decoded.as_bytes(), label.as_bytes());
        }
    }

    #[test]
    fn counts_bytes_not_characters_and_rejects_a_partial_glyph() {
        let limit = format!("{}A", "繁".repeat(341));
        assert_eq!(limit.len(), MAX_LABEL_BYTES);
        assert_eq!(decode_label(limit.as_bytes()), Some(limit.as_str()));
        assert_eq!(decode_label(format!("{limit}字").as_bytes()), None);
        let bytes = "连接".as_bytes();
        assert_eq!(decode_label(&bytes[..bytes.len() - 1]), None);
        assert_eq!(decode_label(&[0xff]), None);
        assert_eq!(decode_label(&[]), None);
    }
}
