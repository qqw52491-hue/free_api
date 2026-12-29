/// 零外部依赖的 Token 估算与安全预算推导层

/// 精确估算中英混合与代码文本的 Token 消耗（考虑中文字符与代码符号的权重）
pub fn estimate_tokens(text: &str) -> usize {
    if text.is_empty() {
        return 0;
    }

    let mut cjk_count = 0usize;
    let mut ascii_count = 0usize;
    let mut whitespace_count = 0usize;
    let mut other_count = 0usize;

    for ch in text.chars() {
        if ch.is_ascii_whitespace() {
            whitespace_count += 1;
        } else if ch.is_ascii() {
            ascii_count += 1;
        } else if is_cjk_character(ch) {
            cjk_count += 1;
        } else {
            other_count += 1;
        }
    }

    // 中文字符: ~0.75 tokens / char (即 1.33 chars / token)
    let cjk_tokens = (cjk_count as f64 * 0.75).ceil();
    // 英文/代码: ~0.28 tokens / char (即 3.6 chars / token)
    let ascii_tokens = (ascii_count as f64 * 0.28).ceil();
    // 空白符: ~0.25 tokens / char
    let ws_tokens = (whitespace_count as f64 * 0.25).ceil();
    // 其他 Emoji/特殊符号: ~1.0 tokens / char
    let other_tokens = other_count as f64;

    let base_estimate = cjk_tokens + ascii_tokens + ws_tokens + other_tokens;
    // 叠加 15% 安全冗余量，防止边缘爆窗
    (base_estimate * 1.15).ceil() as usize
}

fn is_cjk_character(ch: char) -> bool {
    matches!(ch as u32,
        0x4E00..=0x9FFF |   // CJK Unified Ideographs
        0x3400..=0x4DBF |   // CJK Extension A
        0x20000..=0x2A6DF | // CJK Extension B
        0xF900..=0xFAFF |   // CJK Compatibility
        0x3000..=0x303F     // CJK Symbols and Punctuation
    )
}

/// 悲观安全防御型 Token 估算器（专用于上下文硬不爆窗防御）
/// 针对转义密集的 JSON、长代码、特殊符号与 Base64，叠加 byte_floor (bytes / 2.8)，取两者最大值
pub fn conservative_token_estimate(text: &str) -> usize {
    if text.is_empty() {
        return 0;
    }
    let regular = estimate_tokens(text);
    let byte_floor = (text.len() as f64 / 2.8).ceil() as usize;
    regular.max(byte_floor)
}

use serde::{Deserialize, Serialize};

/// 沿用旧上下文的 budget_config 结构。旧档位保存的比例与上限不再参与预算，
/// 只恢复独立的状态卡偏好。
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContextBudgetConfig {
    #[serde(default)]
    pub state_card_level: StateCardLevel,
}

/// 尾部状态卡的展示档位，独立于历史压缩策略。
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum StateCardLevel {
    /// 极简仍保留目标变更、路径边界、契约、验证与方案状态等必要信息。
    Off,
    /// 精简增加计划、目标块、定位线索和待办。
    #[default]
    Minimal,
    /// 全量按需选用，另附失败记录、台账、记忆与资源等。
    Full,
}

/// 动态上下文预算推导
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ContextBudget {
    pub context_window_tokens: usize,
    pub max_output_tokens: usize,
    pub static_prefix_tokens: usize,
    pub tail_state_tokens: usize,
    pub max_allowed_history_tokens: usize,
    pub high_watermark_tokens: usize,
    pub low_watermark_tokens: usize,
    pub recent_protected_tokens: usize,
}

impl ContextBudget {
    pub const DEFAULT_WINDOW_TOKENS: usize = crate::llm::DEFAULT_MODEL_CONTEXT_WINDOW as usize;
    pub const DEFAULT_MAX_OUTPUT_TOKENS: usize = crate::llm::DEFAULT_MODEL_MAX_TOKENS as usize;
    pub const DEFAULT_TAIL_STATE_TOKENS: usize = 1_000;
    pub const SINGLE_OBSERVATION_INGRESS_CAP: usize = 4_000; // 单条观测入口硬截断 4k tokens

    // 长程历史预算满额 300K，在 255K 触发，目标 35K，其中近期原文优先占 20K。
    const HIGH_WATERMARK_RATIO: f64 = 0.85;
    const LOW_WATERMARK_RATIO: f64 = 35.0 / 300.0;
    const RECENT_PROTECTED_RATIO: f64 = 20.0 / 300.0;
    const SAFETY_MARGIN_RATIO: f64 = 0.10;

    /// 预算上限另受实际路由窗口、输出预留、静态前缀与尾部状态约束。
    pub fn active_history_cap_for(window: usize) -> usize {
        ((window as f64 * 0.75) as usize).clamp(24_000, 300_000)
    }

    pub fn derive(context_window: usize, max_output: usize, static_prefix_tokens: usize) -> Self {
        Self::with_state(
            context_window,
            max_output,
            static_prefix_tokens,
            Self::DEFAULT_TAIL_STATE_TOKENS,
        )
    }

