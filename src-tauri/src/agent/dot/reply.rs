//! Read a single display envelope. This decoder cannot construct a Work.
//! A string inside reply is always a literal, even when it looks like JSON.
use serde::Deserialize;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct ChatReply {
    reply: Option<String>,
}

impl ChatReply {
    pub(super) fn parse(text: &str) -> Option<Self> {
        // Serde also accepts a positional array for a struct.
        if !text.trim_start().starts_with('{') {
            return None;
        }
        serde_json::from_str(text)
            .ok()
            .or_else(|| Self::with_raw_whitespace(text))
    }

    pub(super) fn looks_like_envelope(text: &str) -> bool {
        starts_field(text, r#""reply""#) || starts_field(text, r#""tool""#)
    }

    // Old dot-text rows have already been decoded once. Only a malformed
    // reply envelope with *literal* whitespace is recoverable in these rows.
    pub(super) fn with_raw_whitespace(text: &str) -> Option<Self> {
        if !starts_field(text, r#""reply""#) || !text.contains(['\r', '\n', '\t']) {
            return None;
        }
        let mut quoted = false;
        let mut escaped = false;
        let mut fixed = String::with_capacity(text.len());
        for ch in text.chars() {
            if escaped {
                escaped = false;
                fixed.push(ch);
                continue;
            }
            match ch {
                '"' => quoted = !quoted,
                '\\' if quoted => escaped = true,
                '\r' if quoted => {
                    fixed.push_str("\\r");
                    continue;
                }
                '\n' if quoted => {
                    fixed.push_str("\\n");
                    continue;
                }
                '\t' if quoted => {
                    fixed.push_str("\\t");
                    continue;
                }
                _ => {}
            }
            fixed.push(ch);
        }
        if fixed.len() == text.len() {
            return None;
        }
        serde_json::from_str(&fixed).ok()
    }

    pub(super) fn into_text(self) -> Option<String> {
        self.reply.filter(|s| !s.trim().is_empty())
    }
}

fn starts_field(text: &str, key: &str) -> bool {
    text.trim_start()
        .strip_prefix('{')
        .and_then(|s| s.trim_start().strip_prefix(key))
        .is_some_and(|s| s.trim_start().starts_with(':'))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn raw_whitespace_repair_only_decodes_one_complete_display_string() {
        let broken = "{\n  \"reply\" : \"第一行🌱\r\n\n标题\\\"内文\\\"\\n路径 C:\\\\new\t值\"\n}";
        let expected = "第一行🌱\r\n\n标题\"内文\"\n路径 C:\\new\t值";
        assert_eq!(
            ChatReply::parse(broken).unwrap().into_text().as_deref(),
            Some(expected)
        );
        for malformed in [
            "{\"reply\":\"a\nb\",\"tool\":\"work\"}",
            "{\"reply\":\"a\nb\",\"reply\":\"second\"}",
            "{\"reply\":\"a\nb",
            "{\"reply\":\"a\\\nb\"}",
            "{\"reply\":\"a\nb\"} trailing",
            "{\"tool\":\"work\",\"params\":{\"goal\":\"a\nb\"}}",
            "[\"a\nb\"]",
        ] {
            assert!(ChatReply::parse(malformed).is_none(), "{malformed}");
        }
        for literal in ["{\n\"reply\":\"example\"\n}", r#"{"reply":"line1\nline2"}"#] {
            assert!(ChatReply::with_raw_whitespace(literal).is_none());
        }
    }
}
