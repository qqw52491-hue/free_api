<template>
    <aside class="manus-inspector" :class="{ 'pure-preview-mode': activeTab === 'preview' }" aria-label="执行详情与成果画布">
        <div v-if="opened.length" ref="navBarRef" class="inspector-global-agent-nav" @keydown.esc="navMenu = null">
            <button type="button" class="agent-nav-pill" :class="{ active: !currentTab }"
                @click="switchTab('detail')">主调度</button>
            <nav ref="tabStrip" class="agent-nav-scroll-list" aria-label="执行详情标签">
                <div v-for="tab in tabs" :key="tab.key" class="worker-tab"
                    :class="{ active: activeKey === tab.key, 'is-preview': tab.preview, 'is-dragging': dragKey === tab.key, 'drop-target': dropKey === tab.key && dragKey !== tab.key }"
                    draggable="true"
                    @dragstart="onTabDragStart(tab.key, $event)" @dragover.prevent="dropKey = tab.key"
                    @dragleave="dropKey === tab.key && (dropKey = '')" @drop.prevent="onTabDrop(tab.key)" @dragend="onTabDragEnd"
                    @auxclick.middle.prevent="closeTab(tab.key)" @dblclick="pinTab(tab.key)">
                    <button type="button" class="agent-nav-pill" :aria-pressed="activeKey === tab.key"
                        :title="tab.title + (tab.preview ? '（预览标签，双击固定；中键关闭）' : '（中键关闭，可拖动排序）')"
                        @click="activate(tab.key)" @keydown.delete="closeTab(tab.key)">
                        <span class="pill-label">{{ tab.label }}</span>
                        <template v-if="tab.member">
                            <span class="pill-status-badge" :class="`status-${tab.member.worker.status}`">{{ tab.member.status }}</span>
                            <span v-if="tab.member.count">{{ tab.member.count }} 步</span>
                        </template>
                    </button>
                    <button class="worker-tab-close" type="button" :aria-label="'关闭标签 ' + tab.label"
                        :title="tab.member ? '关闭标签，任务继续运行' : '关闭标签'" @click="closeTab(tab.key)">×</button>
                </div>
            </nav>
            <div class="agent-nav-actions">
                <div class="nav-menu-anchor">
                    <button type="button" class="btn-close-topbar" aria-label="打开视图" title="打开视图（团队 / 上下文 / 资源 / 变更）"
                        :aria-expanded="navMenu === 'add'" @click.stop="toggleNavMenu('add')">
                        <svg width="13" height="13" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2"><line x1="12" y1="5" x2="12" y2="19"/><line x1="5" y1="12" x2="19" y2="12"/></svg>
                    </button>
                    <div v-if="navMenu === 'add'" class="nav-popover" role="menu" @click="navMenu = null">
                        <button type="button" class="nav-menu-item" role="menuitem" @click="switchTab('team')">
                            <span>协作总览</span>
                            <small v-if="teamState?.workers?.length">{{ teamState.workers.length }}</small>
                        </button>
                        <button type="button" class="nav-menu-item" role="menuitem" @click="switchTab('context')">
                            <span>上下文</span>
                            <small v-if="contextTurnsCount">{{ contextTurnsCount }}</small>
                        </button>
                        <button type="button" class="nav-menu-item" role="menuitem" @click="switchTab('conversations')">
                            <span>其他对话</span>
                        </button>
                        <button type="button" class="nav-menu-item" role="menuitem" @click="switchTab('resources')">
                            <span>资源</span>
                            <small>{{ resources.length }}</small>
                        </button>
                        <button v-if="effectiveDiffPayload" type="button" class="nav-menu-item" role="menuitem"
                            @click="effectiveDiffPayload && openDiff(effectiveDiffPayload, activeStep?.owner?.id, activeStep?.run)">
                            <span>代码变更</span>
                            <small v-if="diffStatsBadge">+{{ diffStatsBadge.additions }} −{{ diffStatsBadge.deletions }}</small>
                        </button>
                    </div>
                </div>
                <div class="nav-menu-anchor">
                    <button type="button" class="btn-close-topbar" aria-label="标签操作" title="标签操作（固定 / 批量关闭）"
                        :aria-expanded="navMenu === 'more'" @click.stop="toggleNavMenu('more')">
                        <svg width="13" height="13" viewBox="0 0 24 24" fill="currentColor" aria-hidden="true"><circle cx="5" cy="12" r="2"/><circle cx="12" cy="12" r="2"/><circle cx="19" cy="12" r="2"/></svg>
                    </button>
                    <div v-if="navMenu === 'more'" class="nav-popover" role="menu" @click="navMenu = null">
                        <button v-if="currentTab" type="button" class="nav-menu-item" role="menuitem" @click="togglePinTab(activeKey)">
                            <span>{{ activeTabIsPreview ? '固定当前标签' : '转为预览标签' }}</span>
                        </button>
                        <button v-if="opened.length > 1" type="button" class="nav-menu-item" role="menuitem" @click="closeOtherTabs()">
                            <span>关闭其他标签</span>
                        </button>
                        <button type="button" class="nav-menu-item danger" role="menuitem" @click="closeAllTabs()">
                            <span>关闭全部标签</span>
                        </button>
                    </div>
                </div>
                <button type="button" class="btn-close-topbar" :title="maximized ? '还原 (Esc)' : '最大化右侧面板'" @click="$emit('toggle-maximize')">
                    <svg v-if="!maximized" width="13" height="13" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2"><path d="M8 3H5a2 2 0 0 0-2 2v3m18 0V5a2 2 0 0 0-2-2h-3m0 18h3a2 2 0 0 0 2-2v-3M3 16v3a2 2 0 0 0 2 2h3"/></svg>
                    <svg v-else width="13" height="13" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2"><path d="M8 3v3a2 2 0 0 1-2 2H3m18 0h-3a2 2 0 0 1-2-2V3m0 18v-3a2 2 0 0 1 2-2h3M3 16h3a2 2 0 0 1 2 2v3"/></svg>
                </button>
                <button type="button" class="btn-close-topbar" title="收起面板" @click="$emit('close')">
                    <svg width="13" height="13" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2"><line x1="18" y1="6" x2="6" y2="18"/><line x1="6" y1="6" x2="18" y2="18"/></svg>
                </button>
            </div>
        </div>

        <!-- 模式 A：纯净成果画布模式 (仅在用户显式点击“展开预览”时进入) -->
        <InspectorCanvasPreview
            v-if="activeTab === 'preview'" ref="canvasRef" :tab-key="activeKey" :content="previewContent"
            :final-summary="finalSummary" :final-artifacts="finalArtifacts" :current-goal="currentGoal"
            @exit="switchTab('detail')" @scroll="recordActiveScroll"
            @agent-submit="$emit('agent-submit', $event)" @agent-cancel="$emit('agent-cancel', $event)" />

        <!-- 模式 B：标准调用详情与执行状态模式 (专注思维链、参数、报错与上下文) -->
        <template v-else>
            <!-- 🌟 当选中的是子 Agent 时：覆盖右侧，直接全高展示该子 Agent 专属流程工作台 -->
            <AgentWorkerStream v-if="activeWorkerTab && focusedWorker && !collapsed"
                :key="activeWorkerTab.id" :worker="focusedWorker" :task="activeWorkerTab.task"
                :load-trace="loadWorkerTrace" :position="activeWorkerTab.view" :session-id="sessionId" :count="activeWorkerTab.count"
                @open-preview="$emit('open-preview', $event)" @open-diff="openWorkerDiff"
                :children="childWorkers" @inspect-step="openStepPreview" @inspect-worker="selectWorker" />
            <section v-else-if="activeTab === 'team' && !collapsed" ref="teamPane" class="inspector-scroll team-pane" @scroll.passive="recordActiveScroll">
                <div class="team-toolbar">
                    <button type="button" @click="switchTab('detail')">返回执行详情</button>
                    <button v-if="!opened.length" type="button" @click="$emit('close')">收起面板</button>
                </div>
                <AgentTeamDeck
                    :team-state="teamState"
                    :steps="steps"
                    :selected-step="teamStep"
                    :current-goal="currentGoal"
                    :active-worker-id="selectedAgentId"
                    @clear-selected-step="clearTeamStep"
                    @open-diff="$emit('open-diff', $event)"
                    @select-worker="selectWorker"
                />
            </section>

            <!-- 🌟 当选中的是主调度 Master 时：展示主调度的标准调试与调用详情 -->
            <template v-else-if="!activeWorkerTab && activeTab !== 'team'">
                <header v-if="!currentTab" class="inspector-top">
                    <h2>执行详情</h2>
                    <div class="inspector-top-controls">
                        <button type="button" class="status-toggle" aria-label="展开或收起运行指标" :aria-expanded="showMetrics"
                            :title="statusDescription" @click="showMetrics = !showMetrics">
                            <span>{{ stateMeta.label }}</span>
                            <span class="elapsed">{{ elapsedLabel }}</span>
                            <svg width="14" height="14" viewBox="0 0 16 16" fill="none" stroke="currentColor" aria-hidden="true"><path d="m4 6 4 4 4-4"/></svg>
                        </button>
                        <button v-if="!opened.length" type="button" class="btn-close-inspector" :title="maximized ? '还原 (Esc)' : '最大化右侧面板'" @click="$emit('toggle-maximize')">
                            <svg v-if="!maximized" width="13" height="13" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2"><path d="M8 3H5a2 2 0 0 0-2 2v3m18 0V5a2 2 0 0 0-2-2h-3m0 18h3a2 2 0 0 0 2-2v-3M3 16v3a2 2 0 0 0 2 2h3"/></svg>
                            <svg v-else width="13" height="13" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2"><path d="M8 3v3a2 2 0 0 1-2 2H3m18 0h-3a2 2 0 0 1-2-2V3m0 18v-3a2 2 0 0 1 2-2h3M3 16h3a2 2 0 0 1 2 2v3"/></svg>
                        </button>
                        <button
                            v-if="!opened.length"
                            type="button"
                            class="btn-close-inspector"
                            title="收起面板"
                            @click="$emit('close')"
                        >
                            <svg width="13" height="13" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2"><line x1="18" y1="6" x2="6" y2="18"/><line x1="6" y1="6" x2="18" y2="18"/></svg>
                        </button>
                    </div>
                </header>

            <div v-if="showMetrics && !currentTab" class="inspector-metrics">
                <p>{{ stateMeta.category }} · {{ statusDescription }}</p>
                <div><span>完成</span><strong>{{ completedToolCount }}</strong></div>
                <div v-if="tokenUsage && tokenUsage.tokens_per_second !== undefined && tokenUsage.tokens_per_second > 0" :title="`吐字速率: ${tokenUsage.tokens_per_second.toFixed(1)} tok/s, 首字: ${tokenUsage.ttft_ms ?? 0}ms`">
                    <span>速率</span><strong style="color:var(--theme-status-info, #38bdf8)">{{ tokenUsage.tokens_per_second.toFixed(1) }} <small style="font-size:.85em;color:var(--theme-text-muted, #71717a)">t/s</small></strong>
                </div>
                <div v-if="tokenUsage && tokenUsage.cache_hit_rate !== undefined" :title="`前缀缓存命中: ${tokenUsage.cached_tokens ?? 0} / ${tokenUsage.prompt_tokens} tokens`">
                    <span>缓存</span><strong style="color:var(--theme-status-success, #4ade80)">{{ tokenUsage.cache_hit_rate.toFixed(0) }}%</strong>
                </div>
                <div v-if="tokenUsage && tokenUsage.context_window > 0" :title="`已用 ${tokenUsage.total_tokens} / 窗口 ${tokenUsage.context_window > 0 ? tokenUsage.context_window : '-'}`">
                    <span>上下文</span><strong>{{ tokenUsage.usage_percent.toFixed(1) }}%</strong>
                </div>
                <div v-if="failedToolCount"><span>异常</span><strong class="danger">{{ failedToolCount }}</strong></div>
            </div>

            <nav v-if="!currentTab" class="detail-tabs">
                <button type="button" :class="{ active: activeTab === 'detail' }" @click="switchTab('detail')">详情</button>
                <button
                    v-if="effectiveDiffPayload"
                    type="button"
                    :class="{ active: activeTab === 'diff' }"
                    @click="effectiveDiffPayload && openDiff(effectiveDiffPayload, activeStep?.owner?.id, activeStep?.run)"
                >
                    变更
                    <span v-if="diffStatsBadge" class="tab-badge-diff">
                        <span v-if="diffStatsBadge.additions > 0" class="stat-add">+{{ diffStatsBadge.additions }}</span>
                        <span v-if="diffStatsBadge.deletions > 0" class="stat-del">−{{ diffStatsBadge.deletions }}</span>
                    </span>
                </button>
                <button type="button" @click="switchTab('team')">
                    团队
                    <i v-if="teamState?.workers?.length">({{ teamState.workers.length }})</i>
                    <span v-else-if="teamState && teamState.activeWorkerCount > 0" class="team-tab-pulse"></span>
                </button>
                <button type="button" :class="{ active: activeTab === 'context' }" @click="switchTab('context')">
                    上下文 <i v-if="contextTurnsCount">({{ contextTurnsCount }})</i>
                </button>
                <button type="button" :class="{ active: activeTab === 'resources' }" @click="switchTab('resources')">资源 <i>{{ resources.length }}</i></button>
            </nav>

            <!-- 1. 调用详情 Tab (默认) -->
            <section v-if="activeTab === 'detail'" :key="activeKey" class="inspector-scroll" ref="stepPane" @scroll.passive="recordActiveScroll">
                <div v-if="!activeStep && selectedHuman" class="narrative-detail">
                    <div class="selected-step-heading">
                        <span>人工交互</span>
                        <h3>你补充了说明</h3>
                        <div class="step-meta">
                            <b class="human">人工输入</b>
                            <em>{{ formatClock(selectedHuman.timestamp) }}</em>
                        </div>
                    </div>
                    <div class="data-section">
                        <div class="section-title-row">
                            <h4>补充内容</h4>
                            <button type="button" class="btn-copy" @click="copyText(selectedHuman.message, '人工说明')">
                                {{ copiedKey === '人工说明' ? '已复制 ✓' : '复制说明' }}
                            </button>
                        </div>
                        <p class="narrative-copy">{{ selectedHuman.message }}</p>
                    </div>
                </div>
                <div v-else-if="!activeStep && selectedActiveThought" class="narrative-detail">
                    <div class="selected-step-heading">
                        <span>实时思考</span>
                        <h3>正在思考</h3>
                        <div class="step-meta"><b class="thought">思考中</b></div>
                    </div>
                    <div class="data-section">
                        <div class="section-title-row">
                            <h4>思考过程</h4>
                            <button v-if="activeThoughtText" type="button" class="btn-copy" @click="copyText(activeThoughtText, '思考内容')">
                                {{ copiedKey === '思考内容' ? '已复制 ✓' : '复制思考' }}
                            </button>
                        </div>
                        <div v-if="activeThoughtText" class="narrative-copy markdown-body" v-html="renderedActiveThought"></div>
                        <p v-else class="narrative-copy empty-placeholder">正在等待模型返回思考内容…</p>
                    </div>
                </div>
                <div v-else-if="selectedStep && selectedSubpart === 'thought'" class="narrative-detail">
                    <div class="selected-step-heading">
                        <span>步骤 {{ selectedStep.stepId + 1 }} · 思考过程</span>
                        <h3>{{ selectedStep.description || '执行步骤' }}</h3>
                        <div class="step-meta">
                            <b class="thought">已分析</b>
                            <em v-if="selectedStep.timestamp">{{ formatClock(selectedStep.timestamp) }}</em>
                        </div>
                    </div>
                    <div class="data-section">
                        <div class="section-title-row">
                            <h4>思考推理</h4>
                            <button type="button" class="btn-copy" @click="copyText(selectedStep.thought || selectedStep.reflection || '', '步骤思考')">
                                {{ copiedKey === '步骤思考' ? '已复制 ✓' : '复制思考' }}
                            </button>
                        </div>
                        <div v-if="selectedStep.thought || selectedStep.reflection" class="narrative-copy markdown-body" v-html="renderMarkdown(selectedStep.thought || selectedStep.reflection || '')"></div>
                        <p v-else class="narrative-copy empty-placeholder">该步骤没有单独的思考内容。</p>
                    </div>
                </div>
                <div v-else-if="!selectedStep" class="detail-placeholder">
                    <div class="placeholder-glyph">›_</div>
                    <h3>选择一个过程步骤</h3>
                    <p>中间对话流中的每个工具步骤都可点击。这里会显示该次真实调用的请求参数、执行输出与完整错误诊断。</p>
                </div>
                <template v-else>
                    <div class="selected-step-heading">
                        <span>{{ selectedStep.source }} · 步骤 {{ selectedStep.stepId + 1 }}<template v-if="selectedStep.view?.kind === 'read'"> · {{ selectedStep.tool }}</template></span>
                        <h3>{{ selectedStep.view?.kind === 'read' ? '文件读取' : (selectedStep.tool || 'Agent 操作') }}</h3>
                        <p>{{ selectedStep.description || selectedStep.action }}</p>
                        <div class="step-meta">
                            <b :class="`status-${selectedStep.status}`">{{ statusLabel(selectedStep.status) }}</b>
                            <em v-if="selectedStep.durationMs != null">{{ formatMilliseconds(selectedStep.durationMs) }}</em>
                            <em v-if="selectedStep.timestamp">{{ formatClock(selectedStep.timestamp) }}</em>
                        </div>

                        <!-- 代码改动快速横幅（点击直达代码 Diff 视口） -->
                        <div v-if="stepDiffPayload" class="step-diff-banner" @click="openDiff(stepDiffPayload, activeStep?.owner?.id, activeStep?.run)">
                            <div class="banner-left">
                                <svg width="14" height="14" viewBox="0 0 16 16" fill="none" stroke="currentColor" aria-hidden="true"><path d="M2 11 11 2l3 3-9 9H2zM9 4l3 3"/></svg>
                                <span class="banner-file">{{ stepDiffPayload.fileName }}</span>
                                <span v-if="(stepDiffPayload.additions || 0) > 0" class="banner-add">+{{ stepDiffPayload.additions }}</span>
                                <span v-if="(stepDiffPayload.deletions || 0) > 0" class="banner-del">−{{ stepDiffPayload.deletions }}</span>
                            </div>
                            <div class="banner-action">
                                <span>查看代码 Diff</span>
                                <svg width="12" height="12" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.5"><polyline points="9 18 15 12 9 6"></polyline></svg>
                            </div>
                        </div>
                    </div>

                    <!-- 工具直供结构化视图详情态：同一注册表分发，detail 模式展开完整内容 -->
                    <component
                        v-if="selectedStep.view && toolViewComponents[selectedStep.view.kind]"
                        :is="toolViewComponents[selectedStep.view.kind]"
                        :view="selectedStep.view"
                        :detail="true"
                        :output="formattedOutput"
                        :params="selectedStep.rawParams ?? selectedStep.params"
                        class="inspector-tool-view"
                    />

                    <!-- 错误诊断区 (如果步骤失败或存在错误) -->
                    <div v-if="stepErrorText" class="error-diagnostic-card">
                        <div class="card-header">
                            <span class="error-badge">⚠️ 异常报错与失败诊断</span>
                            <button type="button" class="btn-copy danger" @click="copyText(stepErrorText, '错误日志')">
                                {{ copiedKey === '错误日志' ? '已复制 ✓' : '复制报错' }}
                            </button>
                        </div>
                        <pre class="error-pre">{{ stepErrorText }}</pre>
                    </div>

                    <p v-if="selectedStep.reflection || selectedStep.explanation" class="step-explanation">
                        {{ selectedStep.reflection || selectedStep.explanation }}
                    </p>

                    <!-- 🤖 本步骤派发的子 Agent 概览与跳转 -->
                    <section v-if="currentStepSubagents.length > 0" class="subagents-step-deck">
                        <div class="subagents-deck-header">
                            <div class="deck-title-box">
                                <span class="deck-icon">🤖</span>
                                <h4>本步骤关联的子 Agent ({{ currentStepSubagents.length }})</h4>
                            </div>
                            <button v-if="!activeStep?.owner" type="button" class="btn-jump-team-deck" @click="switchTab('team')">
                                查看完整协作拓扑与执行流 →
                            </button>
                        </div>
                        <div class="subagents-card-grid">
                            <article v-for="sub in currentStepSubagents" :key="sub.id" class="subagent-mini-card">
                                <div class="mini-card-head">
                                    <span class="sub-role-pill">{{ sub.roleLabel }}</span>
                                    <strong class="sub-name-text">{{ sub.name }}</strong>
                                    <span class="sub-status-pill" :class="`status-${sub.status}`">{{ sub.status }}</span>
                                </div>
                                <p class="sub-task-text">{{ sub.currentStep }}</p>
                                <button type="button" class="btn-jump-team-deck" @click="selectWorker(sub.id, sub)">查看详情 →</button>
                                <div v-if="sub.findings && sub.findings.length && formatFinding(sub.findings[0])" class="sub-finding-highlight">
                                    <span class="highlight-icon">🎯</span>
                                    <span class="highlight-text">{{ formatFinding(sub.findings[0]) }}</span>
                                    <span v-if="sub.findings.length > 1" class="highlight-count-tag">+{{ sub.findings.length - 1 }}</span>
                                </div>
                            </article>
                        </div>
                    </section>

                    <!-- 调用输入 -->
                    <details :key="`request-${selectedStep.id}`" class="data-section payload-accordion" open>
                        <summary class="section-title-row" style="cursor: pointer; list-style: none; user-select: none;">
                            <h4>调用输入</h4>
                            <button type="button" class="btn-copy" @click.stop="copyText(formattedInput, '调用输入')">
                                {{ copiedKey === '调用输入' ? '已复制 ✓' : '复制参数' }}
                            </button>
                        </summary>
                        <pre class="code-pre">{{ formattedInput }}</pre>
                    </details>

                    <!-- 执行输出 -->
                    <div v-if="selectedStep.historyOutput?.error" class="data-section" role="status">
                        读取完整输出失败 · {{ selectedStep.historyOutput.error }}
                        <button type="button" class="btn-copy" @click="loadHistoryOutput(selectedStep)">重试</button>
                    </div>
                    <div v-else-if="selectedStep.historyOutput?.loading" class="data-section" role="status">正在读取完整输出…</div>
                    <details v-else :key="`output-${selectedStep.id}`" class="data-section payload-accordion" :open="outputDisplay.expandOutput">
                        <summary class="section-title-row" style="cursor: pointer; list-style: none; user-select: none;">
                            <h4>执行输出</h4>
                            <button type="button" class="btn-copy" @click.stop="copyText(formattedOutput, '执行输出')">
                                {{ copiedKey === '执行输出' ? '已复制 ✓' : '复制结果' }}
                            </button>
                        </summary>
                        <pre class="code-pre">{{ formattedOutput }}</pre>
                    </details>
                </template>
            </section>

            <!-- 2. 上下文调试 Tab -->
            <section v-else-if="activeTab === 'context'" ref="contextPane" class="inspector-scroll context-pane" @scroll.passive="recordActiveScroll">
                <InspectorContextPane :latest-context="latestContext" :current-goal="currentGoal" :log-context="logContext"
                    :llm-parse-errors="llmParseErrors" :copied-key="copiedKey" @copy="copyText" />
            </section>

            <InspectorConversationPane v-else-if="currentTab?.kind === 'conversations' && !collapsed" :key="activeKey"
                :current-session-id="sessionId || ''" :target="currentTab.conversation" :initial-query="currentTab.conversationQuery"
                @open="openConversation" @back="switchTab('conversations')"
                @reference="emit('reference-conversation', $event)" />

            <!-- 4. 资源 Tab -->
            <section v-else-if="activeTab === 'resources'" ref="resourcesPane" class="inspector-scroll resources-pane" @scroll.passive="recordActiveScroll">
                <InspectorResourcesPane :resources="resources" :is-resources-loading="isResourcesLoading" :resource-load-error="resourceLoadError"
                    @refresh-resources="$emit('refresh-resources')" @preview-resource="$emit('preview-resource', $event)" />
            </section>

            <!-- 5. 代码 Diff Tab -->
            <section v-else-if="activeTab === 'diff'" ref="diffPane" class="diff-tab-pane" @scroll.capture.passive="recordActiveScroll">
                <FileDiffViewer
                    v-if="effectiveDiffPayload"
                    :key="activeKey"
                    :file-path="effectiveDiffPayload.filePath"
                    :file-name="effectiveDiffPayload.fileName"
                    :old-content="effectiveDiffPayload.oldContent"
                    :new-content="effectiveDiffPayload.newContent"
                    :raw-diff="effectiveDiffPayload.rawDiff"
                    :start-line="effectiveDiffPayload.startLine"
                    :additions="effectiveDiffPayload.additions"
                    :deletions="effectiveDiffPayload.deletions"
                    :intercepted="effectiveDiffPayload.isIntercepted"
                    :all-files="effectiveDiffPayload.allFiles || allFilesFromSteps"
                    :view-all="effectiveDiffPayload.viewAll"
                    :active-index="effectiveDiffPayload.activeIndex"
                    @close="handleCloseDiff"
                    @select-file="handleDiffFileSelect"
                />
                <div v-else class="detail-placeholder">
                    <div class="placeholder-glyph">📄</div>
                    <h3>暂无代码变动</h3>
                    <p>选择一个代码修改或创建文件的步骤，即可在此查看代码改动细节。</p>
                </div>
            </section>
        </template>
        </template>
    </aside>
