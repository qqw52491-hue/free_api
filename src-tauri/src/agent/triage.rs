//! 任务入口 LLM 分流（Triage）：新 turn 起步时由 Pro 模型做一次结构化复杂度判决，
//! 判决落 checkpoint，用于调查提示和终审选择；执行方按需登记方案与送审。
//!
//! 纪律：
//! - 判决是建议层不是物理层：机械安全地板（path_guard 白名单、删改名动作、
//!   显式人工审批模式）不被判决推翻；
//! - 失败一律保守降级（fallback = technical_plan，等价维持旧行为），绝不 panic；
//! - tmp/ 下的复杂产物（PPT/HTML/报告）质量复杂度照样可以是 high——路径不代表复杂度。

use crate::agent::events::EngineEmit;
use crate::agent::router::ModelRoutingConfig;
use crate::db::DbState;
use crate::llm::{self, ModelConfig};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::time::Duration;
use tauri::{AppHandle, Emitter};
use tokio::sync::watch;

const TRIAGE_TIMEOUT_SECS: u64 = 45;

/// Skill 路由推荐：triage 依据任务事实（而非固定关键词映射）从目录中
/// 选出 0~2 个应预载的专业手册。宿主负责校验存在性与去重加载。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SkillRecommendation {
    /// 目录中列出的 Skill 名（如 code_diagnosis）
    #[serde(default)]
    pub name: String,
    /// 推荐证据：任务/对话中的具体事实，不允许"感觉相关"式空理由
    #[serde(default)]
    pub reason: String,
}

/// 任务分流的结构化判决。所有字段容错反序列化：缺失/非法值由 normalize() 收敛到安全默认。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TriageVerdict {
    /// 产物质量复杂度：low|medium|high
    #[serde(default)]
    pub quality_complexity: String,
    /// 对已有资产的破坏风险：none|reversible|destructive
    #[serde(default)]
    pub asset_risk: String,
    /// 协同范围：isolated|multi_component|systemic
    #[serde(default)]
    pub coordination_scope: String,
    /// 需求歧义度：low|high
    #[serde(default)]
    pub requirement_ambiguity: String,
    /// 分流路由：direct|outline_review|technical_plan|expert_panel|user_clarification
    #[serde(default)]
    pub route: String,
    /// 前置审查按优先顺序建议的角色，不是必派名单；人数由独立会审配置决定。
    #[serde(default)]
    pub pre_review_roles: Vec<String>,
    /// 阶段审查模式：none|milestone（空串按 milestone）
    #[serde(default)]
    pub stage_review_mode: String,
    /// 阶段审查候选角色；人工指定优先，未指定时选首个可用候选再回退自适应。
    #[serde(default)]
    pub stage_review_roles: Vec<String>,
    /// 终审模式：mechanical_only|artifact_quality|code_review|operational_verification|panel
    #[serde(default)]
    pub final_review_mode: String,
    /// 终审候选角色；选择首个可用候选，列表长度不决定人数。
    #[serde(default)]
    pub final_review_roles: Vec<String>,
    /// 方案证据要求：none|source_refs|code_refs|operational_probes
    #[serde(default)]
    pub evidence_policy: String,
    #[serde(default)]
    pub confidence: f64,
    #[serde(default)]
    pub reason: String,
    /// 判决自报的升级触发条件（观测用，门禁侧另有机械地板兜底）
    #[serde(default)]
    pub escalation_triggers: Vec<String>,
    /// 入口模型建议的调查问题；作为探索与审查参考，可被后续证据修正。
    #[serde(default)]
    pub investigation_questions: Vec<String>,
    /// 入口模型建议关注的证据类型；保留历史字段名，不自动并入硬约束。
    #[serde(default)]
    pub required_evidence: Vec<String>,
    /// Skill 路由：triage 从宿主提供的 Skill 目录中选出应预载的手册（0~2 个，
    /// 必须附任务证据；无充分匹配证据时返回空数组——空比乱选安全）。
    #[serde(default)]
    pub skill_recommendations: Vec<SkillRecommendation>,
    /// 实际被宿主成功加载的 Skill（宿主回填，非模型输出；区分"推荐过"与"真加载了"）
    #[serde(default)]
    pub loaded_skills: Vec<String>,
    /// 推荐但加载失败的 Skill 名（宿主回填：名字不存在/读不到文件）
    #[serde(default)]
    pub skill_load_failures: Vec<String>,
    /// 实际给出判决的模型 id（宿主回填，非模型输出）
    #[serde(default)]
    pub model_id: String,
    /// 非空 = 本判决是失败降级产物而非真实模型判决（值为降级原因）
    #[serde(default)]
    pub fallback: Option<String>,
}

impl TriageVerdict {
    /// 非法枚举值收敛到安全默认：未知 route→technical_plan、未知 final_mode→code_review、
    /// 未知 evidence→code_refs、stage_review_mode 空/未知→milestone。
    pub fn normalize(&mut self) {
        let norm = |s: &str| s.trim().to_ascii_lowercase();
        self.quality_complexity = match norm(&self.quality_complexity).as_str() {
            "low" | "medium" | "high" => norm(&self.quality_complexity),
            _ => "medium".to_string(),
        };
        self.asset_risk = match norm(&self.asset_risk).as_str() {
            "none" | "reversible" | "destructive" => norm(&self.asset_risk),
            _ => "reversible".to_string(),
        };
        self.coordination_scope = match norm(&self.coordination_scope).as_str() {
            "isolated" | "multi_component" | "systemic" => norm(&self.coordination_scope),
            _ => "multi_component".to_string(),
        };
        self.requirement_ambiguity = match norm(&self.requirement_ambiguity).as_str() {
            "low" | "high" => norm(&self.requirement_ambiguity),
            _ => "low".to_string(),
        };
        self.route = match norm(&self.route).as_str() {
            "direct" | "outline_review" | "technical_plan" | "expert_panel"
            | "user_clarification" => norm(&self.route),
            _ => "technical_plan".to_string(),
        };
        self.stage_review_mode = match norm(&self.stage_review_mode).as_str() {
            "none" => "none".to_string(),
            // 空串与未知值一律按 milestone（保守：保留中段审查）
            _ => "milestone".to_string(),
        };
        self.final_review_mode = match norm(&self.final_review_mode).as_str() {
            "mechanical_only"
            | "artifact_quality"
            | "code_review"
            | "operational_verification"
            | "panel" => norm(&self.final_review_mode),
            _ => "code_review".to_string(),
        };
        self.evidence_policy = match norm(&self.evidence_policy).as_str() {
            "none" | "source_refs" | "code_refs" | "operational_probes" => {
                norm(&self.evidence_policy)
            }
            _ => "code_refs".to_string(),
        };
        self.confidence = self.confidence.clamp(0.0, 1.0);
        self.pre_review_roles.retain(|r| !r.trim().is_empty());
        self.stage_review_roles.retain(|r| !r.trim().is_empty());
        self.final_review_roles.retain(|r| !r.trim().is_empty());
        self.investigation_questions
            .retain(|q| !q.trim().is_empty());
        self.required_evidence.retain(|e| !e.trim().is_empty());
        // Skill 推荐收敛：空名剔除、名称去重、最多 3 个——
        // 防判决模型把目录整本点名（推荐爆炸等于没有路由）。
        let mut seen = std::collections::HashSet::new();
        self.skill_recommendations
            .retain(|r| !r.name.trim().is_empty() && seen.insert(r.name.trim().to_string()));
        self.skill_recommendations.truncate(3);
    }

