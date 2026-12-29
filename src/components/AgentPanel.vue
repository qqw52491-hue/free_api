<template>
    <section class="manus-agent-shell" :style="{ '--agent-body': readingSize(readingMode) + 'px' }">
        <header ref="headerElement" class="manus-chat-header" @keydown.esc="closeHeaderMenu">
            <div class="model-spec-info-row" data-testid="agent-model-routing-trigger"
                :title="`推理 · ${activeProModelName}\n执行 · ${activeFlashModelName}\n档位 · ${activeReasoningProfileLabel}`">
                <span class="spec-tag pro-tag">推理 · {{ activeProModelName }}</span>
                <span class="spec-tag flash-tag">执行 · {{ activeFlashModelName }}</span>
                <span class="spec-tag policy-tag" data-testid="active-reasoning-policy">档位 · {{ activeReasoningProfileLabel }}</span>
            </div>
            <button class="stats-toggle" type="button" aria-label="模型与运行指标" title="模型与运行指标"
                :aria-expanded="headerMenu === 'stats'" @click="toggleHeaderMenu('stats', $event)">
                <svg width="16" height="16" viewBox="0 0 20 20" stroke="currentColor" fill="none" stroke-width="1.6" aria-hidden="true"><path d="M2 10h4l3-7 3 14 3-7h3"/></svg>
                <span>{{ telemetry?.elapsedLabel || '00:00' }}</span>
                <span class="quick-cache" v-if="telemetry?.cacheHitRate != null">缓存 {{ telemetry.cacheHitRate.toFixed(0) }}%</span>
                <svg width="12" height="12" viewBox="0 0 12 12" stroke="currentColor" fill="none" aria-hidden="true"><path d="m2 4 4 4 4-4"/></svg>
            </button>
            <div class="header-actions" @click="headerMenu = null">
                <span class="session-status" :class="`state-${session.runState.value}`"><i></i>{{ session.stateMeta.value.category }}</span>
                <button v-if="session.isRunning.value || session.stopRequested.value" class="icon-control stop" type="button" :disabled="session.stopRequested.value" :title="session.stopRequested.value ? '正在停止，请等待当前任务结束' : '停止执行'" @click="session.requestStop()"><span>■</span></button>
                <button class="icon-control" type="button" :disabled="session.isRunning.value || session.stopRequested.value" title="新建对话" @click="emit('new-session')">
                    <svg width="15" height="15" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2"><path d="M12 5v14M5 12h14" /></svg>
                </button>
                <!-- 👥 多 Agent 协同快捷入口 (存在 Worker 时亮起) -->
                <button
                    v-if="session.teamState.value && session.teamState.value.workers && session.teamState.value.workers.length > 0"
                    class="icon-control team-toggle-btn"
                    :class="{ active: !inspectorCollapsed && inspectorRef?.activeTab === 'team' }"
                    type="button"
                    :title="`查看协作 Worker (${session.teamState.value.workers.length} 个) · 点击在右侧面板打开`"
                    @click="handleOpenTeamDeck()"
                >
                    <svg width="15" height="15" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2">
                        <path d="M17 21v-2a4 4 0 0 0-4-4H5a4 4 0 0 0-4 4v2"></path>
                        <circle cx="9" cy="7" r="4"></circle>
                        <path d="M23 21v-2a4 4 0 0 0-3-3.87"></path>
                        <path d="M16 3.13a4 4 0 0 1 0 7.75"></path>
                    </svg>
                    <span class="team-badge-num">{{ session.teamState.value.workers.length }}</span>
                </button>
                <button
                    class="icon-control preview-toggle-btn"
                    :class="{ active: !inspectorCollapsed }"
                    type="button"
                    :title="inspectorCollapsed ? '展开执行侧栏' : '收起执行侧栏 (全屏对话)'"
                    @click="toggleInspectorCollapse"
                >
                    <svg width="15" height="15" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2"><rect x="3" y="3" width="18" height="18" rx="2"/><path d="M15 3v18"/></svg>
                </button>
                <button class="icon-control" type="button" title="设置" @click="openSettings">
                    <svg width="15" height="15" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2"><circle cx="12" cy="12" r="3"/><path d="M19.4 15a1.65 1.65 0 0 0 .33 1.82l.06.06a2 2 0 0 1-2.83 2.83l-.06-.06a1.65 1.65 0 0 0-1.82-.33 1.65 1.65 0 0 0-1 1.51V21a2 2 0 0 1-4 0v-.09a1.65 1.65 0 0 0-1-1.51 1.65 1.65 0 0 0-1.82.33l-.06.06a2 2 0 0 1-2.83-2.83l.06-.06A1.65 1.65 0 0 0 4.6 15a1.65 1.65 0 0 0-1.51-1H3a2 2 0 0 1 0-4h.09A1.65 1.65 0 0 0 4.6 9a1.65 1.65 0 0 0-.33-1.82l-.06-.06a2 2 0 1 1 2.83-2.83l.06.06A1.65 1.65 0 0 0 9 4.6a1.65 1.65 0 0 0 1-1.51V3a2 2 0 0 1 4 0v.09a1.65 1.65 0 0 0 1 1.51 1.65 1.65 0 0 0 1.82-.33l.06-.06a2 2 0 0 1 2.83 2.83l-.06.06A1.65 1.65 0 0 0 19.4 9c.14.37.5.62.9.62H21a2 2 0 0 1 0 4h-.7c-.4 0-.76.25-.9.62Z" /></svg>
                </button>
                <button class="icon-control" type="button" title="更多操作" :aria-expanded="headerMenu === 'actions'"
                    @click.stop="toggleHeaderMenu('actions', $event)">
                    <svg width="18" height="18" viewBox="0 0 20 20" fill="currentColor" aria-hidden="true"><circle cx="4" cy="10" r="1.6"/><circle cx="10" cy="10" r="1.6"/><circle cx="16" cy="10" r="1.6"/></svg>
                </button>
            </div>
            <div v-if="headerMenu === 'actions'" class="header-popover action-list" @click="headerMenu = null">
                <button
                    class="menu-action"
                    :class="{ 'is-forking': forking }"
                    type="button"
                    :disabled="session.isRunning.value || session.stopRequested.value || panelId.startsWith('draft-') || forking"
                    title="分叉当前会话（完整克隆当前对话全部历史与状态为新会话）"
                    data-testid="fork-current-session"
                    @click="handleFork()"
                >
                    <svg width="15" height="15" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round">
                        <circle cx="6" cy="6" r="2.5" />
                        <circle cx="18" cy="6" r="2.5" />
                        <circle cx="6" cy="18" r="2.5" />
                        <path d="M6 8.5v7" />
                        <path d="M18 8.5c0 4-4 4-8.5 5.5" />
                    </svg>
                    <span>分叉当前会话</span>
                </button>
                <button
                    class="menu-action"
                    type="button"
                    :disabled="session.isRunning.value"
                    data-testid="run-readonly-regression"
                    title="运行约 30 分钟的只读 Agent 回归评测，并自动生成本地报告"
                    @click="session.runReadOnlyRegression()"
                >
                    <svg width="15" height="15" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2"><path d="M9 3h6"/><path d="M10 3v5.5l-4.7 7.8A3.2 3.2 0 0 0 8 21h8a3.2 3.2 0 0 0 2.7-4.7L14 8.5V3"/><path d="M8.5 16h7"/></svg>
                    <span>只读回归评测 · 约 30 分钟</span>
                </button>
                <button
                    class="menu-action"
                    type="button"
                    title="查看当前会话完整系统提示词与上下文流水 (Prompt & Context Debugger)"
                    @click="openPromptContextInspector"
                >
                    <svg width="15" height="15" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2"><path d="M14 2H6a2 2 0 0 0-2 2v16a2 2 0 0 0 2 2h12a2 2 0 0 0 2-2V8z"/><polyline points="14 2 14 8 20 8"/><line x1="16" y1="13" x2="8" y2="13"/><line x1="16" y1="17" x2="8" y2="17"/><polyline points="10 9 9 9 8 9"/></svg>
                    <span>查看上下文</span>
                </button>
                <button
                    class="menu-action"
                    :class="{ active: session.logContext.value }"
                    type="button"
                    :title="session.logContext.value ? '调试模式已开启 (记录并展示完整上下文)' : '开启调试模式 (记录并展示完整上下文)'"
                    @click="session.logContext.value = !session.logContext.value"
                >
                    <svg width="15" height="15" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2"><path d="m8 2 1.88 1.88"/><path d="M14.12 3.88 16 2"/><path d="M9 7.13v-1a3.003 3.003 0 1 1 6 0v1"/><path d="M12 20c-3.3 0-6-2.7-6-6v-3a4 4 0 0 1 4-4h4a4 4 0 0 1 4 4v3c0 3.3-2.7 6-6 6"/><path d="M12 20v-9"/><path d="M6.53 9C4.6 8.8 3 7.1 3 5"/><path d="M6 13H2"/><path d="M3 21c0-2.1 1.7-3.9 3.8-4"/><path d="M20.97 5c0 2.1-1.6 3.8-3.5 4"/><path d="M22 13h-4"/><path d="M17.2 17c2.1.1 3.8 1.9 3.8 4"/></svg>
                    <span>记录调试上下文 {{ session.logContext.value ? "✓" : "" }}</span>
                </button>
            </div>
            <div v-else-if="headerMenu === 'stats'" class="header-popover header-telemetry-bar" aria-label="模型与运行指标">
                <div class="model-summary">
                    <strong>推理 · {{ activeProModelName }}</strong>
                    <strong>执行 · {{ activeFlashModelName }}</strong>
                    <span>{{ activeReasoningProfileLabel }}</span>
                </div>
                <span class="telemetry-node" title="任务总运行耗时">
                    <span v-if="session.isRunning.value" class="dot-running"></span>
                    <svg v-else class="t-svg" viewBox="0 0 24 24"><circle cx="12" cy="12" r="9"/><polyline points="12 7 12 12 15 15"/></svg>
                    <span class="t-label">耗时</span>
                    <span class="t-val">{{ telemetry?.elapsedLabel || '00:00' }}</span>
                </span>
                <span class="telemetry-node" title="模型实时生成速率 (tok/s)">
                    <svg class="t-svg" viewBox="0 0 24 24"><polygon points="13 2 3 14 12 14 11 22 21 10 12 10 13 2"/></svg>
                    <span class="t-label">速率</span>
                    <span class="t-val">{{ (telemetry?.tokensPerSecond && telemetry.tokensPerSecond > 0) ? `${telemetry.tokensPerSecond.toFixed(1)} tok/s` : '--' }}</span>
                </span>
                <span class="telemetry-node" title="首字到达延迟 (TTFT)">
                    <svg class="t-svg" viewBox="0 0 24 24"><polyline points="22 12 18 12 15 21 9 3 6 12 2 12"/></svg>
                    <span class="t-label">首字</span>
                    <span class="t-val">{{ (telemetry?.lastTtftMs && telemetry.lastTtftMs > 0) ? `${telemetry.lastTtftMs}ms` : '--' }}</span>
                </span>
                <span class="telemetry-node" title="前缀缓存命中率">
                    <svg class="t-svg" viewBox="0 0 24 24"><ellipse cx="12" cy="5" rx="9" ry="3"/><path d="M21 12c0 1.66-4 3-9 3s-9-1.34-9-3"/><path d="M3 5v14c0 1.66 4 3 9 3s9-1.34 9-3V5"/></svg>
                    <span class="t-label">缓存</span>
                    <span class="t-val">{{ (telemetry?.cacheHitRate !== undefined) ? `${telemetry.cacheHitRate.toFixed(1)}%` : '--%' }}</span>
                </span>
                <span class="telemetry-node" title="当前上下文占用 / 窗口上限">
                    <svg class="t-svg" viewBox="0 0 24 24"><polygon points="12 2 2 7 12 12 22 7 12 2"/><polyline points="2 17 12 22 22 17"/><polyline points="2 12 12 17 22 12"/></svg>
                    <span class="t-label">上下文</span>
                    <span class="t-val">{{ (telemetry?.totalTokens && telemetry.totalTokens > 0) ? `${formatTokens(telemetry.totalTokens)}/${(telemetry?.contextWindow && telemetry.contextWindow > 0) ? formatTokens(telemetry.contextWindow) : '-'}` : '-/-' }}</span>
                    <span v-if="telemetry?.totalTokens && telemetry.contextWindow > 0" class="t-tag" :class="headerContextLevelClass">({{ (telemetry?.contextUsagePercent ?? 0).toFixed(0) }}%)</span>
                </span>
                <span class="telemetry-node" title="工具执行耗时">
                    <svg class="t-svg" viewBox="0 0 24 24"><path d="M14.7 6.3a1 1 0 0 0 0 1.4l1.6 1.6a1 1 0 0 0 1.4 0l3.77-3.77a6 6 0 0 1-7.94 7.94l-6.91 6.91a2.12 2.12 0 0 1-3-3l6.91-6.91a6 6 0 0 1 7.94-7.94l-3.76 3.76z"/></svg>
                    <span class="t-label">工具</span>
                    <span class="t-val">{{ (telemetry?.lastToolDurationMs !== undefined && telemetry.lastToolDurationMs >= 0) ? formatMs(telemetry.lastToolDurationMs) : '--' }}</span>
                </span>
                <span
                    class="telemetry-node"
                    :title="`会话总体轮次：当前第 ${currentTurnIndex || 1} 回合 (总计开启 ${totalTurnsCount || 1} 轮任务)`"
                >
                    <svg class="t-svg" viewBox="0 0 24 24"><path d="M21 15a2 2 0 0 1-2 2H7l-4 4V5a2 2 0 0 1 2-2h14a2 2 0 0 1 2 2z"/></svg>
                    <span class="t-val">{{ session.isRunning.value ? `第 ${currentTurnIndex || 1}/${totalTurnsCount || 1} 轮` : `共 ${totalTurnsCount || 1} 回合` }}</span>
                </span>
                <span
                    class="telemetry-node"
                    :title="`会话总体进度：累计执行 ${totalAllStepsCount || telemetry?.stepCount || 0} 个步骤，跨越 ${totalAllStagesCount || 1} 个大阶段`"
                >
                    <svg class="t-svg" viewBox="0 0 24 24"><polyline points="23 4 23 10 17 10"/><path d="M20.49 15a9 9 0 1 1-2.12-9.36L23 10"/></svg>
                    <span class="t-val">{{ session.isRunning.value ? `第 ${telemetry?.stepCount || 1} 步 · 累${totalAllStepsCount || telemetry?.stepCount || 0}` : `累计 ${totalAllStepsCount || telemetry?.stepCount || 0} 步` }}</span>
                </span>
            </div>
        </header>

        <div
            ref="gridElement"
            class="manus-agent-grid"
            :class="{ 'is-resizing': isResizing, 'is-collapsed': inspectorCollapsed, 'is-overlay': layout.overlay, 'is-maximized': inspectorMaximized && !inspectorCollapsed }"
            :style="{ gridTemplateColumns: inspectorCollapsed || layout.overlay ? 'minmax(0, 1fr) 0px 0px' : inspectorMaximized ? '0px 0px minmax(0, 1fr)' : `minmax(0, 1fr) 6px ${layout.width}px` }"
        >
            <main class="chat-column">
                <!-- 💬 全宽主对话流 (无左侧狭窄侧栏挤压) -->
                <div class="chat-stream-column">
                    <AgentChatStream
                        :view-active="viewActive"
                        :session-id="session.activeSessionId.value"
                        :current-goal="session.currentGoal.value"
                        :legacy-messages="session.legacyConversationMessages.value"
                        :history-turns="session.historyTurns.value"
                        :active-run-id="session.activeRunId.value"
                        :live-run-id="session.liveStepsRunId.value"
                        :steps="session.steps.value"
                        :selected-step-id="session.selectedStepId.value"
                        :selected-subpart="selectedSubpart"
                        :selected-narrative="selectedNarrativeId"
                        :thought="session.thought.value"
                        :is-thinking="session.isThinking.value"
                        :human-interventions="session.timelineInterventions.value"
                        :state-description="session.statusDescription.value"
                        :run-state="session.runState.value"
                        :is-running="session.isRunning.value"
                        :completion-message="session.completionMessage.value"
                        :completion-pending="session.completionPending.value"
                        :delivery-facts="session.deliveryFacts.value"
                        :final-summary="session.finalSummary.value"
                        :final-artifacts="session.finalArtifacts.value"
                        :has-error="session.hasError.value"
                        :human-form="session.humanForm.value"
                        :human-wait-key="session.humanWaitKey.value"
                        :pause-reason="session.pauseReason.value"
                        :is-waiting-for-human="session.isWaitingForHuman.value"
                        :is-sending-human="session.isSendingHuman.value"
                        :team-state="session.teamState.value"
                        :child-task-snapshots="session.childTaskSnapshots.value"
                        :review-progress="session.reviewProgress.value"
                        :live-shell-output="session.liveShellOutput.value"
                        @select-step="handleStepSelect"
                        @select-step-thought="handleStepThought"
                        @select-human="handleHumanSelect"
                        @select-active-thought="handleActiveThoughtSelect"
                        @submit-human="(answer, waitKey) => session.answerHuman(answer, undefined, waitKey)"
                        @open-preview="handleOpenPreview"
                        @open-team-deck="handleOpenTeamDeck"
                        @inspect-worker="handleInspectWorker"
                        @inspect-conversation="inspectConversation"
                        @open-diff="handleOpenDiff"
                        @fork="handleFork"
                    />
                </div>
                <AgentComposer
                    ref="composerRef"
                    :draft="composerDraft"
                    :session-id="panelId"
                    :is-running="composerBusy"
                    :message-run-id="session.messageRunId.value"
                    :is-waiting-for-human="session.isWaitingForHuman.value"
                    :human-wait-key="session.humanWaitKey.value"
                    :is-sending="session.isSendingHuman.value"
                    :stop-requested="session.stopRequested.value"
                    :can-start="session.canStart.value"
                    :can-resume-task="session.canResumeTask.value"
                    :task-workflow-snapshot="session.taskWorkflowSnapshot.value"
                    :saving-review-change="savingReviewChange"
                    :pauseReason="session.pauseReason.value"
                    :humanForm="session.humanForm.value"
                    :all-models="allModels"
                    :model-routing="session.sessionModelRouting.value"
                    :telemetry="session.sessionTelemetry.value"
                    :total-turns="totalTurnsCount"
                    :current-turn="currentTurnIndex"
                    :total-stages="totalAllStagesCount"
                    :total-steps="totalAllStepsCount"
                    :queued-goals="session.queuedGoals.value"
                    :auto-pilot="session.autoPilot.value"
                    :plan-mode="session.planMode.value"
                    @update:draft="composerDraft = $event"
                    @update:model-routing="session.updateModelRouting"
                    @update:auto-pilot="session.setAutoPilot($event)"
                    @update:plan-mode="session.setPlanMode($event)"
                    @open-settings="openSettings"
                    @open-roles="emit('open-roles')"
                    @refresh-models="emit('refresh-models')"
                    @attach-files="handleAttachFiles"
                    @inspect-conversation="inspectConversation"
                    @submit="submitComposer"
                    @cancel-queue="session.removeQueuedGoal"
                    @stop="session.requestStop"
                    @disable-saved-stage-review="confirmSavedReviewChange('disable_saved_stage_review')"
                    @take-over-saved-final-review="confirmSavedReviewChange('take_over_saved_final_review')"
                >
                    <template #deck>
                        <AgentDelegatedTasks :session-id="session.activeSessionId.value" :active="session.isRunning.value" :all-models="allModels" @inspect-worker="handleInspectWorker" />
                        <AgentProgressDeck
                            :steps="activeDeckSteps"
                            :is-running="session.isRunning.value"
                            :is-thinking="session.isThinking.value"
                            :thought="session.thought.value"
                            :action-phase-text="session.actionPhaseText.value"
                            :token-usage="session.tokenUsage.value"
                            :active-step-number="session.activeStepNumber.value"
                            :session-title="deckSessionTitle"
                            :summary="deckSummary"
                            :plan-gate="session.planGate.value"
                            @select-step="handleStepSelect($event.id)"
                            @open-diff="handleOpenDiff"
                        />
                    </template>
                </AgentComposer>
            </main>

            <!-- 可拖拽调节宽度的分割条 (侧栏打开时展示) -->
            <div
                class="grid-resizer"
                :class="{ dragging: isResizing, 'is-hidden': inspectorCollapsed }"
                role="separator" aria-orientation="vertical" aria-label="执行侧栏宽度"
                :tabindex="inspectorCollapsed || layout.overlay ? -1 : 0"
                :aria-valuemin="layout.min" :aria-valuemax="layout.max" :aria-valuenow="layout.width"
                title="拖动或按左右键调节宽度，双击切换宽屏，按 Home 恢复自动宽度"
                @keydown.left.prevent="nudgeWidth(24)" @keydown.right.prevent="nudgeWidth(-24)"
                @keydown.home.prevent="resetWidth"
                @mousedown="startResize"
                @dblclick="toggleInspectorWide"
            ></div>

            <div class="inspector-wrapper" :inert="inspectorCollapsed" :class="{ 'is-hidden': inspectorCollapsed }">
                <AgentInspector
                    ref="inspectorRef"
                    :session-id="session.activeSessionId.value"
                    :child-tasks="session.childTaskSnapshots.value"
                    :main-run-id="session.liveStepsRunId.value || session.activeRunId.value"
                    :collapsed="inspectorCollapsed || !viewActive"
                    :maximized="inspectorMaximized"
                    @toggle-maximize="inspectorMaximized = !inspectorMaximized"
                    :load-worker-trace="session.loadWorkerTrace"
                    @open-preview="handleOpenPreview"
                    :run-state="session.runState.value"
                    :state-meta="session.stateMeta.value"
                    :status-description="session.statusDescription.value"
                    :elapsed-label="session.elapsedLabel.value"
                    :token-usage="session.tokenUsage.value"
                    :completed-tool-count="session.completedToolCount.value"
                    :failed-tool-count="session.failedToolCount.value"
                    :selected-step="session.selectedStep.value"
                    :team-step="teamStep"
                    @clear-team-step="teamStepId = null"
                    :steps="session.steps.value"
                    :selected-subpart="selectedSubpart"
                    :selected-human="selectedHuman"
                    :selected-active-thought="selectedActiveThought"
                    :active-thought-text="session.thought.value"
                    :resources="session.resources.value"
                    :is-resources-loading="session.isResourcesLoading.value"
                    :resource-load-error="session.resourceLoadError.value"
                    :final-summary="session.finalSummary.value"
                    :final-artifacts="session.finalArtifacts.value"
                    :active-preview-content="activePreviewContent"
                    :latest-context="session.latestContext.value"
                    :current-goal="session.currentGoal.value"
                    :log-context="session.logContext.value"
                    :llm-parse-errors="session.llmParseErrors.value"
                    :team-state="session.teamState.value"
                    @refresh-resources="session.refreshResources"
                    @reference-conversation="referenceConversation"
                    @preview-resource="session.openResourcePreview"
                    @agent-submit="handleInspectorAgentSubmit"
                    @select-step="session.selectedStepId.value = $event || null"
                    @open-diff="handleOpenDiff"
                    @close="inspectorCollapsed = true"
                />
            </div>
        </div>

        <AgentRecordPreview
            :resource="session.selectedResource.value"
            :page="session.recordPage.value"
            :loading="session.isRecordsLoading.value"
            :error="session.recordLoadError.value"
            @close="session.closeResourcePreview"
            @previous="session.loadPreviousRecordPage"
            @next="session.loadNextRecordPage"
        />
        <AgentSettingsDrawer
            :open="settingsOpen"
            v-model:reading-mode="readingMode"
            @reset-width="resetWidth"
            :session-id="session.activeSessionId.value"
            :project-id="projectId"
            :log-context="session.logContext.value"
            :retry-attempts="session.retryAttempts.value"
            :is-running="session.isRunning.value"
            @close="settingsOpen = false"
            @moved="handleMoved"
            @update:log-context="session.logContext.value = $event"
            @update:retry-attempts="session.retryAttempts.value = $event"
            @open-plugins="openPluginManager"
        />
    </section>