</template>

<script setup lang="ts">
import { loadHistoryOutput } from "./historyOutput";
import { computed, onBeforeUnmount, ref, watch } from "vue";
import AgentWorkerStream from "./AgentWorkerStream.vue";
import InspectorCanvasPreview from "./InspectorCanvasPreview.vue";
import InspectorContextPane from "./InspectorContextPane.vue";
import InspectorResourcesPane from "./InspectorResourcesPane.vue";
import { useInspectorTabs } from "./useInspectorTabs";
import InspectorConversationPane from "./InspectorConversationPane.vue";
import type { ConversationReference } from "./conversationReferences";
import type { AgentWorkerItem, WorkerTraceLoader } from "./types";
import type { ChildTaskSnapshot } from "./delegatedTaskState";
import type { AgentHumanIntervention, AgentRunState, AgentRunStateMeta, AgentStepItem, AgentTaskResource, AgentTeamState, AgentTokenUsage, AgentToolStatus, FileDiffPayload, FileChangeChip, LlmParseErrorItem } from "./types";
import type { AgentArtifactInput } from "../../types/artifact";
import { formatClock, formatMilliseconds, formatPayload, renderMarkdown } from "./format";
import AgentTeamDeck from "./AgentTeamDeck.vue";
import FileDiffViewer from "./FileDiffViewer.vue";
import { toolViewComponents } from "./views";
import { inspectorOutput } from "./inspectorOutput";
import { extractDiffFromStep, parseStepFileChanges, aggregateFileChips, diffPayloadFromChip } from "./diffUtils";
import { extractSubagentsFromStep, formatFinding } from "./workerUtils";