    /// 复杂路线用于调查建议与独立终审，不决定是否登记或送审
    pub fn is_complex_route(&self) -> bool {
        matches!(
            self.route.trim().to_ascii_lowercase().as_str(),
            "technical_plan" | "expert_panel"
        )
    }

    /// Complex plan routes require independent final review. Stage review is
    /// selected separately by triage or by an explicit stage setting.
    pub fn apply_plan_route_final_review_default(&mut self) {
        if self.is_complex_route() && self.final_review_mode.eq_ignore_ascii_case("mechanical_only") {
            self.final_review_mode = "code_review".into();
        }
    }

    /// Models may select or strengthen review, but cannot approve their own reduction.
    /// Explicit human stage settings are applied separately by the host.
    pub fn apply_plan_review_overrides(&mut self, final_mode: &str, stage_mode: &str) {
        let f = final_mode.trim().to_ascii_lowercase();
        if matches!(
            f.as_str(),
            "mechanical_only"
                | "artifact_quality"
                | "code_review"
                | "operational_verification"
                | "panel"
        ) && !(f == "mechanical_only" && self.final_review_mode != "mechanical_only")
            && !(self.final_review_mode == "panel" && f != "panel")
        {
            self.final_review_mode = f;
        }
        let s = stage_mode.trim().to_ascii_lowercase();
        if matches!(s.as_str(), "none" | "milestone") && !(s == "none" && self.needs_stage_review()) {
            self.stage_review_mode = s;
        }
    }

    /// 阶段审查开关：stage_review_mode != "none"（空串按 milestone → true）
    pub fn needs_stage_review(&self) -> bool {
        !self.stage_review_mode.trim().eq_ignore_ascii_case("none")
    }

    /// 方案提交是否强制 evidence_refs（code_refs / operational_probes 需要）
    pub fn evidence_required(&self) -> bool {
        matches!(
            self.evidence_policy.trim().to_ascii_lowercase().as_str(),
            "code_refs" | "operational_probes"
        )
    }

    /// 需求歧义必须先问用户
    pub fn needs_user_clarification(&self) -> bool {
        self.route.trim().eq_ignore_ascii_case("user_clarification")
    }

    /// 探索期与子任务共享的调查参考，不构成新增验收条件。
    /// 无内容返回 None；条数与单条长度均有上限，防判决膨胀污染 prompt。
    pub fn investigation_brief_text(&self) -> Option<String> {
        let cap_items = |items: &[String], n: usize, w: usize| -> Vec<String> {
            items
                .iter()
                .map(|s| s.trim())
                .filter(|s| !s.is_empty())
                .take(n)
                .map(|s| s.chars().take(w).collect())
                .collect()
        };
        let questions = cap_items(&self.investigation_questions, 6, 160);
        let evidence = cap_items(&self.required_evidence, 6, 120);
        if questions.is_empty() && evidence.is_empty() {
            return None;
        }
        let mut parts = Vec::new();
        if !questions.is_empty() {
            parts.push(format!(
                "建议调查的问题：\n{}",
                questions
                    .iter()
                    .enumerate()
                    .map(|(i, q)| format!("{}. {}", i + 1, q))
                    .collect::<Vec<_>>()
                    .join("\n")
            ));
        }
        if !evidence.is_empty() {
            parts.push(format!(
                "建议关注的证据：\n{}",
                evidence
                    .iter()
                    .map(|e| format!("- {}", e))
                    .collect::<Vec<_>>()
                    .join("\n")
            ));
        }
        Some(format!(
            "入口模型的调查参考（可随后续证据修正，不构成新增验收条件）：\n{}",
            parts.join("\n")
        ))
    }

    /// 失败兜底：字段为兼容默认，不代表模型确认了任务复杂度。
    /// 保留阶段/终审核验；写前方案门须区分 fallback，按实际操作边界判定适用性。
    pub fn fallback(reason: &str) -> Self {
        Self {
            quality_complexity: "medium".to_string(),
            asset_risk: "reversible".to_string(),
            coordination_scope: "multi_component".to_string(),
            requirement_ambiguity: "low".to_string(),
            route: "technical_plan".to_string(),
            pre_review_roles: Vec::new(),
            stage_review_mode: "milestone".to_string(),
            stage_review_roles: Vec::new(),
            final_review_mode: "code_review".to_string(),
            final_review_roles: Vec::new(),
            evidence_policy: "code_refs".to_string(),
            confidence: 0.0,
            reason: "未取得有效分流判决。沿用用户目标、工作区和权限，自主调查和规划；可直接实施或按需申请方案、阶段或专项审查。显式配置照常生效".to_string(),
            escalation_triggers: Vec::new(),
            investigation_questions: Vec::new(),
            required_evidence: Vec::new(),
            skill_recommendations: Vec::new(),
            loaded_skills: Vec::new(),
            skill_load_failures: Vec::new(),
            model_id: String::new(),
            fallback: Some(reason.to_string()),
        }
    }
}

/// 把任务入口模型的初步判断作为参考附给子任务，不认证为事实或升级为禁止事项。
/// 调用方已有的事实、约束与完成定义原样保留；当前有效审批/权限由执行入口处理。
pub fn merge_brief_into_inputs(
    inputs: Option<&serde_json::Value>,
    verdict: &TriageVerdict,
) -> serde_json::Value {
    let mut obj = inputs
        .and_then(|v| v.as_object())
        .cloned()
        .unwrap_or_default();
    let append_items = |obj: &mut serde_json::Map<String, serde_json::Value>,
                        key: &str,
                        extra: Vec<String>| {
        if extra.is_empty() {
            return;
        }
        let mut items: Vec<serde_json::Value> = match obj.remove(key) {
            Some(serde_json::Value::Array(arr)) => arr,
            Some(serde_json::Value::Null) | None => Vec::new(),
            Some(other) => vec![other],
        };
        items.extend(extra.into_iter().map(serde_json::Value::String));
        obj.insert(key.to_string(), serde_json::Value::Array(items));
    };

    let mut reference = Vec::new();
    if !verdict.route.trim().is_empty() {
        let reason = verdict.reason.trim();
        reference.push(if reason.is_empty() {
            format!("入口初步分流 route={}；可依据用户目标与后续证据重新评估", verdict.route)
        } else {
            format!("入口初步分流 route={}（{}）；可依据用户目标与后续证据重新评估", verdict.route, reason)
        });
    }
    if !verdict.evidence_policy.trim().is_empty() {
        reference.push(format!("入口证据策略 evidence_policy={}；结合当前有效审查要求核对", verdict.evidence_policy));
    }
    reference.extend(verdict
        .escalation_triggers
        .iter()
        .map(|t| t.trim())
        .filter(|t| !t.is_empty())
        .map(|t| format!("建议重新评估或进入方案审查的情形：{}（升级条件，不是禁止事项）", t)));
    if let Some(reason) = verdict.fallback.as_deref() {
        reference.push(format!("分流失败后的保守回退：{}；不代表已核实任务复杂度。按原目标自主调查和实施，可按需申请审查", reason));
    }
    if !reference.is_empty() {
        reference.push("以上参考不替代用户目标，也不直接变更当前有效的审批、权限或审查状态。".to_string());
    }
    append_items(&mut obj, "triage_reference", reference);

    if let Some(brief) = verdict.investigation_brief_text() {
        append_items(&mut obj, "investigation_reference", vec![brief]);
    }

    serde_json::Value::Object(obj)
}

