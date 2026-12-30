use crate::agent::context::SandwichContext;
use crate::agent::router::{AgentRouter, ModelRoutingConfig, roles};
use crate::agent::tools::role_manager::resolve_enabled_card;
use crate::db::DbState;
use crate::llm::{self, ModelConfig};
use serde::{Deserialize, Serialize};
use serde_json::json;
use sha2::{Digest, Sha256};
use std::path::Path;
use std::process::Command;
use std::time::Duration;
use tauri::{AppHandle, Emitter};
use tokio::sync::watch;

/// 用户在「模型请求重试」设置里配的总尝试次数（与主循环同一处来源；1=不重试）。
/// 终审以它判断是否启用重试：请求失败启用时最多重试 5 次，超时/格式保留各自策略；
/// 页面调到 0（即 1 次尝试）则不重试。它不是终审内部的实际尝试计数。
pub(crate) static LLM_REQUEST_ATTEMPTS: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(3);

pub(crate) fn review_retry_allowed() -> bool {
    LLM_REQUEST_ATTEMPTS.load(std::sync::atomic::Ordering::Relaxed) > 1
}

mod baseline;
mod evidence;
pub(crate) use evidence::explicit_review_source_pair;
mod execution_history;
pub(crate) use execution_history::{execution_steps_page, recent_execution_steps, review_history_tool, review_run_session};
mod task_files;
mod task_baselines;
mod review_types;
mod git_utils;
mod finish_diff;
mod finish_committee;
pub(crate) mod progress;
mod verdict_parse;

pub(crate) use baseline::*;
pub(crate) use evidence::*;
pub(crate) use task_files::*;
pub(crate) use task_baselines::*;
pub(crate) use baseline::GIT_SNAPSHOT_MARKER;
pub(crate) use review_types::*;
pub(crate) use git_utils::*;
pub(crate) use finish_diff::*;
pub(crate) use verdict_parse::*;
const MAX_DIFF_CHARS: usize = 25_000;

/// Git 任务起点基准快照
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GitBaseline {
    pub is_git: bool,
    pub base_head: Option<String>,
    /// Existing changes at task start: Git snapshot reference or filesystem
    /// metadata, with legacy SHA-256 entries supported on resume.
    #[serde(default)]
    pub pre_dirty: std::collections::HashMap<String, String>,
}

/// 终态代码审查结果
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ReviewResult {
    pub verdict: String, // "passed" | "rejected" | "skipped" | "failed_open"
    pub score: u32,      // 0-100 仅供遥测与 UI 显示
    pub blocking_issues: Vec<BlockingIssue>,
    pub nit_issues: Vec<NitIssue>,
    pub summary: String,
    #[serde(default)]
    pub duration_ms: u64,
    #[serde(default)]
    pub model_id: String,
    #[serde(default)]
    pub diff_hash: String,
    /// 未能核实的疑点/证据缺口（预算耗尽、产物不可达、材料缺页等）——
    /// 让"我看不见/没查完"从 summary 散文变成结构化可观测信号。
    #[serde(default)]
    pub missing_evidence: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub role_outputs: Vec<FinalReviewRoleOutput>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct FinalReviewRoleOutput {
    pub role: String,
    pub fields: std::collections::BTreeMap<String, serde_json::Value>,
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod dot_review_tests;

#[cfg(test)]
mod runtime_log_tests;

#[cfg(test)]
mod task_files_tests;