const props = withDefaults(
    defineProps<{
        sessionId?: string;
        mainRunId?: string | null;
        childTasks?: ChildTaskSnapshot[];
        loadWorkerTrace?: WorkerTraceLoader;
        collapsed?: boolean;
        maximized?: boolean;
        runState: AgentRunState;
        stateMeta: AgentRunStateMeta;
        statusDescription: string;
        elapsedLabel: string;
        tokenUsage: AgentTokenUsage | null;
        completedToolCount: number;
        failedToolCount: number;
        steps?: AgentStepItem[];
        selectedStep: AgentStepItem | null;
        teamStep?: AgentStepItem | null;
        selectedSubpart: "thought" | "tool" | null;
        selectedHuman: AgentHumanIntervention | null;
        selectedActiveThought: boolean;
        activeThoughtText: string;
        resources: AgentTaskResource[];
        isResourcesLoading: boolean;
        resourceLoadError: string;
        finalSummary?: string;
        finalArtifacts?: AgentArtifactInput[];
        activePreviewContent?: import("../../types/artifact").PreviewContent;
        latestContext?: Record<string, unknown> | null;
        currentGoal?: string;
        logContext?: boolean;
        llmParseErrors?: LlmParseErrorItem[];
        teamState?: AgentTeamState;
    }>(),
    {
        steps: () => [],
        finalSummary: "",
        finalArtifacts: () => [],
        activePreviewContent: "",
        latestContext: null,
        currentGoal: "",
        logContext: false,
        llmParseErrors: () => [],
    }
);