</template>

<script setup lang="ts">
import { computed, nextTick, onBeforeUnmount, provide, ref, watch } from "vue";
import { onClickOutside, useElementSize, useStorage } from "@vueuse/core";
import { inspectorLayout, readingSize } from "./agent/workbenchLayout";
import { invoke } from "@tauri-apps/api/core";
import { ask } from "@tauri-apps/plugin-dialog";
import AgentChatStream from "./agent/AgentChatStream.vue";
import AgentComposer from "./agent/AgentComposer.vue";
import AgentDelegatedTasks from "./agent/AgentDelegatedTasks.vue";
import AgentProgressDeck from "./agent/AgentProgressDeck.vue";
import AgentInspector from "./agent/AgentInspector.vue";
import AgentRecordPreview from "./agent/AgentRecordPreview.vue";
import AgentSettingsDrawer from "./agent/AgentSettingsDrawer.vue";
import type { AgentModelOption, FileDiffPayload, AgentWorkerItem } from "./agent/types";
import { formatMs, formatTokens } from "./agent/formatUtils";
import { useAgentSession } from "../composables/useAgentSession";
import { stopReviewKey } from "./agent/reviewCancellation";
import type { ConversationReference } from "./agent/conversationReferences";
import { executionModelLabelKey, resolveExecutionModelLabel } from "./agent/executionModelDisplay";

