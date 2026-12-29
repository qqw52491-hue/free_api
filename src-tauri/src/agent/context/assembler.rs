use crate::agent::context::audit::AuditLedger;
use crate::agent::context::memory::MemoryManager;
use crate::agent::context::render::ContextRenderer;
use crate::agent::context::types::{ChatMessage, SandwichContext};
use serde_json::json;

impl SandwichContext {
    /// 归档摘要和日常执行共享相同的角色、目标与工作区前缀。
    pub(super) fn static_messages(&self) -> Vec<ChatMessage> {
        let mut messages = Vec::new();

        // ════════════════════════════════════════════════════════════════
        // 🍞 1. 顶层面包（100% 静态前缀，任务期内绝对不变，稳吃 Prefix Cache）
        //    M0: System Prompt — 跨整个 Epoch 绝不改动
        //    M1: 当前 Epoch 的任务目标 — 压缩断代时才可能更新，其余步骤只读
        // ════════════════════════════════════════════════════════════════
        let mut system_prompt = self.system_prompt.clone();
        system_prompt.push_str(&self.active_role_context);
        messages.push(ChatMessage {
            role: "system".to_string(),
            content: serde_json::Value::String(system_prompt),
        });

        // M1: 任务目标静态锚点（epoch 内不变，压缩时由 compaction 提升最新目标写入 ctx.user_goal）
        // M1.5: 会话可操作路径边界契约并入同一静态区——内容在会话入口一次定型
        // （工作区/临时目录路径本就不变），原本放尾部状态卡：Minimal 档整段
        // 丢失（门禁级契约不应随档位消失）+ 每步 ~1.9KB 静态散文全价重发。
        // 与 M1 合并为同一条 user 消息，规避供应商对连续同 role 消息的差异处理。
        {
            let mut m1 = String::new();
            if !self.user_goal.is_empty() {
                m1.push_str(&format!("【任务目标】\n{}", self.user_goal));
            }
            if let Some(manifest) = &self.project_resource_manifest {
                if !manifest.trim().is_empty() {
                    if !m1.is_empty() {
                        m1.push_str("\n\n");
                    }
                    m1.push_str(manifest.trim_end());
                }
            }
            if !m1.is_empty() {
                messages.push(ChatMessage {
                    role: "user".to_string(),
                    content: json!(m1),
                });
            }
        }

        messages
    }

    /// 组装发给大模型的消息体（真·三明治架构：顶层面包真静态 + 中间夹心纯追加 + 底层面包状态卡）
    pub fn assemble_messages(&self) -> Vec<ChatMessage> {
        let mut messages = self.static_messages();

        // ════════════════════════════════════════════════════════════════
        // 🥩 2. 中间夹心（纯 Append-only 线性历史流水：工具手册事件、执行流水、目标变更事件）
        // 随着任务一步步向后追加，无动态插入，完美覆盖主流大模型的前缀缓存
        // ════════════════════════════════════════════════════════════════
        // 若 turns_history 首条消息与 M1 静态目标完全相同，则跳过首条，避免 M1 与历史首条合并产生重复目标
        let projected_history = crate::agent::attachment_vision::project_history(self);
        let history_slice = self.visible_history(&projected_history);

        // 🥩 中间夹心：纯 Append-only 线性历史，组装时绝不改写历史字节。
        // 旧轮次的重型输出由 compaction 在触发高水位时一次性脱水定型（见 compaction.rs），
        // 平时相邻两轮请求的前缀差异只来自追加的新消息，最大化增量前缀缓存；
        // 此前"每轮按保护窗口改写旧消息"的方案会让前缀缓存每轮在窗口边界断裂。
        messages.extend(history_slice.iter().cloned());

        messages.extend(self.tail_messages(history_slice));

        // view_image 一次性视觉注入：暂存队列随本轮请求出现一次，不落
        // turns_history（路由层 has_pending_vision 同样认此队列，本轮即切视觉档）。
        for (note, data_url) in &self.pending_view_images {
            messages.push(ChatMessage {
                role: "user".to_string(),
                content: json!([
                    { "type": "text", "text": note },
                    { "type": "image_url", "image_url": { "url": data_url } }
                ]),
            });
        }

        // ════════════════════════════════════════════════════════════════
        // 出口保持原始消息序列：组装层不做角色归并。
        // 归并是 provider 适配层的职责（见 llm_client 的
        // normalize_messages_for_provider）：OpenAI 兼容路由接受连续同角色
        // 消息，保持原序列可让历史尾部字节跨轮稳定，前缀缓存不会被每轮
        // 重新渲染的状态卡/决策指令打断；只有要求严格交替角色的 provider
        // （如 Anthropic 系）才在发送前归并。
        // ════════════════════════════════════════════════════════════════
        messages
    }