const emit = defineEmits<{
    "refresh-resources": [];
    "reference-conversation": [item: ConversationReference];
    "preview-resource": [resource: AgentTaskResource];
    "agent-submit": [data: any];
    "agent-cancel": [reason: string];
    "select-step": [id: string];
    "clear-team-step": [];
    "open-diff": [diffPayload: any];
    "open-preview": [code: import("../../types/artifact").PreviewContent];
    "close": [];
    "toggle-maximize": [];
}>();

const showMetrics = ref(false);
const renderedActiveThought = computed(() => renderMarkdown(props.activeThoughtText, { cache: false }));
const displayedWorkersList = computed(() => props.teamState?.workers || []);
const customDiffPayload = ref<FileDiffPayload | null>(null);

const allFilesFromSteps = computed<FileDiffPayload[]>(() => {
    const rawChips: FileChangeChip[] = [];
    for (const step of props.steps || []) {
        const changes = parseStepFileChanges(step);
        const candidateChips = (changes.chips && changes.chips.length > 0)
            ? changes.chips
            : (changes.chip ? [changes.chip] : []);
        for (const c of candidateChips) {
            if (!c.isIntercepted && ((c.additions || 0) > 0 || (c.deletions || 0) > 0 || c.actionKind === 'modify' || c.actionKind === 'create' || c.actionKind === 'delete')) {
                rawChips.push(c);
            }
        }
    }
    return aggregateFileChips(rawChips).map(diffPayloadFromChip);
});

const stepPane = ref<HTMLElement>();
const teamPane = ref<HTMLElement>();
const contextPane = ref<HTMLElement>();
const resourcesPane = ref<HTMLElement>();
const diffPane = ref<HTMLElement>();
const tabStrip = ref<HTMLElement>();
const canvasRef = ref<InstanceType<typeof InspectorCanvasPreview> | null>(null);
const previewPane = computed(() => canvasRef.value?.scrollEl);

const {
    selectedAgentId, activeTab, opened, activeKey, currentTab, activeStep, selectedStep, selectedSubpart,
    currentStepSubagents, workerTabs, activeWorkerTab, childWorkers, tabs, focusedWorker,
    recordActiveScroll, activate, pinTab, togglePinTab, reorderTab, switchTab, openStep, openDiff, openWorkerDiff, openConversation,
    handleDiffFileSelect, handleCloseDiff, selectWorker, closeTab, closeOtherTabs, closeAllTabs,
} = useInspectorTabs({
    sessionId: () => props.sessionId,
    mainRunId: () => props.mainRunId,
    collapsed: () => props.collapsed,
    steps: () => props.steps,
    selectedStepProp: () => props.selectedStep,
    selectedSubpartProp: () => props.selectedSubpart,
    teamStep: () => props.teamStep,
    childTasks: () => props.childTasks,
    activePreviewContent: () => props.activePreviewContent,
    displayedWorkersList,
    effectiveDiffPayload: () => effectiveDiffPayload.value,
    customDiffPayload,
    allFilesFromSteps,
    extractSubagents: (step, steps, workers) => extractSubagentsFromStep(step, steps, workers),
    emitSelectStep: id => emit("select-step", id),
    panes: { stepPane, previewPane, teamPane, contextPane, resourcesPane, diffPane, tabStrip },
});

watch(
    () => !props.collapsed && activeTab.value === "detail" && selectedSubpart.value !== "thought" ? selectedStep.value : null,
    step => { if (step?.historyOutput) void loadHistoryOutput(step); },
    { immediate: true },
);

const stepDiffPayload = computed<FileDiffPayload | null>(() => extractDiffFromStep(selectedStep.value));
const effectiveDiffPayload = computed<FileDiffPayload | null>(() => customDiffPayload.value || stepDiffPayload.value);
const previewContent = computed(() => currentTab.value?.kind === "preview" ? currentTab.value.preview ?? "" : props.activePreviewContent);

const diffStatsBadge = computed(() => {
    const diff = effectiveDiffPayload.value;
    if (!diff) return null;
    const files = (diff.allFiles && diff.allFiles.length > 0) ? diff.allFiles : allFilesFromSteps.value;
    if (files && files.length > 0) {
        const adds = files.reduce((acc, f) => acc + (f.additions || 0), 0);
        const dels = files.reduce((acc, f) => acc + (f.deletions || 0), 0);
        return { additions: adds, deletions: dels };
    }
    return { additions: diff.additions || 0, deletions: diff.deletions || 0 };
});

function clearTeamStep() {
    selectedAgentId.value = "master";
    emit("clear-team-step");
}
function openStepPreview(step: AgentStepItem, part: "thought" | "tool", owner?: AgentWorkerItem, run?: string | null, steps: AgentStepItem[] = []) {
    openStep(step, part, owner, run, steps, { preview: true });
}

const navBarRef = ref<HTMLElement>();
const navMenu = ref<"add" | "more" | null>(null);
const activeTabIsPreview = computed(() => Boolean(tabs.value.find(t => t.key === activeKey.value)?.preview));
function toggleNavMenu(menu: "add" | "more") {
    navMenu.value = navMenu.value === menu ? null : menu;
}
function onOutsideNavPointerDown(event: PointerEvent) {
    if (!navBarRef.value?.contains(event.target as Node | null)) navMenu.value = null;
}
watch(navMenu, open => {
    if (typeof window === "undefined") return;
    if (open) window.addEventListener("pointerdown", onOutsideNavPointerDown, true);
    else window.removeEventListener("pointerdown", onOutsideNavPointerDown, true);
});
onBeforeUnmount(() => {
    if (typeof window !== "undefined") window.removeEventListener("pointerdown", onOutsideNavPointerDown, true);
});

const dragKey = ref("");
const dropKey = ref("");
function onTabDragStart(key: string, event: DragEvent) {
    dragKey.value = key;
    if (event.dataTransfer) {
        event.dataTransfer.effectAllowed = "move";
        event.dataTransfer.setData("text/plain", key);
    }
}
function onTabDrop(key: string) {
    reorderTab(dragKey.value, key);
    onTabDragEnd();
}
function onTabDragEnd() {
    dragKey.value = "";
    dropKey.value = "";
}

defineExpose({
    setTab: switchTab,
    openConversation,
    switchTab,
    selectWorker,
    openStep,
    openDiff,
    activeTab,
    workerTabs,
});
const copiedKey = ref<string | null>(null);
let copyTimer: ReturnType<typeof setTimeout> | null = null;

async function copyText(text: string, label: string) {
    if (!text) return;
    try {
        await navigator.clipboard.writeText(text);
        copiedKey.value = label;
        if (copyTimer) clearTimeout(copyTimer);
        copyTimer = setTimeout(() => {
            copiedKey.value = null;
        }, 2000);
    } catch (e) {
        console.error("复制失败:", e);
    }
}

const formattedInput = computed(() => {
    if (!selectedStep.value) return "";
    return formatPayload(selectedStep.value.rawParams ?? selectedStep.value.params ?? {});
});

const formattedOutput = computed(() => {
    if (!selectedStep.value) return "";
    const detail = selectedStep.value.historyOutput;
    if (detail) return detail.value === undefined ? "" : formatPayload(detail.value);
    return formatPayload(selectedStep.value.rawResult ?? selectedStep.value.result ?? {});
});

const outputDisplay = computed(() => inspectorOutput(selectedStep.value, formattedOutput.value));
const stepErrorText = computed(() => outputDisplay.value.error);

const contextTurnsCount = computed(() => {
    const ctx = props.latestContext;
    if (!ctx) return 0;
    const inner = ctx.context as Record<string, unknown> | undefined;
    const list = ctx.turns_history || inner?.turns_history;
    const sys = ctx.system_prompt || inner?.system_prompt;
    return (Array.isArray(list) ? list.length : 0) + (typeof sys === "string" && sys.trim() ? 1 : 0);
});

function statusLabel(status: AgentToolStatus) { return { pending: "等待", running: "执行中", succeeded: "完成", failed: "失败", challenged: "验证未闭合" }[status] || "未知"; }
</script>