const props = withDefaults(defineProps<{
    panelId: string;
    allModels: AgentModelOption[];
    projectId?: string;
    initialDraft?: string;
    viewActive?: boolean;
    paneFocused?: boolean;
    splitActive?: boolean;
}>(), { viewActive: true, paneFocused: true, splitActive: false });
const emit = defineEmits<{
    "new-session": [];
    "open-plugins": [];
    "open-roles": [];
    "refresh-models": [];
    "update:running": [running: boolean];
    "update:title": [title: string];
    "moved": [sessionId: string, projectId: string];
    "promoted": [oldId: string, newId: string, title: string, projectId?: string];
    "forked": [payload: { sessionId: string; title: string; promptSeed?: string | null }];
    "show-toast": [text: string, type?: "success" | "info" | "warning"];
}>();
const composerRef = ref<InstanceType<typeof AgentComposer> | null>(null);
const settingsOpen = ref(false);
const teamStepId = ref<string | null>(null);
const teamStep = computed(() => teamStepId.value ? session.allSteps.value.find(step => step.id === teamStepId.value) ?? null : null);
const selectedSubpart = ref<"thought" | "tool" | null>(null);
const selectedHumanEventId = ref<string | null>(null);
const selectedActiveThought = ref(false);
const session = useAgentSession(props.panelId, {
    projectId: () => props.projectId,
    onPromote: (oldId, newId, title, projectId) => {
        emit("promoted", oldId, newId, title, projectId);
    },
});
provide(stopReviewKey, session.stopReview);
const executionModelCatalog = computed(() => new Map(props.allModels.map(model => [model.id, model])));
provide(executionModelLabelKey, (...values) => resolveExecutionModelLabel(executionModelCatalog.value, ...values));

