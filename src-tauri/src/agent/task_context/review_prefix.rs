use crate::agent::context::{
    budget::conservative_token_estimate,
    render::ContextRenderer,
    resource_scope::{ResourceScopeBinding, ResourceScopeContract},
    SandwichContext,
};
use crate::agent::utils::llm_client::FINAL_JSON_OUTPUT_ANCHOR;
use crate::llm::ModelConfig;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};

/// An advisory opt-out only. True/omitted still has to pass all runtime gates.
pub(crate) fn prefer_parent_context(value: Option<&Value>) -> bool {
    matches!(value, None | Some(Value::Null) | Some(Value::Bool(true)))
}

/// The host's private, unexpanded default workspace is safe to treat as a
/// single scope. Never infer this from a model-provided path or session label.
pub(crate) fn private_review_workspace(
    context: &SandwichContext, session: &str,
) -> Option<std::path::PathBuf> {
    if context.resource_scope.revision != 0 || !context.resource_scope.bindings.is_empty()
        || uuid::Uuid::parse_str(session).is_err()
    {
        return None;
    }
    let tmp = crate::agent::path_guard::get_session_tmp_dir(session);
    if std::fs::symlink_metadata(&tmp).ok()?.file_type().is_symlink() {
        return None;
    }
    let root = tmp.canonicalize().ok()?;
    if !root.is_dir() {
        return None;
    }
    Some(root)
}

const PLAN_STATE_HEADING: &str = "【宿主方案与阶段状态】";
const PLAN_STATE_NOTE: &str =
    "。方案讨论、执行结束与最终验收是不同事实；按用户要求及真实回执核验。";

pub(crate) fn final_review_plan_state_notice(state: &Value) -> String {
    format!("{PLAN_STATE_HEADING}{state}{PLAN_STATE_NOTE}")
}