/// 机械安全地板：判决不可推翻的硬升级信号。返回 Some(触发原因) 表示命中地板，
/// 破坏性动作保留原操作检查，多文件扩散仅用于观测。
pub fn write_floor_violation(
    inst: &crate::agent::types::AgentInstruction,
    context: &crate::agent::context::SandwichContext,
    session_id: &str,
) -> Option<&'static str> {
    // 1. 删/改名/移动/移除类动作：物理破坏性动作永远走方案门。
    // local_file 当前词表仅 read/write/edit/list，此防御面向全工具表与未来扩展。
    let tool = inst.get_tool().to_ascii_lowercase();
    let mut action = inst.get_action().to_ascii_lowercase();
    if action.is_empty() || action == tool {
        action = inst
            .get_params()
            .get("action")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_ascii_lowercase();
    }
    const DESTRUCTIVE_VERBS: &[&str] = &[
        "delete", "remove", "rename", "move", "unlink", "rmdir", "truncate", "drop",
    ];
    if DESTRUCTIVE_VERBS
        .iter()
        .any(|v| action.starts_with(v) || tool.contains(v))
    {
        return Some("destructive_action");
    }

    // 2. 多文件扩散升级：本轮新增受影响路径中去重的非 tmp 工作区文件 ≥ 4 个。
    // tmp/ 产物不计入——写一摞会话产物不等于改动工程资产。
    let workspace_spread: std::collections::HashSet<String> = context
        .new_affected_paths()
        .into_iter()
        .filter(|p| !crate::agent::path_guard::is_path_in_session_tmp(p, Some(session_id)))
        .map(|p| p.trim_start_matches("./").to_string())
        .filter(|p| !p.is_empty())
        .collect();
    if workspace_spread.len() >= 4 {
        return Some("multi_file_spread");
    }
    None
}

pub(crate) enum EntryTriage<'a> {
    Conversation {
        goal: &'a str,
        scope_manifest: &'a str,
        recent_context: &'a str,
    },
    Delegation(&'a str),
}

const DELEGATION_TRIAGE_SYSTEM: &str = r#"你是普通子任务的入口分流器。只判断当前子目标。完整证据由执行器核对，按下面的资料和宿主配置建议流程。不因为这里没有附证据原文就判定需求有歧义。
只返回一个 JSON 对象，字段如下：
{
  "quality_complexity":"low|medium|high",
  "asset_risk":"none|reversible|destructive",
  "coordination_scope":"isolated|multi_component|systemic",
  "requirement_ambiguity":"low|high",
  "route":"direct|outline_review|technical_plan|expert_panel|user_clarification",
  "pre_review_roles":[], "stage_review_roles":[], "final_review_roles":[],
  "stage_review_mode":"none|milestone",
  "final_review_mode":"mechanical_only|artifact_quality|code_review|operational_verification|panel",
  "evidence_policy":"none|source_refs|code_refs|operational_probes",
  "confidence":0.85, "reason":"一句话说明",
  "escalation_triggers":[], "investigation_questions":[], "required_evidence":[],
  "skill_recommendations":[{"name":"目录中的名称","reason":"当前子目标为何需要它"}]
}
明确的小范围执行或只读核对选 direct；需要先定规格的长文或创意稿选 outline_review；跨模块改动、复杂调查或运行验证选 technical_plan；跨域高风险选 expert_panel。仅在缺失必须由用户提供的条件且无法安全推进时选 user_clarification。可返工的假设交执行器处理。按影响面和不可逆风险判断。
路线仅建议规划方向，自动模式下由执行方按需登记方案、自主选择送审时机。终审按独立配置执行。仅当中途核对有价值时建议 milestone。终审建议按实际交付选择；mechanical_only 仅核对可机械验证的条件，内容质量、代码和运行证据分别选择对应模式。只推荐候选列表里适用的角色。仅复杂方案路线可建议少量调查问题和证据类型，供定位使用。仅推荐目录中适用的 0–2 个 Skill，无则留空。"#;