    pub(super) fn visible_history<'a>(&self, projected_history: &'a [ChatMessage]) -> &'a [ChatMessage] {
        if let Some(first) = projected_history.first() {
            if first.role == "user" && first.content.as_str() == Some(&self.user_goal)
                && self.goal_history_slots.first() != Some(&0)
            {
                &projected_history[1..]
            } else {
                &projected_history[..]
            }
        } else {
            &projected_history[..]
        }
    }

    /// Reconcile only the host-recorded opening and supplements, in reverse append order.
    /// If anything is missing or changed, fall back to including the full effective goal.
    pub(super) fn goal_event_pointer(&self) -> Option<&'static str> {
        use crate::agent::conversation::{GOAL_SUPPLEMENT, OPENING_GOAL};
        let mut rest = self.effective_goal();
        if self.goal_history_slots.is_empty() { return None; }
        for (index, &slot) in self.goal_history_slots.iter().enumerate().rev() {
            let event = self.turns_history.get(slot).filter(|m| m.role == "user")?;
            let text = event.content.as_str()?;
            if index == 0 && text.strip_prefix(OPENING_GOAL) == Some(rest) {
                return Some("【当前有效目标】见最近一条【本轮用户目标】及后续用户补充。顶部【任务目标】为历史起点。\n");
            }
            rest = rest.strip_suffix(text)?.strip_suffix(GOAL_SUPPLEMENT)?;
        }
        (rest == self.user_goal).then_some("【当前有效目标】见顶部【任务目标】及后续用户补充。\n")
    }

    /// 发送与预算共用同一份动态正文。一次性图片由视觉路径单独注入。
    pub(super) fn tail_messages(&self, history_slice: &[ChatMessage]) -> Vec<ChatMessage> {
        let (handoff, mut messages) = self.tail_parts(history_slice);
        if let Some(handoff) = handoff {
            messages.insert(0, handoff);
        }
        messages
    }

    pub(super) fn tail_parts(&self, history_slice: &[ChatMessage]) -> (Option<ChatMessage>, Vec<ChatMessage>) {
        let mut messages = Vec::new();
        // ════════════════════════════════════════════════════════════════
        // 🍞 3. 底层面包（动态状态卡 + 避坑台账 + 不可逆操作 + 最新观测）
        // 变化点集中在末尾，绝对不砸前面的长缓存；且离输出端最近，强化注意力防遗忘
        // ════════════════════════════════════════════════════════════════
        let mut bottom_state_card = String::new();
        // 目标变更、路径边界和审查状态等公共信息在各档位均按需显示。
        use crate::agent::context::budget::StateCardLevel;
        let card_level = self.budget_config.state_card_level;
        let card_full = card_level == StateCardLevel::Full;
        let card_minimal = card_level != StateCardLevel::Off;

        // M1 是冻结的起始目标，沿用原标签以兼容审查前缀。当前目标已在新增历史中时只作指引。
        let goal = self.effective_goal();
        if goal != self.user_goal {
            if let Some(pointer) = self.goal_event_pointer() {
                bottom_state_card.push_str(pointer);
            } else if self.goal_history_slots.is_empty() && history_slice.iter().rev().filter(|m| m.role == "user")
                .find_map(|m| m.content.as_str()?.strip_prefix(crate::agent::conversation::OPENING_GOAL)) == Some(goal)
            {
                // 兼容没有位置记录的旧检查点。仅显示指引，不据此删改历史正文。
                bottom_state_card.push_str("【当前有效目标】见最近一条【本轮用户目标】。顶部【任务目标】为历史起点。\n");
            } else {
                bottom_state_card.push_str(&format!("【当前有效目标】顶部【任务目标】为历史起点。本轮按以下要求执行：\n{goal}\n"));
            }
        }

        // (0) 活跃工具指针
        if card_full {
            if let Some(tool) = &self.active_tool {
                bottom_state_card.push_str(&format!("【当前活跃工具】: {}\n\n", tool));
            }
        }

        // (1) 阶段计划
        if card_minimal {
            if let (Some(id), Some(title)) =
                (&self.plan_state.active_id, &self.plan_state.active_title)
            {
                bottom_state_card.push_str(&format!(
                    "【当前活动计划】id={} | title={}\n\n",
                    id, title
                ));
            }
        }

        // (1.1) 目标块（TargetBlock）状态机投影
        if card_minimal {
            if let Some(block) = self.active_target_block() {
                let checklist_desc = if block.checklist.is_empty() {
                    "无明确 Checklist".to_string()
                } else {
                    block
                        .checklist
                        .iter()
                        .enumerate()
                        .map(|(i, c)| format!("{}. {}", i + 1, c))
                        .collect::<Vec<_>>()
                        .join("; ")
                };
                bottom_state_card.push_str(&format!(
                    "【当前活跃目标块】id={} | title={}\n• 预设档位: {}\n• 边界范围(Scope): {}\n• 验收清单(Checklist): {}\n\n",
                    block.id,
                    block.title,
                    block.tier,
                    if block.scope.is_empty() { "不限".to_string() } else { block.scope.join(", ") },
                    checklist_desc,
                ));
            }
        }

        // (2) 全局进度摘要：完整版已事件化入历史（set_progress_summary），
        // 尾部只携带首行+版本指针；事件缺失（旧会话/异常路径）回退全文。
        if card_full && !self.progress_summary.is_empty() {
            if self.last_persisted_summary.as_deref() == Some(self.progress_summary.as_str()) {
                let first_line: String = self
                    .progress_summary
                    .lines()
                    .next()
                    .unwrap_or("")
                    .chars()
                    .take(160)
                    .collect();
                bottom_state_card.push_str(&format!(
                    "【全局进度摘要】当前 v{}（首行）：{}… 完整版见历史事件 v{}\n\n",
                    self.persisted_summary_revision, first_line, self.persisted_summary_revision
                ));
            } else {
                bottom_state_card.push_str(&format!(
                    "【全局进度与策略摘要】\n{}\n\n",
                    self.progress_summary
                ));
            }
        }

        if card_minimal {
            bottom_state_card.push_str(&super::sampling::locations::render(self));
        }

        if card_full {
            // (3) 避坑指南（失败教训）
            bottom_state_card.push_str(&ContextRenderer::render_failed_attempts(
                &self.failed_attempts,
            ));

            if self.current_step_id > 0 {
                bottom_state_card.push_str(&format!("【当前步骤】step={}\n\n", self.current_step_id));
            }

            // (4) 不可逆操作安全台账
            bottom_state_card.push_str(&AuditLedger::render_ledger(self.current_effects()));

            // (4.1) 取证台账（事实投影：已读/已搜足迹 + output_id 句柄；
            // 跨压缩保留，正是脱水后最需要的「读过什么、去哪取回」索引）
            bottom_state_card.push_str(&ContextRenderer::render_evidence_ledger(
                &self.evidence_ledger,
            ));
        }

        // 只在动态尾部投影，预算预览和重试不消费请求。完整卡原位显示一次。
        if card_full || self.carry_memories {
            bottom_state_card.push_str(&MemoryManager::render_memory_card(&self.memories));
        }

        if card_full {
            // (6) 活跃资源作用域契约；独立于历史与压缩，每轮均从事实状态投影。
            let resource_scope_projection = self.resource_scope.render_projection();
            if !resource_scope_projection.is_empty() {
                bottom_state_card.push_str(&format!("{}\n\n", resource_scope_projection));
            }

            // (6.1) 项目受管文件清单与可操作路径边界契约 → 已上移到 M1 静态前缀
            // （会话入口定型、不变 → 全吃缓存；顺带修复 Minimal 档整段丢失的
            // 门禁级契约缺失）。尾部只留一行速记指针保决策时可见性。

            // (7) 会话任务数据区目录 (TaskStore 资源摘要)
            bottom_state_card.push_str(&ContextRenderer::render_task_resources(
                &self.task_resources,
            ));
        }

        // (8) 任务清单 (Todo List) —— Minimal 起渲染；Off 档连 todo 都不投影
        if card_minimal {
            bottom_state_card.push_str(&ContextRenderer::render_todo_list(&self.todo_list));
        }

        // (9) 审查契约仅在复杂审查/诊断任务显式建立时出现，普通任务不增加状态卡。
        bottom_state_card.push_str(&ContextRenderer::render_review_contract(
            self.review_contract.as_ref(),
            self.contract_rules_emitted,
        ));
        // (10) 仅在已有成功写入时显示；将验证闭合的下一步保持在模型当前上下文内。
        bottom_state_card.push_str(&ContextRenderer::render_change_verification(
            self.current_effects().len(),
            self.change_verification.as_ref(),
            self.inferred_verification_command().as_deref(),
            self.verification_rules_emitted,
        ));
        bottom_state_card.push_str(&self.recent_change_anchors());
        // (11) 方案门禁状态投影：决策前可见当前模式与放行条件，避免靠写入被拒学习规则。
        bottom_state_card.push_str(&ContextRenderer::render_plan_gate(
            self.plan_gate.as_ref(),
        ));

        // (12) 路径边界速记——完整契约在 M1 静态前缀，这里一行保决策时可见
        // （任何档位都渲染：边界提醒不属于可按档位裁剪的辅助信息）。
        if let Some(pointer) = &self.path_scope_pointer {
            if !pointer.trim().is_empty() {
                bottom_state_card.push_str(&format!("{}\n", pointer.trim_end()));
            }
        }
        if self.new_main_task {
            // 附件观察也计入用量，只有执行模型给出指令才算完成首次决策。
            bottom_state_card.push_str(if self.current_step_id == 0 && self.last_execution_model.is_none() {
                "\n【任务开场】如果需要多步处理，请随这次操作在 JSON 顶层附 \"finding_kind\":\"start\" 和 \"finding\"，用一句话告诉用户你准备怎么做。能直接回答就用 finish，无需开场。\n"
            } else {
                "\n【用户进展】首次确认关键发现、转入重要阶段、调整方案或遇到风险和阻塞时，可随操作附 finding 和 finding_kind，一句话说明刚确认了什么、接下来做什么。常规搜索、逐项核对和重试只写 description，已说过的不重复。结尾直接 finish。\n"
            });
        }
        let trimmed_bottom = bottom_state_card.trim_end();
        if !trimmed_bottom.is_empty() {
            messages.push(ChatMessage {
                role: "user".to_string(),
                content: json!(trimmed_bottom),
            });
        }

        // (8) 当前最新环境观测 + (9) 决策指令
        // 合并为单条 user 消息，避免连续多条 user 消息触发 Anthropic 等 provider 的 422 错误
        let mut final_user_parts = Vec::new();

        // 仅在历史流为空（如外部直接注入初始观测）且 current_observation 非空时才补充，
        // 避免与 turns_history 中的【执行输出】重复注入导致同一份结果出现两遍
        if self.turns_history.is_empty() && !self.current_observation.is_empty() {
            final_user_parts.push(format!(
                "【当前最新环境观测 (Observation)】\n(⚠️系统提示：这是你刚才操作后获取的最新的完整数据！请直接从这里读取你需要的信息，不要重复请求！)\n{}",
                self.current_observation
            ));
        }

        // 工具快速索引不再随决策指令每轮重发：完整工具目录在 M0 system
        // prompt 里（可缓存前缀），尾部只保留输出格式规则。
        final_user_parts.push(ContextRenderer::render_decision_instruction(None));

        let final_user_str = final_user_parts.join("\n\n");
        if !final_user_str.trim().is_empty() {
            messages.push(ChatMessage {
                role: "user".to_string(),
                content: json!(final_user_str),
            });
        }

        (self.handoff_recap(history_slice, &messages), messages)
    }
}