const savingReviewChange = ref(false);
async function confirmSavedReviewChange(action: "take_over_saved_final_review" | "disable_saved_stage_review") {
    const checkpoint = session.taskWorkflowSnapshot.value;
    if (!checkpoint || savingReviewChange.value) return;
    savingReviewChange.value = true;
    const takeOver = action === "take_over_saved_final_review";
    try {
        const accepted = await ask(takeOver
            ? "本任务改由你最终验收。已有审查发现和验证要求仍然有效，交付会注明 AI 终审未完成。"
            : "续跑原任务后不再派发新的阶段审查。已有审查发现仍然有效，方案审查、终审和验证按原设置执行。", {
            title: takeOver ? "转人工验收" : "关闭本任务阶段审查",
            kind: "warning",
            okLabel: takeOver ? "确认接管" : "确认关闭",
            cancelLabel: "取消",
        });
        if (accepted) {
            await session.changeSavedReview(checkpoint, action);
            if (!takeOver) emit("show-toast", "已关闭本任务后续阶段审查。可续跑原任务。", "success");
        }
    } catch (error) {
        emit("show-toast", String(error), "warning");
    } finally {
        savingReviewChange.value = false;
    }
}

const headerElement = ref<HTMLElement | null>(null);
const headerMenu = ref<"stats" | "actions" | null>(null);
let menuTrigger: HTMLElement | null = null;
function toggleHeaderMenu(menu: "stats" | "actions", event: MouseEvent) {
    menuTrigger = event.currentTarget as HTMLElement;
    headerMenu.value = headerMenu.value === menu ? null : menu;
}
function closeHeaderMenu() {
    if (!headerMenu.value) return;
    headerMenu.value = null;
    menuTrigger?.focus();
}
onClickOutside(headerElement, () => { headerMenu.value = null; });
watch(() => props.viewActive, () => { headerMenu.value = null; });

const telemetry = computed(() => session.sessionTelemetry.value);
const headerContextLevelClass = computed(() => {
    const pct = telemetry.value?.contextUsagePercent ?? 0;
    if (pct >= 85) return "badge-danger";
    if (pct >= 65) return "badge-warn";
    return "badge-safe";
});

function handleMoved(id: string, project: string) {
    settingsOpen.value = false;
    session.taskWorkflowSnapshot.value = null;
    emit("moved", id, project);
}

async function openSettings() {
    try {
        // 目录授权需要持久会话 ID，不触发模型请求。
        await session.ensureSession();
        settingsOpen.value = true;
    } catch (error) {
        emit("show-toast", `打开当前对话设置失败：${String(error)}`, "warning");
    }
}

// 分叉落地：把分叉点消息正文预填进输入框，用户可改写后再开跑
watch(() => props.initialDraft, (v) => {
    if (v) session.goalInput.value = v;
}, { immediate: true });


watch(session.sessionTitle, (newTitle) => {
    if (newTitle && newTitle.trim()) {
        emit("update:title", newTitle.trim());
    }
});