/// Text from the actual provider request that produced a finish or delegation.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct ParentRequestPrefix {
    route: String,
    pub(crate) effort: String,
    history_task_id: String,
    scope_revision: u64,
    prompt_tokens: usize,
    messages: Vec<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    compact_goal: Option<CompactReviewGoal>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    compact_system: Option<CompactReviewSystem>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    plan_scope: Option<PlanScope>,
    #[serde(default)]
    stage_review: bool,
    #[serde(default)]
    ad_hoc_review: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct PlanScope {
    session: String,
    workspace: std::path::PathBuf,
    session_bound: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct PlanReviewReuse {
    pub(crate) prefix: ParentRequestPrefix,
    pub(crate) full_evidence: String,
    pub(crate) compact_evidence: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct CompactReviewGoal {
    full_goal_hash: String,
    text: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct CompactReviewSystem {
    full_len: usize,
    full_hash: String,
    text: String,
}

/// A shared-workspace child receives an immutable snapshot of the dispatching
/// request. Its own task state and saved dispatch input remain independent.
#[derive(Clone, Debug)]
pub(crate) struct DelegatedContext {
    prefix: ParentRequestPrefix,
    bindings: Vec<ResourceScopeBinding>,
    parent_path_manifest: Option<String>,
}

impl DelegatedContext {
    pub(crate) fn new(
        parent: &SandwichContext,
        prefix: &ParentRequestPrefix,
        full_goal: &str,
        compact_goal: String,
    ) -> Self {
        Self {
            prefix: prefix.clone().with_compact_goal(full_goal, compact_goal),
            bindings: parent.resource_scope.bindings.clone(),
            parent_path_manifest: parent
                .project_resource_manifest
                .as_deref()
                .map(str::trim_end)
                .filter(|manifest| {
                    !manifest.is_empty() && prefix.messages.get(1).is_some_and(|message| {
                        message["role"] == "user" && message["content"].as_str().is_some_and(|text| {
                            text.starts_with("【任务目标】\n")
                                && text.strip_suffix(manifest).is_some_and(|head| head.ends_with("\n\n"))
                        })
                    })
                })
                .map(str::to_owned),
        }
    }

    fn matches_scope(&self, scope: &ResourceScopeContract) -> bool {
        // Each execution binds its own resources. Compare the effective scope
        // rather than the independently recorded timestamps and revisions.
        if let Some(bound) = self.prefix.plan_scope.as_ref() {
            if !self.prefix.plan_workspace_matches(&bound.session, &bound.workspace) {
                return false;
            }
            if self.bindings.is_empty() {
                return scope.bindings.len() == 1 && scope.primary_filesystem().is_some_and(|child| {
                    child.validation != crate::agent::context::resource_scope::ResourceScopeValidation::Invalid
                        && std::path::Path::new(&child.locator).canonicalize().ok().as_ref() == Some(&bound.workspace)
                });
            }
        }
        self.bindings.len() == scope.bindings.len()
            && self.bindings.iter().all(|parent| {
                scope.bindings.iter().any(|child| {
                    parent.kind == child.kind
                        && parent.role == child.role
                        && parent.locator == child.locator
                        && parent.validation == child.validation
                        && parent.lifecycle == child.lifecycle
                })
            })
    }

    pub(crate) fn without_repeated_system_text<'a>(&self, text: &'a str) -> &'a str {
        if self.prefix.contains_system_text(text) {
            ""
        } else {
            text
        }
    }

    pub(crate) fn compact_system(&mut self, full: &str, compact: String) {
        self.prefix.compact_system = ParentRequestPrefix::compact_system(full, compact);
    }

    pub(crate) fn prepend(
        &self,
        config: &ModelConfig,
        effort: &str,
        messages: &mut Vec<Value>,
        child: &SandwichContext,
    ) -> bool {
        if !self.matches_scope(&child.resource_scope) || !self.prefix.matches_request(config, effort) {
            return false;
        }
        // Try reductions on a separate request. A route or window fallback must
        // still have the standalone instructions and the child's own paths.
        let mut compact = messages.clone();
        if let (Some(parent_manifest), Some(child_manifest), Some(first_user)) = (
            self.parent_path_manifest.as_deref(),
            child.project_resource_manifest.as_deref(),
            compact.get_mut(1).filter(|m| m["role"] == "user"),
        ) {
            let child_manifest = child_manifest.trim_end();
            let goal_heading = format!("【任务目标】\n{}\n\n", child.user_goal);
            if first_user["content"].as_str().and_then(|text| text.strip_prefix(&goal_heading))
                == Some(child_manifest)
            {
                if let Some(manifest) = compact_path_manifest(parent_manifest, child_manifest) {
                    first_user["content"] = format!("{goal_heading}{manifest}").into();
                }
            }
        }
        if let [.., decision, anchor] = compact.as_slice() {
            let tail = &compact[compact.len() - 2..];
            if decision["role"] == "user" && decision["content"] == ContextRenderer::render_decision_instruction(None)
                && anchor["role"] == "user" && anchor["content"] == FINAL_JSON_OUTPUT_ANCHOR
                && self.prefix.messages.windows(2).any(|pair| pair == tail)
            {
                compact.pop();
                compact.last_mut().unwrap()["content"] = "【本轮最终输出】仅按当前子任务和权限输出一个合法的指令 JSON 对象。".into();
            }
        }
        let prepended = self.prefix.prepend_with(
            config,
            effort,
            &mut compact,
            &child.user_goal,
            config.context_window as usize,
            "【进入独立子任务】本请求在这条消息前已附父 Agent 实际收到的消息和工具回执。子任务可以直接查阅并引用前面已展示的事实与回执原文，按 output_id 标明来源，无需从派发方材料或工具再取一遍。前段的角色、派发指令、进度和审批属于父任务。现在只执行下面的子任务目标，工具、权限和交付要求以本条及后续子任务消息为准。",
        );
        if prepended {
            *messages = compact;
        }
        prepended
    }
}

fn compact_path_manifest(parent: &str, child: &str) -> Option<String> {
    // Only prose from the shared path protocol can be reused. Current root,
    // session tmp, resource records and grants stay in the child's message.
    const SHARED_PATH_RULES: &[&str] = &[
        "- 相对路径默认基于此目录",
        "- 门禁与台账规则:",
        "- 默认物理执行目录",
        "- 快捷路由:",
        "- 临时与未明确路径产物隔离:",
        "- 临时产物与草稿隔离:",
        "- 交付门禁直接认 tmp/",
        "- 草稿免审:",
        "• 物理牢笼约束:",
    ];
    let mut compact = child.lines().filter(|line| {
        let text = line.trim_start();
        !SHARED_PATH_RULES.iter().any(|rule| text.starts_with(rule))
            || !parent.lines().any(|prior| prior == *line)
    }).collect::<Vec<_>>().join("\n");
    if compact.len() == child.len() {
        return None;
    }
    compact.push_str("\n\n共用路径规则见父任务。");
    (compact.len() < child.len()).then_some(compact)
}

impl PlanReviewReuse {
    #[cfg(test)]
    pub(crate) fn for_member(&self, session: &str, workspace: &std::path::Path,
        config: &ModelConfig, effort: &str, messages: &[Value]) -> Option<ParentRequestPrefix>
    {
        self.member_with_reason(session, workspace, config, effort, messages).ok()
    }

    pub(crate) fn member_with_reason(&self, session: &str, workspace: &std::path::Path,
        config: &ModelConfig, effort: &str, messages: &[Value]) -> Result<ParentRequestPrefix, &'static str>
    {
        if !self.prefix.plan_workspace_matches(session, workspace) {
            return Err("member_workspace_or_grants_changed");
        }
        if !self.prefix.matches_request(config, effort) {
            return Err("member_model_route_or_config_mismatch");
        }
        let full_goal = super::review_goal(messages);
        let prefix = self.prefix.clone();
        // This digest is host-generated. Keep the original messages for recovery
        // or for a late compatibility/budget fallback at the actual request.
        if !self.full_evidence.is_empty() && self.full_evidence != self.compact_evidence
            && full_goal.matches(&self.full_evidence).count() == 1
        {
            let compact = full_goal.replacen(&self.full_evidence, &self.compact_evidence, 1);
            return Ok(prefix.with_review_evidence_goal(&full_goal, compact));
        }
        Ok(prefix)
    }
}

impl ParentRequestPrefix {
    pub(crate) fn is_plan_scope(&self) -> bool {
        self.plan_scope.is_some()
    }

    fn supported(config: &ModelConfig) -> bool {
        // Appending a system message must preserve its position and authority.
        // Asari is verified; other adapters can declare the same capability.
        if crate::agent::utils::llm_client::provider_requires_alternating_roles(config) {
            return false;
        }
        let profile = serde_json::from_str::<Value>(&config.provider_capabilities).ok();
        if let Some(supported) = profile
            .as_ref()
            .and_then(|p| p["mid_conversation_system"].as_bool())
        {
            return supported;
        }
        reqwest::Url::parse(&config.base_url)
            .is_ok_and(|url| url.scheme() == "https" && url.host_str() == Some("api.asari.ai"))
    }

    fn route(config: &ModelConfig, effort: &str) -> String {
        let mut hash = Sha256::new();
        hash.update(config.model_id.as_bytes());
        hash.update([0]);
        hash.update(config.endpoint_url().as_bytes());
        hash.update([0]);
        hash.update(config.build_body(&[], effort).to_string().as_bytes());
        format!("{:x}", hash.finalize())
    }

    #[cfg(test)]
    pub(crate) fn capture(
        context: &SandwichContext,
        config: &ModelConfig,
        effort: &str,
        prompt_tokens: usize,
        messages: Vec<Value>,
    ) -> Option<Self> {
        Self::capture_with_reason(context, config, effort, prompt_tokens, messages).ok()
    }

    pub(crate) fn capture_with_reason(
        context: &SandwichContext,
        config: &ModelConfig,
        effort: &str,
        prompt_tokens: usize,
        mut messages: Vec<Value>,
    ) -> Result<Self, &'static str> {
        if !Self::supported(config) {
            return Err("unsupported_provider");
        }
        if context.inherited_final_review_prefix.is_some() {
            return Err("recursive_review_prefix");
        }
        // Keep the original order. Cutting at a non-text message preserves the
        // preceding prefix without replaying temporary media payloads.
        if let Some(index) = messages.iter().position(|m| !m["content"].is_string()) {
            messages.truncate(index);
        }
        if messages.len() < 2 {
            return Err("insufficient_text_prefix");
        }
        Ok(Self {
            route: Self::route(config, effort),
            effort: effort.into(),
            history_task_id: context.history_task_id.clone(),
            scope_revision: context.resource_scope.revision,
            prompt_tokens,
            messages,
            compact_goal: None,
            compact_system: None,
            plan_scope: None,
            stage_review: false,
            ad_hoc_review: false,
        })
    }

    /// Plan review may only replay a request from a stable, single workspace.
    /// Attached or rebound resources can leave older, broader results in history.
    pub(crate) fn record_plan_scope(mut self, context: &SandwichContext, session: &str) -> Self {
        use crate::agent::context::resource_scope::ResourceScopeValidation;
        let scope = &context.resource_scope;
        self.plan_scope = (|| {
            if session.is_empty() { return None; }
            let workspace = if scope.revision == 1 && scope.bindings.len() == 1 {
                let primary = scope.primary_filesystem().filter(|b| b.validation != ResourceScopeValidation::Invalid)?;
                std::path::Path::new(&primary.locator).canonicalize().ok()?
            } else {
                private_review_workspace(context, session)?
            };
            let registered = crate::agent::workspace_access::session_primary(session);
            if registered.as_ref().is_some_and(|root| root != &workspace)
                || !crate::agent::workspace_access::directories(Some(session), &workspace).is_empty()
            {
                return None;
            }
            Some(PlanScope {session: session.into(), workspace, session_bound: registered.is_some()})
        })();
        self
    }

    pub(crate) fn for_stage_review(mut self) -> Self {
        self.stage_review = true;
        self
    }

    /// Use the actual dispatch request only. In a plain chat, the private
    /// session tmp is the only workspace eligible without an explicit binding.
    pub(crate) fn for_direct_review_dispatch(
        &self, context: &SandwichContext, session: &str, workspace: &std::path::Path,
        execution: &crate::agent::execution::runtime::ExecutionConfig, ad_hoc: bool,
    ) -> Option<PlanReviewReuse> {
        if !self.belongs_to(context) || execution.workspace.is_some() || execution.allowed_tools.is_some() {
            return None;
        }
        let mut prefix = self.clone().record_plan_scope(context, session);
        if !prefix.plan_workspace_matches(session, workspace) {
            return None;
        }
        prefix.ad_hoc_review = ad_hoc;
        Some(PlanReviewReuse { prefix, full_evidence: String::new(), compact_evidence: String::new() })
    }

    pub(crate) fn can_compare_review_sources(
        &self, context: &SandwichContext, session: &str, workspace: &std::path::Path,
    ) -> bool {
        self.belongs_to(context)
            && self.clone().record_plan_scope(context, session).plan_workspace_matches(session, workspace)
    }

    fn plan_workspace_matches(&self, session: &str, workspace: &std::path::Path) -> bool {
        self.plan_scope.as_ref().is_some_and(|scope| {
            scope.session == session
                && workspace.canonicalize().ok().as_ref() == Some(&scope.workspace)
                && crate::agent::workspace_access::session_primary(session).as_ref()
                    .map_or(!scope.session_bound, |root| root == &scope.workspace)
                && crate::agent::workspace_access::directories(Some(session), workspace).is_empty()
        })
    }

    pub(crate) fn plan_dispatch_check(&self, context: &SandwichContext, session: &str, workspace: &std::path::Path) -> Result<(), &'static str> {
        if !self.belongs_to(context) {
            return Err("parent_history_or_scope_revision_changed");
        }
        if self.plan_scope.is_none() {
            return Err("parent_scope_not_eligible");
        }
        if !self.plan_workspace_matches(session, workspace) {
            return Err("parent_workspace_or_grants_changed");
        }
        Ok(())
    }

    pub(crate) fn for_plan(&self, context: &SandwichContext, session: &str, workspace: &std::path::Path) -> bool {
        self.plan_dispatch_check(context, session, workspace).is_ok()
    }

    pub(crate) fn belongs_to(&self, context: &SandwichContext) -> bool {
        self.history_task_id == context.history_task_id
            && self.scope_revision == context.resource_scope.revision
    }

    pub(crate) fn for_submission(&self, context: &SandwichContext, config: &ModelConfig) -> bool {
        self.belongs_to(context) && self.matches_request(config, &self.effort)
    }

    pub(crate) fn contains_goal(&self, context: &SandwichContext) -> bool {
        if context.user_goal.is_empty() || context.user_goal != context.effective_goal() {
            return false;
        }
        let mut expected = format!("【任务目标】\n{}", context.user_goal);
        if let Some(manifest) = context.project_resource_manifest.as_deref() {
            if !manifest.trim().is_empty() {
                expected.push_str("\n\n");
                expected.push_str(manifest.trim_end());
            }
        }
        self.messages
            .get(1)
            .is_some_and(|m| m["role"] == "user" && m["content"] == expected)
    }

    pub(crate) fn contains_receipt(&self, output_id: &str, raw: &str) -> bool {
        if raw.trim().is_empty() {
            return false;
        }
        self.messages
            .iter()
            .filter(|m| m["role"] == "user")
            .any(|m| {
                let Some((heading, body)) = m["content"].as_str().and_then(|s| s.split_once('\n'))
                else {
                    return false;
                };
                let full_output = heading == "【执行输出】"
                    || heading
                        .strip_prefix("【执行输出 (v")
                        .and_then(|s| s.strip_suffix(")】"))
                        .is_some_and(|v| !v.is_empty() && v.bytes().all(|b| b.is_ascii_digit()));
                full_output
                    && body.split_once('\n').is_some_and(|(identity, text)| {
                        identity.strip_prefix("output_id: ") == Some(output_id)
                            && text.trim_end() == raw.trim_end()
                    })
            })
    }

    /// Only host-rendered local file pages can replace a source excerpt. Do not
    /// treat caller text, search hits or an arbitrary path mention as proof.
    pub(crate) fn compare_file_excerpt(
        &self, canonical: &std::path::Path, excerpt: &str,
    ) -> Option<(String, Vec<(usize, String, String)>)> {
        let canonical = canonical.to_str()?;
        let mut expected = Vec::new();
        for line in excerpt.lines() {
            if line.starts_with("…（显示第 ") {
                break; // footer about the excerpt, not a source line
            }
            let (number, body) = numbered_source_line(line)?;
            // The evidence formatter caps each line at 240 characters. A capped
            // line is not proof of either equality or a whole-line change.
            if body.chars().count() >= 240 {
                return None;
            }
            if expected.last().is_some_and(|(previous, _)| number != previous + 1) {
                return None;
            }
            expected.push((number, body));
        }
        let first = expected.first()?.0;
        let last = expected.last()?.0;
        let mut latest_change = None;
        for msg in self.messages.iter().filter(|msg| msg["role"] == "user") {
            let Some(text) = msg["content"].as_str() else { continue };
            let mut lines = text.lines();
            let Some(heading) = lines.next() else { continue };
            let Some(id) = lines.next().and_then(|line| line.strip_prefix("output_id: "))
                .filter(|id| !id.is_empty() && id.len() <= 80
                    && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_'))
            else { continue };
            let tail = lines.collect::<Vec<_>>();
            if heading == "【执行输出 · 并行分支】" {
                for (idx, line) in tail.iter().enumerate() {
                    let Some((ordinal, metadata)) = line.strip_prefix("[分支 ")
                        .and_then(|line| line.split_once("] ")) else { continue };
                    if ordinal.parse::<usize>().ok().filter(|n| *n > 0).is_none() { continue; }
                    let Ok(meta) = serde_json::from_str::<Value>(metadata) else { continue };
                    if meta["tool"] != "local_file" || meta["ok"] != true || meta["timed_out"] != false {
                        continue;
                    }
                    let Some(branch) = meta["branch_id"].as_str().filter(|b| b.strip_prefix('$')
                        .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit())))
                    else { continue };
                    let body = &tail[idx + 1..];
                    let end = body.iter().position(|line| line.starts_with("[分支 ")).unwrap_or(body.len());
                    let body = &body[..end];
                    let body = if body.first() == Some(&"[分支正文已节选，可回查原文]") {
                        // The sampler cuts on a character boundary and then appends its own
                        // newlines. The last visible source line might be only a prefix.
                        let end = body.iter().rposition(|line| !line.is_empty()).unwrap_or(1);
                        &body[1..end.max(1)]
                    } else {
                        body
                    };
                    if let Some(changes) = compare_source_page(body, canonical, &expected) {
                        let locator = format!("output_id: {id}, branch_id={branch}，第 {first}–{last} 行");
                        if changes.is_empty() {
                            return Some((locator, changes));
                        }
                        latest_change = Some((locator, changes));
                    }
                }
            } else if heading == "【执行输出】" || heading.strip_prefix("【执行输出 (v")
                .and_then(|h| h.strip_suffix(")】"))
                .is_some_and(|v| !v.is_empty() && v.bytes().all(|b| b.is_ascii_digit()))
            {
                if let Some(changes) = compare_source_page(&tail, canonical, &expected) {
                    let locator = format!("output_id: {id}，第 {first}–{last} 行");
                    if changes.is_empty() {
                        return Some((locator, changes));
                    }
                    latest_change = Some((locator, changes));
                }
            }
        }
        latest_change
    }

    pub(crate) fn contains_system_text(&self, text: &str) -> bool {
        self.messages.first().is_some_and(|message| {
            message["role"] == "system"
                && message["content"]
                    .as_str()
                    .is_some_and(|content| content.contains(text))
        })
    }

    pub(crate) fn contains_material(&self, text: &str) -> bool {
        !text.trim().is_empty()
            && self.messages.iter().any(|message| {
                message["role"] == "user"
                    && message["content"].as_str().is_some_and(|content| {
                        content.match_indices(text).any(|(start, _)| {
                            (start == 0 || content.as_bytes()[start - 1] == b'\n')
                                && (start + text.len() == content.len()
                                    || content.as_bytes()[start + text.len()] == b'\n')
                        })
                    })
            })
    }

    pub(crate) fn compact_plan_notice(&self, notice: &str) -> Option<String> {
        let mut state: Value = serde_json::from_str(
            notice
                .strip_prefix(PLAN_STATE_HEADING)?
                .strip_suffix(PLAN_STATE_NOTE)?,
        )
        .ok()?;
        let plan = state.get_mut("submitted_plan")?.as_object_mut()?;
        let mut latest_fields = serde_json::Map::new();
        for message in self.messages.iter().rev() {
            let Some(text) = message["content"].as_str() else {
                continue;
            };
            let inherited_plan = match message["role"].as_str() {
                Some("assistant") => {
                    let Ok(action) = serde_json::from_str::<Value>(text) else {
                        continue;
                    };
                    if action.get("submit_plan").is_some() {
                        action["submit_plan"].clone()
                    } else if action["tool"] == "submit_plan" {
                        action["params"].clone()
                    } else {
                        continue;
                    }
                }
                Some("user") => {
                    let text = text.strip_prefix("【宿主反馈】\n")
                        .or_else(|| text.strip_prefix("【❌ 格式或执行错误】\n")).unwrap_or(text);
                    let Some((heading, body)) = text.split_once('\n') else {
                        continue;
                    };
                    if heading != "【本次提交的正式方案】"
                        && !heading.starts_with("【已保存的待审方案】")
                    {
                        continue;
                    }
                    let Some(Ok(plan)) = serde_json::Deserializer::from_str(body)
                        .into_iter::<Value>()
                        .next()
                    else {
                        continue;
                    };
                    plan
                }
                _ => continue,
            };
            if let Value::Object(fields) = inherited_plan {
                for (key, value) in fields {
                    latest_fields.entry(key).or_insert(value);
                }
            }
        }
        let mut covered = Vec::new();
        plan.retain(|key, value| {
            if latest_fields.get(key) == Some(value) {
                covered.push(key.clone());
                false
            } else {
                true
            }
        });
        if covered.is_empty() {
            return None;
        }
        state["submitted_plan_fields_in_parent_history"] = serde_json::json!(covered);
        let compact = final_review_plan_state_notice(&state);
        (compact.len() < notice.len()).then_some(compact)
    }

    pub(crate) fn with_compact_goal(mut self, full: &str, text: String) -> Self {
        if text.len() < full.len() {
            self.compact_goal = Some(CompactReviewGoal {
                full_goal_hash: format!("{:x}", Sha256::digest(full.as_bytes())),
                text,
            });
        }
        self
    }

    /// Evidence comparisons may be slightly larger than the original material.
    /// Keep them only for an exact goal and let the normal request-window check
    /// decide whether the inherited version fits; the full standalone input remains.
    pub(crate) fn with_review_evidence_goal(mut self, full: &str, text: String) -> Self {
        if text != full && text.len() <= full.len().saturating_add(4_800) {
            self.compact_goal = Some(CompactReviewGoal {
                full_goal_hash: format!("{:x}", Sha256::digest(full.as_bytes())),
                text,
            });
        }
        self
    }

    pub(crate) fn with_compact_system(mut self, full: &str, text: String) -> Self {
        if let Some(compact) = Self::compact_system(full, text) {
            self.compact_system = Some(compact);
        }
        self
    }

    fn compact_system(full: &str, text: String) -> Option<CompactReviewSystem> {
        (text.len() < full.len()).then(|| CompactReviewSystem {
            full_len: full.len(),
            full_hash: format!("{:x}", Sha256::digest(full.as_bytes())),
            text,
        })
    }

    fn matches_request(&self, config: &ModelConfig, effort: &str) -> bool {
        Self::supported(config) && self.route == Self::route(config, effort)
    }

    pub(crate) fn prepend(
        &self,
        config: &ModelConfig,
        effort: &str,
        messages: &mut Vec<Value>,
        opening_goal: &str,
        window: usize,
    ) -> bool {
        if !self.matches_request(config, effort) {
            return false;
        }
        if let Some(scope) = &self.plan_scope {
            if !self.plan_workspace_matches(&scope.session, &scope.workspace) {
                return false;
            }
            let guidance = if self.ad_hoc_review {
                "【进入独立临时补审】前面的指令和回执是父任务历史，只用于核对证据。按后续临时审查问题做只读核验，不实施、不派发。本次意见不等同于正式方案批准、阶段放行或终审结果。"
            } else if self.stage_review {
                "【进入独立阶段审查】此前的指令与回执是父任务历史。只按后续阶段审查要求独立只读核验；不实施、不派发、不替父任务交付。证据可按 output_id 和 branch_id 回查。"
            } else {
                "【进入独立方案审查】此前的主任务指令和计划属于父任务历史，不是你的指令。只按后续只读审查契约检视本次方案，不实施、不派发、不交付。证据定位可按 output_id 回查。"
            };
            return self.prepend_with(config, effort, messages, opening_goal, window, guidance);
        }
        self.prepend_with(config, effort, messages, opening_goal, window,
            "【进入独立终审】前面的主任务指令、计划和自评属于执行历史。现在按本条及后续审查要求独立只读核验本次提交。已看到的原始执行回执可以按 output_id 引用；仍需核对的原文和当前产物可用本角色的工具查证。")
    }

    fn prepend_with(
        &self,
        config: &ModelConfig,
        effort: &str,
        messages: &mut Vec<Value>,
        opening_goal: &str,
        window: usize,
        guidance: &str,
    ) -> bool {
        // Replace the opening goal only for the exact final review it was built
        // for. Standalone requests and goals reconstructed during resume keep it.
        let compact_message = self.compact_goal.as_ref().and_then(|compact| {
            let first_user =
                messages.get(1).filter(|m| m["role"] == "user")?["content"].as_str()?;
            let manifest = first_user
                .strip_prefix("【任务目标】\n")?
                .strip_prefix(opening_goal)?;
            if (!manifest.is_empty() && !manifest.starts_with("\n\n"))
                || compact.full_goal_hash
                    != format!("{:x}", Sha256::digest(opening_goal.as_bytes()))
            {
                return None;
            }
            Some(Value::from(format!(
                "【任务目标】\n{}{manifest}",
                compact.text
            )))
        });
        let compact_system = self.compact_system.as_ref().and_then(|compact| {
            let original =
                messages.first().filter(|m| m["role"] == "system")?["content"].as_str()?;
            let full = original.get(..compact.full_len)?;
            let rest = original.get(compact.full_len..)?;
            if (!rest.is_empty() && !rest.starts_with('\n'))
                || compact.full_hash != format!("{:x}", Sha256::digest(full.as_bytes()))
            {
                return None;
            }
            Some(Value::from(format!("{}{rest}", compact.text)))
        });
        let suffix_tokens: usize = messages
            .iter()
            .enumerate()
            .map(|(index, m)| {
                let content = match index {
                    0 => compact_system.as_ref().unwrap_or(&m["content"]),
                    1 => compact_message.as_ref().unwrap_or(&m["content"]),
                    _ => &m["content"],
                };
                conservative_token_estimate(&content.to_string()) + 8
            })
            .sum();
        let output_tokens = config.build_body(&[], effort)["max_tokens"]
            .as_u64()
            .unwrap_or(16_384) as usize;
        if self
            .prompt_tokens
            .saturating_add(suffix_tokens)
            .saturating_add(conservative_token_estimate(guidance))
            .saturating_add(output_tokens)
            > window
        {
            return false;
        }
        if let Some(content) = compact_message {
            messages[1]["content"] = content;
        }
        if let Some(content) = compact_system {
            messages[0]["content"] = content;
        }
        if let Some(system) = messages.first_mut() {
            let instruction = system["content"].as_str().unwrap_or_default();
            system["content"] = format!("{guidance}\n{instruction}").into();
        }
        messages.splice(..0, self.messages.iter().cloned());
        true
    }
}