/// 入口分流失败沿用保守默认，由正常执行流程处理任务。
pub(crate) async fn run_triage<R: tauri::Runtime>(
    app: &AppHandle<R>,
    db: &DbState,
    model_routing: &ModelRoutingConfig,
    input: EntryTriage<'_>,
    reviewer_names: &[String],
    skill_index_text: &str,
    session_id: &str,
    run_id: &str,
    mut interrupt_rx: watch::Receiver<u64>,
) -> TriageVerdict {
    // 分流是全局复杂性判断，固定用 Pro 档；空则回退 flash→vision（与会话主模型同序）
    let model_id = if !model_routing.pro.trim().is_empty() {
        model_routing.pro.trim().to_string()
    } else if !model_routing.flash.trim().is_empty() {
        model_routing.flash.trim().to_string()
    } else {
        model_routing.vision.trim().to_string()
    };
    if model_id.is_empty() {
        return TriageVerdict::fallback("未配置可用模型");
    }

    let _ = app.emit_agent_progress(
        &session_id,
        json!({
            "type": "action_phase",
            "run_id": run_id,
            "phase": "triaging",
            "description": "🧭 正在对任务做入口复杂度分流..."
        }),
    );

    let system_prompt = match &input {
        EntryTriage::Delegation(_) => DELEGATION_TRIAGE_SYSTEM,
        EntryTriage::Conversation { .. } => r#"你是任务分流裁判（Triage）。任务开始前，你要对它做一次结构化复杂度分流判决。
你必须且仅输出一个合法的 JSON 对象，禁止输出任何 Markdown 标记、解释或多余文本：
{
  "quality_complexity": "low|medium|high",
  "asset_risk": "none|reversible|destructive",
  "coordination_scope": "isolated|multi_component|systemic",
  "requirement_ambiguity": "low|high",
  "route": "direct|outline_review|technical_plan|expert_panel|user_clarification",
  "pre_review_roles": ["建议前置审查挂载的角色名，只能从给定清单中选，可为空数组"],
  "stage_review_mode": "none|milestone",
  "stage_review_roles": ["建议阶段审查角色，可为空数组"],
  "final_review_mode": "mechanical_only|artifact_quality|code_review|operational_verification|panel",
  "final_review_roles": ["建议终审角色，可为空数组"],
  "evidence_policy": "none|source_refs|code_refs|operational_probes",
  "confidence": 0.85,
  "reason": "一句话判决理由",
  "escalation_triggers": ["会把本任务升级回重路径的触发条件"],
  "investigation_questions": ["仅 technical_plan/expert_panel 路由填写：建议关注的调查问题，1~6 条（可被后续证据修正，不构成新增验收条件）；每条须是可独立查证、互不依赖的具体问题（便于并行派给只读探针）"],
  "required_evidence": ["仅 technical_plan/expert_panel 路由填写：建议关注的证据类型，1~6 条（调查参考）"],
  "skill_recommendations": [{"name": "目录中列出的 Skill 名", "reason": "基于任务/对话事实的推荐理由"}]
}

【枚举语义】
- quality_complexity：产物本身的质量复杂度。注意：写入 tmp/ 会话目录的复杂产物（PPT/HTML/长报告）质量复杂度照样可以是 high——路径位置不代表复杂度。
- asset_risk：对已有资产的破坏风险。none=纯新增/只读；reversible=可逆修改；destructive=删除/改名/移动/不可逆变更。
- coordination_scope：isolated=单点孤立改动；multi_component=跨多文件/组件；systemic=影响系统级架构。
- requirement_ambiguity：low=需求明确可直接执行；high=关键需求缺失或歧义，瞎猜会做错方向。
- route（规划建议，自动模式下由执行方决定是否登记方案及何时讨论）：
  - direct：无需任何前置讨论直接执行（简单明确的小活、单文件产物）；
  - outline_review：建议先确定大纲或结构（长文、多章节复杂产物）；
  - technical_plan：复杂调查、跨模块测试、长链路验证或需先定规格的产物，建议说明范围、做法、假设和验证标准；
  - expert_panel：跨域高风险，可建议多专家讨论具体分歧；
  - user_clarification：需求歧义必须先问用户，澄清前不得写入。
- pre_review_roles / stage_review_roles / final_review_roles：按优先顺序推荐候选，不是必派人员名单；宿主在显式角色设置和权限范围内优先选可用候选，人数由单人/会审配置另定。
- stage_review_mode：独立于方案路由选择。若中途复核能在后续操作前发现具体风险或避免返工，选 milestone，提示执行方考虑中途复核。文件变更只作提醒，由执行方决定是否以及何时调用 request_stage_review。若中途复核只会重复交付时的核对，选 none。用户明确的阶段审查设置优先。
- final_review_mode：mechanical_only=机械校验即可交付（简单产物）；artifact_quality=非代码产物按产物质量标准终审（需求覆盖/结构完整/可用性）；code_review=代码级终审；operational_verification=须运行验证证据的终审；panel=多专家终审。route 为 technical_plan/expert_panel 时保留独立终审。规划阶段可按实际产物选择独立终审类型，或加强阶段审查。放宽已选的独立终审、milestone 或 panel 由人类通过固定环节配置或既有仲裁决定。
- evidence_policy：none=方案不需证据引用；source_refs=资料/需求来源即可；code_refs=须引用已读代码证据；operational_probes=须命令输出/探针证据。
- investigation_questions / required_evidence：仅当 route 为 technical_plan/expert_panel 时填写，其他路由留空数组——你负责定调查方向，规划阶段的主 Agent 会先摸底，按需要把互相独立的问题派给只读探针并行取证，再依据实际发现决定是否登记和送审；此清单是调查先验，不是必须逐条核销的验收清单。
  问题须对任务类型通用，围绕“要做出什么、拿什么当素材/数据、环境里有什么能力、怎样算做对”：例如视频/PPT/表格类产物应覆盖产出规格（时长/页数/列含义/格式）、可用素材与数据来源、本机可用的工具与依赖、逐条可核对的验收标准；代码类则覆盖相关调用链与影响面。
- skill_recommendations（Skill 路由，0~2 个）：
  - 只能从下方【可选 Skill 目录】中按名称选择；name 必须与目录条目完全一致；
  - 判定依据是任务事实与最近对话证据（例如：上一轮修复被用户明确否定、任务描述落在某个 Skill 的触发面上），不是固定关键词映射；
  - reason 必须写具体证据（如"用户反馈修复后仍无法粘贴，属静默行为失效"），不允许"感觉相关"；
  - 无充分匹配证据时返回空数组——选错 Skill 会污染执行上下文，空比乱选安全；
  - 若目录为空或无可选项，一律返回空数组。

【验收能力边界（系统事实，非分类规则）】
- mechanical_only 终审只校验：产物存在、已登记、可解析、数量/规模对账；
- 它读不到产物的内容语义：数据列含义、字段映射正确性、单位换算、页面渲染效果、文字质量。
- 因此：产物正确性依赖内容语义时（数据报表、导出表格、渲染页面、文案类交付），
  需评估是否用语义级终审；产物"可解析即正确"时（纯结构配置、契约性 JSON），
  mechanical_only 足够。视频、动画、音频、PPT 的好坏也只能看内容；语义终审可对视频抽帧、对页面/PPT 截图核对。以上由你按任务个案裁量，不是固定映射。

【判定纪律】
- 宁可低估不要拔高：简单明确的任务判 direct，让门禁松手；
- 复杂度按「改动的影响面 + 决策含量」判，不按「是否触碰已有代码」：
  单点修改且方案显而易见（换组件/改样式/修小段逻辑，几行改动）→ direct；
  多文件扩散、实现路径有多种取舍、数据/协议格式变更、删除改名、生产配置 → technical_plan 起步；
- coordination_scope 同理按"改动"计：理解过程横跨多文件不算 multi_component，
  只有改动本身落在多个组件上才算；
- user_clarification 只用于必须由用户提供、无法自行取舍的信息（不可逆操作、付费/账号/密钥授权、用户私有素材缺失）；创意/风格/规格类的模糊需求属于可返工，一律走 technical_plan，把你的假设写进 reason；
- 拿不准且做错代价高 → user_clarification；拿不准但方向可逆 → technical_plan。"#,
    };

    let reviewer_list = if reviewer_names.is_empty() {
        "（当前无可用审查角色）".to_string()
    } else {
        reviewer_names.join(", ")
    };
    let user_prompt = match input {
        EntryTriage::Delegation(material) => format!(
            "{material}\n【可选审查角色】{reviewer_list}\n【可选 Skill】\n{skill_index_text}\n请输出分流判决 JSON。",
        ),
        EntryTriage::Conversation { goal, scope_manifest, recent_context } => format!(
        "【任务目标】\n{}\n\n【可操作文件边界 / 作用域清单】\n{}\n\n【可派发的审查角色清单】\n{}\n\n【可选 Skill 目录】（name: 触发面；仅可从中选择）\n{}\n\n【最近对话背景】（本轮之前的聊天节选，供判断任务延续或用户纠正。以本次任务目标为准，可为空）\n{}\n\n请输出分流判决 JSON。",
        goal,
        if scope_manifest.trim().is_empty() { "（无作用域信息）" } else { scope_manifest },
        reviewer_list,
        if skill_index_text.trim().is_empty() { "（无可选 Skill）" } else { skill_index_text },
        if recent_context.trim().is_empty() { "（无历史对话）" } else { recent_context },
        ),
    };
    let messages = vec![
        json!({ "role": "system", "content": system_prompt }),
        json!({ "role": "user", "content": user_prompt }),
    ];

    let model_config = match ModelConfig::from_db_state(db, &model_id) {
        Ok(cfg) => cfg.for_session(session_id),
        Err(e) => {
            let mut v = TriageVerdict::fallback(&format!("加载分流模型配置失败: {}", e));
            v.model_id = model_id;
            return v;
        }
    };

    let mut ignore_stream = |_: llm::StreamEvent<'_>| true;
    let call = llm::stream_with_retry(
        &model_config,
        &messages,
        model_routing.triage_effort(session_id),
        &mut interrupt_rx,
        1,
        &mut ignore_stream,
    );

    let timeout_secs = model_config.request_timeout_or(TRIAGE_TIMEOUT_SECS);
    let stream_result =
        match tokio::time::timeout(Duration::from_secs(timeout_secs), call).await {
            Ok(res) => res,
            Err(_) => {
                crate::agent::utils::llm_client::log_auxiliary_llm_exchange(
                    session_id,
                    "triage",
                    1,
                    &model_config,
                    &messages,
                    None,
                    "request_error",
                    Some("timeout"),
                );
                let mut v = TriageVerdict::fallback(&format!("分流模型调用超时(>{timeout_secs}s)"));
                v.model_id = model_id;
                return v;
            }
        };

    match stream_result {
        Ok(output) => {
            crate::agent::utils::llm_client::log_auxiliary_llm_exchange(
                session_id,
                "triage",
                1,
                &model_config,
                &messages,
                Some(&output),
                "success",
                None,
            );
            match parse_triage_json(&output.full_response) {
                Some(mut v) => {
                    v.normalize();
                    v.model_id = model_id;
                    v
                }
                None => {
                    let mut v = TriageVerdict::fallback("分流判决 JSON 解析失败");
                    v.model_id = model_id;
                    v
                }
            }
        }
        Err(e) => {
            crate::agent::utils::llm_client::log_auxiliary_llm_exchange(
                session_id,
                "triage",
                1,
                &model_config,
                &messages,
                None,
                "request_error",
                Some(&e),
            );
            let mut v = TriageVerdict::fallback(&format!("分流模型调用失败: {}", e));
            v.model_id = model_id;
            v
        }
    }
}