watch(session.finalSummary, (summary) => {
    if (summary && summary.trim()) {
        const firstLine = summary.split("\n")[0].replace(/^[#\s\-*`>]+/, "").trim();
        if (firstLine && firstLine.length >= 3 && firstLine.length <= 25) {
            emit("update:title", firstLine);
        }
    }
});

watch(session.isRunning, (val) => {
    emit("update:running", val);
}, { immediate: true });
const selectedNarrativeId = computed(() => selectedActiveThought.value ? "active-thought" : selectedHumanEventId.value);
// 时间线人工应答条目的 id 形如 live-human-{ts}-{idx}（AgentChatStream 生成），
// 本表按 human-{ts}-{idx} 索引——先剥掉 live- 前缀再比对，否则点击永远落空。
const selectedHuman = computed(() => {
    const wanted = (selectedHumanEventId.value || "").replace(/^live-human-/, "human-");
    return session.humanInterventions.value.find((item, index) => `human-${item.timestamp}-${index}` === wanted) || null;
});

const activeDeckSteps = computed(() => {
    if (session.steps.value.length > 0) return session.steps.value;
    const turns = session.historyTurns.value;
    if (turns && turns.length > 0) {
        return turns[turns.length - 1].steps || [];
    }
    return [];
});

const deckSessionTitle = computed(() => {
    return session.sessionTitle.value || session.currentGoal.value || "";
});

const deckSummary = computed(() => {
    if (session.finalSummary.value) return session.finalSummary.value;
    const turns = session.historyTurns.value;
    if (turns && turns.length > 0) {
        return turns[turns.length - 1].summary || turns[turns.length - 1].goal || "";
    }
    return "";
});

// 🌟 会话总体统计数据：一共多少轮 / 一共多少回合 / 累计阶段与步骤
const totalTurnsCount = computed(() => {
    const historyCount = session.historyTurns.value?.length || 0;
    const hasCurrentActive = session.isRunning.value || session.steps.value.length > 0 || Boolean(session.currentGoal.value);
    return Math.max(1, historyCount + (hasCurrentActive ? 1 : 0));
});

const currentTurnIndex = computed(() => {
    const historyCount = session.historyTurns.value?.length || 0;
    const hasCurrentActive = session.isRunning.value || session.steps.value.length > 0 || Boolean(session.currentGoal.value);
    if (hasCurrentActive) {
        return historyCount + 1;
    }
    return Math.max(1, historyCount);
});

const totalAllStepsCount = computed(() => {
    const historySteps = (session.historyTurns.value || []).reduce((acc, t) => acc + (t.steps?.length || 0), 0);
    return historySteps + (session.steps.value?.length || 0);
});

const totalAllStagesCount = computed(() => {
    let stageCount = 0;
    for (const turn of session.historyTurns.value || []) {
        const seenPlans = new Set<string>();
        for (const s of turn.steps || []) {
            const key = s.planId || s.planTitle || "default-plan";
            seenPlans.add(key);
        }
        stageCount += seenPlans.size;
    }
    const currentSeenPlans = new Set<string>();
    for (const s of session.steps.value || []) {
        const key = s.planId || s.planTitle || "default-plan";
        currentSeenPlans.add(key);
    }
    stageCount += currentSeenPlans.size;
    return Math.max(1, stageCount);
});

async function handleAttachFiles(filePaths: string[]) {
    if (props.projectId) {
        for (const p of filePaths) {
            try {
                await invoke("add_agent_project_resource", {
                    projectId: props.projectId,
                    path: p,
                });
            } catch (err) {
                console.error("注册项目受管资源失败:", err);
            }
        }
    }
}

const activeProModelName = computed(() => {
    const id = session.modelRouting.value.pro;
    const model = props.allModels.find((item) => item.id === id);
    return model?.display_name || model?.name || (id ? "所选模型不可用" : "未配置");
});
const activeFlashModelName = computed(() => {
    const id = session.modelRouting.value.flash;
    const model = props.allModels.find((item) => item.id === id);
    return model?.display_name || model?.name || (id ? "所选模型不可用" : "未配置");
});
const hasStartModels = computed(() =>
    [session.modelRouting.value.pro, session.modelRouting.value.flash].every((id) =>
        !!id && props.allModels.some((model) => model.id === id),
    ),
);
const reasoningEffortLabel = (value: string) => ({
    auto: "自动",
    off: "关闭",
    low: "低",
    medium: "中",
    high: "高",
    max: "高",
}[value] || "自动");
const activeReasoningProfileLabel = computed(() => {
    const routing = session.modelRouting.value;
    return `推理 ${reasoningEffortLabel(routing.pro_reasoning_effort)} · 执行 ${reasoningEffortLabel(routing.flash_reasoning_effort)} · 视觉 ${reasoningEffortLabel(routing.vision_reasoning_effort)}`;
});
// The composer accepts the next message while the first run is being registered.
const composerBusy = computed(() => session.isRunning.value || Boolean(session.messageRunId.value));
const composerDraft = computed({
    get: () => composerBusy.value ? session.humanInput.value : session.goalInput.value,
    set: (value: string) => {
        if (composerBusy.value) session.humanInput.value = value;
        else session.goalInput.value = value;
    },
});

// Return unsent text to the idle composer even when startup fails.
watch(composerBusy, (running, prevRunning) => {
    if (prevRunning && !running) {
        const pendingDraft = session.humanInput.value.trim();
        if (pendingDraft) {
            session.goalInput.value = session.humanInput.value;
            session.humanInput.value = "";
        }
    }
});

function clearNarrativeSelection() {
    selectedHumanEventId.value = null;
    selectedActiveThought.value = false;
}

// ⑂ 会话分叉：从某条消息/时间点把历史与任务状态复制为全新会话
interface ForkReport {
    new_session_id: string;
    title: string;
    prompt_seed?: string | null;
}
const forking = ref(false);
async function handleFork(payload: {
    messageId?: string;
    timestampMs?: number;
    upToMessageId?: string;
    upToTimestampMs?: number;
    promptSeed?: string;
} = {}) {
    if (forking.value) return;
    const sessionId = props.panelId;
    if (sessionId.startsWith("draft-")) return;
    if (session.isRunning.value) {
        emit("show-toast", "当前任务正在执行中，请等待完成或停止后再分叉", "warning");
        return;
    }
    forking.value = true;
    try {
        const report = await invoke<ForkReport>("fork_agent_session", {
            sessionId,
            beforeMessageId: payload.messageId ?? null,
            beforeTimestampMs: payload.timestampMs ?? null,
            upToMessageId: payload.upToMessageId ?? null,
            upToTimestampMs: payload.upToTimestampMs ?? null,
            promptSeed: payload.promptSeed ?? null,
        });
        emit("forked", {
            sessionId: report.new_session_id,
            title: report.title,
            promptSeed: report.prompt_seed,
        });
    } catch (e) {
        console.error("[fork] failed:", e);
        emit("show-toast", "分叉会话失败: " + String(e), "warning");
    } finally {
        forking.value = false;
    }
}
function handleStepSelect(id: string, part: "tool" | "thought" = "tool") {
    clearNarrativeSelection();
    selectedSubpart.value = part;
    session.selectStep(id);
    inspectorCollapsed.value = false;
    const step = session.selectedStep.value;
    if (!step) return inspectorRef.value?.switchTab("detail");
    const turn = id.startsWith("history-") ? session.selectedTurn.value : undefined;
    const run = turn?.id || session.liveStepsRunId.value || session.activeRunId.value;
    inspectorRef.value?.openStep(step, part, undefined, run, turn?.steps || session.steps.value, { preview: true });
}
function handleStepThought(id: string) {
    handleStepSelect(id, "thought");
}
function handleHumanSelect(id: string) {
    selectedHumanEventId.value = id;
    selectedActiveThought.value = false;
    selectedSubpart.value = null;
    session.selectedStepId.value = null;
    inspectorCollapsed.value = false;
    inspectorRef.value?.switchTab("detail");
}
function handleActiveThoughtSelect() {
    selectedActiveThought.value = true;
    selectedHumanEventId.value = null;
    selectedSubpart.value = null;
    session.selectedStepId.value = null;
    inspectorCollapsed.value = false;
    inspectorRef.value?.switchTab("detail");
}
function handleOpenTeamDeck(stepId?: string) {
    teamStepId.value = stepId ?? null;
    inspectorCollapsed.value = false;
    inspectorRef.value?.switchTab("team");
}
function inspectConversation(item?: ConversationReference) {
    inspectorCollapsed.value = false;
    inspectorRef.value?.openConversation(item);
}
function referenceConversation(item: ConversationReference) {
    if (layout.value.overlay || inspectorMaximized.value) inspectorCollapsed.value = true;
    composerRef.value?.referenceConversation(item);
}
function handleInspectWorker(workerId: string, worker?: AgentWorkerItem) {
    teamStepId.value = null;
    inspectorCollapsed.value = false;
    inspectorRef.value?.selectWorker(workerId, worker);
}
function handleOpenDiff(payload: FileDiffPayload) {
    if (payload.stepId && !payload.viewAll) {
        session.selectedStepId.value = payload.stepId;
    }
    inspectorCollapsed.value = false;
    inspectorRef.value?.openDiff(payload);
}
function submitComposer(payload?: { text: string; attachments?: any[]; mode?: "message" | "interrupt" | "queue" | "new"; messageRunId?: string | null; taskStartMode?: "resume" | "new"; humanWaitKey?: string | null; onRejected?: () => void }) {
    const waiting = session.isWaitingForHuman.value;
    const currentWaitKey = waiting ? session.humanWaitKey.value : undefined;
    if (session.stopRequested.value || (payload && payload.humanWaitKey !== currentWaitKey)
        || (payload?.messageRunId !== undefined && payload.messageRunId !== session.messageRunId.value)) {
        payload?.onRejected?.();
        emit("show-toast", "任务状态已变化，请确认后重新发送。", "warning");
        return;
    }
    const text = (payload?.text ?? composerDraft.value).trim();
    if (!text && (!payload?.attachments || payload.attachments.length === 0)) return;
    if (payload?.mode === "new") {
        void session.endTaskAndStartNew(payload.text, payload.attachments).then((accepted) => {
            if (!accepted) payload.onRejected?.();
        });
    } else if (waiting) {
        void session.answerHuman(text, payload?.attachments, currentWaitKey).then((accepted) => {
            if (!accepted) payload?.onRejected?.();
        });
    } else if (payload?.mode === "message" || (!payload?.mode && session.messageRunId.value && !payload?.attachments?.length)) {
        if (payload?.attachments?.length) {
            payload.onRejected?.();
            emit("show-toast", "文件需随下一任务载入，请选择排队执行。", "warning");
            return;
        }
        void session.sendAgentMessage(text, payload?.messageRunId ?? session.messageRunId.value).catch(error => {
            payload?.onRejected?.();
            emit("show-toast", String(error), "warning");
        });
    } else if (session.isRunning.value || session.messageRunId.value) {
        void session.sendHumanInput(text, payload?.mode || "queue", payload?.attachments).then(accepted => {
            if (!accepted) {
                payload?.onRejected?.();
                emit("show-toast", "未能提交到当前任务，请核对运行状态。", "warning");
            }
        });
    } else {
        void session.runAgent(text || session.goalInput.value, payload?.attachments, payload?.taskStartMode);
    }
    // AgentComposer cleared its submitted draft before asynchronous file work.
    if (!payload) composerDraft.value = "";
}
function openPluginManager() {
    settingsOpen.value = false;
    emit("open-plugins");
}

const inspectorRef = ref<InstanceType<typeof AgentInspector> | null>(null);
const readingMode = useStorage("agent.v3.reading-mode", "comfortable");
const preferredWidth = useStorage("agent.inspector-width", 0);
const gridElement = ref<HTMLElement | null>(null);
const { width: availableWidth } = useElementSize(gridElement);
const wide = ref(false);
const autoWide = ref(false);
const dragWidth = ref<number | null>(null);
const layout = computed(() => inspectorLayout(availableWidth.value, dragWidth.value ?? preferredWidth.value, wide.value || autoWide.value));
const inspectorCollapsed = ref(true);
const isResizing = ref(false);
type PreviewContent = import("../types/artifact").PreviewContent;
const activePreviewContent = ref<PreviewContent>("");

function resetWidth() {
    preferredWidth.value = 0;
    wide.value = false;
}

function nudgeWidth(delta: number) {
    preferredWidth.value = Math.max(layout.value.min, Math.min(layout.value.max, layout.value.width + delta));
    wide.value = false;
}

let stopResize: (() => void) | undefined;
onBeforeUnmount(() => stopResize?.());

function startResize(e: MouseEvent) {
    if (e.button !== 0 || inspectorCollapsed.value || layout.value.overlay) return;
    e.preventDefault();
    stopResize?.();
    const startWidth = layout.value.width;
    const { cursor, userSelect } = document.body.style;
    isResizing.value = true;
    document.body.style.userSelect = "none";
    document.body.style.cursor = "col-resize";
    const move = (event: MouseEvent) => {
        const delta = e.clientX - event.clientX;
        if (dragWidth.value === null && Math.abs(delta) < 3) return;
        wide.value = false;
        dragWidth.value = Math.max(layout.value.min, Math.min(layout.value.max, startWidth + delta));
    };
    const end = () => {
        if (dragWidth.value !== null) preferredWidth.value = dragWidth.value;
        dragWidth.value = null;
        isResizing.value = false;
        document.body.style.userSelect = userSelect;
        document.body.style.cursor = cursor;
        window.removeEventListener("mousemove", move);
        window.removeEventListener("mouseup", end);
        window.removeEventListener("blur", end);
        stopResize = undefined;
    };
    stopResize = end;
    window.addEventListener("mousemove", move);
    window.addEventListener("mouseup", end);
    window.addEventListener("blur", end);
}

function toggleInspectorCollapse() {
    inspectorCollapsed.value = !inspectorCollapsed.value;
}

function toggleInspectorWide() {
    const next = !(wide.value || autoWide.value);
    wide.value = next;
    autoWide.value = false;
}

const inspectorMaximized = ref(false);
function openPromptContextInspector() {
    inspectorCollapsed.value = false;
    autoWide.value = true;
    nextTick(() => {
        inspectorRef.value?.switchTab("context");
    });
}

function handleOpenPreview(code?: PreviewContent) {
    if (code) {
        activePreviewContent.value = code;
    }
    if (inspectorCollapsed.value) {
        inspectorCollapsed.value = false;
    }
    autoWide.value = true;
    nextTick(() => {
        inspectorRef.value?.switchTab("preview");
    });
}

// Temporary widening for preview/context ends once the user moves to another view.
watch(() => inspectorRef.value?.activeTab, tab => {
    if (tab !== "preview" && tab !== "context") autoWide.value = false;
});
watch(inspectorCollapsed, collapsed => { if (collapsed) inspectorMaximized.value = false; });
watch(() => props.splitActive, (split, prev) => { if (split && !prev) inspectorCollapsed.value = true; });
function onMaximizeEscape(event: KeyboardEvent) {
    if (event.key !== "Escape" || event.defaultPrevented || !props.viewActive || !props.paneFocused || headerMenu.value || settingsOpen.value) return;
    inspectorMaximized.value = false;
}
watch(inspectorMaximized, active => {
    if (typeof window === "undefined") return;
    if (active) window.addEventListener("keydown", onMaximizeEscape);
    else window.removeEventListener("keydown", onMaximizeEscape);
});
onBeforeUnmount(() => {
    if (typeof window !== "undefined") window.removeEventListener("keydown", onMaximizeEscape);
});

async function handleInspectorAgentSubmit(data: any) {
    let text = "";
    if (typeof data === "string") {
        text = data;
    } else {
        try {
            text = JSON.stringify(data, null, 2);
        } catch {
            text = String(data);
        }
    }

    if (session.isWaitingForHuman.value) {
        await session.answerHuman(text);
    } else {
        // 如果当前并非暂停等待状态，自动将用户在沙箱中提交的数据发送给 Agent 作为新一轮目标
        await session.runAgent(`【用户在交互应用中提交了数据】:\n\`\`\`json\n${text}\n\`\`\`\n请基于以上数据继续执行后续分析或入库处理。`);
    }
}

defineExpose({
    isRunning: session.isRunning,
    session,
    runAgent: (goal: string) => {
        if (!hasStartModels.value) {
            session.goalInput.value = goal;
            return;
        }
        return session.runAgent(goal);
    },
    attachFiles: (paths: string[]) => composerRef.value?.attachFilePaths(paths),
    referenceConversation,
});
</script>

<style scoped>
.manus-agent-shell {
    container: workbench / inline-size;
    --agent-secondary: clamp(12px, calc(var(--agent-body) - 1px), 14px);
    --agent-caption: clamp(11px, calc(var(--agent-body) - 2px), 13px);
    --agent-code: var(--agent-secondary);
    --agent-heading: calc(var(--agent-body) + 2px);
    --agent-gutter: clamp(16px, 3%, 36px);
    display: flex;
    flex-direction: column;
    height: 100%;
    min-height: 0;
    min-width: 0;
    overflow: hidden;
    color: var(--theme-text-primary, #e4e4e7);
    background: var(--theme-bg-base, #141416);
}

.manus-chat-header {
    position: relative;
    z-index: 36;
    min-width: 0;
    min-height: 52px;
    flex: none;
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 12px;
    padding: 6px 18px 6px 16px;
    border-bottom: 1px solid rgba(var(--theme-foreground-rgb), 0.08);
    background: var(--theme-bg-panel, #18181b);
}

.stats-toggle, .menu-action {
    cursor: pointer;
    display: inline-flex;
    align-items: center;
    gap: 9px;
    padding: 7px 9px;
    border-radius: 7px;
    border: 0;
    font: inherit;
    font-size: 12px;
    color: var(--theme-text-secondary);
    background: transparent;
    white-space: nowrap;
    font-variant-numeric: tabular-nums;
}
.stats-toggle { flex: none; }
.stats-toggle:hover, .menu-action:hover, .manus-chat-header [aria-expanded="true"] {
    background: var(--theme-bg-raised);
    color: var(--theme-text-primary);
}
.header-popover {
    position: absolute;
    top: calc(100% - 3px);
    right: 12px;
    padding: 6px;
    max-height: min(65vh, 420px);
    overflow: auto;
    border-radius: 12px;
    border: 1px solid var(--theme-border, #8884);
    background: var(--theme-bg-panel);
    box-shadow: 0 10px 32px #0003;
}
.action-list { display: grid; width: min(250px, calc(100% - 24px)); }
.menu-action { font-size: 13px; padding: 10px; }
.menu-action:disabled { opacity: .45; cursor: not-allowed; }
.menu-action.active { color: var(--theme-status-info); }
.header-telemetry-bar {
    display: grid;
    grid-template-columns: repeat(auto-fit, minmax(min(165px,100%),1fr));
    width: min(414px, calc(100% - 24px));
    padding: 14px 16px;
    gap: 12px;
    color: var(--theme-text-secondary);
    font-size: 13px;
}
.model-summary { display: grid; grid-column: 1/-1; gap: 6px; overflow-wrap: anywhere; border-bottom: 1px solid var(--theme-border, #8884); padding-bottom: 12px; }
.model-summary strong { color: var(--theme-text-primary); font-weight: 550; }
.header-telemetry-bar .telemetry-node {
    display: inline-flex;
    align-items: center;
    gap: 5px;
    flex-wrap: wrap;
}
.header-telemetry-bar .t-svg {
    width: 12px;
    height: 12px;
    stroke: var(--theme-text-muted, #71717a);
    stroke-width: 1.9;
    stroke-linecap: round;
    stroke-linejoin: round;
    fill: none;
    flex-shrink: 0;
}
.header-telemetry-bar .t-label {
    color: var(--theme-text-muted, #71717a);
    font-size: 11px;
}
.header-telemetry-bar .t-val {
    color: var(--theme-text-secondary, #d4d4d8);
    font-variant-numeric: tabular-nums;
    font-weight: 500;
    font-size: 11.5px;
}
.header-telemetry-bar .t-tag {
    font-size: 10.5px;
    font-variant-numeric: tabular-nums;
    font-weight: 500;
    margin-left: 1px;
}
.header-telemetry-bar .badge-safe { color: var(--theme-text-secondary, #a1a1aa); }
.header-telemetry-bar .badge-warn { color: var(--theme-status-warning, #fbbf24); }
.header-telemetry-bar .badge-danger { color: var(--theme-status-danger, #f87171); }
.header-telemetry-bar .dot-running {
    display: inline-block;
    width: 6.5px;
    height: 6.5px;
    border-radius: 50%;
    background: #38bdf8;
    box-shadow: 0 0 6px rgba(56, 189, 248, 0.7);
}

.model-spec-info-row {
    display: flex;
    align-items: center;
    min-width: 0;
    flex: 1;
    font-size: 13px;
    gap: 14px;
}
.spec-tag { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
.pro-tag { color: var(--theme-text-primary); font-weight: 600; }
.flash-tag, .policy-tag { color: var(--theme-text-secondary); }
.policy-tag { font-size: 12px; }
.session-picker-btn {
    display: inline-flex;
    align-items: center;
    gap: 8px;
    padding: 6px 10px;
    border: 1px solid rgba(var(--theme-foreground-rgb), 0.1);
    border-radius: 6px;
    color: var(--theme-text-primary, #dedee1);
    cursor: pointer;
    background: rgba(var(--theme-foreground-rgb), 0.04);
    font: inherit;
    font-size: 13px;
    font-weight: 550;
    transition: all 0.15s;
}
.session-picker-btn:hover {
    border-color: rgba(var(--theme-foreground-rgb), 0.2);
    color: var(--theme-text-primary, #ffffff);
    background: rgba(var(--theme-foreground-rgb), 0.08);
}
.session-picker-btn small {
    padding: 1px 5px;
    border-radius: 4px;
    color: var(--theme-text-secondary, #a1a1aa);
    background: rgba(var(--theme-foreground-rgb), 0.06);
    font-size: 11px;
}
.session-picker-btn svg {
    color: var(--theme-text-muted, #71717a);
    transition: transform 0.2s;
}

.header-actions {
    display: flex;
    align-items: center;
    gap: 5px;
    flex: none;
}

.session-status {
    display: inline-flex;
    align-items: center;
    gap: 6px;
    padding: 4px 8px;
    border-radius: 5px;
    color: var(--theme-text-secondary, #a1a1aa);
    background: rgba(var(--theme-foreground-rgb), 0.03);
    font-size: 11.5px;
    font-weight: 500;
}
.session-status i {
    width: 6px;
    height: 6px;
    border-radius: 50%;
    background: var(--theme-bg-muted, #71717a);
}
.session-status.state-running i { background: #3b82f6; box-shadow: 0 0 6px rgba(59, 130, 246, 0.6); }
.session-status.state-waiting_human i { background: #f59e0b; box-shadow: 0 0 6px rgba(245, 158, 11, 0.6); }
.session-status.state-succeeded i { background: #10b981; box-shadow: 0 0 6px rgba(16, 185, 129, 0.6); }
.session-status.state-failed i { background: #ef4444; box-shadow: 0 0 6px rgba(239, 68, 68, 0.6); }

.icon-control {
    display: grid;
    width: 30px;
    height: 30px;
    place-items: center;
    border: 1px solid transparent;
    border-radius: 7px;
    color: var(--theme-text-secondary);
    cursor: pointer;
    background: transparent;
    transition: all 0.15s;
}
.icon-control:hover {
    border-color: rgba(var(--theme-foreground-rgb), 0.18);
    color: var(--theme-text-primary, #ffffff);
    background: rgba(var(--theme-foreground-rgb), 0.08);
}
.icon-control.active {
    color: var(--theme-status-warning, #fbbf24);
    background: rgba(251, 191, 36, 0.12);
    border-color: rgba(251, 191, 36, 0.3);
}
.icon-control.stop {
    color: var(--red-light);
    border-color: rgba(255, 71, 87, 0.3);
    background: rgba(255, 71, 87, 0.1);
}
.icon-control:disabled {
    cursor: not-allowed;
    opacity: 0.4;
}
.menu-action.is-forking {
    opacity: 0.8;
    color: var(--theme-status-accent, #a5b4fc);
    border-color: rgba(129, 140, 248, 0.4);
    background: rgba(129, 140, 248, 0.1);
    animation: icon-fork-pulse 1s ease-in-out infinite;
}
@keyframes icon-fork-pulse {
    0%, 100% { transform: scale(1); opacity: 0.8; }
    50% { transform: scale(1.08); opacity: 1; }
}

.manus-agent-grid {
    display: grid;
    flex: 1;
    min-height: 0;
    min-width: 0;
    position: relative;
    overflow: hidden;
    /* Resize the reading column once. Only the inspector animates, via transform/opacity. */
}
.manus-agent-grid.is-resizing {
    transition: none !important;
    user-select: none !important;
    cursor: col-resize !important;
}
.manus-agent-grid.is-resizing * {
    user-select: none !important;
}
.manus-agent-grid.is-resizing :deep(iframe) {
    pointer-events: none !important;
}

/* 分隔拖拽条 */
.grid-resizer {
    position: relative;
    width: 6px;
    height: 100%;
    cursor: col-resize;
    background: transparent;
    z-index: 10;
    display: flex;
    align-items: center;
    justify-content: center;
    transition: opacity 0.25s ease, background 0.15s ease;
    opacity: 1;
}
.grid-resizer.is-hidden {
    opacity: 0;
    pointer-events: none;
}
.grid-resizer:hover, .grid-resizer.dragging {
    background: rgba(var(--theme-foreground-rgb), 0.09);
}
.grid-resizer::after {
    content: "";
    width: 2px;
    height: 32px;
    border-radius: 2px;
    background: rgba(var(--theme-foreground-rgb), 0.15);
    transition: all 0.15s ease;
}
.grid-resizer:hover::after, .grid-resizer.dragging::after {
    height: 48px;
    background: #fbbf24;
}

/* 侧栏包裹器与平滑展开/收起过渡 */
.inspector-wrapper {
    display: flex;
    flex-direction: column;
    height: 100%;
    max-height: 100%;
    min-height: 0;
    min-width: 0;
    overflow: hidden;
    opacity: 1;
    transform: translateX(0);
    transition: opacity 0.12s ease, transform 0.16s ease-out;
    will-change: opacity, transform;
}
.inspector-wrapper.is-hidden {
    opacity: 0;
    transform: translateX(24px);
    pointer-events: none;
}

.chat-column {
    display: flex;
    min-width: 0;
    min-height: 0;
    flex-direction: column;
    overflow: hidden;
    background: var(--theme-bg-base, #141416);
}

/* 💬 全宽主对话流列 */
.chat-stream-column {
    flex: 1;
    min-width: 0;
    min-height: 0;
    display: flex;
    flex-direction: column;
    overflow: hidden;
}

/* 顶部协作按钮与徽标 */
.team-toggle-btn {
    width: auto;
    min-width: 30px;
    justify-content: center;
    position: relative;
    display: inline-flex;
    align-items: center;
    gap: 4px;
    color: var(--theme-status-info, #38bdf8);
}

.team-toggle-btn.active {
    background: rgba(56, 189, 248, 0.18);
    color: var(--theme-status-info, #38bdf8);
    border-color: rgba(56, 189, 248, 0.35);
}

.team-badge-num {
    font-size: 10px;
    font-weight: 700;
    line-height: 1;
    font-family: ui-monospace, SFMono-Regular, Menlo, Monaco, Consolas, monospace;
}

/* 依据工作区可用宽度切换覆盖模式，侧栏折叠后也能重新分栏。 */
.manus-agent-grid.is-overlay .grid-resizer { display: none; }
.manus-agent-grid.is-overlay .inspector-wrapper {
    position: absolute;
    inset: 0 0 0 auto;
    width: min(520px, 100%);
    z-index: 35;
    box-shadow: -10px 0 32px rgba(0,0,0,.18);
}
.inspector-wrapper.is-hidden { visibility: hidden; }
.manus-agent-grid.is-maximized .chat-column { visibility: hidden; overflow: hidden; }
.manus-agent-grid.is-maximized .grid-resizer { display: none; }
.manus-agent-grid.is-maximized.is-overlay .inspector-wrapper { width: 100%; }
.grid-resizer:focus-visible { outline: 2px solid var(--theme-status-info, #38bdf8); outline-offset: -2px; }


@container workbench (max-width: 920px) {
    .session-status, .quick-cache { display: none; }
    .manus-chat-header { gap: 6px; padding-inline: 10px; }
}
@container workbench (max-width: 680px) {
    .policy-tag { display: none; }
    .header-actions { gap: 2px; }
}
@container workbench (max-width: 510px) {
    .flash-tag, .stats-toggle span, .stats-toggle svg:last-child { display: none; }
    .manus-chat-header { padding-inline: 6px; gap: 2px; }
    .team-badge-num { display: none; }
    .team-toggle-btn { padding-inline: 3px; }
}
@media (max-width: 768px) {
    /* 手机端团队侧栏收起隐藏，避免挤占单列 */
    .team-rail-column {
        display: none !important;
    }
    /* 协同检查器在手机端以原生触控质感的底部抽屉 (Bottom Sheet) 呈现 */
    .manus-agent-grid.is-overlay:not(.is-collapsed) .inspector-wrapper {
        position: absolute !important;
        top: auto !important;
        bottom: 0 !important;
        left: 0 !important;
        right: 0 !important;
        width: 100% !important;
        max-height: 100% !important;
        height: 85vh !important;
        z-index: 95 !important;
        border-radius: 20px 20px 0 0 !important;
        box-shadow: var(--theme-shadow, 0 -12px 48px rgba(0, 0, 0, 0.85)) !important;
        border-top: 1px solid rgba(var(--theme-foreground-rgb), 0.18) !important;
        border-left: 0 !important;
        background: var(--theme-bg-panel, #141923) !important;
        backdrop-filter: blur(24px) saturate(180%) !important;
        animation: sheet-slide-up 0.28s cubic-bezier(0.16, 1, 0.3, 1) !important;
    }
    /* 顶部触控把手 (Drag Handle) */
    .manus-agent-grid.is-overlay:not(.is-collapsed) .inspector-wrapper::before {
        pointer-events: none;
        content: "";
        position: absolute;
        top: 8px;
        left: 50%;
        transform: translateX(-50%);
        width: 36px;
        height: 4px;
        border-radius: 99px;
        background: rgba(var(--theme-foreground-rgb), 0.25);
        z-index: 100;
    }
}

@keyframes sheet-slide-up {
    from { transform: translateY(100%); }
    to { transform: translateY(0); }
}
@media (prefers-reduced-motion: reduce) {
    .manus-agent-grid, .inspector-wrapper { transition: none; animation: none !important; }
}
</style>