<style scoped>
.team-toolbar { display: flex; justify-content: space-between; gap: 8px; margin-bottom: 9px; }
.team-toolbar button {
    padding: 5px 8px;
    border: 1px solid rgba(var(--theme-foreground-rgb), .15);
    border-radius: 5px;
    color: var(--theme-text-secondary, #a4a9b5);
    background: var(--theme-bg-raised, #20232a);
    cursor: pointer;
}
.team-toolbar button:hover { color: var(--theme-text-primary, #f3f4f6); }

.manus-inspector {
    display: flex;
    min-width: 0;
    min-height: 0;
    container: inspector / inline-size;
    font-size: var(--agent-body, 14px);
    height: 100%;
    max-height: 100%;
    flex-direction: column;
    border-left: 1px solid rgba(var(--theme-foreground-rgb), 0.08);
    color: var(--theme-text-primary, #dedee1);
    background: var(--theme-bg-panel, #18181b);
    overflow: hidden;
}

/* 纯净画布顶栏 */
.canvas-top-bar {
    display: flex;
    flex-wrap: wrap;
    gap: 6px;
    align-items: center;
    justify-content: space-between;
    padding: 0 12px;
    min-height: 40px;
    border-bottom: 1px solid rgba(var(--theme-foreground-rgb), 0.08);
    background: var(--theme-bg-panel, #18181b);
}
.canvas-actions {
    display: flex;
    align-items: center;
    gap: 6px;
}
.btn-canvas-action {
    display: inline-flex;
    align-items: center;
    gap: 5px;
    padding: 4px 8px;
    border-radius: 6px;
    border: 1px solid rgba(var(--theme-foreground-rgb), 0.12);
    background: rgba(var(--theme-foreground-rgb), 0.05);
    color: var(--theme-text-primary, #e4e4e7);
    font-size: var(--agent-secondary, 13px);
    font-weight: 500;
    cursor: pointer;
    transition: all 0.15s ease;
}
.btn-canvas-action:hover {
    background: rgba(var(--theme-foreground-rgb), 0.12);
    color: var(--theme-text-primary, #ffffff);
    border-color: rgba(var(--theme-foreground-rgb), 0.2);
}
.btn-exit-canvas {
    display: inline-flex;
    align-items: center;
    gap: 5px;
    padding: 4px 10px;
    border-radius: 6px;
    border: 1px solid rgba(var(--theme-foreground-rgb), 0.12);
    background: rgba(var(--theme-foreground-rgb), 0.06);
    color: var(--theme-text-primary, #d4d4d8);
    font-size: var(--agent-secondary, 13px);
    font-weight: 550;
    cursor: pointer;
    transition: all 0.15s ease;
}
.btn-exit-canvas:hover {
    background: rgba(var(--theme-foreground-rgb), 0.12);
    color: var(--theme-text-primary, #ffffff);
}
.canvas-title {
    display: flex;
    align-items: center;
    gap: 6px;
    font-size: var(--agent-body, 14px);
    font-weight: 650;
    color: var(--theme-text-primary, #f4f4f5);
}
.pulse-dot {
    color: var(--theme-status-warning, #fbbf24);
    font-size: var(--agent-caption, 12px);
    animation: pulse 2s infinite;
}
@keyframes pulse {
    0%, 100% { opacity: 1; }
    50% { opacity: 0.4; }
}

.canvas-viewport {
    position: relative;
    flex: 1;
    min-height: 0;
    width: 100%;
    overflow: hidden;
    background: var(--theme-bg-base, #141416);
}
.full-height-preview {
    height: 100% !important;
    border: none !important;
    border-radius: 0 !important;
    margin: 0 !important;
}
.full-height-preview :deep(.card-body) {
    height: 100% !important;
}

.canvas-scroll-content {
    height: 100%;
    overflow-y: auto;
    padding: 16px 18px;
}

/* 标准详情顶栏 */
.inspector-top {
    display: flex;
    align-items: center;
    justify-content: space-between;
    padding: 12px 16px 4px;
    gap: 8px;
    flex: none;
}
.inspector-top h2 { margin: 0; font-size: var(--agent-heading, 16px); font-weight: 650; white-space: nowrap; }
.inspector-top-controls { display: flex; min-width: 0; align-items: center; gap: 8px; }
.status-toggle {
    display: flex;
    align-items: center;
    min-width: 0;
    gap: 7px;
    padding: 6px 8px;
    border: 0;
    border-radius: 7px;
    font: inherit;
    font-size: var(--agent-caption);
    background: transparent;
    color: var(--theme-text-secondary);
    cursor: pointer;
}
.status-toggle:hover, .status-toggle[aria-expanded="true"] { background: var(--theme-bg-raised); }
.status-toggle[aria-expanded="true"] svg { transform: rotate(180deg); }
.status-toggle span:first-child { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
.status-toggle .elapsed { font-variant-numeric: tabular-nums; }
.status-toggle svg, .btn-close-inspector { flex: none; }
.btn-close-inspector {
    display: grid;
    width: 22px;
    height: 22px;
    place-items: center;
    border: 1px solid rgba(var(--theme-foreground-rgb), 0.1);
    border-radius: 5px;
    background: rgba(var(--theme-foreground-rgb), 0.04);
    color: var(--theme-text-secondary, #a1a1aa);
    cursor: pointer;
    transition: all 0.15s ease;
    padding: 0;
}
.btn-close-inspector:hover {
    border-color: rgba(var(--theme-foreground-rgb), 0.25);
    color: var(--theme-text-primary, #ffffff);
    background: rgba(var(--theme-foreground-rgb), 0.12);
}
.inspector-metrics {
    display: grid;
    grid-template-columns: repeat(auto-fit, minmax(76px, 1fr));
    gap: 10px;
    margin: 6px 14px;
    padding: 12px;
    background: var(--theme-bg-base);
    border-radius: 9px;
    flex: none;
    max-height: 25vh;
    overflow: auto;
    font-variant-numeric: tabular-nums;
}
.inspector-metrics p {
    grid-column: 1/-1;
    margin: 0;
    overflow-wrap: anywhere;
    color: var(--theme-text-secondary);
    line-height: 1.55;
    font-size: var(--agent-secondary);
}
.inspector-metrics div { display: grid; gap: 3px; white-space: nowrap; }
.inspector-metrics span { color: var(--theme-text-secondary); font-size: var(--agent-secondary, 13px); }
.inspector-metrics strong { color: var(--theme-text-primary); font-size: var(--agent-body, 14px); font-weight: 600; }
.inspector-metrics .danger { color: var(--theme-status-danger, #ff4757); }

.detail-tabs {
    display: flex;
    gap: 4px;
    padding: 0 10px;
    flex: none;
    flex-wrap: nowrap;
    overflow-x: auto;
    border-bottom: 1px solid rgba(var(--theme-foreground-rgb), 0.09);
    scrollbar-width: none;
}
.detail-tabs i { font-style: normal; font-size: var(--agent-caption); }
@container inspector (max-width: 480px) {
    .detail-tabs .tab-badge-diff, .detail-tabs i { display: none; }
    .detail-tabs { gap: 0; padding-inline: 6px; }
    .detail-tabs button { flex: 1 0 auto; }
}
@container inspector (max-width: 355px) {
    .inspector-top { padding-inline: 10px; }
    .status-toggle .elapsed { display: none; }
    .detail-tabs button { font-size: 12px; }
}
.detail-tabs button {
    display: inline-flex;
    align-items: center;
    justify-content: center;
    gap: 4px;
    padding: 10px 6px;
    border: 0;
    border-radius: 5px 5px 0 0;
    color: var(--theme-text-secondary, #a1a1aa);
    cursor: pointer;
    background: transparent;
    font: inherit;
    font-size: var(--agent-secondary, 13px);
    font-weight: 550;
    white-space: nowrap;
    transition: all 0.15s;
    flex-shrink: 0;
}
.detail-tabs button:hover {
    color: var(--theme-text-primary, #ffffff);
    background: rgba(var(--theme-foreground-rgb), 0.04);
}
.detail-tabs button.active {
    color: var(--theme-text-primary);
    box-shadow: inset 0 -2px var(--theme-status-info, #38bdf8);
    font-weight: 650;
}

.tab-badge-diff {
    display: inline-flex;
    align-items: center;
    gap: 3px;
    font-size: var(--agent-caption, 12px);
    font-family: ui-monospace, SFMono-Regular, Menlo, Monaco, Consolas, monospace;
    font-weight: 600;
    margin-left: 2px;
}
.tab-badge-diff .stat-add {
    color: var(--theme-status-success, #4ade80);
}
.tab-badge-diff .stat-del {
    color: var(--theme-status-danger, #f87171);
}

.diff-tab-pane {
    flex: 1 1 0%;
    height: 0;
    min-height: 0;
    overflow: hidden;
    display: flex;
    flex-direction: column;
}

.step-diff-banner {
    display: flex;
    align-items: center;
    justify-content: space-between;
    margin-top: 10px;
    padding: 7px 12px;
    border-radius: 6px;
    background: rgba(56, 189, 248, 0.08);
    border: 1px solid rgba(56, 189, 248, 0.22);
    cursor: pointer;
    transition: all 0.18s ease;
}
.step-diff-banner:hover {
    background: rgba(56, 189, 248, 0.14);
    border-color: rgba(56, 189, 248, 0.38);
}
.step-diff-banner .banner-left {
    display: flex;
    align-items: center;
    gap: 6px;
    font-size: var(--agent-secondary, 13px);
    font-family: ui-monospace, SFMono-Regular, Menlo, Monaco, Consolas, monospace;
}
.step-diff-banner .banner-file {
    color: var(--theme-text-primary, #e0f2fe);
    font-weight: 600;
}
.step-diff-banner .banner-add {
    color: var(--theme-status-success, #4ade80);
    font-weight: 600;
}
.step-diff-banner .banner-del {
    color: var(--theme-status-danger, #f87171);
    font-weight: 600;
}
.step-diff-banner .banner-action {
    display: flex;
    align-items: center;
    gap: 3px;
    color: var(--theme-status-info, #38bdf8);
    font-size: var(--agent-secondary, 13px);
    font-weight: 550;
}
.inspector-scroll {
    min-height: 0;
    flex: 1 1 0%;
    height: 0;
    padding: 16px clamp(12px, 4cqw, 20px);
    overflow-y: auto !important;
    overflow-x: hidden !important;
    scrollbar-gutter: stable;
    scrollbar-width: thin;
    scrollbar-color: rgba(255, 255, 255, 0.35) transparent;
}
.inspector-scroll::-webkit-scrollbar {
    width: 8px;
}
.inspector-scroll::-webkit-scrollbar-track {
    background: var(--theme-inset-bg, rgba(0, 0, 0, 0.25));
}
.inspector-scroll::-webkit-scrollbar-thumb {
    background: rgba(var(--theme-foreground-rgb), 0.32);
    border-radius: 4px;
    border: 1px solid var(--theme-border, rgba(0, 0, 0, 0.4));
}
.inspector-scroll::-webkit-scrollbar-thumb:hover {
    background: rgba(var(--theme-foreground-rgb), 0.55);
}

.detail-placeholder { display: grid; min-height: 240px; place-content: center; text-align: center; }
.placeholder-glyph { margin-bottom: 8px; color: var(--theme-text-secondary, #a1a1aa); font-size: 24px; }
.detail-placeholder h3 { margin: 0; color: var(--theme-text-primary, #e4e4e7); font-size: var(--agent-body, 14px); font-weight: 600; }
.detail-placeholder p { max-width: 240px; margin: 6px auto 0; color: var(--theme-text-secondary, #a1a1aa); font-size: var(--agent-secondary, 13px); line-height: 1.6; }

.selected-step-heading { padding: 2px 0 16px; border-bottom: 1px solid rgba(var(--theme-foreground-rgb), 0.08); }
.selected-step-heading > span { color: var(--theme-text-secondary, #a1a1aa); font-size: var(--agent-caption, 12px); font-weight: 700; }
.selected-step-heading h3 { margin: 6px 0 4px; color: var(--theme-text-primary, #f4f4f5); font-size: var(--agent-heading, 16px); font-weight: 600; word-break: break-word; }
.selected-step-heading p { margin: 0; color: var(--theme-text-secondary, #a1a1aa); font-size: var(--agent-secondary, 13px); line-height: 1.6; }

/* 🤖 本步骤派发的子 Agent 概览卡片 */
.subagents-step-deck {
    margin-bottom: 12px;
    background: var(--theme-bg-panel, #181822);
    border: 1px solid rgba(56, 189, 248, 0.25);
    border-radius: 8px;
    padding: 10px;
    display: flex;
    flex-direction: column;
    gap: 8px;
}

.subagents-deck-header {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 8px;
}

.deck-title-box {
    display: flex;
    align-items: center;
    gap: 6px;
}

.deck-icon {
    font-size: var(--agent-heading, 16px);
}

.deck-title-box h4 {
    margin: 0;
    font-size: var(--agent-secondary, 13px);
    font-weight: 700;
    color: var(--theme-status-info, #38bdf8);
}

.btn-jump-team-deck {
    background: rgba(56, 189, 248, 0.12);
    border: 1px solid rgba(56, 189, 248, 0.3);
    color: var(--theme-status-info, #38bdf8);
    font-size: var(--agent-caption, 12px);
    font-weight: 600;
    padding: 2px 7px;
    border-radius: 4px;
    cursor: pointer;
    transition: all 0.15s ease;
}

.btn-jump-team-deck:hover {
    background: rgba(56, 189, 248, 0.25);
    border-color: #38bdf8;
}

.subagents-card-grid {
    display: flex;
    flex-direction: column;
    gap: 6px;
}

.subagent-mini-card {
    background: var(--theme-inset-bg, rgba(0, 0, 0, 0.25));
    border: 1px solid rgba(var(--theme-foreground-rgb), 0.06);
    border-radius: 6px;
    padding: 6px 8px;
    display: flex;
    flex-direction: column;
    gap: 4px;
}

.mini-card-head {
    display: flex;
    align-items: center;
    gap: 6px;
}

.sub-role-pill {
    font-size: var(--agent-caption, 12px);
    font-weight: 700;
    padding: 1px 4px;
    border-radius: 3px;
    background: rgba(56, 189, 248, 0.2);
    color: var(--theme-status-info, #38bdf8);
}

.sub-name-text {
    font-size: var(--agent-caption, 12px);
    color: var(--theme-text-primary, #f4f4f5);
    flex: 1;
    white-space: nowrap;
    overflow: hidden;
    text-overflow: ellipsis;
}

.sub-status-pill {
    font-size: var(--agent-caption, 12px);
    padding: 1px 5px;
    border-radius: 3px;
    text-transform: capitalize;
}

.sub-status-pill.status-succeeded {
    background: rgba(52, 211, 153, 0.15);
    color: var(--theme-status-success, #34d399);
}

.sub-status-pill.status-running {
    background: rgba(56, 189, 248, 0.15);
    color: var(--theme-status-info, #38bdf8);
}

.sub-task-text {
    margin: 0;
    font-size: var(--agent-caption, 12px);
    color: var(--theme-text-secondary, #a1a1aa);
    line-height: 1.35;
}

.sub-finding-highlight {
    display: flex;
    align-items: flex-start;
    gap: 4px;
    font-size: var(--agent-caption, 12px);
    color: var(--theme-status-warning, #fef08a);
    background: rgba(234, 179, 8, 0.08);
    border: 1px solid rgba(234, 179, 8, 0.15);
    padding: 3px 6px;
    border-radius: 4px;
}

.highlight-icon {
    font-size: var(--agent-caption, 12px);
}

.highlight-text {
    flex: 1;
    word-break: break-word;
}

.highlight-count-tag {
    font-size: var(--agent-caption, 12px);
    font-weight: 700;
    color: var(--theme-status-warning, #fef08a);
    background: rgba(234, 179, 8, 0.2);
    padding: 0 4px;
    border-radius: 3px;
    flex-shrink: 0;
    margin-left: 2px;
}

.step-meta { display: flex; align-items: center; flex-wrap: wrap; gap: 8px; margin-top: 8px; color: var(--theme-text-secondary, #a1a1aa); font-size: var(--agent-caption, 12px); }
.step-meta b { padding: 2px 7px; border-radius: 5px; font-weight: 500; }
.step-meta .status-running { color: var(--theme-text-primary, #f4f4f5); background: var(--theme-bg-raised, #27272a); }
.step-meta .status-succeeded { color: var(--theme-status-success, #2ed573); background: rgba(46, 213, 115, 0.12); }
.step-meta .status-failed { color: var(--theme-status-danger, #ff4757); background: rgba(255, 71, 87, 0.12); }
.step-meta .status-challenged { color: var(--theme-status-warning, #e6a23c); background: rgba(230, 162, 60, 0.14); border: 1px solid rgba(230, 162, 60, 0.28); }
.step-meta em { font-style: normal; }

.step-explanation { margin: 12px 0; color: var(--theme-text-secondary, #a1a1aa); font-size: var(--agent-body, 14px); line-height: 1.65; }
.narrative-copy { margin: 8px 0 0; color: var(--theme-text-primary, #d4d4d8); font-size: var(--agent-body, 14px); line-height: 1.7; white-space: pre-wrap; word-break: break-word; }
.step-meta .thought { color: var(--theme-status-accent, #a78bfa); background: rgba(167, 139, 250, 0.12); }
.step-meta .human { color: var(--theme-status-warning, #fbbf24); background: rgba(251, 191, 36, 0.12); }

/* 错误诊断高亮卡片 */
.error-diagnostic-card {
    margin-top: 14px;
    padding: 10px 12px;
    border: 1px solid rgba(255, 71, 87, 0.35);
    border-radius: 8px;
    background: rgba(255, 71, 87, 0.08);
}
.error-diagnostic-card .card-header {
    display: flex;
    align-items: center;
    justify-content: space-between;
    margin-bottom: 8px;
}
.error-badge {
    color: var(--theme-status-danger, #ff4757);
    font-size: var(--agent-secondary, 13px);
    font-weight: 650;
}
.error-pre {
    margin: 0;
    color: var(--theme-status-danger, #ff6b81);
    font: var(--agent-code, 13px)/1.65 ui-monospace, SFMono-Regular, Menlo, monospace;
    white-space: pre-wrap;
    overflow-wrap: anywhere;
    max-height: 200px;
    overflow-y: auto;
}

/* 数据段与复制按钮 */
.data-section { margin-top: 14px; }
.payload-accordion > summary h4::before { content: '▶ '; }
.payload-accordion[open] > summary h4::before { content: '▼ '; }
.section-title-row {
    display: flex;
    align-items: center;
    justify-content: space-between;
    margin-bottom: 6px;
}
.section-title-row h4 {
    margin: 0;
    color: var(--theme-text-secondary, #a1a1aa);
    font-size: var(--agent-secondary, 13px);
    font-weight: 600;
    letter-spacing: .04em;
}
.btn-copy {
    display: inline-flex;
    align-items: center;
    gap: 4px;
    padding: 3px 8px;
    border: 1px solid rgba(var(--theme-foreground-rgb), 0.12);
    border-radius: 4px;
    background: rgba(var(--theme-foreground-rgb), 0.05);
    color: var(--theme-text-primary, #d4d4d8);
    font-size: var(--agent-caption, 12px);
    font-weight: 550;
    cursor: pointer;
    transition: all 0.15s ease;
}
.btn-copy:hover {
    border-color: rgba(var(--theme-foreground-rgb), 0.25);
    background: rgba(var(--theme-foreground-rgb), 0.12);
    color: var(--theme-text-primary, #ffffff);
}
.btn-copy.danger {
    border-color: rgba(255, 71, 87, 0.3);
    color: var(--theme-status-danger, #ff6b81);
}
.btn-copy.danger:hover {
    background: rgba(255, 71, 87, 0.18);
    color: var(--theme-text-primary, #fff);
}
.btn-copy.small {
    padding: 2px 6px;
    font-size: var(--agent-caption, 12px);
}

.code-pre {
    max-height: clamp(200px, 36vh, 480px);
    margin: 0;
    padding: 12px 14px;
    overflow: auto;
    border-radius: 8px;
    color: var(--theme-text-primary, #d4d4d8);
    background: var(--theme-bg-base, #141416);
    font: var(--agent-code, 13px)/1.65 ui-monospace, SFMono-Regular, Menlo, monospace;
    white-space: pre-wrap;
    overflow-wrap: anywhere;
}

/* 上下文调试面板样式 */
.context-pane {
    display: flex;
    flex-direction: column;
    gap: 12px;
}
.context-heading h3 {
    margin: 0;
    color: var(--theme-text-primary, #f4f4f5);
    font-size: var(--agent-body, 14px);
    font-weight: 650;
}
.context-heading p {
    margin: 3px 0 0;
    color: var(--theme-text-secondary, #a1a1aa);
    font-size: var(--agent-caption, 12px);
}

.context-card {
    padding: 10px 12px;
    border: 1px solid rgba(var(--theme-foreground-rgb), 0.08);
    border-radius: 8px;
    background: var(--theme-bg-panel, #1f1f23);
}

/* Token 容量与自适应压缩监控卡片样式 */
.budget-status-card {
    border-color: rgba(56, 189, 248, 0.2);
    background: linear-gradient(180deg, rgba(56, 189, 248, 0.04) 0%, var(--theme-bg-panel, rgba(31, 31, 35, 1)) 100%);
}
.budget-header {
    display: flex;
    align-items: center;
    justify-content: space-between;
    margin-bottom: 8px;
}
.budget-title {
    display: flex;
    align-items: center;
    gap: 6px;
    font-size: var(--agent-secondary, 13px);
    color: var(--theme-text-primary, #f4f4f5);
}
.budget-icon {
    font-size: var(--agent-body, 14px);
}
.budget-tag {
    padding: 2px 7px;
    border-radius: 10px;
    font-size: var(--agent-caption, 12px);
    font-weight: 650;
}
.budget-tag.safe {
    color: var(--theme-status-success, #4ade80);
    background: rgba(74, 222, 128, 0.12);
    border: 1px solid rgba(74, 222, 128, 0.25);
}
.budget-tag.compacted {
    color: var(--theme-status-warning, #fbbf24);
    background: rgba(251, 191, 36, 0.12);
    border: 1px solid rgba(251, 191, 36, 0.25);
}
.budget-progress-bar {
    height: 4px;
    width: 100%;
    border-radius: 2px;
    background: rgba(var(--theme-foreground-rgb), 0.08);
    overflow: hidden;
    margin-bottom: 8px;
}
.progress-fill {
    height: 100%;
    border-radius: 2px;
    background: linear-gradient(90deg, #38bdf8, #818cf8);
    transition: width 0.3s ease;
}
.progress-fill.near-limit {
    background: linear-gradient(90deg, #fbbf24, #ff4757);
}
.progress-fill.compacted {
    background: linear-gradient(90deg, #a78bfa, #fbbf24);
}
.budget-meta-row {
    display: flex;
    align-items: center;
    justify-content: space-between;
    font-size: var(--agent-caption, 12px);
    color: var(--theme-text-secondary, #a1a1aa);
}
.budget-meta-row b {
    color: var(--theme-text-primary, #d4d4d8);
}
.compaction-notice {
    margin-top: 8px;
    padding: 5px 8px;
    border-radius: 5px;
    background: rgba(251, 191, 36, 0.08);
    border: 1px solid rgba(251, 191, 36, 0.18);
    color: var(--theme-status-warning, #fbbf24);
    font-size: var(--agent-caption, 12px);
    line-height: 1.45;
}

.context-card .card-header {
    display: flex;
    align-items: center;
    justify-content: space-between;
    margin-bottom: 6px;
}
.tag-badge {
    font-size: var(--agent-caption, 12px);
    font-weight: 650;
    color: var(--theme-status-info, #38bdf8);
}
.tag-badge.danger { color: var(--theme-status-danger, #ff4757); }
.tag-badge.memory { color: var(--theme-status-warning, #fbbf24); }

.card-text {
    margin: 0;
    color: var(--theme-text-primary, #d4d4d8);
    font-size: var(--agent-secondary, 13px);
    line-height: 1.6;
    white-space: pre-wrap;
    overflow-wrap: anywhere;
}

.failure-list {
    display: grid;
    gap: 6px;
}
.failure-item {
    padding: 6px 8px;
    border-radius: 6px;
    background: rgba(255, 71, 87, 0.06);
    border: 1px solid rgba(255, 71, 87, 0.15);
}
.failure-item strong {
    color: var(--theme-status-danger, #ff6b81);
    font-size: var(--agent-secondary, 13px);
    display: block;
}
.failure-item p {
    margin: 3px 0 0;
    color: var(--theme-text-secondary, #a1a1aa);
    font-size: var(--agent-caption, 12px);
    line-height: 1.45;
}

.memory-grid {
    display: grid;
    gap: 6px;
}
.memory-item {
    padding: 6px 8px;
    border-radius: 6px;
    background: rgba(251, 191, 36, 0.05);
    border: 1px solid rgba(251, 191, 36, 0.15);
}
.mem-key {
    color: var(--theme-status-warning, #fbbf24);
    font-size: var(--agent-caption, 12px);
    font-weight: 600;
    display: block;
}
.mem-val {
    margin: 2px 0 0;
    color: var(--theme-text-primary, #d4d4d8);
    font-size: var(--agent-secondary, 13px);
    line-height: 1.45;
    white-space: pre-wrap;
    overflow-wrap: anywhere;
}

.context-turns-section {
    display: grid;
    gap: 8px;
    margin-top: 6px;
}
.empty-context-tip {
    padding: 16px 0;
    color: var(--theme-text-secondary, #a1a1aa);
    font-size: var(--agent-secondary, 13px);
    text-align: center;
    line-height: 1.6;
}

.turn-message-card {
    border: 1px solid rgba(var(--theme-foreground-rgb), 0.08);
    border-radius: 7px;
    background: var(--theme-bg-base, #141416);
    overflow: hidden;
}
.turn-message-card.role-system {
    border-color: rgba(167, 139, 250, 0.25);
    background: rgba(167, 139, 250, 0.03);
}
.turn-message-card.role-user {
    border-color: rgba(56, 189, 248, 0.2);
    background: rgba(56, 189, 248, 0.02);
}
.turn-message-card.role-assistant {
    border-color: rgba(74, 222, 128, 0.2);
    background: rgba(74, 222, 128, 0.02);
}
.turn-message-card.role-archive {
    border-color: rgba(251, 191, 36, 0.35);
    background: linear-gradient(180deg, rgba(251, 191, 36, 0.06) 0%, var(--theme-bg-base, rgba(20, 20, 22, 1)) 100%);
    box-shadow: inset 0 0 12px rgba(251, 191, 36, 0.04);
}

/* 消息分类筛选胶囊与折叠样式 */
.context-filter-pills {
    display: flex;
    flex-wrap: wrap;
    gap: 6px;
    margin: 4px 0 8px;
}
.filter-pill {
    padding: 3px 9px;
    border: 1px solid rgba(var(--theme-foreground-rgb), 0.1);
    border-radius: 12px;
    background: rgba(var(--theme-foreground-rgb), 0.03);
    color: var(--theme-text-secondary, #a1a1aa);
    font-size: var(--agent-caption, 12px);
    font-weight: 500;
    cursor: pointer;
    transition: all 0.15s ease;
}
.filter-pill:hover {
    color: var(--theme-text-primary, #f4f4f5);
    background: rgba(var(--theme-foreground-rgb), 0.08);
}
.filter-pill.active {
    border-color: rgba(56, 189, 248, 0.4);
    background: rgba(56, 189, 248, 0.12);
    color: var(--theme-status-info, #38bdf8);
    font-weight: 650;
}

.turn-header {
    display: flex;
    align-items: center;
    justify-content: space-between;
    padding: 6px 10px;
    border-bottom: 1px solid rgba(var(--theme-foreground-rgb), 0.05);
    background: rgba(var(--theme-foreground-rgb), 0.02);
    cursor: pointer;
    user-select: none;
    transition: background 0.15s ease;
}
.turn-header:hover {
    background: rgba(var(--theme-foreground-rgb), 0.04);
}
.collapse-arrow {
    font-size: var(--agent-caption, 12px);
    color: var(--theme-text-secondary, #a1a1aa);
    width: 10px;
    display: inline-block;
}
.turn-body-snippet {
    padding: 7px 10px;
    color: var(--theme-text-secondary, #a1a1aa);
    font: var(--agent-code, 13px)/1.65 ui-monospace, SFMono-Regular, Menlo, monospace;
    cursor: pointer;
    background: var(--theme-inset-bg, rgba(0, 0, 0, 0.2));
    transition: background 0.15s ease;
}
.turn-body-snippet:hover {
    background: rgba(var(--theme-foreground-rgb), 0.03);
    color: var(--theme-text-secondary, #a1a1aa);
}
.snippet-expand {
    color: var(--theme-status-info, #38bdf8);
    font-size: var(--agent-caption, 12px);
}
.role-badge {
    display: flex;
    align-items: center;
    gap: 6px;
    font-size: var(--agent-secondary, 13px);
    font-weight: 600;
}
.badge-system span { color: var(--theme-status-accent, #a78bfa); }
.badge-user span { color: var(--theme-status-info, #38bdf8); }
.badge-assistant span { color: var(--theme-status-success, #4ade80); }
.badge-archive span { color: var(--theme-status-warning, #fbbf24); font-weight: 800; }
.role-badge small {
    color: var(--theme-text-secondary, #a1a1aa);
    font-size: var(--agent-caption, 12px);
    font-weight: normal;
}

.turn-body {
    margin: 0;
    padding: 10px;
    max-height: 280px;
    overflow-y: auto;
    color: var(--theme-text-primary, #d4d4d8);
    font: var(--agent-code, 13px)/1.65 ui-monospace, SFMono-Regular, Menlo, monospace;
    white-space: pre-wrap;
    overflow-wrap: anywhere;
}

/* 资源面板样式 */
.resources-heading { display: flex; align-items: flex-start; justify-content: space-between; gap: 8px; }
.resources-heading h3 { margin: 0; color: var(--theme-text-primary, #f4f4f5); font-size: var(--agent-body, 14px); font-weight: 650; }
.resources-heading p { margin: 3px 0 0; color: var(--theme-text-secondary, #a1a1aa); font-size: var(--agent-caption, 12px); }
.resources-heading button, .resource-row button { border: 1px solid rgba(var(--theme-foreground-rgb), 0.12); border-radius: 5px; padding: 4px 8px; color: var(--theme-text-primary, #d4d4d8); cursor: pointer; background: var(--theme-bg-raised, #27272a); font: inherit; font-size: var(--agent-caption, 12px); }
.resources-heading button:hover, .resource-row button:hover { background: var(--theme-bg-muted, #3f3f46); color: var(--theme-text-primary, #fff); }
.resources-heading button:disabled { cursor: wait; opacity: .55; }
.resource-error { color: var(--theme-status-danger, #ff4757); font-size: var(--agent-secondary, 13px); line-height: 1.6; }
.resource-placeholder { padding: 22px 0; color: var(--theme-text-secondary, #a1a1aa); font-size: var(--agent-secondary, 13px); line-height: 1.7; }
.resource-row { margin-top: 10px; padding: 10px; border: 1px solid rgba(var(--theme-foreground-rgb), 0.08); border-radius: 7px; background: var(--theme-bg-panel, #1f1f23); }
.resource-row > span { color: var(--theme-text-secondary, #a1a1aa); font-size: var(--agent-caption, 12px); font-weight: 700; }
.resource-row h4 { margin: 4px 0 3px; color: var(--theme-text-primary, #f4f4f5); font-size: var(--agent-body, 14px); font-weight: 600; }
.resource-row p { margin: 0; color: var(--theme-text-secondary, #a1a1aa); font-size: var(--agent-caption, 12px); line-height: 1.5; }
.resource-row footer { display: flex; align-items: center; justify-content: space-between; gap: 8px; margin-top: 8px; }
.resource-row small { color: var(--theme-text-secondary, #a1a1aa); font-size: var(--agent-caption, 12px); }

/* 模型解析异常卡片样式 */
.parse-error-card {
    border-color: rgba(239, 68, 68, 0.35);
    background: rgba(239, 68, 68, 0.05);
}
.parse-error-list {
    display: flex;
    flex-direction: column;
    gap: 12px;
    margin-top: 8px;
}
.parse-error-item {
    padding: 10px;
    border-radius: 8px;
    border: 1px solid rgba(239, 68, 68, 0.2);
    background: var(--theme-inset-bg, rgba(0, 0, 0, 0.35));
    display: flex;
    flex-direction: column;
    gap: 8px;
}
.parse-error-meta {
    display: flex;
    align-items: center;
    justify-content: space-between;
    font-size: var(--agent-secondary, 13px);
    color: var(--theme-status-danger, #fca5a5);
}
.parse-error-reason {
    font-size: var(--agent-secondary, 13px);
    color: var(--theme-status-danger, #ef4444);
    line-height: 1.5;
}
.parse-error-reason b {
    color: var(--theme-status-danger, #f87171);
}
.parse-error-thinking b,
.parse-error-raw b {
    display: block;
    font-size: var(--agent-caption, 12px);
    color: var(--theme-text-secondary, #a1a1aa);
    margin-bottom: 4px;
}
.parse-error-item .pre-block {
    max-height: 220px;
    overflow-y: auto;
    background: var(--theme-bg-deep, #09090b);
    border-color: rgba(239, 68, 68, 0.2);
}

/* 🌟 顶置 Agent 协同导航栏 (置于第一行，永远在右侧最顶部，随时一键切换主调度与各子 Agent) */
.inspector-global-agent-nav {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 8px;
    padding: 6px 10px;
    background: var(--theme-bg-base, #14141a);
    border-bottom: 1px solid rgba(var(--theme-foreground-rgb), 0.08);
    position: sticky;
    top: 0;
    z-index: 20;
    flex-shrink: 0;
}

.worker-tab { display: flex; flex: none; align-items: center; border-radius: 7px; }
.worker-tab.active { background: var(--theme-bg-raised); box-shadow: inset 0 -2px var(--theme-status-info); }
.worker-tab .agent-nav-pill { border: 0; padding: 8px 4px 8px 9px; font-size: 12px; }
.worker-tab .pill-label { max-width: min(164px, 38cqi); }
.worker-tab-close { border: 0; background: transparent; color: var(--theme-text-secondary); font-size: 16px; cursor: pointer; padding: 4px 7px; }
.worker-tab-close:hover { color: var(--theme-text-primary); background: rgba(var(--theme-foreground-rgb),.08); }
.agent-nav-scroll-list {
    display: flex;
    align-items: center;
    gap: 6px;
    overflow-x: auto;
    scrollbar-width: thin;
    min-width: 0;
    flex: 1;
}

.agent-nav-scroll-list::-webkit-scrollbar { height: 4px; }

.agent-nav-pill {
    display: inline-flex;
    align-items: center;
    gap: 5px;
    padding: 6px 9px;
    background: transparent;
    border: 1px solid rgba(var(--theme-foreground-rgb), 0.08);
    border-radius: 5px;
    color: var(--theme-status-info, #94a3b8);
    font-size: var(--agent-secondary, 13px);
    font-weight: 500;
    cursor: pointer;
    white-space: nowrap;
    transition: all 0.15s ease;
    user-select: none;
    flex-shrink: 0;
}

.agent-nav-pill:hover {
    background: rgba(var(--theme-foreground-rgb), 0.08);
    color: var(--theme-text-primary, #e2e8f0);
    border-color: rgba(var(--theme-foreground-rgb), 0.15);
}

.agent-nav-pill.active {
    background: rgba(56, 189, 248, 0.12);
    border-color: rgba(56, 189, 248, 0.4);
    color: var(--theme-status-info, #38bdf8);

}

.pill-icon {
    width: 15px; height: 15px; flex: none; fill: none; stroke: currentColor; stroke-width: 1.5;
}

.pill-label {
    max-width: 158px;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
}

.pill-status-dot {
    width: 6px;
    height: 6px;
    border-radius: 50%;
    background: #64748b;
}

.pill-status-dot.status-running {
    background: #38bdf8;
    box-shadow: 0 0 5px #38bdf8;
}

.pill-status-dot.status-succeeded {
    background: #34d399;
}

.pill-status-badge {
    font-size: var(--agent-caption, 12px);
    padding: 0.5px 4px;
    border-radius: 3px;
    background: rgba(var(--theme-foreground-rgb), 0.06);
    color: var(--theme-status-info, #94a3b8);
}

.pill-status-badge.status-running {
    background: rgba(56, 189, 248, 0.2);
    color: var(--theme-status-info, #38bdf8);
}

.pill-status-badge.status-succeeded {
    background: rgba(34, 197, 94, 0.15);
    color: var(--theme-status-success, #4ade80);
}

.pill-status-badge.status-failed {
    background: rgba(239, 68, 68, 0.15);
    color: var(--theme-status-danger, #f87171);
}

.btn-close-topbar {
    width: 24px;
    height: 24px;
    display: grid;
    place-items: center;
    background: transparent;
    border: none;
    border-radius: 4px;
    color: var(--theme-text-secondary, #a1a1aa);
    cursor: pointer;
    transition: all 0.12s ease;
    flex-shrink: 0;
}

.btn-close-topbar:hover {
    background: rgba(var(--theme-foreground-rgb), 0.08);
    color: var(--theme-text-primary, #f4f4f5);
}

.dedicated-worker-pane {
    padding: 8px 12px;
    flex: 1;
    overflow-y: auto;
}

@media (max-width: 768px) {
    .inspector-top { padding-top: 18px; }
    .inspector-global-agent-nav { padding-top: 15px; }
    .inspector-scroll { padding: 14px; }
}

.worker-tab.is-preview .pill-label { font-style: italic; }
.worker-tab.is-dragging { opacity: .45; }
.worker-tab.drop-target { box-shadow: inset 2px 0 var(--theme-status-info, #38bdf8); }
.agent-nav-actions { display: flex; align-items: center; gap: 3px; flex: none; }
.nav-menu-anchor { position: relative; display: flex; }
.nav-popover {
    position: absolute;
    top: calc(100% + 4px);
    right: 0;
    z-index: 40;
    min-width: 156px;
    padding: 5px;
    display: grid;
    gap: 2px;
    border-radius: 9px;
    border: 1px solid var(--theme-border, rgba(var(--theme-foreground-rgb), 0.14));
    background: var(--theme-bg-panel, #1b1b20);
    box-shadow: 0 10px 28px rgba(0, 0, 0, 0.3);
}
.nav-menu-item {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 10px;
    width: 100%;
    padding: 7px 9px;
    border: 0;
    border-radius: 6px;
    background: transparent;
    color: var(--theme-text-primary, #e4e4e7);
    font: inherit;
    font-size: var(--agent-secondary, 13px);
    text-align: left;
    white-space: nowrap;
    cursor: pointer;
}
.nav-menu-item:hover { background: rgba(var(--theme-foreground-rgb), 0.08); }
.nav-menu-item small { color: var(--theme-text-secondary, #a1a1aa); font-size: var(--agent-caption, 12px); font-variant-numeric: tabular-nums; }
.nav-menu-item.danger { color: var(--theme-status-danger, #f87171); }
</style>