/// 容错解析分流判决 JSON（与 reviewer 输出同款的 ```json 围栏/首尾花括号提取）
fn parse_triage_json(raw_text: &str) -> Option<TriageVerdict> {
    let clean = extract_json_str(raw_text);
    serde_json::from_str::<TriageVerdict>(&clean).ok()
}

/// 围栏/花括号容错提取（retriage 复核判决复用同款解析策略）
pub(crate) fn extract_json_str(text: &str) -> String {
    let trimmed = text.trim();
    if let Some(start) = trimmed.find("```json") {
        if let Some(end) = trimmed[start + 7..].find("```") {
            return trimmed[start + 7..start + 7 + end].trim().to_string();
        }
    }
    if let Some(start) = trimmed.find("```") {
        if let Some(end) = trimmed[start + 3..].find("```") {
            return trimmed[start + 3..start + 3 + end].trim().to_string();
        }
    }
    if let (Some(start), Some(end)) = (trimmed.find('{'), trimmed.rfind('}')) {
        if start <= end {
            return trimmed[start..=end].to_string();
        }
    }
    trimmed.to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::context::SandwichContext;
    use crate::agent::types::AgentInstruction;
    use serde_json::json;

    fn parse(raw: &str) -> TriageVerdict {
        let mut v = parse_triage_json(raw).expect("合法 JSON 必须解析成功");
        v.normalize();
        v
    }

    #[test]
    fn valid_json_parses_all_fields() {
        let v = parse(
            r#"{
            "quality_complexity": "high",
            "asset_risk": "reversible",
            "coordination_scope": "multi_component",
            "requirement_ambiguity": "low",
            "route": "technical_plan",
            "pre_review_roles": ["tech_lead"],
            "stage_review_mode": "milestone",
            "final_review_mode": "code_review",
            "final_review_roles": ["reviewer"],
            "evidence_policy": "code_refs",
            "confidence": 0.8,
            "reason": "改已有代码",
            "escalation_triggers": ["扩散到 4 个文件"]
        }"#,
        );
        assert_eq!(v.quality_complexity, "high");
        assert_eq!(v.route, "technical_plan");
        assert_eq!(v.pre_review_roles, vec!["tech_lead".to_string()]);
        assert_eq!(v.final_review_mode, "code_review");
        assert_eq!(v.evidence_policy, "code_refs");
        assert!((v.confidence - 0.8).abs() < 1e-9);
        assert!(v.fallback.is_none());
    }

    #[test]
    fn unknown_enum_values_normalize_to_safe_defaults() {
        let v = parse(
            r#"{
            "quality_complexity": "extreme",
            "asset_risk": "spicy",
            "coordination_scope": "galaxy",
            "requirement_ambiguity": "maybe",
            "route": "yolo",
            "stage_review_mode": "whatever",
            "final_review_mode": "vibes",
            "evidence_policy": "trust_me",
            "confidence": 42.0
        }"#,
        );
        assert_eq!(v.quality_complexity, "medium");
        assert_eq!(v.asset_risk, "reversible");
        assert_eq!(v.coordination_scope, "multi_component");
        assert_eq!(v.requirement_ambiguity, "low");
        assert_eq!(v.route, "technical_plan", "未知 route 必须收敛到最保守分流");
        assert_eq!(v.stage_review_mode, "milestone");
        assert_eq!(v.final_review_mode, "code_review");
        assert_eq!(v.evidence_policy, "code_refs");
        assert!((v.confidence - 1.0).abs() < 1e-9, "confidence 钳位到 [0,1]");
    }

    #[test]
    fn plan_review_overrides_apply_valid_values_only() {
        let mut v = parse(r#"{"route": "technical_plan", "stage_review_mode": "none", "final_review_mode": "mechanical_only"}"#);
        v.apply_plan_review_overrides("Artifact_Quality", "milestone");
        assert_eq!(v.final_review_mode, "artifact_quality");
        assert_eq!(v.stage_review_mode, "milestone");
        v.apply_plan_review_overrides("vibes", "");
        assert_eq!(v.final_review_mode, "artifact_quality");
        assert_eq!(v.stage_review_mode, "milestone");
    }

    #[test]
    fn plan_routes_keep_the_selected_stage_mode_and_require_independent_final_review() {
        for route in ["technical_plan", "expert_panel"] {
            for stage in ["none", "milestone"] {
                for final_mode in ["mechanical_only", "panel", "operational_verification", "artifact_quality", "code_review"] {
                    let mut verdict = parse(&json!({
                        "route": route, "stage_review_mode": stage, "final_review_mode": final_mode,
                    }).to_string());
                    verdict.apply_plan_route_final_review_default();
                    let expected_final = if final_mode == "mechanical_only" { "code_review" } else { final_mode };
                    assert_eq!(verdict.final_review_mode, expected_final);
                    assert_eq!(verdict.stage_review_mode, stage);
                }
            }
        }

        let mut v = parse(r#"{"route":"direct","final_review_mode":"mechanical_only","stage_review_mode":"none"}"#);
        v.apply_plan_route_final_review_default();
        assert_eq!(v.final_review_mode, "mechanical_only");
        assert_eq!(v.stage_review_mode, "none");
    }

    #[test]
    fn model_cannot_disable_existing_review_or_reduce_panel() {
        let mut v = TriageVerdict::fallback("fixture");
        v.apply_plan_review_overrides("mechanical_only", "none");
        assert_eq!(v.final_review_mode, "code_review");
        assert_eq!(v.stage_review_mode, "milestone");
        v.apply_plan_review_overrides("operational_verification", "milestone");
        assert_eq!(v.final_review_mode, "operational_verification");
        v.final_review_mode = "panel".into();
        v.apply_plan_review_overrides("code_review", "none");
        assert_eq!(v.final_review_mode, "panel");
        v.final_review_mode = "mechanical_only".into();
        v.stage_review_mode = "none".into();
        v.apply_plan_review_overrides("mechanical_only", "none");
        assert_eq!(v.final_review_mode, "mechanical_only");
        assert_eq!(v.stage_review_mode, "none");
    }

    #[test]
    fn empty_stage_review_mode_counts_as_milestone() {
        let v = parse(r#"{"route": "direct", "stage_review_mode": ""}"#);
        assert_eq!(v.stage_review_mode, "milestone");
        assert!(v.needs_stage_review());
    }

    #[test]
    fn fallback_verdict_is_conservative() {
        let v = TriageVerdict::fallback("测试降级");
        assert!(v.is_complex_route(), "fallback 保留复杂路线的终审默认值");
        assert!(v.needs_stage_review());
        assert!(v.evidence_required());
        assert_eq!(v.route, "technical_plan");
        assert_eq!(v.confidence, 0.0);
        assert_eq!(v.fallback.as_deref(), Some("测试降级"));
    }

    #[test]
    fn route_table_identifies_complex_tasks() {
        for (route, expected) in [
            ("direct", false),
            ("outline_review", false),
            ("user_clarification", false),
            ("technical_plan", true),
            ("expert_panel", true),
        ] {
            let v = parse(&format!(r#"{{"route": "{}"}}"#, route));
            assert_eq!(v.is_complex_route(), expected, "route={}", route);
        }
    }

    #[test]
    fn evidence_policy_table() {
        for (policy, expected) in [
            ("none", false),
            ("source_refs", false),
            ("code_refs", true),
            ("operational_probes", true),
        ] {
            let v = parse(&format!(r#"{{"evidence_policy": "{}"}}"#, policy));
            assert_eq!(v.evidence_required(), expected, "policy={}", policy);
        }
    }

    #[test]
    fn malformed_output_fails_parse_instead_of_panicking() {
        assert!(parse_triage_json("这根本不是 JSON").is_none());
        assert!(parse_triage_json("").is_none());
        // 围栏包装的可提取
        let fenced = parse_triage_json("前缀噪音\n```json\n{\"route\":\"direct\"}\n```\n后缀");
        assert!(fenced.is_some());
    }

    #[test]
    fn investigation_brief_renders_questions_and_evidence() {
        let v = parse(
            r#"{
            "route": "technical_plan",
            "investigation_questions": ["workspace_dir 在哪创建", "path_guard 谁消费", "", "  "],
            "required_evidence": ["path_guard 分类逻辑", "现有测试"]
        }"#,
        );
        let brief = v.investigation_brief_text().expect("有内容必须产出任务单");
        assert!(brief.contains("workspace_dir 在哪创建"));
        assert!(brief.contains("path_guard 谁消费"));
        assert!(brief.contains("建议关注的证据") && brief.contains("不构成新增验收条件"));
        // 空串项已被 normalize 过滤
        assert!(!brief.contains("3. \n"), "空问题不得进入任务单");
    }

    #[test]
    fn investigation_brief_empty_returns_none() {
        let v = parse(r#"{"route": "technical_plan"}"#);
        assert!(v.investigation_brief_text().is_none());
        assert!(v.investigation_questions.is_empty());
        assert!(v.required_evidence.is_empty());
    }

    #[tokio::test]
    async fn investigation_reference_survives_child_rendering_without_becoming_a_hard_constraint() {
        let verdict = parse(
            r#"{
            "route":"technical_plan",
            "investigation_questions":["入口假设是否成立"],
            "required_evidence":["入口推测的证据类型"]
        }"#,
        );
        let merged = merge_brief_into_inputs(None, &verdict);
        assert!(merged.get("hard_constraints").is_none());
        let inputs =
            json!({"hard_constraints":["用户明确禁止删除文件"],"definition_of_done":["交付检查报告"]});
        let merged = merge_brief_into_inputs(Some(&inputs), &verdict);
        assert_eq!(merged["hard_constraints"], inputs["hard_constraints"]);
        assert_eq!(merged["definition_of_done"], inputs["definition_of_done"]);
        let rendered = crate::agent::context_collector::assemble_focus_context(
            &[],
            std::path::Path::new("."),
            None,
            Some(&merged),
        )
        .await
        .unwrap();
        assert!(rendered.contains("入口假设是否成立") && rendered.contains("入口推测的证据类型"));
        assert!(rendered.contains("用户明确禁止删除文件") && rendered.contains("交付检查报告"));
        assert!(rendered.contains("不构成新增验收条件"));
    }

    #[test]
    fn write_floor_violation_catches_destructive_actions() {
        let context = SandwichContext::new("s".to_string(), "g".to_string());
        // local_file 当前词表无 delete；用通用工具动作验证防御面
        let inst: AgentInstruction = serde_json::from_value(json!({
            "tool": "local_file",
            "action": "delete",
            "command": { "path": "src/main.rs" }
        }))
        .unwrap();
        assert_eq!(
            write_floor_violation(&inst, &context, "sess"),
            Some("destructive_action")
        );

        let safe: AgentInstruction = serde_json::from_value(json!({
            "tool": "local_file",
            "action": "write",
            "command": { "path": "tmp/draft.md", "content": "x" }
        }))
        .unwrap();
        assert_eq!(write_floor_violation(&safe, &context, "sess"), None);
    }

    #[test]
    fn write_floor_violation_catches_multi_file_spread_but_ignores_tmp() {
        let mut context = SandwichContext::new("s".to_string(), "g".to_string());
        let inst: AgentInstruction = serde_json::from_value(json!({
            "tool": "local_file",
            "action": "write",
            "command": { "path": "e.rs", "content": "x" }
        }))
        .unwrap();
        for (i, p) in ["a.rs", "b.rs", "c.rs"].iter().enumerate() {
            context.record_side_effect_with_paths(
                i,
                "write_file".to_string(),
                "w".to_string(),
                vec![p.to_string()],
            );
        }
        assert_eq!(
            write_floor_violation(&inst, &context, "sess"),
            None,
            "3 个工作区文件未到阈值"
        );
        context.record_side_effect_with_paths(
            3,
            "write_file".to_string(),
            "w".to_string(),
            vec!["d.rs".to_string()],
        );
        assert_eq!(
            write_floor_violation(&inst, &context, "sess"),
            Some("multi_file_spread"),
            "第 4 个互异工作区文件触发扩散升级"
        );
        // tmp/ 路径不计入扩散
        let mut tmp_only = SandwichContext::new("s".to_string(), "g".to_string());
        for i in 0..6 {
            tmp_only.record_side_effect_with_paths(
                i,
                "write_file".to_string(),
                "w".to_string(),
                vec![format!("tmp/part-{}.md", i)],
            );
        }
        assert_eq!(write_floor_violation(&inst, &tmp_only, "sess"), None);
    }

    #[test]
    fn merge_brief_into_inputs_injects_verdict_brief() {
        let verdict = parse(
            r#"{
            "route": "technical_plan",
            "reason": "改已有代码",
            "evidence_policy": "code_refs",
            "escalation_triggers": ["扩散到 4 个文件", "涉及鉴权改动"]
        }"#,
        );

        // 模型分流只能附作参考，不认证为事实，也不把升级条件变成禁止事项。
        let merged = merge_brief_into_inputs(None, &verdict);
        assert!(merged.get("verified_facts").is_none());
        assert!(merged.get("hard_constraints").is_none());
        let reference = merged["triage_reference"].as_array().unwrap();
        assert!(reference.iter().any(|f| f.as_str().unwrap().contains("route=technical_plan")));
        assert!(reference.iter().any(|f| f.as_str().unwrap().contains("evidence_policy=code_refs")));
        assert!(reference.iter().any(|f| f.as_str().unwrap().contains("鉴权改动（升级条件，不是禁止事项）")));

        // 非 object inputs：按空对象处理，普通键与判决键共存
        let merged = merge_brief_into_inputs(Some(&json!("junk")), &verdict);
        assert!(merged["triage_reference"].is_array());
        assert!(merged.get("verified_facts").is_none());

        // 调用方的事实线索、约束和完成定义原样保留，不混入初判或升级条件。
        let inputs = json!({
            "plan_summary": "方案A",
            "verified_facts": ["模型自填事实"],
            "hard_constraints": "用户明确禁止删除文件",
            "definition_of_done": ["完成迁移并验证同步链路"],
            "triage_reference": "调用方提供的旧分流背景"
        });
        let merged = merge_brief_into_inputs(Some(&inputs), &verdict);
        assert_eq!(merged["plan_summary"], "方案A");
        assert_eq!(merged["verified_facts"], inputs["verified_facts"]);
        assert_eq!(merged["hard_constraints"], inputs["hard_constraints"]);
        assert_eq!(merged["definition_of_done"], inputs["definition_of_done"]);
        assert_eq!(merged["triage_reference"][0], "调用方提供的旧分流背景");
    }

    #[test]
    fn merge_brief_into_inputs_skips_empty_verdict_fields() {
        // 判决无触发条件 → 不凭空造 hard_constraints；普通键原样保留
        let mut verdict = TriageVerdict::fallback("测试降级");
        verdict.escalation_triggers = Vec::new();
        let inputs = json!({"plan_summary": "方案A", "hard_constraints": ["自填边界"]});
        let merged = merge_brief_into_inputs(Some(&inputs), &verdict);
        assert_eq!(merged["plan_summary"], "方案A");
        let constraints = merged["hard_constraints"].as_array().unwrap();
        assert_eq!(constraints.len(), 1, "空触发条件不得追加内容");
        assert_eq!(constraints[0], "自填边界");

        // 模型未填 hard_constraints 且判决无触发 → 键不注入
        let merged = merge_brief_into_inputs(Some(&json!({"a": 1})), &verdict);
        assert!(merged.get("hard_constraints").is_none());
        assert_eq!(merged["a"], 1);
        assert!(merged["triage_reference"].as_array().unwrap().iter()
            .any(|v| v.as_str().unwrap().contains("不代表已核实任务复杂度")));

        verdict.route.clear();
        verdict.evidence_policy.clear();
        verdict.fallback = None;
        let merged = merge_brief_into_inputs(None, &verdict);
        assert_eq!(merged,json!({}),"没有参考内容时不生成空提示或约束");
    }

    #[tokio::test]
    async fn migration_escalation_is_rendered_as_reference_and_preserves_actual_constraints() {
        // 复现实际事故：入口判为只读，但主任务需要补齐迁移并已提出补写方案。
        let verdict = parse(r#"{
            "route":"direct",
            "reason":"只读代码排查与原理解释任务",
            "evidence_policy":"code_refs",
            "escalation_triggers":["排查后确认需要修改或新增跨库抽取定时任务代码","涉及调度框架配置或多模块结构性代码调整"]
        }"#);
        let inputs = json!({
            "user_goal":"把审计系统完整迁移到 JFinal，补齐数据抽取",
            "plan_summary":"补充 PG 连接、抽取服务与 Cron4j 调度，并验证同步",
            "verified_facts":["用户报告对话后管理端没有数据，需核对落库链路"],
            "hard_constraints":["用户要求保留原有数据，不得清空数据库"],
            "definition_of_done":["实际验证 PG 到 MySQL 的数据抽取链路"]
        });
        let merged = merge_brief_into_inputs(Some(&inputs), &verdict);
        for key in ["user_goal","plan_summary","verified_facts","hard_constraints","definition_of_done"] {
            assert_eq!(merged[key],inputs[key],"入口初判不得覆盖 {}",key);
        }
        let rendered = crate::agent::context_collector::assemble_focus_context(
            &[],std::path::Path::new("."),None,Some(&merged)).await.unwrap();
        let (before_reference, reference) = rendered.split_once("【🧭 入口分流参考").unwrap();
        assert!(before_reference.contains("不得清空数据库"));
        assert!(!before_reference.contains("route=direct"));
        assert!(!before_reference.contains("需要修改或新增跨库抽取"));
        assert!(reference.contains("route=direct") && reference.contains("只读代码排查"));
        assert!(reference.contains("可依据用户目标与后续证据重新评估"));
        assert!(reference.contains("升级条件，不是禁止事项"));
        assert!(reference.contains("不直接变更当前有效的审批、权限或审查状态"));
        assert!(reference.contains("补充 PG 连接、抽取服务与 Cron4j 调度"));
        assert!(!rendered.contains("已由系统担保为真") && !rendered.contains("禁止重新推导或质疑"));
        // 提供分流参考不改变真实写入升级规则。
        let context = SandwichContext::new("migration".into(),"迁移".into());
        let inst: AgentInstruction = serde_json::from_value(json!({"tool":"local_file","action":"delete","command":{"path":"src/old.java"}})).unwrap();
        assert_eq!(write_floor_violation(&inst,&context,"migration"),Some("destructive_action"));
    }
}

#[cfg(test)]
mod skill_routing_tests {
    use super::*;

    #[test]
    fn skill_recommendations_parse_and_normalize() {
        let raw = r#"{
            "route": "direct",
            "skill_recommendations": [
                {"name": "code_diagnosis", "reason": "用户反馈修复后仍失效"},
                {"name": " ", "reason": "空名应剔除"},
                {"name": "code_diagnosis", "reason": "重复应去重"},
                {"name": "a", "reason": "x"},
                {"name": "b", "reason": "y"},
                {"name": "c", "reason": "z"}
            ]
        }"#;
        let mut v = parse_triage_json(raw).unwrap();
        v.normalize();
        // 空名剔除 + 去重 + 截断 3：剩 code_diagnosis, a, b
        assert_eq!(v.skill_recommendations.len(), 3);
        assert_eq!(v.skill_recommendations[0].name, "code_diagnosis");
        assert_eq!(v.skill_recommendations[1].name, "a");
    }

    #[test]
    fn old_verdict_without_skill_fields_deserializes() {
        let raw = r#"{"route": "direct", "reason": "简单任务"}"#;
        let v = parse_triage_json(raw).unwrap();
        assert!(v.skill_recommendations.is_empty());
        assert!(v.loaded_skills.is_empty());
        assert!(v.skill_load_failures.is_empty());
    }

    #[test]
    fn fallback_has_no_skill_recommendations() {
        let v = TriageVerdict::fallback("降级");
        assert!(v.skill_recommendations.is_empty(), "降级判决不应伪造 Skill 推荐");
    }
}

#[cfg(test)]
mod live_triage_tests {
    //! 实弹判决测试：mock_app + 真实 DB 副本 + 真实模型，验证 triage 的
    //! Skill 路由在真实 LLM 下能否选对 code_diagnosis。
    //! 手动运行：cargo test triage_live -- --ignored --nocapture
    use super::*;
    use crate::agent::router::ModelRoutingConfig;
    use rusqlite::Connection;
    use std::sync::{Arc, Mutex};

    const DB_PATH: &str = ".local/share/free-api-chat/data_v2.db";
    // deepseek-v4-pro（triage 固定走 pro 档）
    const PRO_MODEL: &str = "3d70070b-8b44-4364-b66c-df55c0e18de2"; // gemini-3.1-pro（Antigravity）

    fn live_db() -> Option<crate::db::DbState> {
        let home = std::env::var("HOME").ok()?;
        let src = std::path::Path::new(&home).join(DB_PATH);
        if !src.is_file() {
            return None;
        }
        let tmp = std::env::temp_dir().join(format!("triage_live_{}.db", std::process::id()));
        std::fs::copy(&src, &tmp).ok()?;
        let _ = std::fs::copy(src.with_extension("db-wal"), tmp.with_extension("db-wal"));
        let conn = Connection::open(&tmp).ok()?;
        Some(crate::db::DbState(Arc::new(Mutex::new(conn))))
    }

    #[tokio::test]
    #[ignore = "需要真实模型与网络，手动跑"]
    async fn triage_live_skill_routing_matrix() {
        let Some(db) = live_db() else {
            eprintln!("skip: 无本地 DB");
            return;
        };
        let app = tauri::test::mock_app();
        let app_handle = app.handle().clone();
        let routing = ModelRoutingConfig {
            pro: PRO_MODEL.to_string(),
            ..Default::default()
        };
        let skills_dir = crate::agent::skill_context::resolve_skills_dir();
        let skill_index = crate::agent::skill_context::skill_routing_index(&skills_dir);
        assert!(!skill_index.is_empty(), "Skill 目录为空无法测路由");
        println!("\n=== Skill 路由索引（triage 看到的清单）===\n{}", skill_index);

        // (场景名, goal, 最近对话背景, 期望命中的 Skill 集合——空集=期望 skip)
        let cases: &[(&str, &str, &str, &[&str])] = &[
            ("无关写作任务", "帮我把这段工作周报润色得更简洁一些", "", &[]),
            ("粘贴静默失效", "这个输入框就是复制图片为啥无法复制呢倒是现在拖拽和导入都可以了倒是", "", &["code_diagnosis"]),
            ("修复被否定续诊", "用户反馈粘贴图片仍然无法使用，请继续排查",
             "assistant: 已完成修复，图片粘贴问题已解决\n---\nuser: 还是不行，复制图片进来没反应",
             &["code_diagnosis"]),
            ("跨层复杂重构", "把项目的鉴权模块从 session 迁移到 JWT，涉及中间件、用户表、前端 token 刷新链路，要求兼容旧会话", "", &["code_development"]),
            ("行业深度调研", "帮我调研 2026 年中国 RPA 行业格局，交叉核验主要厂商市场份额并产出研报", "", &["deep_research"]),
            ("数据大屏", "给我做一个实时监控大屏页面，要有折线趋势图、柱状对比图和力导向的服务依赖图", "", &["chart_visualization", "frontend_design"]),
            ("安全审计", "对我们项目的登录接口代码做安全合规自查，确认是否存在注入、越权和敏感信息泄露风险并加固", "", &["security_audit"]),
        ];

        let mut failures = Vec::new();
        for (i, (name, goal, recent, expect)) in cases.iter().enumerate() {
            let (_tx, rx) = watch::channel(0u64);
            let v = run_triage(
                &app_handle, &db, &routing, EntryTriage::Conversation {goal, scope_manifest: "", recent_context: recent}, &[], &skill_index,
                &format!("triage-live-m{}", i), "triage-test", rx,
            )
            .await;
            let picks: Vec<&str> = v.skill_recommendations.iter().map(|r| r.name.as_str()).collect();
            println!("\n[{}] {}\n  route={} fallback={:?}\n  skills={:?}",
                i, name, v.route, v.fallback, picks);
            for r in &v.skill_recommendations {
                println!("    - {} ← {}", r.name, r.reason);
            }
            if v.fallback.is_some() {
                failures.push(format!("{}: 判决降级（模型调用失败）", name));
                continue;
            }
            if expect.is_empty() {
                if !picks.is_empty() {
                    failures.push(format!("{}: 期望 skip 却推荐了 {:?}", name, picks));
                }
            } else {
                let hit = expect.iter().any(|e| picks.iter().any(|p| p == e));
                if !hit {
                    failures.push(format!("{}: 期望 {:?} 实际 {:?}", name, expect, picks));
                }
            }
            if picks.len() > 3 {
                failures.push(format!("{}: 推荐超过 3 个（{:?}）", name, picks));
            }
        }

        println!("\n=== 矩阵结果 ===");
        for f in &failures { println!("  ❌ {}", f); }
        assert!(failures.is_empty(), "{} 个场景未达预期", failures.len());
    }

    /// 金档文档化难题：直接读 eval_cases 的 problem_statement 喂 triage——
    /// 症状距根因 2~4 层的线上报障，路由应选 code_diagnosis 且取证问题
    /// 应指向机制层而非表象层。
    #[tokio::test]
    #[ignore = "需要真实模型与网络，手动跑"]
    async fn triage_live_hard_eval_cases() {
        let Some(db) = live_db() else {
            eprintln!("skip: 无本地 DB");
            return;
        };
        let app = tauri::test::mock_app();
        let app_handle = app.handle().clone();
        let routing = ModelRoutingConfig {
            pro: PRO_MODEL.to_string(),
            ..Default::default()
        };
        let skill_index = crate::agent::skill_context::skill_routing_index(
            &crate::agent::skill_context::resolve_skills_dir(),
        );
        let cases_dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent().unwrap()
            .join("test/eval_cases");
        // (case 文件, 期望必中的 Skill)
        let cases: &[(&str, &str)] = &[
            ("case_hd_run_binding.json", "code_diagnosis"),      // 根因距症状 4 层：UUID 绑错 run
            ("case_hd_goal_anchor.json", "code_diagnosis"),      // 冻结锚点误当当前目标
            ("case_hd_phantom_steps.json", "code_diagnosis"),    // 行表/快照 seq 错位
            ("case_01_subagent_failover.json", "code_diagnosis"),// 子代理超时死锁
            ("case_06s_tx_batch_optimization.json", "code_development"), // 批量写优化保事务
        ];
        let mut failures = Vec::new();
        for (i, (file, expect)) in cases.iter().enumerate() {
            let path = cases_dir.join(file);
            let Ok(raw) = std::fs::read_to_string(&path) else {
                failures.push(format!("{}: 读不到题目文件", file));
                continue;
            };
            let goal: String = serde_json::from_str::<serde_json::Value>(&raw)
                .ok()
                .and_then(|v| v.get("problem_statement").and_then(|p| p.as_str()).map(String::from))
                .unwrap_or_default();
            assert!(!goal.is_empty(), "{} 缺 problem_statement", file);
            let (_tx, rx) = watch::channel(0u64);
            let v = run_triage(
                &app_handle, &db, &routing, EntryTriage::Conversation {goal:&goal, scope_manifest: "", recent_context: ""}, &[], &skill_index,
                &format!("triage-live-hd{}", i), "triage-test", rx,
            )
            .await;
            let picks: Vec<&str> = v.skill_recommendations.iter().map(|r| r.name.as_str()).collect();
            println!("\n[{}] {}\n  route={} conf={} fallback={:?}\n  skills={:?}",
                i, file, v.route, v.confidence, v.fallback, picks);
            for r in &v.skill_recommendations {
                println!("    - {} ← {}", r.name, r.reason);
            }
            println!("  investigation_questions:");
            for q in v.investigation_questions.iter().take(3) {
                println!("    ? {}", q.chars().take(110).collect::<String>());
            }
            if v.fallback.is_some() {
                failures.push(format!("{}: 判决降级", file));
            } else if !picks.iter().any(|p| p == expect) {
                failures.push(format!("{}: 期望含 {} 实际 {:?}", file, expect, picks));
            }
        }
        println!("\n=== 难题矩阵结果 ===");
        for f in &failures { println!("  ❌ {}", f); }
        assert!(failures.is_empty(), "{} 个场景未达预期", failures.len());
    }
}