/// 对历史较旧的轮次进行证据化脱水，移除冗余的重型 raw stdout 和长报错堆栈。
/// 由 compaction 的批量脱水/归档调用；日常组装绝不调用，
/// 以保证相邻请求之间前缀字节稳定（增量前缀缓存的前提）。
#[cfg(test)]
pub(crate) fn dehydrate_historical_turn(msg: &ChatMessage) -> ChatMessage {
    dehydrate_with_refs(msg, &Default::default())
}

pub(super) fn dehydrate_with_refs(msg: &ChatMessage, refs: &super::receipt_refs::ReceiptRefs) -> ChatMessage {
    if msg.role != "user" {
        return msg.clone();
    }
    let text = match &msg.content {
        serde_json::Value::String(s) => s,
        _ => return msg.clone(),
    };
    if text.starts_with("【历史工具回执（节选）】") {
        return msg.clone();
    }

    // 1. 只处理宿主工具输出外壳；普通消息引用 output_id 不是工具回执。
    if (text.starts_with("【执行输出")
        || text.starts_with("[代码阅读护栏]"))
        && text.len() > 400
    {
        let output_id = refs.get(text).and_then(|ids| ids.first()).map(String::as_str)
            .or_else(|| super::receipt_refs::legacy_id(text)).unwrap_or_default();
        let mut receipt_lines = Vec::new();
        let parallel = text.starts_with(super::sampling::PARALLEL_LABEL);
        let receipt_line_cap = if parallel { 5 } else { 4 };
        for line in text.lines() {
            let trimmed = line.trim();
            if trimmed.starts_with("output_id: ") {
                continue;
            } else if (trimmed.starts_with("【计划执行结果报告】")
                || (parallel && trimmed.starts_with("[分支 "))
                || trimmed.starts_with("状态:")
                || trimmed.starts_with("Finished")
                || trimmed.starts_with("总耗时:")
                || trimmed.contains("(exit_code:")
                || trimmed.starts_with("退出码:")
                || trimmed.starts_with("命令退出码:")
                || trimmed.starts_with("$ "))
                && receipt_lines.len() < receipt_line_cap
            {
                receipt_lines.push(trimmed.chars().take(240).collect::<String>());
            }
        }
        if !output_id.is_empty() {
            let first_line = text.lines().next().unwrap_or("【执行输出】");
            // 保留有界的原文首尾，不按错误词推断结果或假定中间内容无关。
            let body = text.lines().skip(1)
                .filter(|line| !line.trim().starts_with("output_id: "))
                .collect::<Vec<_>>().join("\n");
            let excerpt = if body.chars().count() > 800 {
                let head: String = body.chars().take(450).collect();
                let tail: String = body.chars().rev().take(350).collect::<String>().chars().rev().collect();
                format!("{}\n[已省略中间原文，结果可能不完整]\n{}", head, tail)
            } else {
                body
            };
            return ChatMessage {
                role: "user".to_string(),
                content: json!(format!(
                    "【历史工具回执（节选）】\noutput_id: {}\n{}\n{}\n原文节选:\n{}\n(可通过 output_id={} 回查宿主已保存的工具回执；上游过滤、截断或采集失败而未保存的内容无法恢复，回查不代表覆盖全部历史事实)",
                    output_id, first_line, receipt_lines.join("\n"), excerpt, output_id
                )),
            };
        }
    }

    // 2. 旧报错只做文字脱水；这里没有核销信息，不能宣称后续已处理。
    if (text.starts_with("【❌ 格式或执行错误】") || text.starts_with("【工具执行失败】")
        || text.starts_with("【指令格式错误】")) && text.len() > 300 {
        let body = text.strip_prefix("【❌ 格式或执行错误】").unwrap_or(text);
        let body = body.split("请根据上述错误反思原因并调整策略").next().unwrap_or(body).trim();
        let compact_err = if body.chars().count() > 1200 {
            let head: String = body.chars().take(700).collect();
            let tail: String = body.chars().rev().take(500).collect::<String>().chars().rev().collect();
            format!("{}\n[历史错误较长，已省略中间内容]\n{}", head, tail)
        } else {
            body.to_string()
        };
        return ChatMessage {
            role: "user".to_string(),
            content: json!(format!("【历史错误摘要（处理状态未确认）】\n{}", compact_err)),
        };
    }

    msg.clone()
}