    pub(super) fn with_state(
        context_window: usize,
        max_output: usize,
        static_prefix_tokens: usize,
        tail_state_tokens: usize,
    ) -> Self {
        let window = if context_window > 0 {
            context_window
        } else {
            Self::DEFAULT_WINDOW_TOKENS
        };
        let max_out = if max_output > 0 {
            max_output
        } else {
            Self::DEFAULT_MAX_OUTPUT_TOKENS
        };

        let safety_margin = (window as f64 * Self::SAFETY_MARGIN_RATIO).ceil() as usize;
        let max_allowed_history = window
            .saturating_sub(max_out)
            .saturating_sub(static_prefix_tokens)
            .saturating_sub(tail_state_tokens)
            .saturating_sub(safety_margin)
            .min(Self::active_history_cap_for(window));

        let history = max_allowed_history as f64;
        Self {
            context_window_tokens: window,
            max_output_tokens: max_out,
            static_prefix_tokens,
            tail_state_tokens,
            max_allowed_history_tokens: max_allowed_history,
            high_watermark_tokens: (history * Self::HIGH_WATERMARK_RATIO) as usize,
            low_watermark_tokens: (history * Self::LOW_WATERMARK_RATIO) as usize,
            recent_protected_tokens: (history * Self::RECENT_PROTECTED_RATIO) as usize,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn state_card_defaults_to_minimal_and_preserves_saved_choices() {
        assert_eq!(
            ContextBudgetConfig::default().state_card_level,
            StateCardLevel::Minimal
        );
        let mut saved = serde_json::to_value(ContextBudgetConfig::default()).unwrap();
        saved.as_object_mut().unwrap().remove("state_card_level");
        let restored: ContextBudgetConfig = serde_json::from_value(saved.clone()).unwrap();
        assert_eq!(restored.state_card_level, StateCardLevel::Minimal);
        for level in [StateCardLevel::Off, StateCardLevel::Full] {
            saved["state_card_level"] = serde_json::json!(level);
            let restored: ContextBudgetConfig = serde_json::from_value(saved.clone()).unwrap();
            assert_eq!(restored.state_card_level, level);
        }
    }

    #[test]
    fn test_estimate_tokens_chinese_and_code() {
        let chinese = "这是一个用来测试大模型上下文长度的中文句子。";
        let tokens = estimate_tokens(chinese);
        assert!(tokens >= 15 && tokens <= 35);

        let code = "fn main() { println!(\"Hello, world!\"); }";
        let code_tokens = estimate_tokens(code);
        assert!(code_tokens >= 10 && code_tokens <= 25);
    }

    #[test]
    fn test_budget_derivation_deterministic() {
        let budget = ContextBudget::derive(128_000, 4_096, 5_000);
        assert_eq!(
            budget.max_allowed_history_tokens,
            ContextBudget::active_history_cap_for(128_000)
        );
        // 动态上限：窗口 × 75%，夹在 [24K, 300K]
        assert_eq!(ContextBudget::active_history_cap_for(200_000), 150_000);
        assert_eq!(ContextBudget::active_history_cap_for(1_000_000), 300_000);
        assert_eq!(ContextBudget::active_history_cap_for(32_000), 24_000);
        assert!(budget.high_watermark_tokens > budget.low_watermark_tokens);

        let small_budget = ContextBudget::derive(16_000, 2_048, 1_000);
        assert!(small_budget.max_allowed_history_tokens < 16_000);
        assert!(small_budget.high_watermark_tokens > small_budget.low_watermark_tokens);
    }

    #[test]
    fn long_history_thresholds_scale_with_the_available_window() {
        let thresholds = |window| {
            let b = ContextBudget::derive(window, 4096, 5000);
            (
                b.max_allowed_history_tokens,
                b.high_watermark_tokens,
                b.low_watermark_tokens,
                b.recent_protected_tokens,
            )
        };
        assert_eq!(thresholds(1_048_576), (300_000, 255_000, 35_000, 20_000));
        assert_eq!(thresholds(128_000), (96_000, 81_600, 11_200, 6_400));
        assert_eq!(thresholds(32_000), (18_704, 15_898, 2_182, 1_246));
    }

    #[test]
    fn test_conservative_estimate_beats_regular_for_dense_content() {
        // 密集 JSON/base64 场景：保守估算必须 >= 普通估算
        let dense_json =
            r#"{"key":"aGVsbG8gd29ybGQgdGhpcyBpcyBiYXNlNjQ=","foo":1234567890,"bar":true}"#;
        let conservative = conservative_token_estimate(dense_json);
        let regular = estimate_tokens(dense_json);
        // 保守估算必须始终 >= 常规估算
        assert!(
            conservative >= regular,
            "conservative={} should be >= regular={}",
            conservative,
            regular
        );
        // 对于此类 ASCII 密集 JSON，byte_floor 应该生效并超出 weighted 估算
        let byte_floor = (dense_json.len() as f64 / 2.8).ceil() as usize;
        assert_eq!(conservative, regular.max(byte_floor));
    }
}
