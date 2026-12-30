//! Recognize foreign tool envelopes before the permissive JSON extractor can
//! mistake a parameter (including a nested command) for a top-level instruction.
//! This is a framing check only. No DSML argument is translated or executed.

use regex::Regex;
use std::sync::LazyLock;

static TAG: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)<\s*[｜|]{1,2}\s*DSML\s*[｜|]{1,2}\s*(?:(?:function_|tool_)?calls?|invoke|parameter)(?:\s|/?>|$)")
        .expect("valid DSML opening tag")
});

/// A chat example in a sentence or code block is still ordinary text.
pub(crate) fn starts_call(text: &str) -> bool {
    let text = text.trim_start_matches(|c: char| c.is_whitespace() || c == '\u{feff}');
    text.starts_with('<') && TAG.find(text).is_some_and(|m| m.start() == 0)
}

/// The Agent can extract JSON even from prose or fences. Check the entire
/// response for foreign calls. A literal tag in an actual JSON payload is data.
pub(crate) fn outside_json(text: &str) -> bool {
    if !text.contains('<') || !TAG.is_match(text) {
        return false;
    }
    let text = text.trim();
    let candidate = text
        .strip_prefix("```json")
        .or_else(|| text.strip_prefix("```"))
        .and_then(|s| s.strip_suffix("```"))
        .unwrap_or(text)
        .trim();
    !(candidate.starts_with('{')
        && serde_json::from_str::<serde::de::IgnoredAny>(candidate).is_ok())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn foreign_calls_are_not_parameter_json_or_literal_tags() {
        for raw in [
            "\n\n<｜DSML｜ calls>\n<｜DSML｜ invoke name=\"work\">",
            "\u{feff}<｜｜DSML｜｜ calls>",
            "<｜DSML｜function_calls><｜DSML｜invoke name=\"read_file\">",
            "<|DSML| invoke name='local_shell'>",
            "<||DSML||tool_calls>",
            "<｜DSML｜ parameter name=\"params\">",
        ] {
            assert!(starts_call(raw), "{raw}");
            assert!(outside_json(raw));
            assert!(outside_json(&format!("工具调用\n{raw}")));
            assert!(!starts_call(&format!("示例 {raw}")));
            let data = serde_json::json!({"tool":"finish","params":{"summary":raw}}).to_string();
            assert!(!outside_json(&data));
            assert!(!outside_json(&format!("```json\n{data}\n```")));
        }
        for text in [
            "DSML",
            "DSML calls",
            "<calls>",
            "<｜DSML｜ callback>",
            "<｜DSML｜ callsign>",
        ] {
            assert!(!starts_call(text));
            assert!(!outside_json(text));
        }
    }
}