/// 纯函数：将消息队列中连续相同角色的文本消息用换行合并为一条。
/// 仅供 provider 适配层（llm_client）在目标 provider 要求严格
/// user/assistant 交替时调用；通用组装路径不得调用——那会把每轮变化的
/// 状态卡拼进稳定的 历史 消息，使其在下一轮恢复原始字节，
/// 从而打断逐字节前缀缓存。
pub(crate) fn consolidate_consecutive_messages(messages: Vec<ChatMessage>) -> Vec<ChatMessage> {
    let mut consolidated: Vec<ChatMessage> = Vec::with_capacity(messages.len());

    for msg in messages {
        if let Some(last) = consolidated.last_mut() {
            if last.role == msg.role {
                match (&mut last.content, &msg.content) {
                    (serde_json::Value::String(prev_str), serde_json::Value::String(curr_str)) => {
                        prev_str.push_str("\n\n");
                        prev_str.push_str(curr_str);
                        continue;
                    }
                    _ => {}
                }
            }
        }
        consolidated.push(msg);
    }

    consolidated
}

/// 卡片分段计量（审计四问前置取证，只测不改）：
/// 在最终发出的消息序列中定位尾部状态卡——含最多「行首【段名】」标记的那条；
/// 按段名边界切分返回 (段名, 字节数) 列表，附带未冠名前缀与总字节。
/// 行首【…】是当前状态卡各段的统一形态；判据基于字节边界，不含语义。
pub(crate) fn measure_card_sections(messages: &[ChatMessage]) -> Vec<(String, usize)> {
    let card_text = messages
        .iter()
        .filter(|m| m.role == "user")
        .filter_map(|m| match &m.content {
            serde_json::Value::String(s) => Some(s.as_str()),
            _ => None,
        })
        .max_by_key(|text| {
            text.match_indices("\n【").count()
                + usize::from(text.starts_with('【'))
        });
    let Some(text) = card_text else {
        return Vec::new();
    };
    // 标记数 <3 的消息不是状态卡（单段提示/决策指令不计量）
    let marker_count =
        text.match_indices("\n【").count() + usize::from(text.starts_with('【'));
    if marker_count < 3 {
        return Vec::new();
    }

    let mut sections: Vec<(String, usize)> = Vec::new();
    let mut prev_end = 0usize;
    let mut prev_name = String::from("<prelude>");
    for (idx, _) in text.match_indices('【') {
        // 只认行首标记（段名边界），行内【】引用不切
        if idx != 0 && !text[..idx].ends_with('\n') {
            continue;
        }
        let name_end = text[idx..].find('】').map(|e| idx + e);
        let Some(name_end) = name_end else { continue };
        if idx > prev_end {
            sections.push((std::mem::take(&mut prev_name), idx - prev_end));
        }
        prev_name = text[idx + '【'.len_utf8()..name_end].to_string();
        prev_end = idx;
    }
    if prev_end < text.len() {
        sections.push((prev_name, text.len() - prev_end));
    }
    sections
}