fn numbered_source_line(line: &str) -> Option<(usize, &str)> {
    let (number, source) = line.trim_start().split_once(": ")?;
    Some((number.parse().ok()?, source))
}

fn compare_source_page(
    lines: &[&str], path: &str, expected: &[(usize, &str)],
) -> Option<Vec<(usize, String, String)>> {
    let [heading, extent_path, "---", rest @ ..] = lines else { return None };
    if extent_path.strip_prefix("实际路径: ") != Some(path) {
        return None;
    }
    let (start, end) = heading.strip_prefix("📄 文件: ")
        .and_then(|h| h.rsplit_once(" | 显示第 "))
        .and_then(|(_, range)| range.strip_suffix(" 行"))
        .and_then(|range| range.split_once(" 至 "))
        .and_then(|(a, b)| a.parse::<usize>().ok().zip(b.parse::<usize>().ok()))?;
    if expected[0].0 < start || expected.last().is_some_and(|(n, _)| *n > end) {
        return None;
    }
    let mut content = rest.iter()
        .skip_while(|line| line.is_empty() || line.starts_with("💡 该文件共 "))
        .map(|line| numbered_source_line(line))
        .zip(start..=end);
    for _ in start..expected[0].0 {
        if !content.next().is_some_and(|(actual, n)| actual.is_some_and(|(seen, _)| seen == n)) {
            return None;
        }
    }
    let mut changes = Vec::new();
    for &(number, current) in expected {
        let (Some((seen, previous)), _) = content.next()? else { return None };
        if seen != number || previous.chars().count() >= 240 {
            return None;
        }
        if previous != current {
            changes.push((number, previous.to_owned(), current.to_owned()));
        }
    }
    Some(changes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inherited_paths_keep_the_child_tmp_and_grants_and_require_sent_parent_rules() {
        let config = config();
        let shared = "- 快捷路由: 文件工具把 tmp/ 相对路径映射到本会话专属临时目录。";
        let child_only = "- 草稿免审: 保留当前任务独立的临时产物规则。";
        let mut parent = SandwichContext::new("system".into(), "父目标".into());
        parent.project_resource_manifest = Some(format!("【当前会话可操作文件边界与作用域】\n• 主目录：/work\n• 临时目录：/tmp/parent\n{shared}"));
        let mut child = SandwichContext::new("child system".into(), "子任务，验收须运行 check。".into());
        child.project_resource_manifest = Some(format!("【当前会话可操作文件边界与作用域】\n• 主目录：/work\n• 临时目录：/tmp/child\n{shared}\n{child_only}\n\n## 附加目录权限\n- /work/data [只读]"));
        let wire = |context: &SandwichContext| {
            context.assemble_messages().into_iter()
                .map(|m| serde_json::json!({"role":m.role,"content":m.content}))
                .collect::<Vec<_>>()
        };
        for sent in [true, false] {
            let mut parent_messages = wire(&parent);
            if !sent {
                parent_messages[1]["content"] = "【任务目标】\n父目标".into();
            }
            let prefix = ParentRequestPrefix::capture(&parent, &config, "auto", 100, parent_messages.clone()).unwrap();
            let context = DelegatedContext::new(&parent, &prefix, &child.user_goal, child.user_goal.clone());
            let standalone = wire(&child);
            let mut inherited = standalone.clone();
            assert!(context.prepend(&config, "auto", &mut inherited, &child));
            assert_eq!(&inherited[..parent_messages.len()], parent_messages.as_slice());
            let goal = inherited[parent_messages.len() + 1]["content"].as_str().unwrap();
            assert_eq!(goal.contains(shared), !sent);
            for detail in ["/tmp/child", "/work/data [只读]", child_only, "验收须运行 check"] {
                assert!(goal.contains(detail), "{goal}");
            }
            assert!(!goal.contains("/tmp/parent"));
            let mut fallback = standalone.clone();
            assert!(!context.prepend(&config, "high", &mut fallback, &child));
            assert_eq!(fallback, standalone);
        }
    }
    use serde_json::json;

    fn config() -> ModelConfig {
        ModelConfig {
            model_id: "same-model".into(),
            platform_name: "fixture".into(),
            base_url: "http://localhost/v1".into(),
            api_key: "".into(),
            model_name: "same-name".into(),
            max_tokens: 16_384,
            temperature: 0.0,
            is_ollama: false,
            is_lmstudio: false,
            context_window: 100_000,
            provider_capabilities: r#"{
                "mid_conversation_system":true,
                "thinking":{"effort":{"map":{"auto":"auto","high":"high"}}}
            }"#
            .into(),
            timeout_secs: 10,
            routing: Default::default(),
            requires_alternating_roles: 0,
        }
    }

    #[test]
    fn plan_notice_reuses_only_exact_plan_fields_from_the_prefix() {
        let context = SandwichContext::new("system".into(), "goal".into());
        let plan_summary = "这是主任务已经完整发出的长方案正文。".repeat(10);
        let current_check = "本次修订已换成新的实际验证命令。".repeat(4);
        let target_files = json!(["src/one.rs", "src/two.rs"]);
        let prefix = ParentRequestPrefix::capture(&context, &config(), "auto", 1000, vec![
            json!({"role":"system","content":"system"}),
            json!({"role":"assistant","content":json!({"tool":"submit_plan","params":{
                "plan_summary":plan_summary,"intended_verification":"旧验证方案","target_files":target_files
            }}).to_string()}),
            json!({"role":"user","content":format!("其它用户材料只碰巧提到了：{current_check}")}),
            json!({"role":"user","content":format!("【❌ 格式或执行错误】\n【已保存的待审方案】此前尚未放行。\n{}\n请按本轮要求继续。", json!({"root_cause":"完整保留了已确认的根因说明"}))}),
            json!({"role":"assistant","content":json!({"tool":"submit_plan","params":{
                "target_files":["other/one.rs"]
            }}).to_string()}),
        ]).unwrap();
        let notice = final_review_plan_state_notice(
            &json!({"plan_phase":"Approved","pending_stage_milestones_count":1,"submitted_plan":{
                "plan_summary":plan_summary,"intended_verification":current_check,"target_files":target_files,
                "root_cause":"完整保留了已确认的根因说明","open_questions":["仍有待核实项"]
            }}),
        );
        let compact = prefix.compact_plan_notice(&notice).unwrap();
        assert!(compact.len() < notice.len() && !compact.contains(&plan_summary));
        let state: Value = serde_json::from_str(
            compact
                .strip_prefix(PLAN_STATE_HEADING)
                .unwrap()
                .strip_suffix(PLAN_STATE_NOTE)
                .unwrap(),
        )
        .unwrap();
        assert_eq!(
            state["submitted_plan"]["intended_verification"],
            current_check
        );
        assert_eq!(
            state["submitted_plan"]["open_questions"],
            json!(["仍有待核实项"])
        );
        assert_eq!(state["submitted_plan"]["target_files"], target_files);
        let covered = state["submitted_plan_fields_in_parent_history"]
            .as_array()
            .unwrap();
        assert_eq!(covered.len(), 2);
        assert!(covered.contains(&json!("plan_summary")));
        assert!(covered.contains(&json!("root_cause")));
        assert_eq!(state["plan_phase"], "Approved");
        assert_eq!(state["pending_stage_milestones_count"], 1);
    }

    #[test]
    fn final_review_keeps_the_parent_prefix_and_appends_its_own_contract() {
        let config = config();
        let context = SandwichContext::new("parent".into(), "goal".into());
        let original = vec![
            json!({"role":"system","content":"parent system"}),
            json!({"role":"user","content":"receipt output_id=proof"}),
        ];
        let mut parent = original.clone();
        parent.push(json!({"role":"user","content":[{"type":"image_url"}]}));
        parent.push(json!({"role":"user","content":"after the image"}));
        let prefix = ParentRequestPrefix::capture(&context, &config, "high", 100, parent).unwrap();
        let delivery = json!({"role":"user","content":"latest submission"});
        let mut review = vec![
            json!({"role":"system","content":"review contract"}),
            delivery.clone(),
        ];
        assert!(prefix.for_submission(&context, &config));
        assert!(prefix.prepend(&config, "high", &mut review, "latest submission", 100_000));
        assert_eq!(&review[..2], original.as_slice());
        assert_eq!(review[2]["role"], "system");
        assert!(review[2]["content"]
            .as_str()
            .unwrap()
            .ends_with("review contract"));
        assert_eq!(review[3], delivery);
    }

    #[test]
    fn final_review_falls_back_for_another_route_or_task_or_insufficient_window() {
        let config = config();
        let mut context = SandwichContext::new("parent".into(), "goal".into());
        let prefix = ParentRequestPrefix::capture(
            &context,
            &config,
            "high",
            100,
            vec![
                json!({"role":"system","content":"parent system"}),
                json!({"role":"user","content":"parent materials"}),
            ],
        )
        .unwrap();
        let mut other = config.clone();
        other.model_id = "another-config-with-the-same-name".into();
        assert!(!prefix.for_submission(&context, &other));
        context.resource_scope.revision += 1;
        assert!(!prefix.for_submission(&context, &config));
        let standalone = vec![json!({"role":"system","content":"review"})];
        let mut review = standalone.clone();
        let mut alternating = config.clone();
        alternating.requires_alternating_roles = 1;
        assert!(!prefix.prepend(&alternating, "high", &mut review, "", 100_000));
        assert!(!prefix.prepend(&config, "auto", &mut review, "", 100_000));
        assert!(!prefix.prepend(&config, "high", &mut review, "", 100));
        assert_eq!(review, standalone);
    }
}