/// 整提示分桶计量（圆环悬浮明细数据源）：按角色把实际发给模型的
/// api_messages 切成大桶，返回 (桶名, 字节数)。字节口径与
/// measure_card_sections 一致——悬浮明细展示占比，不冒充精确 token。
/// 首条 system = 静态系统提示词；其余 system = 动态注入卡（状态/检查点）。
pub(crate) fn measure_prompt_breakdown(
    api_messages: &[ChatMessage],
) -> Vec<(String, usize)> {
    let mut order: Vec<&'static str> = Vec::new();
    let mut buckets = std::collections::HashMap::<&'static str, usize>::new();
    let mut seen_system = false;
    for m in api_messages {
        let role = m.role.as_str();
        let bytes = match &m.content {
            serde_json::Value::String(s) => s.len(),
            serde_json::Value::Array(parts) => {
                parts.iter().map(|p| p.to_string().len()).sum()
            }
            serde_json::Value::Null => 0,
            other => other.to_string().len(),
        };
        let total = bytes;
        if total == 0 {
            continue;
        }
        let name = match role {
            "system" if !seen_system => {
                seen_system = true;
                "系统提示词"
            }
            "system" => "状态卡/注入",
            "user" => "用户消息",
            "assistant" => "模型回复",
            "tool" | "function" => "工具回执",
            _ => "其他",
        };
        if !buckets.contains_key(name) {
            order.push(name);
        }
        *buckets.entry(name).or_insert(0) += total;
    }
    order
        .into_iter()
        .map(|n| (n.to_string(), buckets[n]))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn requested_memories_only_change_the_dynamic_tail_and_its_budget() {
        use crate::agent::context::budget::StateCardLevel::*;
        for level in [Off, Minimal, Full] {
            let mut ctx = SandwichContext::new("system".into(), "goal".into());
            ctx.budget_config.state_card_level = level;
            ctx.turns_history.push(ChatMessage {
                role: "user".into(),
                content: json!("历史原文"),
            });
            ctx.update_memory("决定".into(), "KM335离线模式".into())
                .unwrap();
            let count = |c: &SandwichContext| {
                json!(c.assemble_messages())
                    .to_string()
                    .matches("KM335")
                    .count()
            };
            let before = ctx.assemble_messages();
            let cost = ctx.current_budget().tail_state_tokens;
            assert_eq!(count(&ctx), usize::from(level == Full));
            ctx.carry_memories = true;
            assert_eq!(count(&ctx), 1);
            let after = ctx.assemble_messages();
            assert_eq!(json!(&before[..3]), json!(&after[..3]));
            assert_eq!(ctx.current_budget().tail_state_tokens > cost, level != Full);
            assert_eq!(count(&ctx), 1, "组装和预算预览不消费请求");
            ctx.carry_memories = false;
            assert_eq!(json!(ctx.assemble_messages()), json!(before));
        }
    }

    #[test]
    fn pending_memory_request_survives_same_task_resume_only() {
        use crate::agent::checkpoint::DurableAgentContext;
        let new_context = || SandwichContext::new("system".into(), "goal".into());
        let mut src = new_context();
        src.update_memory("决定".into(), "KM335离线模式".into())
            .unwrap();
        src.carry_memories = true;
        let mut snapshot = json!(DurableAgentContext::capture(&src));
        let saved: DurableAgentContext = serde_json::from_value(snapshot.clone()).unwrap();
        let mut resumed = new_context();
        saved.restore_into(&mut resumed);
        assert!(resumed.carry_memories);
        assert!(json!(resumed.assemble_messages())
            .to_string()
            .contains("KM335"));
        let mut next = new_context();
        saved.inherit_filling_into(&mut next);
        assert_eq!(next.memories, src.memories);
        assert!(!next.carry_memories);
        snapshot.as_object_mut().unwrap().remove("carry_memories");
        let legacy: DurableAgentContext = serde_json::from_value(snapshot).unwrap();
        legacy.restore_into(&mut resumed);
        assert!(!resumed.carry_memories);
    }

    #[test]
    fn opening_note_is_only_for_the_first_decision_of_a_new_main_task() {
        let mut ctx = SandwichContext::new("sys".into(), "goal".into());
        let notes = |ctx: &SandwichContext| {
            let messages = ctx.assemble_messages();
            let has = |tag: &str| messages.iter()
                .any(|m| m.content.as_str().is_some_and(|s| s.contains(tag)));
            (has("【任务开场】"), has("【用户进展】"))
        };
        assert_eq!(notes(&ctx), (false, false));
        ctx.new_main_task = true;
        assert_eq!(notes(&ctx), (true, false));
        assert!(ctx.turns_history.is_empty());
        ctx.run_prompt_tokens = 12000;
        assert_eq!(notes(&ctx), (true, false));
        ctx.last_execution_model = Some("planner".into());
        ctx.run_prompt_tokens = 0;
        assert_eq!(notes(&ctx), (false, true));
        ctx.last_execution_model = None;
        ctx.current_step_id = 1;
        assert_eq!(notes(&ctx), (false, true));
    }
    use crate::agent::context::budget::StateCardLevel;

    /// view_image 一次性注入契约：暂存队列出现在组装尾部（image_url 形态），
    /// 但不写进 turns_history、不参与序列化——视觉载荷只在一次请求里可见。
    #[test]
    fn test_pending_view_images_injected_once_not_persisted() {
        let mut ctx = SandwichContext::new("SYS".to_string(), "Goal".to_string());
        ctx.pending_view_images.push((
            "【view_image】你请求查看的图片: tmp/sheet.jpg".to_string(),
            "data:image/jpeg;base64,QUJD".to_string(),
        ));

        let msgs = ctx.assemble_messages();
        let last = msgs.last().expect("至少应有 pending 图片消息");
        assert_eq!(last.role, "user");
        let arr = last.content.as_array().expect("图片消息须为数组形态");
        assert!(
            arr.iter().any(|i| i.get("type").and_then(|t| t.as_str()) == Some("image_url")),
            "末条消息须含 image_url 项"
        );
        // 队列不入历史流：turns_history 仍为空
        assert!(ctx.turns_history.is_empty());
        // 序列化不带 base64：checkpoint/持久化不得出现该载荷
        let ser = serde_json::to_string(&ctx).unwrap();
        assert!(!ser.contains("QUJD"), "pending_view_images 不得序列化落盘");
    }

    #[test]
    fn test_measure_card_sections_splits_named_blocks() {
        let msgs = vec![
            ChatMessage { role: "system".into(), content: json!("sys") },
            ChatMessage {
                role: "user".into(),
                content: json!("【计划】abc\n\n【台账】defgh\n\n【遥测】x"),
            },
            // 决策指令只有 1 个标记——不应被选为状态卡
            ChatMessage { role: "user".into(), content: json!("【工具索引】请输出 JSON") },
        ];
        let sections = measure_card_sections(&msgs);
        let names: Vec<&str> = sections.iter().map(|(n, _)| n.as_str()).collect();
        assert_eq!(names, vec!["计划", "台账", "遥测"], "分段名: {:?}", sections);
        let total: usize = sections.iter().map(|(_, b)| *b).sum();
        assert_eq!(total, "【计划】abc\n\n【台账】defgh\n\n【遥测】x".len());
    }

    #[test]
    fn test_measure_prompt_breakdown_buckets_by_role() {
        let msgs = vec![
            crate::agent::context::types::ChatMessage {
                role: "system".into(),
                content: serde_json::Value::String("系统提示词主体".repeat(10)),
            },
            crate::agent::context::types::ChatMessage {
                role: "system".into(),
                content: serde_json::Value::String("【状态卡】注入".repeat(3))
            },
            crate::agent::context::types::ChatMessage {
                role: "user".into(),
                content: serde_json::Value::String("用户问题".repeat(5))
            },
            crate::agent::context::types::ChatMessage {
                role: "assistant".into(),
                content: serde_json::Value::String("模型回复".repeat(8))
            },
            crate::agent::context::types::ChatMessage {
                role: "tool".into(),
                content: serde_json::Value::String("工具结果".repeat(20))
            },
        ];
        let b = measure_prompt_breakdown(&msgs);
        let names: Vec<&str> = b.iter().map(|(n, _)| n.as_str()).collect();
        assert_eq!(
            names,
            vec!["系统提示词", "状态卡/注入", "用户消息", "模型回复", "工具回执"],
            "分桶名: {:?}",
            names
        );
        // 工具回执桶字节数最大（repeat(20)）
        assert!(b[4].1 > b[3].1 && b[4].1 > b[0].1 / 10);
    }

        fn test_measure_card_sections_ignores_non_card() {
        let msgs = vec![ChatMessage { role: "user".into(), content: json!("【提示】仅一段") }];
        assert!(measure_card_sections(&msgs).is_empty());
    }


    #[test]
    fn test_assemble_messages_zero_mutation_top_prefix() {
        let mut ctx = SandwichContext::new(
            "SYSTEM_PROMPT_STATIC_CONTRACT".to_string(),
            "Initial Goal 1".to_string(),
        );
        ctx.budget_config.state_card_level = StateCardLevel::Full;
        ctx.active_tool = Some("excel".to_string());

        let msgs1 = ctx.assemble_messages();
        // M0: System Prompt — 永不改动
        assert_eq!(msgs1[0].role, "system");
        assert_eq!(msgs1[0].content, json!("SYSTEM_PROMPT_STATIC_CONTRACT"));
        // M1: 初始任务目标静态锚点
        assert_eq!(msgs1[1].role, "user");
        assert!(msgs1[1]
            .content
            .as_str()
            .unwrap()
            .contains("Initial Goal 1"));

        // 模拟会话中目标发生变更（压缩时 compaction 会把 ctx.user_goal 提升为最新目标）
        ctx.user_goal = "New Goal 2 (Updated)".to_string();
        ctx.active_tool = Some("remote-hub".to_string());

        let msgs2 = ctx.assemble_messages();
        // M0 绝对不变
        assert_eq!(msgs2[0].role, "system");
        assert_eq!(msgs2[0].content, json!("SYSTEM_PROMPT_STATIC_CONTRACT"));
        // M1 随 ctx.user_goal 更新（压缩断代才发生）
        assert!(msgs2[1]
            .content
            .as_str()
            .unwrap()
            .contains("New Goal 2 (Updated)"));

        // 底部动态卡是独立消息（组装出口不合并），user_goal 已由 M1 承载
        let bottom_card = msgs2
            .iter()
            .find(|m| {
                m.content
                    .as_str()
                    .map(|c| c.contains("【当前活跃工具】"))
                    .unwrap_or(false)
            })
            .expect("应存在独立的状态卡消息");
        assert!(bottom_card
            .content
            .as_str()
            .unwrap()
            .contains("【当前活跃工具】: remote-hub"));
        assert!(
            !bottom_card
                .content
                .as_str()
                .unwrap()
                .contains("【当前任务目标】"),
            "user_goal 不应再出现在底部卡片"
        );
        assert!(
            msgs2.len() >= 3,
            "历史、状态卡、决策指令应各自独立成条（OpenAI 兼容路由不合并）"
        );
    }

    #[test]
    fn test_fetched_tools_compaction_reset() {
        let mut ctx = SandwichContext::new("SYS".to_string(), "Goal".to_string());
        ctx.context_window_tokens = 8000;
        ctx.fetched_tools.insert("excel".to_string());
        ctx.fetched_tools.insert("remote-hub".to_string());

        // Add enough history (> 5000 tokens) to trigger compaction
        let big_chunk = "A".repeat(500);
        for i in 0..60 {
            ctx.turns_history.push(ChatMessage {
                role: "user".to_string(),
                content: json!(format!("Step {} output data: {}", i, big_chunk)),
            });
        }

        ctx.maybe_compact_history();
        // Compaction must reset fetched_tools to prevent stale references
        assert!(ctx.fetched_tools.is_empty());
    }

    #[test]
    fn test_no_duplicate_goal_and_observation() {
        let mut ctx = SandwichContext::new("SYSTEM_PROMPT".to_string(), "My User Goal".to_string());

        // 模拟 turns_history 第一条就是用户的原始 prompt (与 user_goal 相同)
        ctx.turns_history.push(ChatMessage {
            role: "user".to_string(),
            content: json!("My User Goal"),
        });
        ctx.turns_history.push(ChatMessage {
            role: "assistant".to_string(),
            content: json!("计划: Test | 工具: remote-hub/shell_exec | 动作: Run"),
        });
        ctx.turns_history.push(ChatMessage {
            role: "user".to_string(),
            content: json!("【执行输出 (v3)】\noutput_id: 123\noutput content"),
        });

        ctx.current_observation = "output content".to_string();

        let msgs = ctx.assemble_messages();

        // 验证用户目标只出现了一次（由 M1 提供）
        let m1_user_msg = msgs[1].content.as_str().unwrap();
        assert!(m1_user_msg.contains("【任务目标】\nMy User Goal"));
        assert!(!m1_user_msg.contains("My User Goal\n\nMy User Goal"));

        // 验证底部的 user 消息中不包含重复的【当前最新环境观测 (Observation)】
        let last_msg = msgs.last().unwrap().content.as_str().unwrap();
        assert!(!last_msg.contains("【当前最新环境观测 (Observation)】"));
        // 决策指令依然正常输出
        assert!(last_msg.contains("只输出一个 JSON 对象"));
        assert!(!serde_json::to_string(&msgs).unwrap().contains("【当前任务面板"));
    }

    #[test]
    fn progress_summary_versions_as_write_once_history_event_with_digest_tail() {
        let mut ctx = SandwichContext::new("SYS".to_string(), "Goal".to_string());

        ctx.budget_config.state_card_level = StateCardLevel::Full;
        // 第一版：完整全文作为历史事件追加，版本号 1
        ctx.set_progress_summary("v1 阶段总结：完成拓扑分析。\n细节 A。\n细节 B。");
        assert_eq!(ctx.persisted_summary_revision, 1);
        let history_text = serde_json::to_string(&ctx.turns_history).unwrap();
        assert!(history_text.contains("【全局进度与策略摘要 v1（write-once 历史事件"));
        assert!(history_text.contains("细节 B"), "完整版必须进历史事件");

        // 尾部只携带首行摘要 + 版本指针（不再全量重发）
        let msgs = ctx.assemble_messages();
        let tail_card = msgs
            .iter()
            .find(|m| {
                m.content
                    .as_str()
                    .map(|c| c.contains("【全局进度摘要】"))
                    .unwrap_or(false)
            })
            .expect("尾部应存在摘要指针");
        let tail_text = tail_card.content.as_str().unwrap();
        assert!(tail_text.contains("v1（首行）"));
        assert!(tail_text.contains("完整版见历史事件 v1"));
        assert!(!tail_text.contains("细节 B"), "尾部不得再全量重发");

        // 未变化的更新：不追加新事件（历史 append-only 稳定）
        let history_before = serde_json::to_string(&ctx.turns_history).unwrap();
        ctx.set_progress_summary("v1 阶段总结：完成拓扑分析。\n细节 A。\n细节 B。");
        assert_eq!(ctx.persisted_summary_revision, 1, "未变化不得新版本");
        assert_eq!(
            history_before,
            serde_json::to_string(&ctx.turns_history).unwrap()
        );

        // 变化的更新：追加 v2 事件
        ctx.set_progress_summary("v2 阶段总结：进入压缩链路审查。");
        assert_eq!(ctx.persisted_summary_revision, 2);
        assert!(serde_json::to_string(&ctx.turns_history)
            .unwrap()
            .contains("【全局进度与策略摘要 v2"));
    }

    #[test]
    fn history_tail_bytes_stable_across_turns_without_provider_merge() {
        let mut ctx = SandwichContext::new("SYS".to_string(), "Goal".to_string());
        ctx.active_tool = Some("t".to_string());

        // 第一轮：历史尾部 (assistant, user 执行输出 C)，其后是临时渲染的状态卡与指令
        ctx.turns_history.push(ChatMessage {
            role: "assistant".to_string(),
            content: json!("计划: 检索 | 工具: t | 动作: run"),
        });
        ctx.turns_history.push(ChatMessage {
            role: "user".to_string(),
            content: json!("【执行输出 C】\noutput_id: c-1\npayload line"),
        });
        let round1 = ctx.assemble_messages();

        // 执行输出 C 必须独立成条，不得与状态卡/指令拼接
        let c1 = round1
            .iter()
            .find(|m| {
                m.content
                    .as_str()
                    .map(|c| c.starts_with("【执行输出 C】"))
                    .unwrap_or(false)
            })
            .expect("round1 应含执行输出 C");
        assert_eq!(
            c1.content,
            json!("【执行输出 C】\noutput_id: c-1\npayload line"),
            "历史消息不得被尾部动态内容改写字节"
        );

        // 第二轮：追加新轮次，状态卡/指令在新尾部重新渲染
        ctx.turns_history.push(ChatMessage {
            role: "assistant".to_string(),
            content: json!("计划: 继续 | 工具: t | 动作: next"),
        });
        ctx.turns_history.push(ChatMessage {
            role: "user".to_string(),
            content: json!("【执行输出 D】\noutput_id: d-1\nother payload"),
        });
        let round2 = ctx.assemble_messages();

        // 核心断言：round1 去掉末尾两条动态尾部（状态卡+指令）后的序列，
        // 必须是 round2 的逐字节前缀——服务端前缀缓存可复用的充要条件。
        let stable_len = round1.len() - 2;
        let prefix1: Vec<String> = round1[..stable_len]
            .iter()
            .map(|m| serde_json::to_string(m).unwrap())
            .collect();
        let prefix2: Vec<String> = round2[..stable_len]
            .iter()
            .map(|m| serde_json::to_string(m).unwrap())
            .collect();
        assert_eq!(prefix1, prefix2, "上一轮稳定前缀必须在下一轮逐字节复现");
    }

    #[test]
    fn test_assemble_keeps_history_verbatim_without_runtime_dehydration() {
        let mut ctx = SandwichContext::new("SYS".to_string(), "Goal".to_string());

        // 模拟 10 轮历史，每轮包含一个超长执行输出（> 1000 字符）
        let big_raw = "X".repeat(1200);
        for i in 0..10 {
            ctx.turns_history.push(ChatMessage {
                role: "assistant".to_string(),
                content: json!(format!("计划: Step {}", i)),
            });
            ctx.turns_history.push(ChatMessage {
                role: "user".to_string(),
                content: json!(format!(
                    "【执行输出 (v3)】\noutput_id: out_step_{}\n【计划执行结果报告】状态: 全部成功\n{}",
                    i, big_raw
                )),
            });
        }

        let msgs = ctx.assemble_messages();
        let full_text = serde_json::to_string(&msgs).unwrap();

        // 新契约：组装时严格 append-only，旧轮次的原始字节必须原样保留；
        // 脱水只允许发生在 compaction 高水位事件内（见 compaction 测试）。
        // 否则每轮按保护窗口改写旧消息会让前缀缓存在窗口边界反复断裂。
        assert!(
            full_text.contains(&big_raw),
            "组装不得改写历史消息（旧输出必须原样保留）"
        );
        assert!(
            !full_text.contains("完整详细数据已安全持久化至 SQLite"),
            "组装路径不得产生脱水存根"
        );
    }

    #[test]
    fn review_contract_card_is_only_rendered_when_present() {
        let mut ctx = SandwichContext::new("SYS".to_string(), "审查上下文".to_string());
        let plain = serde_json::to_string(&ctx.assemble_messages()).unwrap();
        assert!(!plain.contains("【审查契约】"));

        ctx.review_contract = Some(crate::agent::review_contract::ReviewContract {
            scope_statement: "核验 finish 到 checkpoint 的调用链".to_string(),
            obligations: vec![crate::agent::review_contract::ReviewObligation {
                verify_command: None,
                verify_script: None,
                verify_sha256: None,
                closure_form: None,
                id: "terminal".to_string(),
                question: "finish 是否由宿主语义门控？".to_string(),
                status: "open".to_string(),
                evidence_refs: Vec::new(),
                waived_reason: None,
            }],
        });
        let rendered = serde_json::to_string(&ctx.assemble_messages()).unwrap();
        assert!(rendered.contains("【审查契约】"));
        assert!(rendered.contains("核验 finish 到 checkpoint 的调用链"));
        assert!(rendered.contains("[open] terminal：finish 是否由宿主语义门控？"));
        assert!(rendered.contains("尚未申报完成依据"));
        assert!(rendered.contains("申报不等于验收通过"));
        assert!(rendered.contains("按义务 id 合并"));
    }
    #[test]
    fn recent_changes_track_the_latest_record_per_path_without_inherited_steps() {
        let mut ctx = SandwichContext::new("SYS".into(), "改时间过滤".into());
        ctx.record_side_effect_with_paths(109, "local_shell".into(), "".into(), vec!["old.html".into()]);
        ctx.inherited_side_effects_count = 1;
        ctx.record_side_effect_with_paths(80, "local_file".into(), "".into(), vec!["express.html".into(), "travel.html".into()]);
        ctx.record_side_effect_with_paths(109, "local_shell".into(), "".into(), vec!["express.html".into()]);
        let anchors = ctx.recent_change_anchors();
        assert!(!anchors.contains("old.html"));
        assert_eq!(anchors.matches("express.html").count(), 1);
        assert!(anchors.contains(&format!("step_109 {} ",ctx.side_effects[2].timestamp)));
        assert!(anchors.contains("step_80") && anchors.contains("travel.html"));
        assert!(serde_json::to_string(&ctx.assemble_messages()).unwrap().contains("本轮最近副作用记录"));
    }

    #[test]
    fn change_verification_card_only_tracks_real_writes_and_their_closure() {
        let mut ctx = SandwichContext::new("SYS".to_string(), "修改上下文".to_string());
        let plain = serde_json::to_string(&ctx.assemble_messages()).unwrap();
        assert!(!plain.contains("【写入后验证参考】"));
        ctx.record_side_effect(1, "edit_file".to_string(), "更新配置".to_string());
        let pending = serde_json::to_string(&ctx.assemble_messages()).unwrap();
        assert!(pending.contains("【写入后验证参考】"));
        assert!(pending.contains("未收到验证申报") && pending.contains("不代表未验证"));
        ctx.change_verification = Some(crate::agent::change_verification::ChangeVerification {
            status: "verified".to_string(),
            evidence_refs: vec!["output_id: check-42".to_string()],
            waived_reason: None,
        });
        let closed = serde_json::to_string(&ctx.assemble_messages()).unwrap();
        assert!(closed.contains("已验证：output_id: check-42"));
        assert!(!closed.contains("未收到验证申报"));
    }

    /// 三档状态卡体积对比：构造典型中段任务状态，量化 off/minimal/full 的
    /// 每步尾部字节差（≈每步固定 miss token）。cargo test -- --nocapture 看输出。
    #[test]
    fn state_card_level_byte_comparison() {

        let mut ctx = SandwichContext::new("SYS".to_string(), "修复图片上传三路径落盘".to_string());
        ctx.active_tool = Some("local_file".to_string());
        ctx.plan_state.active_id = Some("plan-3".to_string());
        ctx.plan_state.active_title = Some("修复粘贴路径落盘".to_string());
        for i in 0..12 {
            ctx.record_side_effect(
                i + 1,
                "local_file".to_string(),
                format!("编辑文件 src/components/Comp{}.vue", i),
            );
        }
        for i in 0..4 {
            ctx.failed_attempts.push(crate::agent::context::types::FailedAttempt {
                step_id: 10 + i,
                tool: "local_file".to_string(),
                action: "edit".to_string(),
                params_fingerprint: format!("fp{}", i),
                error_summary: "目标文本未找到，oldText 精确匹配失败".to_string(),
                output_id: None,
            });
        }
        for i in 0..6 {
            ctx.todo_list.push(crate::agent::types::TodoItem {
                id: i + 1,
                status: if i < 3 { "done" } else { "pending" }.to_string(),
                description: format!("修复上传路径 {} 的落盘与徽标标记", i),
                evidence_output_id: None,
            });
        }
        ctx.review_contract = Some(crate::agent::review_contract::ReviewContract {
            scope_statement: "图片上传三路径落盘修复验收".to_string(),
            obligations: (0..3)
                .map(|i| crate::agent::review_contract::ReviewObligation {
                    verify_command: None,
                    verify_script: None,
                    verify_sha256: None,
                    closure_form: None,
                    id: format!("e2e_{}", i),
                    question: format!("路径 {} 的粘贴/拖拽落盘是否经真实验证？", i),
                    status: "open".to_string(),
                    evidence_refs: Vec::new(),
                    waived_reason: None,
                })
                .collect(),
        });
        ctx.memories.insert("k1".to_string(), "编辑器用 tauri invoke 落盘".to_string());
        ctx.progress_summary = "已定位三处上传入口，修复粘贴路径中".to_string();

        let default = serde_json::to_string(&ctx.assemble_messages()).unwrap();
        assert!(default.contains("【当前活动计划】") && default.contains("【当前任务面板 (Todo List)】"));
        assert!(default.contains("id=plan-3 | title=修复粘贴路径落盘"));
        assert!(!default.contains("复用相同 plan_id"));
        assert!(!default.contains("【历史失败记录】") && !default.contains("目标文本未找到"));
        let card_len = |level: StateCardLevel| -> usize {
            let mut c = ctx.clone();
            c.budget_config.state_card_level = level;
            c.assemble_messages()
                .iter()
                .find(|m| {
                    m.content
                        .as_str()
                        .map(|s| s.contains("【审查契约】"))
                        .unwrap_or(false)
                })
                .map(|m| m.content.as_str().unwrap().len())
                .unwrap_or(0)
        };

        let off = card_len(StateCardLevel::Off);
        let minimal = card_len(StateCardLevel::Minimal);
        let full = card_len(StateCardLevel::Full);
        eprintln!(
            "状态卡字节数: off={} minimal={} full={} (off→full 差 {}B ≈ {}tok/步)",
            off, minimal, full, full - off, (full - off) / 4
        );
        assert!(off < minimal && minimal < full, "档位体积应递增");
        // Off 档仍需保留未闭合契约（否则 finish 死锁）
        assert!(off > 0, "有待闭合义务时 Off 档不能是零字节");
    }
}


#[cfg(test)]
mod historical_error_feedback_tests {
    use super::*;

    #[test]
    fn historical_tool_receipt_keeps_observed_exit_and_bounded_original_excerpt() {
        let msg = ChatMessage { role: "user".into(), content: json!(format!(
            "【执行输出 (v2)】\noutput_id: failed-build\n⚠️ [退出码非零] (exit_code: 1, 耗时: 20ms)\n$ mvn compile\n--- STDOUT ---\n{}\n--- STDERR ---\ncannot find symbol SomeClass",
            "编译过程\n".repeat(2000)
        )) };
        let receipt = dehydrate_historical_turn(&msg);
        let text = receipt.content.as_str().unwrap();
        assert!(text.contains("exit_code: 1"));
        assert!(text.contains("$ mvn compile"));
        assert!(text.contains("cannot find symbol SomeClass"));
        assert!(text.contains("节选"));
        assert!(text.contains("output_id: failed-build"));
        assert!(text.chars().count() < 1600);
        assert_eq!(dehydrate_historical_turn(&receipt).content, receipt.content);
    }

    #[test]
    fn historical_receipt_uses_wrapper_identity_and_leaves_ordinary_references_alone() {
        let ordinary = ChatMessage { role: "user".into(), content: json!(format!(
            "这是用户要求和文档示例\noutput_id: example\n{}", "请保留正文\n".repeat(200)
        )) };
        assert_eq!(dehydrate_historical_turn(&ordinary), ordinary);
        let output = ChatMessage { role: "user".into(), content: json!(format!(
            "【执行输出】\noutput_id: actual\n{}\noutput_id: nested-reference", "原文\n".repeat(300)
        )) };
        let receipt = dehydrate_historical_turn(&output);
        let text = receipt.content.as_str().unwrap();
        assert!(text.contains("\noutput_id: actual\n"));
        assert!(text.contains("output_id=actual"));
        assert!(!text.contains("output_id=nested-reference"));
    }

    #[test]
    fn blank_second_line_does_not_erase_historical_error_reason() {
        let raw = format!("【❌ 格式或执行错误】\n\n【执行失败】义务 unit 验证失败\n验证命令: mvn test\nNo tests matching pattern\n{}\n请根据上述错误反思原因并调整策略，严格输出 JSON", "详情\n".repeat(60));
        let msg = ChatMessage { role: "user".into(), content: json!(raw) };
        let dehydrated = dehydrate_historical_turn(&msg);
        let text = dehydrated.content.as_str().unwrap();
        assert!(text.contains("处理状态未确认"));
        assert!(text.contains("义务 unit") && text.contains("mvn test") && text.contains("No tests matching pattern"));
        assert!(!text.contains("后续步骤已处理"));
        assert!(!text.contains("请根据上述错误反思"));
    }

    #[test]
    fn long_error_keeps_head_and_tail_with_explicit_omission() {
        let raw = format!("【❌ 格式或执行错误】\nHEAD_冻结验证未通过\n{}\nTAIL_真实异常", "中间堆栈\n".repeat(1000));
        let msg = ChatMessage { role: "user".into(), content: json!(raw) };
        let dehydrated = dehydrate_historical_turn(&msg);
        let text = dehydrated.content.as_str().unwrap();
        assert!(text.contains("HEAD_冻结验证未通过"));
        assert!(text.contains("TAIL_真实异常"));
        assert!(text.contains("已省略中间内容"));
        assert!(text.chars().count() < 1300);
        assert_eq!(dehydrate_historical_turn(&dehydrated).content, dehydrated.content);
    }

    #[test]
    fn host_notifications_and_daily_assembly_are_not_rewritten() {
        let mut ctx = SandwichContext::new("sys".into(), "goal".into());
        ctx.add_host_feedback("【✅ Scope 边界扩展已放行】src/test.rs");
        let msg = ctx.turns_history[0].clone();
        assert_eq!(dehydrate_historical_turn(&msg).content, msg.content);
        let before = serde_json::to_string(&ctx.turns_history).unwrap();
        ctx.assemble_messages();
        ctx.assemble_messages();
        assert_eq!(serde_json::to_string(&ctx.turns_history).unwrap(), before);
        assert!(!msg.content.as_str().unwrap().contains("格式或执行错误"));
    }

    #[test]
    fn host_feedback_stays_bounded_without_claiming_json_error() {
        let mut ctx = SandwichContext::new("sys".into(), "goal".into());
        ctx.add_host_feedback(&format!("HEAD_验证输出\n{}\nTAIL_错误原因", "诊断".repeat(5000)));
        let text = ctx.turns_history[0].content.as_str().unwrap();
        assert!(text.contains("HEAD_验证输出") && text.contains("TAIL_错误原因"));
        assert!(text.contains("已截断中间"));
        assert!(text.chars().count() < 7200);
        assert!(!text.contains("纯 JSON"));
    }
}
