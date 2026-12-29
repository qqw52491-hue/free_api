<template>
    <div ref="streamShell" class="agent-stream-shell" @click.capture="stopSelectionClick">
        <div v-if="!workerPosition || !followLiveTail" class="stream-sticky-actions">
            <div v-if="!workerPosition" class="stream-view-toggle floating-view-toggle" @click.stop>
                <button
                    type="button"
                    class="toggle-btn"
                    :class="{ active: streamViewMode === 'ambient' }"
                    title="简报模式：完全无框极简叙事流，突出大字号关键突破"
                    @click.stop="setStreamViewMode('ambient')"
                >
                    <span class="toggle-text">🍃 简报</span>
                </button>
                <button
                    type="button"
                    class="toggle-btn"
                    :class="{ active: streamViewMode === 'detailed' }"
                    title="全量模式：阶段卡片与底层工具调用细节"
                    @click.stop="setStreamViewMode('detailed')"
                >
                    <span class="toggle-text">⚡ 全量</span>
                </button>
            </div>
            <Transition name="float-pill">
                <button v-if="!followLiveTail" type="button" class="follow-latest" @click="resumeLiveFollow">{{ isRunning ? "跟随最新输出" : "跳到最新消息" }}</button>
            </Transition>
        </div>
        <AgentQuestionNav v-if="!workerPosition" :marks="questionMarks" :active-id="activeQuestionId" @select="jumpToQuestion" />
    <div ref="streamElement" class="process-tree" data-preview-viewport :class="{ 'is-running': isRunning, 'is-following-tail': followLiveTail }" aria-label="Agent 分层执行过程" @scroll.passive="onStreamScroll">

        <div ref="streamContentElement" class="stream-centered-content" data-selection-gutter :class="{ 'is-ambient': streamViewMode === 'ambient' }">
            <section v-if="!currentGoal && !timelineEntries.length && !visibleLegacyMessages.length" class="empty-conversation">
                <div class="empty-logo">
                    <svg width="22" height="22" viewBox="0 0 24 24" fill="currentColor" stroke="none">
                        <polygon points="13 2 3 14 12 14 11 22 21 10 12 10 13 2"></polygon>
                    </svg>
                </div>
                <h2>有什么可以帮你的？</h2>
                <p>输入一个任务。每个回合会保留自己的过程、成果与总结。</p>
            </section>

            <!-- 早期对话记录 -->
            <section v-if="visibleLegacyMessages.length" class="conversation-history" aria-label="早期对话记录">
                <AgentTimelineList ref="legacyHistoryList" :entries="visibleLegacyMessages" lazy :initial-count="24"
                    :scroll-element="streamElement" :view-active="viewActive" @before-expand="pauseLiveFollow">
                <template #default="{ entry: message }">
                <article
                    :ref="el => setQuestionAnchor(`legacy-${message.id}`, el)" :data-tl="`legacy-${message.id}`" class="saved-message" :class="message.role === 'user' ? 'from-user' : 'from-agent'">
                    <template v-if="message.role === 'agent' || message.role === 'assistant'">
                        <div class="agent-msg-header">
                            <span class="agent-logo-pill"><span class="agent-mark" aria-hidden="true">⚡</span> Free API</span>
                            <time class="msg-clock">{{ formatConversationTime(message.created_at) }}</time>
                            <div class="msg-header-actions">
                                <button
                                    type="button"
                                    class="msg-fork-btn"
                                    :disabled="isRunning"
                                    :title="isRunning ? '任务正在执行中，请等待完成或停止后再分叉' : '分叉此轮回答（以此回答为基准克隆新会话继续探索）'"
                                    @click.stop="$emit('fork', { upToMessageId: message.id })"
                                >
                                    <svg width="12" height="12" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round">
                                        <circle cx="6" cy="6" r="2.5" /><circle cx="18" cy="6" r="2.5" /><circle cx="6" cy="18" r="2.5" />
                                        <path d="M6 8.5v7" /><path d="M18 8.5c0 4-4 4-8.5 5.5" />
                                    </svg>
                                    <span>分叉</span>
                                </button>
                                <button
                                    type="button"
                                    class="msg-copy-btn"
                                    :class="{ copied: copiedMessageId === `legacy-${message.id}` }"
                                    :title="copiedMessageId === `legacy-${message.id}` ? '已复制到剪贴板' : '复制回答内容 (Markdown)'"
                                    @click.stop="copyMessageContent(`legacy-${message.id}`, message.content)"
                                >
                                    <svg v-if="copiedMessageId === `legacy-${message.id}`" width="12" height="12" viewBox="0 0 24 24" fill="none" stroke="#34d399" stroke-width="2.5" stroke-linecap="round" stroke-linejoin="round">
                                        <polyline points="20 6 9 17 4 12" />
                                    </svg>
                                    <svg v-else width="12" height="12" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round">
                                        <rect width="14" height="14" x="8" y="8" rx="2" ry="2" />
                                        <path d="M4 16c-1.1 0-2-.9-2-2V4c0-1.1.9-2 2-2h10c1.1 0 2 .9 2 2" />
                                    </svg>
                                    <span>{{ copiedMessageId === `legacy-${message.id}` ? "已复制" : copyFailedMessageId === `legacy-${message.id}` ? "复制失败" : "复制" }}</span>
                                </button>
                            </div>
                        </div>
                        <div v-deferred-history="true" class="agent-text-body">
                            <RichContentRenderer :content="message.content" :compact-html="true" @open-preview="$emit('open-preview', $event)" />
                        </div>
                    </template>
                    <template v-else>
                        <div class="user-message-bubble">
                            <!-- 📎 附件缩略图与文件卡片预览托盘 (完全复用 AttachmentCard) -->
                            <div v-if="parseUserMessageAttachments(message.content).attachments.length > 0" class="stream-attachments-tray">
                                <AttachmentCard
                                    v-for="(att, aIdx) in parseUserMessageAttachments(message.content).attachments"
                                    :key="aIdx"
                                    :attachment="att"
                                    :session-id="sessionId"
                                    @preview-image="openImagePreview"
                                    @preview-doc="openDocPreview"
                                />
                            </div>
                            <ConversationChips :items="parseUserMessageAttachments(message.content).references"
                                @open="emit('inspect-conversation', $event)" />
                            <CollapsibleUserText
                                v-if="parseUserMessageAttachments(message.content).cleanText"
                                :text="parseUserMessageAttachments(message.content).cleanText"
                            />
                        </div>
                        <div class="msg-side-actions">
                            <time class="msg-clock">{{ formatConversationTime(message.created_at) }}</time>
                            <button
                                type="button"
                                class="msg-fork-btn"
                                :disabled="isRunning"
                                :title="isRunning ? '任务正在执行中，请等待完成或停止后再分叉' : '在此分叉新会话（带入该对话内容作为草稿继续探索）'"
                                @click.stop="$emit('fork', { messageId: message.id })"
                            >
                                <svg width="12" height="12" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round">
                                    <circle cx="6" cy="6" r="2.5" /><circle cx="18" cy="6" r="2.5" /><circle cx="6" cy="18" r="2.5" />
                                    <path d="M6 8.5v7" /><path d="M18 8.5c0 4-4 4-8.5 5.5" />
                                </svg>
                                <span>分叉</span>
                            </button>
                            <button
                                type="button"
                                class="msg-copy-btn"
                                :class="{ copied: copiedMessageId === `legacy-${message.id}` }"
                                :title="copiedMessageId === `legacy-${message.id}` ? '已复制到剪贴板' : '复制消息内容'"
                                @click.stop="copyMessageContent(`legacy-${message.id}`, parseUserMessageAttachments(message.content).cleanText || message.content)"
                            >
                                <svg v-if="copiedMessageId === `legacy-${message.id}`" width="12" height="12" viewBox="0 0 24 24" fill="none" stroke="#34d399" stroke-width="2.5" stroke-linecap="round" stroke-linejoin="round">
                                    <polyline points="20 6 9 17 4 12" />
                                </svg>
                                <svg v-else width="12" height="12" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round">
                                    <rect width="14" height="14" x="8" y="8" rx="2" ry="2" />
                                    <path d="M4 16c-1.1 0-2-.9-2-2V4c0-1.1.9-2 2-2h10c1.1 0 2 .9 2 2" />
                                </svg>
                                <span>{{ copiedMessageId === `legacy-${message.id}` ? "已复制" : copyFailedMessageId === `legacy-${message.id}` ? "复制失败" : "复制" }}</span>
                            </button>
                        </div>
                    </template>
                </article>
                </template>
                </AgentTimelineList>
            </section>

            <AgentTimelineSections ref="timelineSectionsRef" :history="timelineSections.history" :live="timelineSections.live"
                :scroll-element="streamElement" :view-active="viewActive" @before-expand="pauseLiveFollow">
            <template #default="{ entry }">
                <article v-if="entry.type === 'user'" :ref="el => setQuestionAnchor(entry.id, el)" class="user-message" v-live-entry="entry.id" :data-tl="entry.id">
                    <div class="user-message-bubble">
                        <!-- 📎 附件缩略图与文件卡片预览托盘 (完全复用 AttachmentCard) -->
                        <div v-if="parseUserMessageAttachments(entry.content).attachments.length > 0" class="stream-attachments-tray">
                            <AttachmentCard
                                v-for="(att, aIdx) in parseUserMessageAttachments(entry.content).attachments"
                                :key="aIdx"
                                :attachment="att"
                                :session-id="sessionId"
                                @preview-image="openImagePreview"
                                @preview-doc="openDocPreview"
                            />
                        </div>
                        <!-- 用户指令文本 -->
                        <ConversationChips :items="parseUserMessageAttachments(entry.content).references"
                            @open="emit('inspect-conversation', $event)" />
                        <CollapsibleUserText
                            v-if="parseUserMessageAttachments(entry.content).cleanText"
                            :text="parseUserMessageAttachments(entry.content).cleanText"
                        />
                    </div>
                    <div class="msg-side-actions">
                        <time v-if="!workerPosition || workerStart" class="msg-clock">{{ formatClock(workerPosition && workerStart || entry.timestamp) }}</time>
                        <button
                            type="button"
                            class="msg-fork-btn"
                            :disabled="isRunning"
                            :title="isRunning ? '任务正在执行中，请等待完成或停止后再分叉' : '在此分叉新会话（带入该对话内容作为草稿继续探索）'"
                            @click.stop="$emit('fork', { timestampMs: entry.timestamp, promptSeed: parseUserMessageAttachments(entry.content).cleanText || entry.content })"
                        >
                            <svg width="12" height="12" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round">
                                <circle cx="6" cy="6" r="2.5" /><circle cx="18" cy="6" r="2.5" /><circle cx="6" cy="18" r="2.5" />
                                <path d="M6 8.5v7" /><path d="M18 8.5c0 4-4 4-8.5 5.5" />
                            </svg>
                            <span>分叉</span>
                        </button>
                        <button
                            type="button"
                            class="msg-copy-btn"
                            :class="{ copied: copiedMessageId === `user-${entry.id}` }"
                            :title="copiedMessageId === `user-${entry.id}` ? '已复制到剪贴板' : '复制消息内容'"
                            @click.stop="copyMessageContent(`user-${entry.id}`, parseUserMessageAttachments(entry.content).cleanText || entry.content)"
                        >
                            <svg v-if="copiedMessageId === `user-${entry.id}`" width="12" height="12" viewBox="0 0 24 24" fill="none" stroke="#34d399" stroke-width="2.5" stroke-linecap="round" stroke-linejoin="round">
                                <polyline points="20 6 9 17 4 12" />
                            </svg>
                            <svg v-else width="12" height="12" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round">
                                <rect width="14" height="14" x="8" y="8" rx="2" ry="2" />
                                <path d="M4 16c-1.1 0-2-.9-2-2V4c0-1.1.9-2 2-2h10c1.1 0 2 .9 2 2" />
                            </svg>
                            <span>{{ copiedMessageId === `user-${entry.id}` ? "已复制" : copyFailedMessageId === `user-${entry.id}` ? "复制失败" : "复制" }}</span>
                        </button>
                    </div>
                </article>
                <!-- 人工干预：折叠为步骤条内的单行标记（用户的选择/应答），不再渲成独立气泡；
                     有提问快照时内联"问: … → 答: …"，上下文就地可读、无需跳转 -->
                <div
                    v-else-if="entry.type === 'message' && entry.isHuman"
                    class="intervention-marker"
                    :data-tl="entry.id"
                    :title="interventionMarkerText(entry)"
                    @click="$emit('select-human', entry.id)"
                >
                    <span class="intervention-marker-icon">👤</span>
                    <span class="intervention-marker-label">人工干预</span>
                    <span class="intervention-marker-text">{{ interventionMarkerText(entry) }}</span>
                    <span v-if="parseUserMessageAttachments(entry.content).attachments.length" class="intervention-marker-att">📎{{ parseUserMessageAttachments(entry.content).attachments.length }}</span>
                    <button
                        v-if="entry.anchorId"
                        type="button"
                        class="intervention-anchor-btn"
                        title="跳转到该应答对应的步骤位置"
                        @click.stop="scrollToTimelineEntry(entry.anchorId)"
                    >↩</button>
                    <time class="msg-clock">{{ formatClock(entry.timestamp) }}</time>
                </div>
                <article v-else-if="entry.type === 'message'" :ref="el => setQuestionAnchor(entry.id, el)" :data-tl="entry.id" class="saved-message" :class="entry.role === 'user' ? 'from-user' : 'from-agent'" @click="entry.isHuman && $emit('select-human', entry.id)">
                    <template v-if="entry.role === 'agent' || entry.role === 'assistant'">
                        <div class="agent-msg-header">
                            <span class="agent-logo-pill"><span class="agent-mark" aria-hidden="true">⚡</span> Free API</span>
                            <time class="msg-clock">{{ formatClock(entry.timestamp) }}</time>
                            <div class="msg-header-actions">
                                <button
                                    type="button"
                                    class="msg-fork-btn"
                                    :disabled="isRunning"
                                    :title="isRunning ? '任务正在执行中，请等待完成或停止后再分叉' : '分叉此轮回答（以此回答为基准克隆新会话继续探索）'"
                                    @click.stop="$emit('fork', { upToTimestampMs: entry.timestamp })"
                                >
                                    <svg width="12" height="12" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round">
                                        <circle cx="6" cy="6" r="2.5" /><circle cx="18" cy="6" r="2.5" /><circle cx="6" cy="18" r="2.5" />
                                        <path d="M6 8.5v7" /><path d="M18 8.5c0 4-4 4-8.5 5.5" />
                                    </svg>
                                    <span>分叉</span>
                                </button>
                                <button
                                    type="button"
                                    class="msg-copy-btn"
                                    :class="{ copied: copiedMessageId === `entry-${entry.id}` }"
                                    :title="copiedMessageId === `entry-${entry.id}` ? '已复制到剪贴板' : '复制回答内容 (Markdown)'"
                                    @click.stop="copyMessageContent(`entry-${entry.id}`, entry.content)"
                                >
                                    <svg v-if="copiedMessageId === `entry-${entry.id}`" width="12" height="12" viewBox="0 0 24 24" fill="none" stroke="#34d399" stroke-width="2.5" stroke-linecap="round" stroke-linejoin="round">
                                        <polyline points="20 6 9 17 4 12" />
                                    </svg>
                                    <svg v-else width="12" height="12" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round">
                                        <rect width="14" height="14" x="8" y="8" rx="2" ry="2" />
                                        <path d="M4 16c-1.1 0-2-.9-2-2V4c0-1.1.9-2 2-2h10c1.1 0 2 .9 2 2" />
                                    </svg>
                                    <span>{{ copiedMessageId === `entry-${entry.id}` ? "已复制" : copyFailedMessageId === `entry-${entry.id}` ? "复制失败" : "复制" }}</span>
                                </button>
                            </div>
                        </div>
                        <div v-deferred-history="historyEntryIds.has(entry.id)" class="agent-text-body">
                            <RichContentRenderer :content="entry.content" :compact-html="true" @open-preview="$emit('open-preview', $event)" />
                        </div>
                    </template>
                    <template v-else>
                        <div class="user-message-bubble">
                            <span v-if="entry.isHuman" class="intervention-indicator">人工干预输入</span>
                            <!-- 📎 附件缩略图与文件卡片预览托盘 (完全复用 AttachmentCard) -->
                            <div v-if="parseUserMessageAttachments(entry.content).attachments.length > 0" class="stream-attachments-tray">
                                <AttachmentCard
                                    v-for="(att, aIdx) in parseUserMessageAttachments(entry.content).attachments"
                                    :key="aIdx"
                                    :attachment="att"
                                    :session-id="sessionId"
                                    @preview-image="openImagePreview"
                                    @preview-doc="openDocPreview"
                                />
                            </div>
                            <ConversationChips :items="parseUserMessageAttachments(entry.content).references"
                                @open="emit('inspect-conversation', $event)" />
                            <CollapsibleUserText
                                v-if="parseUserMessageAttachments(entry.content).cleanText"
                                :text="parseUserMessageAttachments(entry.content).cleanText"
                            />
                        </div>
                        <div class="msg-side-actions">
                            <time class="msg-clock">{{ formatClock(entry.timestamp) }}</time>
                            <button
                                type="button"
                                class="msg-fork-btn"
                                :disabled="isRunning"
                                :title="isRunning ? '任务正在执行中，请等待完成或停止后再分叉' : '在此分叉新会话（带入该对话内容作为草稿继续探索）'"
                                @click.stop="$emit('fork', { timestampMs: entry.timestamp })"
                            >
                                <svg width="12" height="12" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round">
                                    <circle cx="6" cy="6" r="2.5" /><circle cx="18" cy="6" r="2.5" /><circle cx="6" cy="18" r="2.5" />
                                    <path d="M6 8.5v7" /><path d="M18 8.5c0 4-4 4-8.5 5.5" />
                                </svg>
                                <span>分叉</span>
                            </button>
                            <button
                                type="button"
                                class="msg-copy-btn"
                                :class="{ copied: copiedMessageId === `human-${entry.id}` }"
                                :title="copiedMessageId === `human-${entry.id}` ? '已复制到剪贴板' : '复制消息内容'"
                                @click.stop="copyMessageContent(`human-${entry.id}`, parseUserMessageAttachments(entry.content).cleanText || entry.content)"
                            >
                                <svg v-if="copiedMessageId === `human-${entry.id}`" width="12" height="12" viewBox="0 0 24 24" fill="none" stroke="#34d399" stroke-width="2.5" stroke-linecap="round" stroke-linejoin="round">
                                    <polyline points="20 6 9 17 4 12" />
                                </svg>
                                <svg v-else width="12" height="12" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round">
                                    <rect width="14" height="14" x="8" y="8" rx="2" ry="2" />
                                    <path d="M4 16c-1.1 0-2-.9-2-2V4c0-1.1.9-2 2-2h10c1.1 0 2 .9 2 2" />
                                </svg>
                                <span>{{ copiedMessageId === `human-${entry.id}` ? "已复制" : copyFailedMessageId === `human-${entry.id}` ? "复制失败" : "复制" }}</span>
                            </button>
                        </div>
                    </template>
                </article>
                <div v-else-if="entry.type === 'review'" class="ambient-workers-list review-step-members" :data-tl="entry.id" aria-label="审查进度（未关联步骤）">
                    <div v-if="!entry.workers && unplacedReviews.length > 1" class="review-panel-header">
                        <span class="review-panel-title">
                            <svg class="review-shield-icon" width="12" height="12" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round">
                                <path d="M12 22s8-4 8-10V5l-8-3-8 3v7c0 6 8 10 8 10z" />
                            </svg>
                            <span>多模型并发审查 ({{ unplacedReviews.length }} 位成员)</span>
                        </span>
                    </div>
                    <AgentWorkerProgress v-for="review in entry.workers ? [] : unplacedReviews" :key="review.id" :review="review" :is-running="isRunning" />
                    <AgentWorkerProgress v-for="worker in entry.workers || unplacedLiveReviewers" :key="worker.id" :worker="worker" :is-running="!entry.workers && isRunning" @inspect="$emit('inspect-worker', worker.id, worker)" />
                </div>
                <article
                    v-else-if="entry.type === 'plan'"
                    :data-tl="entry.id"
                    :class="streamViewMode === 'ambient' ? 'ambient-plan-wrapper' : [
                        'plan-node',
                        `status-${entry.status}`,
                        {
                            'is-active-plan': isPlanRunning(entry),
                            'is-collapsed': !isPlanExpanded(entry),
                            'is-pure-read': getPlanDigest(entry.steps).capsules.length === 0
                        }
                    ]"
                >
                    <!-- 🌟 模式 A：极简高信噪比动作流 (融合智谱纯净度与精美矢量图标，支持超长步骤智能折叠与底部渐隐) -->
                    <div v-if="streamViewMode === 'ambient'" class="ambient-plan-stream-wrap">
                        <div
                            class="ambient-plan-stream"
                            :class="{ 'is-collapsed-mask': shouldCollapseAmbientStream(entry) }"
                        >
                        <template v-for="item in visibleAmbientItems(entry)" :key="item.id">
                            <!-- 随步骤展示开场和关键进展 -->
                            <RichContentRenderer
                                v-if="item.type === 'narrative'"
                                v-live-entry="entry.id"
                                class="ambient-narrative"
                                :content="item.text || ''"
                                :compact-html="true"
                                @open-preview="$emit('open-preview', $event)"
                            />

                            <!-- 0.5 解说抑制小行：关键时刻之外的高频 thought 降级为灰色小行 (保持单行紧凑截断) -->
                            <p
                                v-else-if="item.type === 'narrative-mini'"
                                class="ambient-narrative-mini"
                            >{{ item.text }}</p>

                            <!-- 1. 单项动作行 (修改/新建/读取/终端/单次检索/突破) -->
                            <template v-else-if="item.type === 'step'">
                            <article
                                class="ambient-text-row"
                                v-live-entry="entry.id"
                                :class="[
                                    `status-${item.step.status}`,
                                    `action-${item.action.actionKind}`,
                                    {
                                        'is-milestone': item.action.isMilestone,
                                        'is-warning': item.action.isWarning,
                                        [`finding-${item.step.findingKind}`]: item.action.isMilestone && item.step.findingKind
                                    }
                                ]"
                                :data-preview-id="item.step.id"
                                :data-preview-run-id="entry.runId"
                                aria-haspopup="dialog" aria-expanded="false" aria-keyshortcuts="ArrowDown"
                                tabindex="0"
                                @pointerenter="openStepPreview"
                                @pointermove.passive="moveStepPreview"
                                @pointerleave="leaveStepPreview"
                                @focus="openStepPreview"
                                @blur="blurStepPreview"
                                @click.capture="stepPreview?.dismiss()"
                                @click="$emit('select-step', item.step.id)"
                                @keydown.enter.self="activatePreviewedStep(item.step.id)"
                                @keydown.space.self.prevent="activatePreviewedStep(item.step.id)"
                            >
                                <span class="ambient-text-content">
                                    <span
                                        class="ambient-action-lead clickable"
                                        :class="`lead-${item.action.actionKind}`"
                                        @click.stop="handleAmbientChipClick(item.step, item.action)"
                                    >
                                        <!-- 1.1 动作类型微标 (全矢量语义图标，专业标准命名) -->
                                        <span v-if="item.action.actionKind === 'subagent'" class="action-tag action-tag-subagent">
                                            <svg class="action-tag-icon" width="12" height="12" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">
                                                <rect x="3" y="11" width="18" height="10" rx="2" />
                                                <circle cx="12" cy="5" r="2" />
                                                <path d="M12 7v4" />
                                                <line x1="8" y1="16" x2="8" y2="16" />
                                                <line x1="16" y1="16" x2="16" y2="16" />
                                            </svg>
                                            <span>{{ item.action.subagentTag?.replace(/^🤖\s*/, '') || '子智能体' }}</span>
                                        </span>
                                        <span v-else-if="item.action.actionKind === 'deliver'" class="action-tag" :class="item.action.isMilestone ? 'action-tag-deliver' : 'action-tag-general'">
                                            <svg class="action-tag-icon" width="12" height="12" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">
                                                <path d="M22 11.08V12a10 10 0 1 1-5.93-9.14" />
                                                <polyline v-if="item.action.isMilestone" points="22 4 12 14.01 9 11.01" />
                                            </svg>
                                            <span>{{ item.action.capsuleTitle }}</span>
                                        </span>
                                        <span v-else-if="item.action.actionKind === 'edit'" class="action-tag action-tag-edit">
                                            <svg class="action-tag-icon" width="12" height="12" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">
                                                <path d="M11 4H4a2 2 0 0 0-2 2v14a2 2 0 0 0 2 2h14a2 2 0 0 0 2-2v-7" />
                                                <path d="M18.5 2.5a2.121 2.121 0 0 1 3 3L12 15l-4 1 1-4 9.5-9.5z" />
                                            </svg>
                                            <span>代码修改</span>
                                        </span>
                                        <span v-else-if="item.action.actionKind === 'write'" class="action-tag action-tag-write">
                                            <svg class="action-tag-icon" width="12" height="12" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">
                                                <path d="M14 2H6a2 2 0 0 0-2 2v16a2 2 0 0 0 2 2h12a2 2 0 0 0 2-2V8z" />
                                                <polyline points="14 2 14 8 20 8" />
                                                <line x1="12" y1="18" x2="12" y2="12" />
                                                <line x1="9" y1="15" x2="15" y2="15" />
                                            </svg>
                                            <span>代码新建</span>
                                        </span>
                                        <span v-else-if="item.action.actionKind === 'read'" class="action-tag action-tag-read">
                                            <svg v-if="item.action.capsuleTitle === '目录' || item.action.iconKind === 'folder'" class="action-tag-icon" width="12" height="12" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">
                                                <path d="M22 19a2 2 0 0 1-2 2H4a2 2 0 0 1-2-2V5a2 2 0 0 1 2-2h5l2 3h9a2 2 0 0 1 2 2z" />
                                            </svg>
                                            <svg v-else class="action-tag-icon" width="12" height="12" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">
                                                <path d="M2 3h6a4 4 0 0 1 4 4v14a3 3 0 0 0-3-3H2z" />
                                                <path d="M22 3h-6a4 4 0 0 0-4 4v14a3 3 0 0 1 3-3h7z" />
                                            </svg>
                                            <span>{{ (item.action.capsuleTitle === '目录' || item.action.iconKind === 'folder') ? '目录查阅' : '文件读取' }}</span>
                                        </span>
                                        <span v-else-if="item.action.actionKind === 'shell'" class="action-tag action-tag-shell">
                                            <svg class="action-tag-icon" width="12" height="12" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">
                                                <polyline points="4 17 10 11 4 5" />
                                                <line x1="12" y1="19" x2="20" y2="19" />
                                            </svg>
                                            <span>终端执行</span>
                                        </span>
                                        <span v-else-if="item.action.actionKind === 'search'" class="action-tag action-tag-search">
                                            <svg class="action-tag-icon" width="12" height="12" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">
                                                <circle cx="11" cy="11" r="8" />
                                                <line x1="21" y1="21" x2="16.65" y2="16.65" />
                                            </svg>
                                            <span>代码检索</span>
                                        </span>
                                        <span v-else-if="item.action.actionKind === 'web'" class="action-tag action-tag-web">
                                            <svg class="action-tag-icon" width="12" height="12" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">
                                                <circle cx="12" cy="12" r="10" />
                                                <line x1="2" y1="12" x2="22" y2="12" />
                                                <path d="M12 2a15.3 15.3 0 0 1 4 10 15.3 15.3 0 0 1-4 10 15.3 15.3 0 0 1 4-10z" />
                                            </svg>
                                            <span>全网检索</span>
                                        </span>
                                        <span v-else-if="item.action.actionKind === 'recall'" class="action-tag action-tag-recall">
                                            <svg class="action-tag-icon" width="12" height="12" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">
                                                <path d="M16 4h2a2 2 0 0 1 2 2v14a2 2 0 0 1-2 2H6a2 2 0 0 1-2-2V6a2 2 0 0 1 2-2h2" />
                                                <rect x="8" y="2" width="8" height="4" rx="1" ry="1" />
                                                <path d="M9 14l2 2 4-4" />
                                            </svg>
                                            <span>历史取证</span>
                                        </span>
                                        <span v-else-if="item.action.actionKind === 'artifact'" class="action-tag action-tag-artifact">
                                            <svg class="action-tag-icon" width="12" height="12" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">
                                                <path d="M21 16V8a2 2 0 0 0-1-1.73l-7-4a2 2 0 0 0-2 0l-7 4A2 2 0 0 0 3 8v8a2 2 0 0 0 1 1.73l7 4a2 2 0 0 0 2 0l7-4A2 2 0 0 0 21 16z" />
                                                <polyline points="3.27 6.96 12 12.01 20.73 6.96" />
                                                <line x1="12" y1="22.08" x2="12" y2="12" />
                                            </svg>
                                            <span>交付产物</span>
                                        </span>
                                        <span v-else-if="item.action.actionKind === 'human'" class="action-tag action-tag-human">
                                            <svg class="action-tag-icon" width="12" height="12" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">
                                                <path d="M21 15a2 2 0 0 1-2 2H7l-4 4V5a2 2 0 0 1 2-2h14a2 2 0 0 1 2 2z" />
                                                <line x1="12" y1="8" x2="12" y2="12" />
                                                <line x1="12" y1="16" x2="12.01" y2="16" />
                                            </svg>
                                            <span>人工交互</span>
                                        </span>
                                        <span v-else-if="item.action.actionKind === 'model'" class="action-tag action-tag-model">
                                            <svg class="action-tag-icon" width="12" height="12" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">
                                                <rect x="4" y="4" width="16" height="16" rx="2" />
                                                <rect x="9" y="9" width="6" height="6" />
                                                <line x1="9" y1="1" x2="9" y2="4" />
                                                <line x1="15" y1="1" x2="15" y2="4" />
                                                <line x1="9" y1="20" x2="9" y2="23" />
                                                <line x1="15" y1="20" x2="15" y2="23" />
                                                <line x1="20" y1="9" x2="23" y2="9" />
                                                <line x1="20" y1="14" x2="23" y2="14" />
                                                <line x1="1" y1="9" x2="4" y2="9" />
                                                <line x1="1" y1="14" x2="4" y2="14" />
                                            </svg>
                                            <span>模型配置</span>
                                        </span>
                                        <span v-else-if="item.action.actionKind === 'parallel'" class="action-tag action-tag-parallel">
                                            <svg class="batch-operation-icon" width="13" height="13" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">
                                                <line x1="4" y1="7" x2="18" y2="7" />
                                                <polyline points="14 4 18 7 14 10" />
                                                <line x1="4" y1="17" x2="18" y2="17" />
                                                <polyline points="14 14 18 17 14 20" />
                                            </svg>
                                            <span>并行执行{{ item.action.branchCount ? ` · ${item.action.branchCount} 项` : '' }}</span>
                                        </span>
                                        <span v-else-if="item.action.actionKind === 'pipeline'" class="action-tag action-tag-pipeline">
                                            <svg class="batch-operation-icon" width="13" height="13" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">
                                                <rect x="3" y="4" width="6" height="6" rx="1.5" />
                                                <rect x="15" y="14" width="6" height="6" rx="1.5" />
                                                <path d="M9 7h4a2 2 0 0 1 2 2v5" />
                                                <polyline points="12 11 15 14 18 11" />
                                            </svg>
                                            <span>串行执行</span>
                                        </span>
                                        <span v-else-if="item.action.actionKind === 'batch'" class="action-tag action-tag-batch">
                                            <svg class="batch-operation-icon" width="13" height="13" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.7" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">
                                                <rect x="3" y="3" width="7" height="7" rx="1.5" />
                                                <rect x="14" y="3" width="7" height="7" rx="1.5" />
                                                <rect x="3" y="14" width="7" height="7" rx="1.5" />
                                                <path d="M14 17.5h7m-3.5-3.5v7" />
                                            </svg>
                                            <span>任务规划</span>
                                        </span>
                                        <span v-else-if="item.action.actionKind === 'mcp'" class="action-tag action-tag-mcp">
                                            <svg class="action-tag-icon" width="12" height="12" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">
                                                <path d="M12 2v4m0 12v4M4.93 4.93l2.83 2.83m8.48 8.48l2.83 2.83M2 12h4m12 0h4M4.93 19.07l2.83-2.83m8.48-8.48l2.83-2.83" />
                                            </svg>
                                            <span>MCP 插件</span>
                                        </span>
                                        <span v-else class="action-tag action-tag-general">
                                            <svg class="action-tag-icon" width="12" height="12" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">
                                                <path d="M14.7 6.3a1 1 0 0 0 0 1.4l1.6 1.6a1 1 0 0 0 1.4 0l3.77-3.77a6 6 0 0 1-7.94 7.94l-6.91 6.91a2.12 2.12 0 0 1-3-3l6.91-6.91a6 6 0 0 1 7.94-7.94l-3.76 3.76z" />
                                            </svg>
                                            <span>{{ (item.action.capsuleTitle && !['操作', '工具', '常规工具', '终态交付', '交付'].includes(item.action.capsuleTitle) && !item.action.capsuleTitle.startsWith('⚡')) ? item.action.capsuleTitle : '常规工具' }}</span>
                                        </span>

                                        <!-- 1.2 专属语言/文件矢量图标 (FileIcon，过滤占位文件名避免出现假标签) -->
                                        <FileIcon
                                            v-if="item.action.fileName && item.action.fileName !== '新文件' && item.action.fileName !== '文件内容' && item.action.fileName !== '代码变更'"
                                            :name="item.action.fileName"
                                            :kind="item.action.iconKind || ''"
                                            :size="14"
                                            class="chip-file-icon"
                                        />

                                        <!-- 1.3 核心文件名或命令 (只有当确实是文件名/命令/ID且不重复动作名时才渲染) -->
                                        <span v-if="shouldShowCapsuleTitle(item.action)" class="chip-file-name">{{ item.action.capsuleTitle }}</span>

                                        <!-- 1.4 所在目录简写 (如 src/bin/) -->
                                        <span v-if="item.action.filePath && getDirName(item.action.filePath)" class="chip-file-dir">
                                            {{ getDirName(item.action.filePath) }}
                                        </span>

                                        <!-- 1.5 行号 (如 #L70-120，排除重复标签与耗时，耗时一律统一后置) -->
                                        <span v-if="item.action.capsuleBadge && item.action.capsuleBadge !== 'MCP' && item.action.capsuleBadge !== '新建' && item.action.capsuleBadge !== '修改' && !item.action.capsuleBadge.endsWith('s')" class="chip-line-range">
                                            {{ item.action.capsuleBadge }}
                                        </span>

                                        <!-- 1.6 Diff 增删行微标 (如 +22 -163) -->
                                        <span v-if="(item.action.additions || 0) > 0" class="chip-diff-add">+{{ item.action.additions }}</span>
                                        <span v-if="(item.action.deletions || 0) > 0" class="chip-diff-del">−{{ item.action.deletions }}</span>
                                        <span v-if="item.action.isIntercepted && item.action.actionKind !== 'deliver'" class="chip-intercepted">{{ item.action.actionKind === 'subagent' ? '未闭合' : '已拦截' }}</span>
                                    </span>

                                    <!-- 1.7 说明文字 -->
                                    <span v-if="item.action.explanation" class="ambient-text-body" :class="{ 'is-milestone': item.action.isMilestone }">
                                        {{ item.action.explanation }}
                                    </span>

                                    <!-- 1.8 耗时微标 (统一放在说明文字之后、时钟时间之前) -->
                                    <span v-if="item.action.durationBadge" class="chip-duration">{{ item.action.durationBadge }}</span>
                                </span>
                                <button
                                    v-if="hasAmbientTerm(item.step, item.action)"
                                    type="button"
                                    class="ambient-term-chevron"
                                    :class="{ open: isAmbientTermOpen(item.step) }"
                                    aria-label="展开/收起命令输出"
                                    @click.stop="toggleAmbientTerm(item.step)"
                                >
                                    <svg width="10" height="10" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="3" stroke-linecap="round" stroke-linejoin="round"><polyline points="6 9 12 15 18 9" /></svg>
                                </button>
                                <time v-if="item.step.timestamp" class="ambient-text-time">{{ formatClock(item.step.timestamp) }}</time>
                            </article>

                            <!-- 1.1 简报模式下并发 Workers 与子代理展开行 (每个 Agent 独立一行，与全量模式保持内容对齐) -->
                            <div
                                v-if="getAmbientWorkerRows(item.step).length > 0"
                                class="ambient-workers-list"
                            >
                                <AgentWorkerProgress
                                    v-for="worker in getAmbientWorkerRows(item.step)"
                                    :key="worker.id"
                                    :worker="worker"
                                    :is-running="isRunning"
                                    @inspect="$emit('inspect-worker', worker.id, worker)"
                                />
                            </div>

                            <div v-if="getStepReviewRows(item.step).length || getStepHistoricalReviews(item.step).length" class="ambient-workers-list review-step-members" :data-review-step="item.step.id" aria-label="终审成员进度">
                                <div v-if="(getStepReviewRows(item.step).length + getStepHistoricalReviews(item.step).length) > 1" class="review-panel-header">
                                    <span class="review-panel-title">
                                        <svg class="review-shield-icon" width="12" height="12" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round">
                                            <path d="M12 22s8-4 8-10V5l-8-3-8 3v7c0 6 8 10 8 10z" />
                                        </svg>
                                        <span>多模型并发审查 ({{ getStepReviewRows(item.step).length + getStepHistoricalReviews(item.step).length }} 位成员)</span>
                                    </span>
                                </div>
                                <AgentWorkerProgress v-for="review in getStepReviewRows(item.step)" :key="review.id" :review="review" :is-running="isRunning" />
                                <AgentWorkerProgress v-for="worker in getStepHistoricalReviews(item.step)" :key="worker.id" :worker="worker" :is-running="false" @inspect="$emit('inspect-worker', worker.id, worker)" />
                            </div>

                            <!-- 命令输出：执行中自动展开实时输出，结束后自动收起；可用箭头手动展开/收起 -->
                            <Transition :css="false" v-bind="smoothCollapseHooks">
                                <div
                                    v-if="hasAmbientTerm(item.step, item.action) && isAmbientTermOpen(item.step)"
                                    class="live-term-box ambient-term-box"
                                    @click.stop
                                >
                                    <pre class="live-term-body soft-scrollbar ambient-term-body" :class="{ 'ambient-term-live': item.step.status === 'running' }">{{ ambientTermText(item.step) }}</pre>
                                </div>
                            </Transition>
                            </template>

                            <!-- 1.5 人工干预应答行：紧随对应提问步骤之后 -->
                            <button
                                v-else-if="item.type === 'intervention'"
                                type="button"
                                class="ambient-intervention-row"
                                :title="item.question ? `问: ${item.question} → 答: ${item.text}` : item.text"
                                @click="$emit('select-human', item.id)"
                            >
                                <span class="intervention-marker-icon">👤</span>
                                <span class="intervention-marker-label">人工干预</span>
                                <span class="ambient-intervention-text">{{ item.question ? `问: ${item.question} → 答: ${item.text}` : item.text }}</span>
                                <time class="ambient-text-time mini">{{ formatClock(item.timestamp) }}</time>
                            </button>

                            <div v-else-if="item.type === 'repeat-group'" class="ambient-action-group">
                                <div class="ambient-action-group-header" v-live-entry="entry.id" @click="toggleRepeatGroup(item.id)">
                                    <div class="action-group-left">
                                        <span class="action-tag" :class="item.kind === 'wait' ? 'action-tag-human' : item.kind === 'search' ? 'action-tag-search' : 'action-tag-read'">
                                            {{ item.kind === 'wait' ? '后台等待' : item.kind === 'search' ? '检索' : '读取' }} · {{ item.steps.length }} 次
                                        </span>
                                        <span class="action-group-summary">{{ item.summary }}</span>
                                        <span v-if="item.durationBadge" class="chip-duration">{{ item.durationBadge }}</span>
                                    </div>
                                    <div class="action-group-right">
                                        <button type="button" class="action-group-toggle-btn" :aria-expanded="expandedRepeatGroupIds.has(item.id)" @click.stop="toggleRepeatGroup(item.id)">
                                            {{ expandedRepeatGroupIds.has(item.id) ? '收起明细' : '展开明细' }}
                                        </button>
                                        <time class="ambient-text-time">{{ formatClock(item.timestamp) }}</time>
                                    </div>
                                </div>
                                <Transition :css="false" v-bind="smoothCollapseHooks">
                                <div v-if="expandedRepeatGroupIds.has(item.id)" class="ambient-action-group-list">
                                    <button
                                        v-for="subStep in item.steps"
                                        :key="subStep.id"
                                        type="button"
                                        class="ambient-action-sub-row"
                                        :data-preview-id="subStep.id"
                                        :data-preview-run-id="entry.runId"
                                        aria-haspopup="dialog" aria-expanded="false" aria-keyshortcuts="ArrowDown"
                                        @pointerenter="openStepPreview"
                                        @pointermove.passive="moveStepPreview"
                                        @pointerleave="leaveStepPreview"
                                        @focus="openStepPreview"
                                        @blur="blurStepPreview"
                                        @click.capture="stepPreview?.dismiss()"
                                        @click="$emit('select-step', subStep.id)"
                                    >
                                        <span class="action-sub-body">{{ subStep.description || item.summary }}</span>
                                        <span v-if="getAmbientAction(subStep).durationBadge" class="chip-duration">{{ getAmbientAction(subStep).durationBadge }}</span>
                                        <time class="ambient-text-time mini">{{ formatClock(subStep.timestamp) }}</time>
                                    </button>
                                </div>
                                </Transition>
                            </div>
                        </template>

                        </div>

                        <!-- 底部渐隐折叠悬浮小箭头 (具体步骤多了隐藏，点击展开更多) -->
                        <button
                            v-if="shouldShowAmbientExpandBtn(entry)"
                            type="button"
                            class="ambient-stream-expand-btn"
                            :title="isAmbientStreamExpanded(entry.id) ? '收起具体步骤' : `展开全部 (${getAmbientStepCount(entry)} 项步骤)`"
                            @click.stop="toggleAmbientStreamExpand(entry.id, $event)"
                        >
                            <svg viewBox="0 0 24 24" class="chevron-mini-icon" :class="{ 'is-flipped': isAmbientStreamExpanded(entry.id) }">
                                <path d="m6 9 6 6 6-6" />
                            </svg>
                        </button>

                        <!-- 正在思考与实时推进流 (独立放在下方，保证折叠时也清晰可见) -->
                        <div
                            v-if="isPlanRunning(entry)"
                            class="ambient-live-text-row"
                        >
                            <div class="ambient-live-text-bar" @click="getPlanRunningPreview(entry).line3.actionKind === 'think' && toggleLiveThoughtExpanded()">
                                <span class="live-think-label" :class="{ 'is-action': getPlanRunningPreview(entry).line3.actionKind !== 'think' }">
                                    <span class="live-think-spinner" :class="{ 'is-action': getPlanRunningPreview(entry).line3.actionKind !== 'think' }"></span>
                                    <span class="live-think-title">{{ getPlanRunningPreview(entry).line3.actionKind === 'think' ? '思考推演' : '实时推进' }}</span>
                                </span>
                                <div class="ambient-live-viewport">
                                    <Transition name="ticker-flip">
                                        <span
                                            :key="getLine3Key(entry)"
                                            v-scroll-tail
                                            class="ambient-live-scroll-text"
                                            :title="getLine3FullText(entry)"
                                        >
                                            {{ getLine3DisplayText(entry) }}
                                        </span>
                                    </Transition>
                                </div>
                                <button
                                    v-if="getPlanRunningPreview(entry).line3.actionKind === 'think'"
                                    type="button"
                                    class="thought-expand-btn"
                                    :title="isLiveThoughtExpanded ? '收起完整思考' : '展开查看完整思考过程'"
                                    @click.stop="toggleLiveThoughtExpanded"
                                >
                                    <span class="thought-expand-text">{{ isLiveThoughtExpanded ? '收起' : '展开' }}</span>
                                    <svg
                                        width="11"
                                        height="11"
                                        viewBox="0 0 24 24"
                                        fill="none"
                                        stroke="currentColor"
                                        stroke-width="2.5"
                                        stroke-linecap="round"
                                        stroke-linejoin="round"
                                        :class="{ 'rotate-180': isLiveThoughtExpanded }"
                                    >
                                        <polyline points="6 9 12 15 18 9" />
                                    </svg>
                                </button>
                            </div>
                            <Transition :css="false" v-bind="smoothCollapseHooks">
                                <div v-if="isLiveThoughtExpanded && getPlanRunningPreview(entry).line3.actionKind === 'think'" class="ambient-live-thought-expanded">
                                    <div class="thought-expanded-header">
                                        <span class="thought-expanded-title">主 Agent · 思考过程</span>
                                        <span class="thought-char-count">{{ (props.thought || liveThoughtInfo.text || '').length }} 字</span>
                                    </div>
                                    <div class="thought-expanded-body soft-scrollbar">
                                        {{ props.thought || liveThoughtInfo.text || '正在深入分析全局上下文与决策规划 …' }}
                                    </div>
                                </div>
                            </Transition>
                        </div>
                    </div>

                    <!-- 🌟 模式 B：工程全量链路 (保留原有的阶段卡片、顶栏条条与折叠展开树) -->
                    <template v-else>
                        <!-- 🌟 正在执行卡片顶栏 (Image 2: ○ 阶段 N · 标题  进行中 · 第 4/6 步) -->
                        <div
                            v-if="isPlanRunning(entry)"
                            class="plan-row is-running-row"
                        role="button"
                        tabindex="0"
                        title="点击展开/折叠步骤详情"
                        @click="togglePlan(entry)"
                        @keydown.enter="togglePlan(entry)"
                    >
                        <span class="stage-spinner-ring manus-spinner mini"></span>
                        <span class="plan-title-bold">{{ getStageDisplayTitle(entry) }}</span>
                        <span v-if="getPlanDigest(entry.steps).failedCount" class="plan-fail-tag">{{ getPlanDigest(entry.steps).failedCount }} 步曾失败</span>
                        <span :key="getRunningProgressText(entry)" class="plan-running-badge badge-step-switch">{{ getRunningProgressText(entry) }}</span>
                        <div class="plan-row-spacer"></div>
                        <time class="plan-running-time">{{ formatClock(entry.timestamp) }}</time>
                    </div>

                    <!-- 已结束阶段卡片顶栏 -->
                    <div
                        v-else
                        class="plan-row"
                        role="button"
                        tabindex="0"
                        title="点击展开/折叠执行过程"
                        @click="togglePlan(entry)"
                        @keydown.enter="togglePlan(entry)"
                    >
                        <span class="plan-expand-arrow" :class="{ open: isPlanExpanded(entry) }">
                            <svg width="9" height="9" viewBox="0 0 24 24" fill="currentColor">
                                <polygon points="6 4 20 12 6 20"></polygon>
                            </svg>
                        </span>
                        <span v-if="entry.status === 'succeeded'" class="stage-status-check">✓</span>
                        <span v-else-if="entry.status === 'challenged'" class="plan-fail-tag">曾被打回</span>

                        <span class="plan-title-bold">{{ getStageDisplayTitle(entry) }}</span>

                        <span v-if="getPlanDigest(entry.steps).failedCount" class="plan-fail-tag"
                            title="按失败步骤计数，后续步骤成功不代表原问题已解决">
                            {{ getPlanDigest(entry.steps).failedCount }} 步曾失败
                        </span>

                        <div class="plan-row-spacer"></div>

                        <span class="plan-meta-right">
                            {{ getPlanMetaSummary(entry, getPlanDigest(entry.steps)) }}
                        </span>
                    </div>

                    <!-- 🌟 正在执行卡片主体：收拢态直接呈现前两步记录与当前极速流光动作 -->
                    <div
                        v-if="!isPlanExpanded(entry) && isPlanRunning(entry)"
                        class="plan-running-preview"
                        @click="togglePlan(entry)"
                    >
                        <RichContentRenderer
                            v-if="latestPlanFinding(entry)"
                            class="ambient-narrative"
                            :content="latestPlanFinding(entry)"
                            :compact-html="true"
                            @click.stop
                            @open-preview="$emit('open-preview', $event)"
                        />
                        <!-- 第 1 条数据：前第 2 步操作记录与耗时 -->
                        <div
                            v-if="getPlanRunningPreview(entry).line1"
                            :key="getPlanRunningPreview(entry).line1?.text"
                            class="running-preview-line line-recent-action line-step-switch"
                        >
                            <span class="preview-icon">{{ getPlanRunningPreview(entry).line1?.icon }}</span>
                            <span class="preview-text">{{ getPlanRunningPreview(entry).line1?.text }}</span>
                            <span v-if="getPlanRunningPreview(entry).line1?.duration" class="preview-duration">
                                {{ getPlanRunningPreview(entry).line1?.duration }}
                            </span>
                        </div>

                        <!-- 第 2 条数据：前第 1 步（最近完成）操作记录与耗时 -->
                        <div
                            v-if="getPlanRunningPreview(entry).line2"
                            :key="getPlanRunningPreview(entry).line2?.text"
                            class="running-preview-line line-thought line-step-switch"
                            :title="getPlanRunningPreview(entry).line2?.fullThought || getPlanRunningPreview(entry).line2?.text"
                        >
                            <span class="preview-icon">{{ getPlanRunningPreview(entry).line2?.icon }}</span>
                            <span class="preview-text">{{ getPlanRunningPreview(entry).line2?.text }}</span>
                            <span v-if="getPlanRunningPreview(entry).line2?.duration" class="preview-duration">
                                {{ getPlanRunningPreview(entry).line2?.duration }}
                            </span>
                        </div>

                        <!-- 第 3 条数据：当前正在执行的动作 / 飞速流动的动态思考流 (带字体的流光动画与换行垂直翻牌) -->
                        <div class="running-preview-line line-active-action">
                            <span class="preview-spinner manus-spinner mini"></span>
                            <span :key="getPlanRunningPreview(entry).line3.actionKind" class="preview-tool-icon icon-anim-switch">{{ getPlanRunningPreview(entry).line3.icon }}</span>
                            <span v-if="getPlanRunningPreview(entry).line3.actionKind === 'think'" class="preview-think-tag">思考:</span>
                            <!-- 思考态换行垂直翻牌 / 操作态切换：新行从下方翻入且从头渲染，旧行被顶出 -->
                            <div class="preview-flip-ticker-viewport">
                                <Transition name="ticker-flip">
                                    <span
                                        :key="getLine3Key(entry)"
                                        v-scroll-tail
                                        class="preview-text text-shimmer-flow"
                                        :title="getLine3FullText(entry)"
                                    >
                                        {{ getLine3DisplayText(entry) }}
                                    </span>
                                </Transition>
                            </div>
                        </div>

                        <Transition :css="false" v-bind="smoothCollapseHooks">
                            <div v-if="props.liveShellOutput" class="live-term-box" @click.stop>
                                <div class="live-term-head">
                                    <span class="live-term-dot" :class="{ done: props.liveShellOutput.done }"></span>
                                    <span class="live-term-cmd" :title="props.liveShellOutput.command">$ {{ props.liveShellOutput.command }}</span>
                                    <span class="live-term-elapsed">{{ (props.liveShellOutput.elapsedMs / 1000).toFixed(1) }}s</span>
                                </div>
                                <pre :ref="setLiveTermBodyRef" class="live-term-body soft-scrollbar" @scroll="onLiveTermScroll">{{ props.liveShellOutput.tail }}</pre>
                            </div>
                        </Transition>
                    </div>

                    <!-- 🌟 已结束阶段卡片第二行：收拢态动作胶囊 (按时间顺序排列) -->
                    <div
                        v-else-if="!isPlanExpanded(entry)"
                        class="plan-chips-row"
                        @click="togglePlan(entry)"
                    >
                        <!-- 纯读取阶段胶囊 (没有任何产物、改动、审查等动作) -->
                        <span v-if="getPlanDigest(entry.steps).capsules.length === 0" class="pill-pure-read">
                            <span class="pill-icon"><FileIcon kind="read" :size="12" /></span> 本阶段无文件改动 (纯读取)
                        </span>

                        <!-- 🌟 按时间顺序排列的所有动作胶囊 -->
                        <template v-else>
                            <template v-for="cap in getPlanDigest(entry.steps).capsules.slice(0, 4)" :key="cap.id">
                                <!-- 1. 代码文件修改/创建 (可点击查看 Diff) -->
                                <span
                                    v-if="cap.kind === 'code'"
                                    class="plan-file-chip clickable"
                                    :title="cap.isIntercepted
                                        ? `${cap.label} · 写入已被门禁拦截（点击查看尝试内容）`
                                        : `${cap.label} · 点击查看代码改动`"
                                    @click.stop="cap.chip && handleChipClick(entry, cap.chip)"
                                >
                                    <span class="chip-icon"><FileIcon :name="cap.chip?.fileName || cap.label" kind="code" :size="13" /></span>
                                    <span class="chip-name">{{ cap.label }}</span>
                                    <span v-if="cap.additions && cap.additions > 0" class="chip-add">+{{ cap.additions }}</span>
                                    <span v-if="cap.deletions && cap.deletions > 0" class="chip-del">−{{ cap.deletions }}</span>
                                    <span v-if="cap.isIntercepted" class="chip-blocked">已拦截</span>
                                </span>

                                <!-- 2. Excel 数据表格产物胶囊 -->
                                <span
                                    v-else-if="cap.kind === 'excel'"
                                    class="plan-capsule-excel"
                                    :class="{ clickable: !!cap.chip }"
                                    :title="`Excel 数据表格: ${cap.label}`"
                                    @click.stop="cap.chip && handleChipClick(entry, cap.chip)"
                                >
                                    <span class="chip-icon"><FileIcon :name="cap.label" kind="excel" :size="13" /></span>
                                    <span class="chip-name">{{ cap.label }}</span>
                                    <span v-if="cap.additions && cap.additions > 0" class="chip-add">+{{ cap.additions }}</span>
                                </span>

                                <!-- 3. 文档 / 研报胶囊 -->
                                <span
                                    v-else-if="cap.kind === 'doc'"
                                    class="plan-capsule-doc"
                                    :class="{ clickable: !!cap.chip }"
                                    :title="`文档/研报: ${cap.label}`"
                                    @click.stop="cap.chip && handleChipClick(entry, cap.chip)"
                                >
                                    <span class="chip-icon"><FileIcon :name="cap.label" kind="doc" :size="13" /></span>
                                    <span class="chip-name">{{ cap.label }}</span>
                                    <span v-if="cap.additions && cap.additions > 0" class="chip-add">+{{ cap.additions }}</span>
                                </span>

                                <!-- 4. Reviewer 审查结论胶囊 -->
                                <span
                                    v-else-if="cap.kind === 'reviewer'"
                                    class="plan-chip-reviewer"
                                    :class="{ 'is-fail': cap.verdict === 'fail' }"
                                >
                                    <FileIcon kind="reviewer" :size="12" style="margin-right: 4px; vertical-align: -2px;" />
                                    {{ cap.label }}
                                </span>

                                <!-- 5. 方案审查挂起 / 异步等待胶囊 -->
                                <span
                                    v-else-if="cap.kind === 'wait'"
                                    class="plan-capsule-wait"
                                >
                                    <span class="chip-icon"><FileIcon kind="wait" :size="12" /></span>
                                    <span class="chip-name">{{ cap.label }}</span>
                                </span>

                                <!-- 6. 读取文件上下文胶囊 (带专属文件图标与微读标) -->
                                <span
                                    v-else-if="cap.kind === 'read'"
                                    class="plan-capsule-read"
                                    :title="cap.tooltip || `读取上下文: ${cap.label}`"
                                >
                                    <span class="chip-icon"><FileIcon :name="cap.label" :size="12" /></span>
                                    <span class="chip-read-tag">读</span>
                                    <span class="chip-name">{{ cap.label }}</span>
                                </span>

                                <!-- 7. 终端命令 / 其他工具动作胶囊 -->
                                <span
                                    v-else
                                    class="plan-capsule-general"
                                >
                                    <span class="chip-icon"><FileIcon :name="cap.label" :kind="cap.kind" :size="13" /></span>
                                    <span class="chip-name">{{ cap.label }}</span>
                                </span>
                            </template>

                            <!-- 超出 4 个动作的折叠计数徽标 -->
                            <span
                                v-if="getPlanDigest(entry.steps).capsules.length > 4"
                                class="plan-chip-overflow"
                                :title="`共 ${getPlanDigest(entry.steps).capsules.length} 个动作`"
                            >
                                +{{ getPlanDigest(entry.steps).capsules.length - 4 }} 个动作
                            </span>
                        </template>
                    </div>

                    <!-- 👤 人工干预应答：挂在所属阶段卡尾部（收起态可见；展开态由步骤内行呈现），
                         不再是同级时间轴条目——后续步骤/思考永远不会把它顶离原位 -->
                    <div v-if="!isPlanExpanded(entry) && entry.interventions?.length" class="plan-interventions">
                        <button
                            v-for="iv in entry.interventions"
                            :key="iv.entryId"
                            type="button"
                            class="plan-intervention-row"
                            :title="iv.question ? `问: ${iv.question} → 答: ${iv.summary}` : iv.summary"
                            @click.stop="$emit('select-human', iv.entryId)"
                        >
                            <span class="intervention-marker-icon">👤</span>
                            <span class="intervention-marker-label">人工干预</span>
                            <span class="intervention-marker-text">{{ iv.question ? `问: ${iv.question} → 答: ${iv.summary}` : iv.summary }}</span>
                            <time class="msg-clock">{{ formatClock(iv.timestamp) }}</time>
                        </button>
                    </div>

                    <div class="plan-children-wrapper" :class="{ expanded: isPlanExpanded(entry) }">
                        <Transition :css="false" v-bind="smoothCollapseHooks">
                        <div
                            v-if="isPlanExpanded(entry)"
                            class="plan-children-inner"
                            :ref="(el) => setPlanInnerRef(entry.id, el)"
                            @scroll.passive="onPlanScroll($event, entry)"
                        >
                            <div class="plan-children">
                                <article v-for="step in getVisiblePlanSteps(entry)" :key="step.id" class="goal-node" :class="[`status-${step.status}`, { 'is-subagent': isSubAgentTool(step.tool), 'is-waitjobs': isWaitJobsTool(step.tool) }]">
                                    <RichContentRenderer
                                        v-if="step.finding?.trim()"
                                        class="ambient-narrative"
                                        :content="step.finding"
                                        :compact-html="true"
                                        @open-preview="$emit('open-preview', $event)"
                                    />
                                    <!-- 主步骤第1行：干脆利落，只展示步骤意图与执行耗时状态，点击查看整体过程 -->
                                    <button class="goal-row" :class="{ selected: step.id === selectedStepId, 'subagent-row': isSubAgentTool(step.tool), 'waitjobs-row': isWaitJobsTool(step.tool) }" type="button"
                                        :data-preview-id="step.id"
                                        :data-preview-run-id="entry.runId"
                                        aria-haspopup="dialog" aria-expanded="false" aria-keyshortcuts="ArrowDown"
                                        @pointerenter="openStepPreview"
                                        @pointermove.passive="moveStepPreview"
                                        @pointerleave="leaveStepPreview"
                                        @focus="openStepPreview"
                                        @blur="blurStepPreview"
                                        @click.capture="stepPreview?.dismiss()"
                                        @click="$emit('select-step', step.id)"
                                    >
                                        <span class="tree-mark"><i></i></span>
                                        <span class="goal-label">
                                            <span v-if="isSubAgentTool(step.tool)" class="subagent-tag-badge">{{ getSubAgentBadgeText(step) }}</span>
                                            <span v-else-if="isWaitJobsTool(step.tool)" class="waitjobs-tag-badge">异步挂起</span>
                                            {{ step.description && step.description !== '执行操作' ? step.description : formatStepOperation(step).actionText }}
                                            <small v-if="step.modelTier" class="model-tier">{{ step.modelTier }}</small>
                                        </span>
                                        <span v-if="getStepMetricsPill(step)" class="step-metrics-badge" :title="getStepMetricsTooltip(step)">
                                            {{ getStepMetricsPill(step) }}
                                        </span>
                                        <span class="row-status" :class="`status-tag-${step.status}`">{{ isSubAgentTool(step.tool) && step.status === 'running' ? '后台协同中' : (isWaitJobsTool(step.tool) && step.status === 'running' ? '挂起等待' : statusLabel(step.status)) }}</span>
                                        <time v-if="step.timestamp">{{ formatClock(step.timestamp) }}</time>
                                    </button>
                                    <div v-if="getStepReviewRows(step).length || getStepHistoricalReviews(step).length" class="ambient-workers-list review-step-members" :data-review-step="step.id" aria-label="终审成员进度">
                                        <div v-if="(getStepReviewRows(step).length + getStepHistoricalReviews(step).length) > 1" class="review-panel-header">
                                            <span class="review-panel-title">
                                                <svg class="review-shield-icon" width="12" height="12" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round">
                                                    <path d="M12 22s8-4 8-10V5l-8-3-8 3v7c0 6 8 10 8 10z" />
                                                </svg>
                                                <span>多模型并发审查 ({{ getStepReviewRows(step).length + getStepHistoricalReviews(step).length }} 位成员)</span>
                                            </span>
                                        </div>
                                        <AgentWorkerProgress v-for="review in getStepReviewRows(step)" :key="review.id" :review="review" :is-running="isRunning" />
                                        <AgentWorkerProgress v-for="worker in getStepHistoricalReviews(step)" :key="worker.id" :worker="worker" :is-running="false" @inspect="$emit('inspect-worker', worker.id, worker)" />
                                    </div>
                                    <div class="node-children">
                                        <!-- 1. 思考行 (如果有思考过程) -->
                                        <button v-if="step.thought" class="child-row thought-child" :class="{ selected: step.id === selectedStepId && selectedSubpart === 'thought' }" type="button" @click="$emit('select-step-thought', step.id)">
                                            <span class="child-mark"></span>
                                            <span class="tool-tag thought-tag">
                                                <svg class="thought-icon-svg mini" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round">
                                                    <path d="M12 5a3 3 0 1 0-5.997.125 4 4 0 0 0-2.526 5.77 4 4 0 0 0 .556 6.588A4 4 0 1 0 12 18Z"/>
                                                    <path d="M12 5a3 3 0 1 1 5.997.125 4 4 0 0 1 2.526 5.77 4 4 0 0 1-.556 6.588A4 4 0 1 1 12 18Z"/>
                                                    <path d="M12 5v13"/>
                                                    <path d="M15.5 8.5a4 4 0 0 0-7 0"/>
                                                    <path d="M16 12a4 4 0 0 0-8 0"/>
                                                    <path d="M15.5 15.5a4 4 0 0 0-7 0"/>
                                                </svg>
                                                思考
                                            </span>
                                            <span>{{ shortText(step.thought, 110) }}</span>
                                            <em v-if="step.metrics?.thinkingDurationMs != null">{{ formatDurationSeconds(step.metrics.thinkingDurationMs) }}</em>
                                            <em v-else>已分析</em>
                                        </button>

                                        <!-- 1.5 人工应答回填行：本步骤 ask_human 挂起后用户的答复直接贴在步骤内，
                                             无需跳到底部标记行对照上下文；点击仍走 select-human 打开 Inspector -->
                                        <button
                                            v-for="iv in stepInterventions.get(step) || []"
                                            :key="iv.entryId"
                                            class="child-row intervention-child"
                                            type="button"
                                            :title="iv.summary"
                                            @click.stop="$emit('select-human', iv.entryId)"
                                        >
                                            <span class="child-mark"></span>
                                            <span class="tool-tag intervention-tag">👤 你的回答</span>
                                            <span>{{ iv.summary }}</span>
                                            <em>{{ formatClock(iv.timestamp) }}</em>
                                        </button>

                                        <!-- 2. 第2行：简约大气的文件操作卡片 (修改/读取 📄 文件名 #L1-80 +20 -1；有内容看 Diff，无内容看步骤详情) -->
                                        <div
                                            v-if="hasFileOperation(step)"
                                            class="child-action-card is-diff-clickable"
                                            :title="actionCardTitle(step)"
                                            @click.stop="handleActionCardClick(step)"
                                        >
                                            <span class="child-mark"></span>
                                            <span class="card-action-label">{{ formatStepOperation(step).badgeLabel }}</span>
                                            <span class="card-file-icon">
                                                <FileIcon :name="formatStepOperation(step).fileName || getStepMiniChip(step)?.fileName" :size="15" />
                                            </span>
                                            <span class="card-file-name">{{ formatStepOperation(step).fileName || getStepMiniChip(step)?.fileName }}</span>
                                            <span v-if="formatStepOperation(step).lineRange" class="card-line-range">{{ formatStepOperation(step).lineRange }}</span>
                                            <span v-if="(getStepMiniChip(step)?.additions || 0) > 0" class="card-diff-add">+{{ getStepMiniChip(step)?.additions }}</span>
                                            <span v-if="(getStepMiniChip(step)?.deletions || 0) > 0" class="card-diff-del">−{{ getStepMiniChip(step)?.deletions }}</span>
                                            <span v-if="getStepMiniChip(step)?.isIntercepted" class="card-blocked">已拦截</span>
                                            <span v-if="getStepMiniChip(step) || hasFileOperation(step)" class="card-view-diff-hint">查看 Diff →</span>
                                            <em v-if="step.metrics?.toolDurationMs != null" class="card-duration">{{ formatDurationSeconds(step.metrics.toolDurationMs) }}</em>
                                        </div>

                                        <!-- 3. 普通非文件工具调用 (如单纯的后台挂起、协同调度等) -->
                                        <button
                                            v-else
                                            class="child-row tool-child"
                                            :class="{ selected: step.id === selectedStepId && selectedSubpart === 'tool', 'tool-child-subagent': isSubAgentTool(step.tool), 'tool-child-wait': isWaitJobsTool(step.tool) }"
                                            type="button"
                                            @click="$emit('select-step', step.id)"
                                        >
                                            <span class="child-mark"></span>
                                            <span class="tool-tag" :style="{ color: getToolIcon(step.tool, step.action).color, background: `${getToolIcon(step.tool, step.action).color}18` }">
                                                {{ formatStepOperation(step).badgeLabel }}
                                            </span>
                                            <!-- 子 agent 运行中：换成 worker 实时动作行（翻牌+尾随滚动），不再是死文案 -->
                                            <span v-if="getStepWorkerLiveLine(step)" class="subagent-live-wrap">
                                                <Transition name="ticker-flip">
                                                    <span :key="getStepWorkerLiveLine(step)!.key" v-scroll-tail class="ambient-live-scroll-text subagent-live-line">
                                                        ⚡ {{ getStepWorkerLiveLine(step)!.text }}
                                                    </span>
                                                </Transition>
                                            </span>
                                            <span v-else :class="{ 'subagent-action-text': isSubAgentTool(step.tool), 'waitjobs-action-text': isWaitJobsTool(step.tool) }">
                                                {{ isSubAgentTool(step.tool) ? (step.status === 'running' ? '⚡ 正在后台独立执行调查审查，点击右侧抽屉可查看证据包与发现…' : (step.action || step.explanation || '已生成审查结论 · 点击查看详情')) : (isWaitJobsTool(step.tool) ? waitJobsTileText(step) : shortText(formatStepOperation(step).actionText || step.action || step.explanation || '执行操作', 110)) }}
                                            </span>
                                            <em v-if="step.metrics?.toolDurationMs != null">{{ formatDurationSeconds(step.metrics.toolDurationMs) }} · {{ step.source }}</em>
                                            <em v-else>{{ step.source }}</em>
                                        </button>

                                        <!-- 4. 工具直供结构化视图卡片：后端 view 字段（kind 判别联合），
                                             注册表分发到 views/ 下类型化组件，脱离文本启发式猜测；
                                             kind 未注册时不渲染（回退上方通用工具行） -->
                                        <component
                                            v-if="step.view && toolViewComponents[step.view.kind]"
                                            :is="toolViewComponents[step.view.kind]"
                                            :view="step.view"
                                            @select="$emit('select-step', step.id)"
                                        />
                                    </div>
                                    <!-- 与简报共用同一身份归属和紧凑实时成员行，不在等待步骤重复挂载。 -->
                                    <div v-if="getAmbientWorkerRows(step).length" class="ambient-workers-list" aria-label="子 Agent 进度">
                                        <AgentWorkerProgress v-for="worker in getAmbientWorkerRows(step)" :key="worker.id" :worker="worker" :is-running="isRunning" @inspect="$emit('inspect-worker', worker.id, worker)" />
                                    </div>
                                    <button v-else-if="(isSubAgentTool(step.tool) || isWaitJobsTool(step.tool)) && !getStepActiveWorkers(step).length" class="child-row" type="button" :title="extractSubagentTask(step)" @click="$emit('open-team-deck', step.id)">
                                        <span class="child-mark"></span><span>{{ getOrchestrationTitle(step) }}</span><em>查看协作详情</em>
                                    </button>
                                </article>

                                <!-- 🌟 正在执行流光呼吸指示器 (Running Shimmer Streamer) -->
                                <div v-if="entry.status === 'running' || entry.isThinking" class="plan-running-shimmer">
                                    <span class="shimmer-icon">⚡</span>
                                    <span class="shimmer-text">{{ getRunningStateText(entry) }}</span>
                                    <div class="shimmer-beam"></div>
                                </div>

                                <article v-if="entry.isThinking && (thought || isRunning)" class="active-thought-stream" :class="{ selected: selectedNarrative === 'active-thought' }" role="button" tabindex="0" @click="$emit('select-active-thought')" @keydown.enter="$emit('select-active-thought')">
                                    <header><span class="thought-pulse-dot" :class="{ 'is-running': isRunning }"><i></i></span><b>思考</b><em>{{ isRunning ? '思考中…' : '思考过程' }}</em><time>{{ formatClock(entry.thinkingTimestamp || entry.timestamp) }}</time></header>
                                    <pre class="active-thought-content soft-scrollbar">{{ thought || '正在分析下一步操作…' }}</pre>
                                </article>
                            </div>

                            <!-- 🌟 当用户在运行中向上滑动查阅时，显示浮动恢复吸底按钮 -->
                            <button
                                v-if="(entry.status === 'running' || isPlanRunning(entry)) && planFollowTailState[entry.id] === false"
                                type="button"
                                class="resume-plan-follow-btn"
                                @click.stop="resumePlanFollow(entry)"
                            >
                                <svg width="11" height="11" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.5"><polyline points="6 9 12 15 18 9"></polyline></svg>
                                <span>回到底部 · 跟随最新步骤</span>
                            </button>
                        </div>
                        </Transition>
                    </div>
                    </template>
                </article>
                <p v-else-if="entry.type === 'active-thought' && runState === 'queued'" :data-tl="entry.id" class="idle-live" role="status">
                    <i></i>{{ stateDescription }}
                </p>
                <article
                    v-else-if="entry.type === 'active-thought'"
                    v-live-entry="'live-active-thought'"
                    :data-tl="entry.id"
                    :class="[
                        streamViewMode === 'ambient' ? 'ambient-plan-wrapper' : 'plan-node status-running is-active-plan is-collapsed',
                        { selected: selectedNarrative === 'active-thought' }
                    ]"
                    role="button"
                    tabindex="0"
                    title="点击查看完整思考过程"
                    @click="$emit('select-active-thought')"
                    @keydown.enter="$emit('select-active-thought')"
                >
                    <div v-if="streamViewMode === 'ambient'" class="ambient-plan-stream">
                        <div class="ambient-live-text-row">
                            <div class="ambient-live-text-bar" @click="toggleLiveThoughtExpanded">
                                <span class="live-think-label">
                                    <span class="live-think-spinner"></span>
                                    <span class="live-think-title">思考推演</span>
                                </span>
                                <div class="ambient-live-viewport">
                                    <Transition name="ticker-flip">
                                        <span
                                            :key="`ambient-init-think-${liveThoughtInfo.lineKey}`"
                                            v-scroll-tail
                                            class="ambient-live-scroll-text"
                                            :title="liveThoughtInfo.text"
                                        >
                                            {{ liveThoughtInfo.text || '正在深度思考规划执行策略 …' }}
                                        </span>
                                    </Transition>
                                </div>
                                <button
                                    type="button"
                                    class="thought-expand-btn"
                                    :title="isLiveThoughtExpanded ? '收起完整思考' : '展开查看完整思考过程'"
                                    @click.stop="toggleLiveThoughtExpanded"
                                >
                                    <span class="thought-expand-text">{{ isLiveThoughtExpanded ? '收起' : '展开' }}</span>
                                    <svg
                                        width="11"
                                        height="11"
                                        viewBox="0 0 24 24"
                                        fill="none"
                                        stroke="currentColor"
                                        stroke-width="2.5"
                                        stroke-linecap="round"
                                        stroke-linejoin="round"
                                        :class="{ 'rotate-180': isLiveThoughtExpanded }"
                                    >
                                        <polyline points="6 9 12 15 18 9" />
                                    </svg>
                                </button>
                            </div>
                            <Transition :css="false" v-bind="smoothCollapseHooks">
                                <div v-if="isLiveThoughtExpanded" class="ambient-live-thought-expanded">
                                    <div class="thought-expanded-header">
                                        <span class="thought-expanded-title">实时思考推演</span>
                                        <span class="thought-char-count">{{ (props.thought || liveThoughtInfo.text || '').length }} 字</span>
                                    </div>
                                    <div class="thought-expanded-body soft-scrollbar">
                                        {{ props.thought || liveThoughtInfo.text || '正在深度思考规划执行策略 …' }}
                                    </div>
                                </div>
                            </Transition>
                        </div>
                    </div>
                    <template v-else>
                        <div class="plan-row is-running-row">
                            <span class="stage-spinner-ring manus-spinner mini"></span>
                            <span class="plan-title-bold">阶段 1 · 规划执行策略</span>
                            <span class="plan-running-badge badge-step-switch">进行中 · 准备中</span>
                            <div class="plan-row-spacer"></div>
                            <time class="plan-running-time">{{ formatClock(entry.timestamp) }}</time>
                        </div>

                        <div class="plan-running-preview">
                            <!-- 第 1 行：环境准备 -->
                            <div class="running-preview-line line-recent-action line-step-switch">
                                <span class="preview-icon">📋</span>
                                <span class="preview-text">准备阶段上下文与工作区环境</span>
                                <span class="preview-duration">0.2s</span>
                            </div>

                            <!-- 第 2 行：锚定任务目标 (绝不与第3行思考重复) -->
                            <div class="running-preview-line line-thought line-step-switch" :title="props.currentGoal ? '目标：' + props.currentGoal : '规划：按阶段目标制定实施方案并有序推进'">
                                <span class="preview-icon">🎯</span>
                                <span class="preview-text">{{ props.currentGoal ? '目标：' + shortText(props.currentGoal, 60) : '规划：按阶段目标制定实施方案并有序推进' }}</span>
                            </div>

                            <!-- 第 3 行：当前高速滚动推演的思考流光 (Ticker 滚动窗口，带有流光与垂直翻牌) -->
                            <div class="running-preview-line line-active-action">
                                <span class="preview-spinner manus-spinner mini"></span>
                                <span class="preview-tool-icon icon-anim-switch">
                                    <svg class="thought-icon-svg mini" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round">
                                        <path d="M12 5a3 3 0 1 0-5.997.125 4 4 0 0 0-2.526 5.77 4 4 0 0 0 .556 6.588A4 4 0 1 0 12 18Z"/>
                                        <path d="M12 5a3 3 0 1 1 5.997.125 4 4 0 0 1 2.526 5.77 4 4 0 0 1-.556 6.588A4 4 0 1 1 12 18Z"/>
                                        <path d="M12 5v13"/>
                                        <path d="M15.5 8.5a4 4 0 0 0-7 0"/>
                                        <path d="M16 12a4 4 0 0 0-8 0"/>
                                        <path d="M15.5 15.5a4 4 0 0 0-7 0"/>
                                    </svg>
                                </span>
                                <span class="preview-think-tag">思考:</span>
                                <div class="preview-flip-ticker-viewport">
                                    <Transition name="ticker-flip">
                                        <span
                                            :key="`init-think-${liveThoughtInfo.lineKey}`"
                                            v-scroll-tail
                                            class="preview-text text-shimmer-flow"
                                            :title="liveThoughtInfo.text"
                                        >
                                            {{ liveThoughtInfo.text || '正在连接模型并深度思考规划执行步骤 …' }}
                                        </span>
                                    </Transition>
                                </div>
                            </div>
                        </div>
                    </template>
                </article>

                <article v-else-if="entry.type === 'artifacts'" class="saved-message from-agent">
                    <div class="final-artifacts">
                        <ArtifactList :artifacts="entry.artifacts" @preview="handlePreviewArtifact" @download="handleDownloadArtifact" />
                    </div>
                </article>
                <article
                    v-else-if="entry.type === 'completion'"
                    :data-tl="entry.id"
                    class="saved-message from-agent final-response"
                    v-live-entry="entry.id"
                    :class="{
                        failed: entry.failed,
                        'is-streaming': isStreamingCompletion(entry)
                    }"
                >
                    <div class="agent-msg-header">
                        <span class="agent-logo-pill">
                            <span class="agent-mark" aria-hidden="true">⚡</span> Free API
                        </span>
                        <time v-if="!workerPosition || workerEnd" class="msg-clock">{{ formatClock(workerPosition && workerEnd || entry.timestamp) }}</time>
                        <div class="msg-header-actions">
                            <button
                                v-if="isStreamingCompletion(entry)"
                                type="button"
                                class="skip-text-reveal"
                                @click="finishTypewriterInstantly(entry.id, entry.summary || entry.title)"
                            >显示全文</button>
                            <button
                                type="button"
                                class="msg-fork-btn"
                                :disabled="isRunning"
                                :title="isRunning ? '任务正在执行中，请等待完成或停止后再分叉' : '分叉此轮总结（以此为基准克隆新独立会话继续探索）'"
                                @click.stop="$emit('fork', { upToTimestampMs: entry.timestamp })"
                            >
                                <svg width="12" height="12" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round">
                                    <circle cx="6" cy="6" r="2.5" /><circle cx="18" cy="6" r="2.5" /><circle cx="6" cy="18" r="2.5" />
                                    <path d="M6 8.5v7" /><path d="M18 8.5c0 4-4 4-8.5 5.5" />
                                </svg>
                                <span>分叉</span>
                            </button>
                            <button
                                type="button"
                                class="msg-copy-btn"
                                :class="{ copied: copiedMessageId === `comp-hdr-${entry.id}` }"
                                :title="copiedMessageId === `comp-hdr-${entry.id}` ? '已复制到剪贴板' : (entry.failed ? '复制完整状态信息' : '复制最终回答 (Markdown)')"
                                @click.stop="copyMessageContent(`comp-hdr-${entry.id}`, entry.summary || entry.title)"
                            >
                                <svg v-if="copiedMessageId === `comp-hdr-${entry.id}`" width="12" height="12" viewBox="0 0 24 24" fill="none" stroke="#34d399" stroke-width="2.5" stroke-linecap="round" stroke-linejoin="round">
                                    <polyline points="20 6 9 17 4 12" />
                                </svg>
                                <svg v-else width="12" height="12" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round">
                                    <rect width="14" height="14" x="8" y="8" rx="2" ry="2" />
                                    <path d="M4 16c-1.1 0-2-.9-2-2V4c0-1.1.9-2 2-2h10c1.1 0 2 .9 2 2" />
                                </svg>
                                <span>{{ copiedMessageId === `comp-hdr-${entry.id}` ? "已复制" : copyFailedMessageId === `comp-hdr-${entry.id}` ? "复制失败" : "复制" }}</span>
                            </button>
                        </div>
                    </div>
                    <AgentOutcomeNotice
                        v-if="entry.failed"
                        :kind="entry.outcome === 'cancelled' ? 'cancelled' : 'failed'"
                        :content="entry.summary || entry.title"
                        @open-preview="$emit('open-preview', $event)"
                    />
                    <div
                        v-else
                        class="summary-rich"
                        v-deferred-history="historyEntryIds.has(entry.id) && !isStreamingCompletion(entry)"
                        :class="{ 'is-streaming-text': isStreamingCompletion(entry) }"
                    >
                        <RichContentRenderer :content="getCompletionDisplayText(entry)" :compact-html="true" :streaming="isStreamingCompletion(entry)" @open-preview="$emit('open-preview', $event)" />
                    </div>
                    <AgentDeliveryEvidence v-if="!entry.failed && entry.facts?.evidenceItems?.length"
                        :key="entry.id + entry.facts.receipt" :items="entry.facts.evidenceItems"
                        :steps="entry.evidenceSteps" @select-step="activatePreviewedStep" />
                    <AgentDeliveryFacts v-if="!workerPosition || entry.facts" :key="entry.id" :steps="entry.evidenceSteps"
                        :facts="entry.failed ? undefined : entry.facts" :failed="entry.failed"
                        @select-step="activatePreviewedStep" />
                    <div v-if="entry.artifacts && entry.artifacts.length" class="final-artifacts">
                        <ArtifactList
                            :artifacts="entry.artifacts"
                            @preview="handlePreviewArtifact"
                            @download="handleDownloadArtifact"
                        />
                    </div>
                </article>
            </template>
            </AgentTimelineSections>

            <Transition name="status-banner">
            <div v-if="completionPending && isRunning && !completionMessage" class="completion-pending-banner" role="status">
                <span class="completion-pending-tag">
                    <svg class="pending-spinner-svg" width="12" height="12" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.5">
                        <circle cx="12" cy="12" r="9" stroke="currentColor" stroke-opacity="0.25" />
                        <path d="M12 3a9 9 0 0 1 9 9" stroke="currentColor" stroke-linecap="round" />
                    </svg>
                    <span>交付验收</span>
                </span>
                <span class="completion-pending-text">正在验收，通过后展示最终答复…</span>
            </div>
            </Transition>

            <slot name="worker-output" />
            <!-- 人工干预/交互选择卡片 (单选/多选/确认/传文件/补充输入) -->
            <Transition name="status-banner">
            <AgentHumanInterventionCard
                v-if="isWaitingForHuman"
                :key="humanWaitKey ?? undefined"
                :wait-key="humanWaitKey"
                :human-form="humanForm"
                :pause-reason="pauseReason"
                :is-sending="isSendingHuman || !humanWaitKey"
                @submit="(answer, waitKey) => $emit('submit-human', answer, waitKey)"
            />
            </Transition>

            <p v-if="isRunning && !timelineEntries.length && !visibleLegacyMessages.length" class="idle-live"><i></i>{{ stateDescription }}</p>
        </div>

        <!-- 📎 全局全屏附件预览弹窗 (Teleport 到 body) -->
        <AttachmentPreviewModal
            :image-modal="previewImageModal"
            :doc-modal="previewDocModal"
            @close-image="previewImageModal = null"
            @close-doc="previewDocModal = null"
        />
    </div>
        <AgentAnchoredPreview ref="stepPreview" :describe="describeStepPreview" :on-reveal="loadPreviewOutput" interactive />
    </div>
</template>
<script setup lang="ts">
import { bindChatSelection, getSelectionIn, stopSelectionClick } from "../../utils/selection";
import { computed, nextTick, onBeforeUnmount, onMounted, reactive, ref, shallowReactive, useTemplateRef, watch, type ComputedRef } from "vue";
import { invoke } from "@tauri-apps/api/core";
import { copyPlainText } from "../../utils/clipboard";
import { vDeferredHistory } from "../../directives/deferredHistory";
import AttachmentCard from "./AttachmentCard.vue";
import CollapsibleUserText from "./CollapsibleUserText.vue";
import ConversationChips from "./ConversationChips.vue";
import { splitConversationReferences, type ConversationReference } from "./conversationReferences";
import AttachmentPreviewModal from "./AttachmentPreviewModal.vue";
import type { AgentHumanForm, AgentHumanIntervention, AgentStepItem, AgentToolStatus, AgentTeamState, AgentWorkerItem, ParsedAttachment, FileChangeChip, FileDiffPayload, DeliveryFacts, ReviewerVerdict, StageRunningPreview, StageActionCapsule, AgentRunState } from "./types";
import { diffPayloadFromChip, extractDiffFromStep, formatStepOperation, parseStepFileChanges, aggregateFileChips, formatStageTitle, formatStageDuration, formatTokenCount, getRunningStagePreview, extractStageChronologicalCapsules, extractActiveThoughtLineInfo } from "./diffUtils";
import type { StepOperationDisplay } from "./diff/toolOperation";
import type { AgentArtifactInput, ArtifactDescriptor } from "../../types/artifact";
import { asRecord, formatClock, formatDurationSeconds, formatMilliseconds, getToolIcon, shortText } from "./format";
import RichContentRenderer from "../charts/RichContentRenderer.vue";
import AgentHumanInterventionCard from "./AgentHumanInterventionCard.vue";
import AgentOutcomeNotice from "./AgentOutcomeNotice.vue";
import { toolViewComponents } from "./views";
import AgentDeliveryEvidence from "./AgentDeliveryEvidence.vue";
import AgentDeliveryFacts from "./AgentDeliveryFacts.vue";
import ArtifactList from "../artifacts/ArtifactList.vue";
import FileIcon from "./FileIcon.vue";
import { getStepJobIds, workerRowOwners } from "./workerAssociation";
import AgentWorkerProgress from "./AgentWorkerProgress.vue";
import AgentQuestionNav from "./AgentQuestionNav.vue";
import { loadHistoryOutput } from "./historyOutput";
import AgentAnchoredPreview, { type AgentPreviewDetails } from "./AgentAnchoredPreview.vue";
import AgentTimelineList from "./AgentTimelineList.vue";
import AgentTimelineSections from "./AgentTimelineSections.vue";
import { buildQuestionMarks, type QuestionNavigationEntry } from "./questionNavigation";
import { placeReviewRows, type ReviewProgressItem, type ReviewLocation } from "./reviewProgress";
import { placeHistoricalStepReviewers } from "./reviewWorkerSteps";
import { extractSubagentsFromStep } from "./workerUtils";
import { historicalWorkerSnapshot, type ChildTaskSnapshot } from "./delegatedTaskState";
import { getWorkerLiveLine } from "./liveThoughtPreview";
import { timelineRepeat } from "./timelineRepeats";
import { deliveryLabel } from "./deliveryDisplay";
import { animateContainerResize, prefersReducedMotion, smoothCollapseHooks } from "./smoothCollapse";

type UserMessageParts = { cleanText: string; attachments: ParsedAttachment[]; references: ConversationReference[] };
const attachmentParseCache = new Map<string, UserMessageParts>();
let attachmentCacheChars = 0;

function parseUserMessageAttachments(content: string): UserMessageParts {
    if (!content) return { cleanText: "", attachments: [], references: [] };
    const cached = attachmentParseCache.get(content);
    if (cached) return cached;
    const parsed = parseUserMessageAttachmentsUncached(content);
    // 同一消息在模板内读取多次；复用附件对象也避免子组件因对象重建而更新。
    if (content.length <= 64_000) {
        while (attachmentParseCache.size >= 256 || attachmentCacheChars + content.length > 1_000_000) {
            const oldest = attachmentParseCache.keys().next();
            if (oldest.done) break;
            attachmentParseCache.delete(oldest.value);
            attachmentCacheChars -= oldest.value.length;
        }
        attachmentParseCache.set(content, parsed);
        attachmentCacheChars += content.length;
    }
    return parsed;
}

function parseUserMessageAttachmentsUncached(raw: string): UserMessageParts {
    const { text: content, references } = splitConversationReferences(raw);
    const attRegex = /📎\s*\[附件:\s*([^\s()\]]+(?:\s+[^\s()\]]+)*?)(?:\s*\(([^)]+)\))?(?:\s*\|\s*路径:\s*([^\]]+))?\]/g;
    const attachments: ParsedAttachment[] = [];
    let match;
    while ((match = attRegex.exec(content)) !== null) {
        const fileName = match[1]?.trim() || "file";
        const fileSizeStr = match[2]?.trim() || "";
        const filePath = match[3]?.trim() || fileName;
        const isImage = /\.(png|jpg|jpeg|webp|gif|bmp|svg)$/i.test(fileName);

        let sizeBytes = 0;
        if (fileSizeStr.includes("MB")) {
            sizeBytes = Math.round(parseFloat(fileSizeStr) * 1024 * 1024);
        } else if (fileSizeStr.includes("KB")) {
            sizeBytes = Math.round(parseFloat(fileSizeStr) * 1024);
        } else if (fileSizeStr.includes("B")) {
            sizeBytes = Math.round(parseFloat(fileSizeStr));
        }

        attachments.push({
            file_name: fileName,
            file_path: filePath,
            size_bytes: sizeBytes,
            content_type: isImage ? "image/jpeg" : "file",
            prompt_text: "",
            image_data_url: null,
            raw_preview: null,
        });
    }
    let cleanText = content.replace(attRegex, "").trim();
    return { cleanText, attachments, references };
}

/// 人工干预标记行的摘要文本：剥掉附件标记与 HTML 注释型元数据
/// （如 <!--plan-decision:{...}-->——协议载荷不该上屏），压缩空白成一行。
function interventionSummary(content: string): string {
    const { cleanText } = parseUserMessageAttachments(content || "");
    return cleanText
        .replace(/<!--[\s\S]*?-->/g, " ")
        .replace(/\s+/g, " ")
        .trim();
}

/// 干预锚点：有归属步骤的应答不再作为时间轴同级条目（已挂进阶段卡内部渲染，
/// 不参与排序也就不会被后续条目顶走）；此处只为"找不到归属步骤"的孤儿 marker
/// 指定跳转锚点——指向紧邻的上一条非干预条目。
function assignInterventionAnchors(entries: TimelineEntry[]) {
    let lastAnchor: string | null = null;
    for (const e of entries) {
        if (e.type === "message" && e.isHuman) {
            if (!e.anchorId && lastAnchor) e.anchorId = lastAnchor;
        } else {
            lastAnchor = e.id;
        }
    }
}

/// 干预标记行文本：有提问时内联"问: … → 答: …"，无提问维持纯回答摘要
function interventionMarkerText(entry: { content: string; question?: string }): string {
    const answer = interventionSummary(entry.content);
    const question = entry.question ? interventionSummary(entry.question) : "";
    return question ? `问: ${question} → 答: ${answer}` : answer;
}

/** 从 ask_human 步骤的 params/描述中提取当时向用户提出的问题原文（历史回合没有 pauseReason 快照，只能回放参数） */
function humanQuestionFromStep(step: AgentStepItem | undefined): string {
    if (!step) return "";
    const raw = step.params ?? step.rawParams;
    let p: any = raw;
    if (typeof raw === "string") {
        try { p = JSON.parse(raw); } catch { p = null; }
    }
    if (p && typeof p === "object") {
        const q = String(p.message || p.question || "").trim();
        if (q) return q;
    }
    const desc = (step.description || "").trim();
    return desc && desc !== "执行操作" ? desc : "";
}

function matchSavedHumanReplies(steps: AgentStepItem[], messages: HistoryMessage[]): Map<string, AgentStepItem> {
    const matches = new Map<string, AgentStepItem>();
    const replies = messages.filter(message => message.role === "user" && !message.id.startsWith("inbox-"));
    let previousReplyStepAt = -Infinity;
    // The trace timestamp records completion, which follows the saved reply.
    // An identical reply in a later question must not reuse the previous message.
    for (const step of steps) {
        const view = step.view as { kind?: string; message_id?: string } | undefined;
        const isAskHuman = view?.kind === "human_reply"
            || step.tool === "ask_human"
            || step.action === "ask_human"
            || step.action === "ask";
        if (!isAskHuman) continue;
        if (view?.kind === "human_reply" && view.message_id) {
            const message = replies.find(candidate => candidate.id === view.message_id);
            if (message) matches.set(message.id, step);
            previousReplyStepAt = step.timestamp;
            continue;
        }
        const output = step.rawResult ?? step.result;
        const prefix = "人类的回复是: ";
        if (typeof output !== "string" || !output.startsWith(prefix)) continue;
        const answer = output.slice(prefix.length).trim();
        const candidates = replies.filter(message => !matches.has(message.id)
            && message.timestamp > previousReplyStepAt
            && message.timestamp <= step.timestamp
            && message.content.trim() === answer);
        if (candidates.length === 1) matches.set(candidates[0].id, step);
        previousReplyStepAt = step.timestamp;
    }
    return matches;
}

const savedHumanReplySteps = computed(() => new Map(props.historyTurns.map(
    turn => [turn.id, matchSavedHumanReplies(turn.steps, turn.messages)],
)));

const showLiveTimeline = computed(() => {
    const run = props.historyTurns.find(item => item.id === props.liveRunId);
    return !run || !["succeeded", "failed", "cancelled"].includes(run.status);
});
const liveHumanMessageIds = computed(() => new Set(
    showLiveTimeline.value ? props.humanInterventions.flatMap(item => item.messageId ? [item.messageId] : []) : [],
));
const visibleLegacyMessages = computed(() => props.legacyMessages.filter(
    message => !liveHumanMessageIds.value.has(message.id) && !message.id.startsWith("work-report-"),
));
const workReports = computed(() => props.legacyMessages
    .filter(message => message.role === "assistant" && message.id.startsWith("work-report-"))
    .map((message): TimelineEntry => ({
        id: message.id, type: "message", role: message.role, content: message.content,
        timestamp: Date.parse(message.created_at), isHuman: false,
    })).sort((a, b) => a.timestamp - b.timestamp));

interface StepInterventionRow {
    /** 对应时间线条目 id（与标记行一致），点击时原样 emit select-human，保证 Inspector 查找命中 */
    entryId: string;
    summary: string;
    timestamp: number;
    question?: string;
}

/**
 * step.id → 挂在该步骤内的人工应答行。
 * live：agent_paused 时已快照 pausedStepId，直接按 stepId 归属；
 * history：从保存的 ask_human 执行结果匹配真实回答。
 */
const stepInterventions = computed<Map<AgentStepItem, StepInterventionRow[]>>(() => {
    const map = new Map<AgentStepItem, StepInterventionRow[]>();
    props.humanInterventions.forEach((item, index) => {
        if (!item.stepId) return;
        const step = props.steps.find(candidate => candidate.id === item.stepId);
        if (!step) return;
        const list = map.get(step) || [];
        list.push({
            entryId: `live-human-${item.timestamp}-${index}`,
            summary: interventionSummary(item.message),
            timestamp: item.timestamp,
            question: item.question || undefined,
        });
        map.set(step, list);
    });
    for (const turn of props.historyTurns) {
        // 与 historyTimelineEntries 同口径：运行中的回合由 live 视图接管，
        // 否则同一应答会经 live 快照与历史消息两条路径挂两遍
        if (isHistoryTurnCoveredByLive(turn)) continue;
        for (const message of turn.messages) {
            if (message.role !== "user" || liveHumanMessageIds.value.has(message.id)) continue;
            const anchorStep = savedHumanReplySteps.value.get(turn.id)?.get(message.id);
            if (!anchorStep) continue;
            const list = map.get(anchorStep) || [];
            const summary = interventionSummary(message.content);
            list.push({
                entryId: `history-message-${turn.id}-${message.id}`,
                summary,
                timestamp: message.timestamp,
                question: humanQuestionFromStep(anchorStep) || undefined,
            });
            map.set(anchorStep, list);
        }
    }
    return map;
});

function pauseLiveFollow() {
    navigationLeavingBottom = true;
    followLiveTail.value = false;
    programmaticScrollTop = null;
    if (scrollRafId !== null) { cancelAnimationFrame(scrollRafId); scrollRafId = null; }
}

let timelineNavigationRequest = 0;
function centerTimelineEntry(scroller: HTMLElement, entry: Element) {
    const bounds = entry.getBoundingClientRect();
    const centerOffset = Math.max(0, (scroller.clientHeight - bounds.height) / 2);
    const top = scroller.scrollTop + bounds.top - scroller.getBoundingClientRect().top - scroller.clientTop - centerOffset;
    const target = Math.max(0, Math.min(top, scroller.scrollHeight - scroller.clientHeight));
    if (Math.abs(target - scroller.scrollTop) > 1) scroller.scrollTo({ top: target, behavior: "instant" });
}

async function scrollToTimelineEntry(id: string, immediate = false) {
    const request = ++timelineNavigationRequest;
    if (id.startsWith("legacy-")) await legacyHistoryList.value?.reveal(id.slice("legacy-".length));
    else await timelineSectionsRef.value?.reveal(id);
    await nextTick();
    if (request !== timelineNavigationRequest || !props.viewActive) return false;
    const scroller = streamElement.value;
    const el = scroller?.querySelector(`[data-tl="${CSS.escape(id)}"]`);
    if (!scroller || !el) return false;
    pauseLiveFollow();
    if (immediate) {
        centerTimelineEntry(scroller, el);
        // Newly visible history can change size after the first scroll.
        requestAnimationFrame(() => {
            if (request === timelineNavigationRequest && props.viewActive && el.isConnected && streamElement.value === scroller) {
                centerTimelineEntry(scroller, el);
            }
        });
    } else {
        el.scrollIntoView({ behavior: "smooth", block: "center" });
    }
    // 短暂高亮锚定目标，让"跳到的是哪步"肉眼可辨
    el.classList.add("tl-anchor-flash");
    setTimeout(() => el.classList.remove("tl-anchor-flash"), 1600);
    return true;
}

const previewImageModal = ref<ParsedAttachment | null>(null);
const previewDocModal = ref<ParsedAttachment | null>(null);
const copiedMessageId = ref<string | null>(null);
const copyFailedMessageId = ref<string | null>(null);
let copyTimer: number | null = null;

async function copyMessageContent(id: string, content: string) {
    if (!content) return;
    if (copyTimer !== null) {
        clearTimeout(copyTimer);
        copyTimer = null;
    }
    copyFailedMessageId.value = null;
    copiedMessageId.value = null;
    if (!await copyPlainText(content)) {
        copyFailedMessageId.value = id;
        return;
    }
    copiedMessageId.value = id;
    if (copyTimer !== null) clearTimeout(copyTimer);
    copyTimer = window.setTimeout(() => {
        copiedMessageId.value = null;
        copyTimer = null;
    }, 2000);
}

async function openImagePreview(att: ParsedAttachment) {
    if (att.image_data_url) {
        previewImageModal.value = att;
        return;
    }
    const path = att.file_path || att.file_name;
    if (path) {
        try {
            const parsed = await invoke<ParsedAttachment>(props.sessionId ? "parse_session_attachment" : "parse_attachment_file", { path, sessionId: props.sessionId });
            if (parsed && parsed.image_data_url) {
                previewImageModal.value = parsed;
                return;
            }
        } catch (e) {
            console.warn("读取本地图片失败:", e);
        }
    }
    previewImageModal.value = att;
}

async function openDocPreview(att: ParsedAttachment) {
    if (att.prompt_text || att.raw_preview) {
        previewDocModal.value = att;
        return;
    }
    const path = att.file_path || att.file_name;
    if (path) {
        try {
            const parsed = await invoke<ParsedAttachment>(props.sessionId ? "parse_session_attachment" : "parse_attachment_file", { path, sessionId: props.sessionId });
            if (parsed) {
                previewDocModal.value = parsed;
                return;
            }
        } catch (e) {
            console.warn("读取本地文档失败:", e);
        }
    }
    previewDocModal.value = att;
}

type HistoryMessage = { id: string; role: string; content: string; created_at: string; timestamp: number };
type HistoryTurn = { deliveryFacts?: DeliveryFacts; id: string; goal: string; status: string; steps: AgentStepItem[]; reviewers?: AgentWorkerItem[]; messages: HistoryMessage[]; summary: string; artifacts: AgentArtifactInput[]; startedAt: number; completedAt: number };
type PlanEntry = { id: string; type: "plan"; runId?: string; timestamp: number; title: string; status: AgentToolStatus; steps: AgentStepItem[]; isThinking: boolean; thinkingTimestamp?: number; interventions?: StepInterventionRow[] };
type TimelineEntry =
    | PlanEntry
    | { id: string; type: "review"; timestamp: number; workers?: AgentWorkerItem[] }
    | { id: string; type: "user"; timestamp: number; content: string }
    | { id: string; type: "message"; timestamp: number; role: string; content: string; isHuman: boolean; anchorId?: string; question?: string; stepId?: string }
    | { id: string; type: "artifacts"; timestamp: number; artifacts: AgentArtifactInput[] }
    | { id: string; type: "completion"; evidenceSteps: AgentStepItem[]; facts?: DeliveryFacts; timestamp: number; title: string; summary: string; artifacts: AgentArtifactInput[]; failed: boolean; outcome?: 'succeeded' | 'cancelled' | 'failed' }
    | { id: "active-thought"; type: "active-thought"; timestamp: number };

const props = withDefaults(
    defineProps<{
        sessionId?: string;
        workerStart?: number;
        workerEnd?: number;
        workerPosition?: { top?: number; plans: Record<string, boolean> };
        viewActive?: boolean;
        currentGoal: string;
        legacyMessages: { id: string; role: string; content: string; created_at: string }[];
        historyTurns: HistoryTurn[];
        activeRunId?: string | null;
        liveRunId?: string | null;
        steps: AgentStepItem[];
        selectedStepId: string | null;
        selectedSubpart: "thought" | "tool" | null;
        selectedNarrative: string | null;
        thought: string;
        isThinking: boolean;
        humanInterventions: AgentHumanIntervention[];
        stateDescription: string;
        runState?: AgentRunState;
        isRunning: boolean;
        completionMessage: string;
        completionPending?: boolean;
        deliveryFacts?: DeliveryFacts;
        finalSummary: string;
        finalArtifacts: AgentArtifactInput[];
        hasError: boolean;
        humanForm?: AgentHumanForm | null;
        humanWaitKey?: string | null;
        pauseReason?: string;
        isWaitingForHuman?: boolean;
        isSendingHuman?: boolean;
        teamState?: AgentTeamState;
        childTaskSnapshots?: ChildTaskSnapshot[];
        reviewProgress?: ReviewProgressItem[];
        liveShellOutput?: { command: string; tail: string; elapsedMs: number; done: boolean } | null;
    }>(),
    {
        sessionId: "",
        viewActive: true,
        humanForm: null,
        completionPending: false,
        pauseReason: "",
        isWaitingForHuman: false,
        isSendingHuman: false,
        finalArtifacts: () => [],
        liveShellOutput: null,
        reviewProgress: () => [],
    }
);

const emit = defineEmits<{
    "select-step": [id: string];
    "select-step-thought": [id: string];
    "select-human": [id: string];
    "select-active-thought": [];
    "submit-human": [answer: string, waitKey?: string | null];
    "open-preview": [code: import("../../types/artifact").PreviewContent];
    "inspect-worker": [id: string, worker: AgentWorkerItem];
    "inspect-conversation": [item: ConversationReference];
    "open-team-deck": [stepId?: string];
    "open-diff": [payload: FileDiffPayload];
    "fork": [payload: { messageId?: string; timestampMs?: number; upToMessageId?: string; upToTimestampMs?: number; promptSeed?: string }];
}>();

function extractSubagentTask(step: any): string {
    if (!step) return "后台子任务";
    const params = step.params || step.params_summary;
    let rolePrefix = "";
    if (params) {
        if (typeof params === "object") {
            const p = params as any;
            if (p.role_label) rolePrefix = `[${p.role_label}] `;
            else if (p.role) rolePrefix = `[${p.role}] `;

            if (p.task && typeof p.task === "string") return `${rolePrefix}${p.task}`;
            if (p.question && typeof p.question === "string") return `${rolePrefix}${p.question}`;
            if (p.goal && typeof p.goal === "string") return `${rolePrefix}${p.goal}`;
            if (p.command && typeof p.command === "string") return `${rolePrefix}${p.command}`;
            if (p.instruction && typeof p.instruction === "string") return `${rolePrefix}${p.instruction}`;
        } else if (typeof params === "string") {
            try {
                const parsed = JSON.parse(params);
                if (parsed.role_label) rolePrefix = `[${parsed.role_label}] `;
                else if (parsed.role) rolePrefix = `[${parsed.role}] `;
                if (parsed.task) return `${rolePrefix}${parsed.task}`;
                if (parsed.question) return `${rolePrefix}${parsed.question}`;
                if (parsed.goal) return `${rolePrefix}${parsed.goal}`;
            } catch {}
        }
    }
    if (step.description && step.description !== "执行操作") return `${rolePrefix}${step.description}`;
    if (step.action && step.action !== "执行操作") return `${rolePrefix}${step.action}`;
    return isSubAgentTool(step.tool) ? "独立子任务执行与审查" : "后台协同任务";
}

// Object keys keep history and current-run steps isolated, even when step numbers repeat.
const historicalStepWorkers = computed(() => {
    const map = new Map<AgentStepItem, AgentWorkerItem[]>();
    const snapshots = new Map((props.childTaskSnapshots || []).map(task => [task.child_run_id, task]));
    for (const turn of props.historyTurns) {
        if (isHistoryTurnCoveredByLive(turn)) continue;
        for (const step of turn.steps) map.set(step, extractSubagentsFromStep(step, turn.steps, turn.reviewers || []).map(worker => historicalWorkerSnapshot(worker, snapshots.get(worker.id))));
    }
    return map;
});
const liveStepWorkers = computed(() => new Map<AgentStepItem, AgentWorkerItem[]>(props.steps.map(step => [
    step, extractSubagentsFromStep(step, props.steps, props.teamState?.workers || []),
])));
function getStepActiveWorkers(step: AgentStepItem): AgentWorkerItem[] {
    return historicalStepWorkers.value.get(step) || liveStepWorkers.value.get(step) || [];
}
const historicalWorkerRows = computed(() => {
    const rows = new Map<AgentStepItem, AgentWorkerItem[]>();
    for (const turn of props.historyTurns) {
        for (const [step, workers] of workerRowOwners(turn.steps, historicalStepWorkers.value)) rows.set(step, workers);
    }
    return rows;
});
const liveWorkerRows = computed(() => workerRowOwners(props.steps, liveStepWorkers.value));
const unplacedLiveReviewers = computed(() => {
    const placed = new Set([...liveWorkerRows.value.values()].flatMap(workers => workers.map(worker => worker.id)));
    if (!props.isRunning) {
        for (const turn of props.historyTurns) for (const reviewer of turn.reviewers || []) placed.add(reviewer.id);
    }
    return (props.teamState?.workers || []).filter(worker => worker.extra?.reviewExecutor && !placed.has(worker.id));
});
function getOrchestrationTitle(step: AgentStepItem): string {
    const workers = getStepActiveWorkers(step);
    if (!workers.length) return "并发协作 · 子任务调度记录";
    return workers.some(w => w.status === "running" || w.status === "pending")
        ? "并发协作 · 子任务执行中" : "并发协作 · 子任务已结束";
}
function getAmbientWorkerRows(step: AgentStepItem) {
    return historicalWorkerRows.value.get(step) || liveWorkerRows.value.get(step) || [];
}
const activeReviewIdSet = computed(() => new Set(props.reviewProgress.flatMap(review => review.childRunId || [])));
const historicalStepReviewers = computed(() => {
    const owners = new Map<AgentStepItem, AgentWorkerItem[]>();
    const placedIds = new Set<string>();
    for (const turn of props.historyTurns) {
        if (isHistoryTurnCoveredByLive(turn) || !turn.reviewers?.length) continue;
        const covered = new Set([...activeReviewIdSet.value, ...turn.steps.flatMap(getStepJobIds)]);
        const placed = placeHistoricalStepReviewers(turn.steps, turn.reviewers, covered);
        const visible = new Set(historyStepsNotCoveredByLive(turn));
        for (const [step, rows] of placed.owners) {
            if (!visible.has(step)) continue;
            owners.set(step, rows);
            for (const row of rows) placedIds.add(row.id);
        }
    }
    return { owners, placedIds };
});
function getStepHistoricalReviews(step: AgentStepItem): AgentWorkerItem[] {
    return historicalStepReviewers.value.owners.get(step) || [];
}


let previewRequest = 0;
onBeforeUnmount(() => { previewRequest++; });
async function handlePreviewArtifact(artifact: ArtifactDescriptor) {
    const request = ++previewRequest;
    const { isArtifactPreviewable, openArtifactById, openArtifactInSystem } = await import("../../utils/artifact");
    if (request !== previewRequest) return;
    if (!isArtifactPreviewable(artifact)) {
        if (artifact.artifactId) {
            await openArtifactById(artifact.artifactId);
        } else if (artifact.localPath) {
            await openArtifactInSystem(artifact.localPath);
        }
        return;
    }

    // The card emits synchronously. Read once, in click order, and keep
    // disk content out of the persisted artifact descriptor.
    let content = artifact.content;
    if (!content) {
        // PDF/Office 文档：经宿主转换管道（soffice → pdf → pdftoppm → 逐页 PNG）
        // 渲染为内联 HTML 直接上画布；转换链不可用则回退系统程序打开。
        const fmt = (artifact.format || "").toLowerCase().replace(/^\./, "");
        const convertibleExts = ["pdf", "pptx", "ppt", "docx", "doc", "xlsx", "xls", "odt", "ods", "odp", "rtf"];
        if (convertibleExts.includes(fmt) && artifact.localPath) {
            try {
                const res = await invoke<{ html?: string }>("render_artifact_preview", { path: artifact.localPath });
                if (request !== previewRequest) return;
                if (res?.html) {
                    emit("open-preview", res.html);
                    return;
                }
            } catch {
                // 缺 LibreOffice/poppler 或转换失败 → 走系统打开兜底
                if (request !== previewRequest) return;
            }
            if (artifact.artifactId) {
                await openArtifactById(artifact.artifactId);
            } else {
                await openArtifactInSystem(artifact.localPath);
            }
            return;
        }
        if (artifact.artifactId) {
            const { readArtifactById } = await import("../../utils/artifact");
            content = await readArtifactById(artifact.artifactId) ?? undefined;
        } else if (artifact.localPath) {
            const { readArtifactFile } = await import("../../utils/artifact");
            content = await readArtifactFile(artifact.localPath) ?? undefined;
        }
    }
    if (request === previewRequest && content) {
        emit("open-preview", {
            text: content, format: artifact.format,
            artifactId: artifact.artifactId, localPath: artifact.localPath,
        });
    }
}

function handleDownloadArtifact(_artifact: ArtifactDescriptor) {
    // 下载逻辑由 ArtifactCard 自带处理，此处保留钩子
}
const streamElement = ref<HTMLElement | null>(null);
const streamContentElement = ref<HTMLElement | null>(null);
const streamShell = useTemplateRef<HTMLElement>("streamShell");
const legacyHistoryList = ref<{ reveal(id: string): Promise<boolean> } | null>(null);
const timelineSectionsRef = ref<{ reveal(id: string): Promise<boolean> } | null>(null);
const activeQuestionId = ref<string | null>(null);
const questionAnchors = new Map<string, HTMLElement>();
let questionAnchorOrderDirty = true;
let orderedQuestionAnchors: Array<{ id: string; element: HTMLElement }> = [];
let questionNavRaf: number | null = null;
let questionNavDisposed = false;
function updateActiveQuestion() {
    questionNavRaf = null;
    const root = streamElement.value;
    if (!props.viewActive || !root || !root.clientHeight) return;
    const marks = questionMarks.value;
    // 跟随输出时通常已经在底部，无需再测量整段历史。
    if (root.scrollHeight > root.clientHeight + 8 && isNearBottom(root)) {
        activeQuestionId.value = marks[marks.length - 1]?.id || null;
        return;
    }
    if (questionAnchorOrderDirty) {
        orderedQuestionAnchors = marks.flatMap(mark => {
            const element = questionAnchors.get(mark.id);
            return element ? [{ id: mark.id, element }] : [];
        });
        questionAnchorOrderDirty = false;
    }
    const readingLine = root.getBoundingClientRect().top + root.clientHeight * 0.5;
    let active = orderedQuestionAnchors[0]?.id || null;
    // 问答锚点按展示顺序排列；二分测量代替每次滚动逐条读取布局。
    let left = 0;
    let right = orderedQuestionAnchors.length - 1;
    while (left <= right) {
        const mid = (left + right) >>> 1;
        const anchor = orderedQuestionAnchors[mid];
        if (anchor.element.getBoundingClientRect().top <= readingLine) {
            active = anchor.id;
            left = mid + 1;
        } else {
            right = mid - 1;
        }
    }
    activeQuestionId.value = active;
}
function scheduleQuestionPosition() {
    if (props.viewActive && !questionNavDisposed && questionNavRaf === null) questionNavRaf = requestAnimationFrame(updateActiveQuestion);
}
function setQuestionAnchor(id: string, element: unknown) {
    const previous = questionAnchors.get(id);
    if (element === previous || (!previous && !(element instanceof HTMLElement))) return;
    if (element instanceof HTMLElement) questionAnchors.set(id, element);
    else questionAnchors.delete(id);
    questionAnchorOrderDirty = true;
    scheduleQuestionPosition();
}
async function jumpToQuestion(id: string) {
    clearStreamSelection();
    if (await scrollToTimelineEntry(id, true)) activeQuestionId.value = id;
}
onBeforeUnmount(() => {
    questionNavDisposed = true;
    questionAnchors.clear();
    orderedQuestionAnchors = [];
    if (questionNavRaf !== null) cancelAnimationFrame(questionNavRaf);
});
const activeThoughtStartedAt = ref<number | null>(null);
const followLiveTail = ref(true);
// Smooth navigation starts inside the bottom threshold; those scroll events must not reattach follow.
let navigationLeavingBottom = false;
const planExpandedState = props.workerPosition?.plans ?? reactive<Record<string, boolean>>({});
const isLiveThoughtExpanded = ref(false);

function toggleLiveThoughtExpanded() {
    isLiveThoughtExpanded.value = !isLiveThoughtExpanded.value;
}

// 🌟 视图模式：'ambient' (环境感知/叙事简报，默认) | 'detailed' (完整工程链路)
const streamViewMode = ref<'ambient' | 'detailed'>((() => {
    try {
        const saved = localStorage.getItem('free_api_stream_view_mode');
        if (saved === 'ambient' || saved === 'detailed') return saved;
    } catch {}
    return 'ambient';
})());

function setStreamViewMode(mode: 'ambient' | 'detailed') {
    streamViewMode.value = mode;
    try {
        localStorage.setItem('free_api_stream_view_mode', mode);
    } catch {}
}

// 🌟 换行感知实时思考流与上下垂直翻牌切换 (Flip-up Ticker)
// 1. 严格保留大模型思考过程中的换行 \n 节奏，提取当前正在活跃输出的最后有效行并从头渲染；
// 2. 换行触发 lineKey 自增，配合 Vue Transition 触发上下翻牌推挤（旧行被顶出，新行从下方翻入）；
// 3. 在同一行内持续吐字时原地追加，若超出视口宽度则配合 v-scroll-tail 尾随平滑滚动。
const liveThoughtInfo = computed(() => {
    const raw = props.thought;
    return extractActiveThoughtLineInfo(raw || "");
});

// 主进度只展示主 Agent 的动作/思考；子 Agent 流在自己的成员行中展示。
function getLine3DisplayText(entry: PlanEntry): string {
    const preview = getPlanRunningPreview(entry);
    if (preview.line3.actionKind === "think") {
        return (liveThoughtInfo.value.text || preview.line3.text || "正在深入分析全局上下文与决策规划 …").trim();
    }
    return (preview.line3.text || "正在执行操作 …").trim();
}

function getLine3FullText(entry: PlanEntry): string {
    const preview = getPlanRunningPreview(entry);
    if (preview.line3.actionKind === "think") {
        return props.thought || liveThoughtInfo.value.text || preview.line3.text;
    }
    return preview.line3.text;
}

function getLine3Key(entry: PlanEntry): string {
    const preview = getPlanRunningPreview(entry);
    if (preview.line3.actionKind === "think") {
        const keyId = liveThoughtInfo.value.lineKey || preview.line3.lineKey || 0;
        return `think-${entry.id}-${keyId}`;
    }
    // 流式正文原地更新；只有真实动作/输出源切换才翻牌，不跟随隐藏思考行号。
    return `action-${entry.id}-${preview.line3.actionKind}-${preview.line3.text}`;
}

// 🌟 换行感知与动力学平滑尾随滚动指令 (v-scroll-tail)
// 统一抽离至独立模块，支持常规平滑阻尼滑入、未结束被打断暴走冲刺到底部，以及换行垂直翻牌无缝衔接
import { vScrollTail } from "./scrollTailDirective";

// ── 🛠️ 步骤文件变更与计划摘要解析 ──
/**
 * Chip 点击：直接跳转到文件变更 (Diff)，不再回落到步骤详情
 */
function handleChipClick(_entry: PlanEntry | undefined, chip: FileChangeChip | undefined) {
    if (!chip) return;
    emit('open-diff', diffPayloadFromChip(chip));
}

/** 子步骤操作卡片点击：文件操作卡片直接看文件变更 Diff */
function handleActionCardClick(step: AgentStepItem) {
    const chip = getStepMiniChip(step);
    if (chip) {
        emit('open-diff', diffPayloadFromChip(chip));
        return;
    }
    const diff = extractDiffFromStep(step);
    if (diff) {
        emit('open-diff', diff);
        return;
    }
    emit('select-step', step.id);
}

// 🌟 终态交付 Markdown 丝滑流式打字渐显 (Typewriter Stream Reveal)
const typewriterTexts = reactive<Record<string, string>>({});
const activeTypewriterId = ref<string | null>(null);
const typewriterDoneIds = new Set<string>();
const typewriterSkippedIds = new Set<string>();
const typewriterAnimFrames = new Map<string, number>();
const typewriterTargets = new Map<string, string>();
const typewriterLastTime = new Map<string, number>();
const typewriterCarry = new Map<string, number>();

function snapCodePointBoundary(text: string, index: number): number {
    if (index > 0 && index < text.length) {
        const code = text.charCodeAt(index - 1);
        if (code >= 0xd800 && code <= 0xdbff) return index + 1;
    }
    return index;
}

function updateSmoothStream(id: string, targetText: string) {
    typewriterTargets.set(id, targetText);
    if (!props.viewActive || typewriterSkippedIds.has(id) || prefersReducedMotion()) {
        finishTypewriterInstantly(id, targetText);
        return;
    }
    const existing = typewriterTexts[id];
    if (typewriterDoneIds.has(id)) {
        if (existing !== undefined && targetText.length > existing.length && targetText.startsWith(existing)) {
            typewriterDoneIds.delete(id);
        } else {
            typewriterTexts[id] = targetText;
            return;
        }
    }
    activeTypewriterId.value = id;
    if (typewriterAnimFrames.has(id)) {
        // 已经在运行 tick，目标文本已在 typewriterTargets 更新，tick 每帧会读取最新 target
        return;
    }

    if (typewriterTexts[id] === undefined) {
        typewriterTexts[id] = targetText.slice(0, snapCodePointBoundary(targetText, Math.min(2, targetText.length)));
    }

    function tick(now: number) {
        if (!props.viewActive || prefersReducedMotion()) {
            finishTypewriterInstantly(id, typewriterTargets.get(id));
            return;
        }
        const target = typewriterTargets.get(id) || '';
        const current = typewriterTexts[id] || '';
        const remaining = target.length - current.length;

        if (remaining <= 0) {
            typewriterTexts[id] = target;
            typewriterAnimFrames.delete(id);
            typewriterLastTime.delete(id);
            typewriterCarry.delete(id);
            typewriterDoneIds.add(id);
            if (activeTypewriterId.value === id) activeTypewriterId.value = null;
            return;
        }

        // 基于帧间隔时间的自适应平滑速度：
        // 在 60Hz / 120Hz / 144Hz 屏幕上保持一致的视觉流速，长文自动顺滑加速追赶
        const prev = typewriterLastTime.get(id) ?? (now - 16.67);
        const dt = Math.min(48, Math.max(4, now - prev));
        typewriterLastTime.set(id, now);

        const charsPerSec = 150 + remaining * 2.8;
        const rawStep = (charsPerSec * dt) / 1000 + (typewriterCarry.get(id) ?? 0);
        const whole = Math.max(1, Math.floor(rawStep));
        typewriterCarry.set(id, Math.max(0, rawStep - whole));

        const nextLen = snapCodePointBoundary(target, Math.min(target.length, current.length + whole));
        typewriterTexts[id] = target.slice(0, nextLen);

        if (nextLen < target.length) {
            const handle = requestAnimationFrame(tick);
            typewriterAnimFrames.set(id, handle);
        } else {
            typewriterAnimFrames.delete(id);
            typewriterLastTime.delete(id);
            typewriterCarry.delete(id);
            typewriterDoneIds.add(id);
            if (activeTypewriterId.value === id) activeTypewriterId.value = null;
        }
    }

    const handle = requestAnimationFrame(tick);
    typewriterAnimFrames.set(id, handle);
}

function getCompletionDisplayText(entry: { id: string; summary?: string; title?: string; timestamp?: number }): string {
    const fullText = entry.summary || entry.title || '';
    if (props.workerPosition) return fullText;
    if (!fullText) return '';

    // 历史非新鲜会话消息，瞬时渲染，不重复播放流式过渡
    const isFreshCompletion = entry.id.startsWith("history-completion-")
        && !!entry.timestamp && Date.now() - entry.timestamp < 15_000;
    const isHistoric = entry.id.startsWith('history-') && !isFreshCompletion;
    if (isHistoric || typewriterDoneIds.has(entry.id) || typewriterSkippedIds.has(entry.id)) {
        typewriterDoneIds.add(entry.id);
        typewriterSkippedIds.add(entry.id);
        return fullText;
    }

    // 渐显只使用已提交的回答，不接续未验收的草稿。
    updateSmoothStream(entry.id, fullText);
    return typewriterTexts[entry.id] || fullText.slice(0, snapCodePointBoundary(fullText, 1));
}

function isStreamingCompletion(entry: { id: string; summary?: string; title?: string; failed?: boolean }): boolean {
    if (props.workerPosition || entry.failed) return false;
    if (typewriterDoneIds.has(entry.id) || typewriterSkippedIds.has(entry.id)) return false;
    const target = typewriterTargets.get(entry.id) || entry.summary || entry.title || '';
    const current = typewriterTexts[entry.id] || '';
    // 这里的文本已经提交；仅渐显尚未追上正文时使用光标，不依赖运行/验收状态。
    return current.length < target.length;
}

function finishTypewriterInstantly(id: string, fullText?: string) {
    if (typewriterAnimFrames.has(id)) {
        cancelAnimationFrame(typewriterAnimFrames.get(id)!);
        typewriterAnimFrames.delete(id);
    }
    typewriterLastTime.delete(id);
    typewriterCarry.delete(id);
    typewriterDoneIds.add(id);
    typewriterSkippedIds.add(id);
    if (activeTypewriterId.value === id) activeTypewriterId.value = null;
    if (fullText) {
        typewriterTexts[id] = fullText;
        typewriterTargets.set(id, fullText);
    }
}

/** 操作卡片悬浮提示 */
function actionCardTitle(step: AgentStepItem): string {
    const chip = getStepMiniChip(step);
    if (chip?.isIntercepted) return `${chip.path} · 写入已被门禁拦截（点击查看尝试内容）`;
    return '点击在右侧查看代码改动 Diff';
}

function getStepMiniChip(step: AgentStepItem): FileChangeChip | undefined {
    const parsed = parseStepFileChanges(step);
    return parsed.chips?.[0] || parsed.chip;
}

function hasFileOperation(step: AgentStepItem): boolean {
    const parsed = parseStepFileChanges(step);
    const op = formatStepOperation(step);
    return !!(parsed.chips.length > 0 || parsed.chip || parsed.readFiles.length > 0 || op.fileName || (op.hasDiff && op.filePath));
}

function shouldShowCapsuleTitle(action?: AmbientActionDisplay): boolean {
    if (!action || !action.capsuleTitle) return false;
    // 黄色/失败行已在动作标签中显示分类，后面只保留实际文件名与说明。
    if (action.isWarning && !action.fileName) return false;
    if (['milestone', 'batch', 'parallel', 'pipeline', 'deliver', 'human', 'model'].includes(action.actionKind)) return false;
    const t = action.capsuleTitle.trim();
    if (!t) return false;
    if ([
        '新文件', '文件内容', '代码变更', '代码修改', '代码新建',
        '文件读取', '目录', '目录查阅',
        '网页抓取', '抓取网页', '全网检索', '网页读取', '网页访问', '网络抓取', '网络请求', '全网搜索',
        '终态交付', '交付', '工具', '操作', '常规工具', '终端命令', '命令',
        '人工交互', '模型配置', '模型管理',
        '代码检索', '全局检索', '历史取证', '历史输出', '交付产物',
    ].includes(t)) {
        return false;
    }
    if (action.subagentTag && t.includes(action.subagentTag.replace(/^🤖\s*/, ''))) return false;
    return true;
}

export interface AmbientActionDisplay {
    actionKind: 'read' | 'edit' | 'write' | 'shell' | 'search' | 'web' | 'mcp' | 'parallel' | 'pipeline' | 'batch' | 'milestone' | 'subagent' | 'recall' | 'artifact' | 'human' | 'model' | 'deliver' | 'general';
    subagentTag?: string;
    capsuleTitle: string;
    fileName?: string;
    filePath?: string;
    iconKind?: string;
    iconEmoji?: string;
    capsuleBadge?: string;
    branchCount?: number;
    durationBadge?: string;
    additions?: number;
    deletions?: number;
    isIntercepted?: boolean;
    hasDiff?: boolean;
    chip?: FileChangeChip;
    explanation: string;
    isWarning: boolean;
    isMilestone: boolean;
    tooltip: string;
}

export interface AmbientStepItemDisplay {
    type: 'step';
    id: string;
    step: AgentStepItem;
    action: AmbientActionDisplay;
}

interface AmbientRepeatGroupDisplay {
    type: 'repeat-group';
    id: string;
    kind: NonNullable<ReturnType<typeof timelineRepeat>>['kind'];
    steps: AgentStepItem[];
    summary: string;
    durationBadge?: string;
    timestamp: number;
}

export interface AmbientNarrativeDisplay {
    type: 'narrative' | 'narrative-mini';
    id: string;
    text: string;
    timestamp?: number;
}

export interface AmbientInterventionDisplay {
    type: 'intervention';
    id: string;
    text: string;
    question?: string;
    timestamp: number;
}

export type AmbientDisplayItem = AmbientStepItemDisplay | AmbientRepeatGroupDisplay | AmbientNarrativeDisplay | AmbientInterventionDisplay;

const stepPreview = useTemplateRef("stepPreview");
watch([() => props.sessionId, () => props.activeRunId, () => props.liveRunId, () => props.viewActive], () => stepPreview.value?.dismiss());

function openStepPreview(event: PointerEvent | FocusEvent) {
    const row = event.currentTarget as HTMLElement;
    const keyboard = event.type === "focus";
    const pointer = keyboard ? undefined : event as PointerEvent;
    if (keyboard ? !row.matches(":focus-visible") : pointer?.pointerType === "touch") return;
    stepPreview.value?.show(row, keyboard, pointer && { x: pointer.clientX, y: pointer.clientY });
}

function moveStepPreview(event: PointerEvent) {
    if (event.pointerType !== "touch") {
        stepPreview.value?.move(event.currentTarget as HTMLElement, { x: event.clientX, y: event.clientY });
    }
}

function leaveStepPreview(event: PointerEvent) {
    if (event.pointerType !== "touch") stepPreview.value?.leave(event.currentTarget as HTMLElement);
}

function blurStepPreview(event: FocusEvent) {
    stepPreview.value?.blurAnchor(event.currentTarget as HTMLElement, event.relatedTarget);
}

function activatePreviewedStep(id: string) {
    stepPreview.value?.dismiss();
    emit("select-step", id);
}

function stepPreviewText(value: unknown, limit: number, multiline = false) {
    if (typeof value !== "string") return "";
    const sample = value.slice(0, limit * 2 + 2);
    const text = (multiline ? sample.replace(/\r\n?/g, "\n") : sample.replace(/\s+/g, " ")).trim();
    const characters = Array.from(text);
    return characters.length > limit || value.length > sample.length ? `${characters.slice(0, limit).join("")}…` : text;
}

function stepErrorPreview(step: AgentStepItem) {
    const raw = asRecord(step.rawResult);
    const summarized = asRecord(step.result);
    const terminal = step.view?.kind === "terminal" ? step.view : undefined;
    const isFailed = step.status === "failed";
    const values = isFailed
        ? [raw.stderr, summarized.stderr, asRecord(raw.error).message, raw.error,
            asRecord(summarized.error).message, summarized.error, terminal?.spawn_error,
            step.rawResult, terminal?.output_tail, step.result]
        : [terminal?.spawn_error, asRecord(raw.error).message, raw.error, asRecord(summarized.error).message, summarized.error];
    for (const value of values) {
        const text = stepPreviewText(value, 1800, true);
        if (text) return text;
    }
    return isFailed ? "工具调用执行异常，未返回标准成功信号。" : "";
}

function previewStep(id: string, node: HTMLElement) {
    const runId = node.dataset.previewRunId;
    const steps = runId ? props.historyTurns.find(turn => turn.id === runId)?.steps : props.steps;
    return steps?.find(item => item.id === id);
}

function loadPreviewOutput(id: string, node: HTMLElement) {
    void loadHistoryOutput(previewStep(id, node));
}

function describeStepPreview(id: string, node: HTMLElement): AgentPreviewDetails | undefined {
    const step = previewStep(id, node);
    if (!step) return undefined;

    const operation = formatStepOperation(step);
    const view = step.view;
    const terminal = view?.kind === "terminal";
    const isCommand = terminal || operation.badgeLabel === "终端";
    const command = terminal ? view.command : undefined;
    const fallbackCommand = operation.actionText.startsWith("$ ") ? operation.actionText.slice(2) : undefined;
    const target = isCommand
        ? stepPreviewText(command, 1200, true) || stepPreviewText(fallbackCommand, 1200, true)
        : stepPreviewText(view?.kind === "search" ? view.query : operation.filePath, 240);
    const intent = step.description.trim();
    const description = ["执行操作", "操作", "执行下一步操作"].includes(intent) ? "" : intent;
    const explanation = step.explanation?.trim() || "";
    const reflection = step.reflection?.trim() || "";
    const heading = description || explanation || operation.actionText;
    const title = stepPreviewText(heading.split(/\r?\n/, 1)[0], 132) || step.tool;
    const note = [...new Set([description, explanation, reflection])].filter(text => text && text !== title).join("\n\n");
    const duration = formatDurationSeconds(step.metrics?.toolDurationMs ?? step.durationMs);
    const time = Number.isFinite(step.timestamp) && step.timestamp > 0 ? formatClock(step.timestamp) : "";
    const badges: NonNullable<AgentPreviewDetails["badges"]> = [];
    if (terminal && typeof view.exit_code === "number" && Number.isFinite(view.exit_code)) {
        const noMatches = view.outcome === "no_matches" && view.exit_code === 1 && !view.spawn_error;
        const label = noMatches ? "检索未命中" : view.outcome === "compound_exit" ? "组合命令，分段状态未知" : "";
        badges.push({ label: `${label ? label + " · " : ""}进程退出码 ${view.exit_code}`, tone: view.exit_code === 0 || noMatches ? undefined : "failed" });
        if (view.verification_status === "not_assessed") badges.push({ label: "未判定验证结果" });
    }
    if (view?.kind === "search" && typeof view.total_hits === "number" && Number.isFinite(view.total_hits)) {
        badges.push({ label: `命中 ${view.total_hits} 项` });
    }
    if (step.modelTier) {
        badges.push({ label: step.modelTier });
    }
    const rows: AgentPreviewDetails["rows"] = [];
    if (target && target !== title) {
        const label = isCommand ? "命令" : view?.kind === "search" ? "查询" : "目标路径";
        rows.push({ label, value: target, kind: isCommand ? "command" : "path" });
    }
    const error = stepErrorPreview(step);
    const toolTag = step.tool && step.tool !== operation.badgeLabel ? step.tool : "";
    return {
        title,
        status: statusLabel(step.status),
        tone: step.status === "challenged" ? "waiting" : step.status,
        subtitle: [
            step.source,
            Number.isFinite(step.stepId) ? `步骤 #${step.stepId + 1}` : "",
            operation.badgeLabel,
            toolTag,
            duration && `耗时 ${duration}`,
            time,
        ].filter(Boolean).join(" · "),
        badges: badges.length ? badges : undefined,
        error: error || undefined,
        description: note || undefined,
        rows,
        sections: [
            {
                id: "input",
                label: "调用输入",
                value: step.rawParams ?? step.params,
                emptyText: "这一步没有记录输入参数。",
                defaultOpen: true,
                maxHeight: "145px",
            },
            {
                id: "output",
                label: "执行输出",
                value: step.historyOutput
                    ? step.historyOutput.value ?? (step.historyOutput.error ? "读取完整输出失败，请打开详情重试" : "正在读取完整输出…")
                    : step.rawResult ?? step.result ?? view,
                emptyText: "这一步没有记录输出。",
                defaultOpen: true,
                maxHeight: "230px",
            },
        ],
    };
}

// 简报流终端步骤：命令行右侧箭头展开输出；执行中自动展开、结束后自动收起，手动切换优先
const ambientTermOverride = reactive<Record<string, boolean>>({});

function hasAmbientTerm(_step: AgentStepItem, action: { actionKind?: string } | undefined): boolean {
    return action?.actionKind === "shell";
}

function isAmbientTermOpen(step: AgentStepItem): boolean {
    const manual = ambientTermOverride[step.id];
    return manual !== undefined ? manual : step.status === "running";
}

function toggleAmbientTerm(step: AgentStepItem) {
    ambientTermOverride[step.id] = !isAmbientTermOpen(step);
}

function ambientTermText(step: AgentStepItem): string {
    if (step.status === "running") return props.liveShellOutput?.tail || "执行中…";
    const v = step.view as { kind?: string; output_tail?: string; spawn_error?: string } | undefined;
    if (v?.kind === "terminal" && (v.spawn_error || v.output_tail)) return (v.spawn_error || v.output_tail) as string;
    if (typeof step.result === "string" && step.result.trim()) return step.result.slice(-4000);
    return "(无输出)";
}

const expandedRepeatGroupIds = reactive(new Set<string>());

function toggleRepeatGroup(groupId: string) {
    if (!expandedRepeatGroupIds.delete(groupId)) expandedRepeatGroupIds.add(groupId);
}

// -----------------------------------------------------------------------------
// 🌟 环境感知动作流卡片折叠与展开 (契合多了隐藏、底部渐隐遮罩与居中展开小箭头)
// -----------------------------------------------------------------------------
const expandedAmbientStreamMap = ref<Record<string, boolean>>({});

function isAmbientStreamExpanded(entryId: string): boolean {
    return !!expandedAmbientStreamMap.value[entryId];
}

async function toggleAmbientStreamExpand(entryId: string, event?: MouseEvent) {
    const btn = event?.currentTarget instanceof HTMLElement ? event.currentTarget : null;
    const streamEl = btn?.closest(".ambient-plan-stream-wrap")?.querySelector<HTMLElement>(".ambient-plan-stream") ?? null;
    const beforeHeight = streamEl?.getBoundingClientRect().height ?? 0;
    const willExpand = !expandedAmbientStreamMap.value[entryId];
    expandedAmbientStreamMap.value[entryId] = willExpand;
    if (willExpand && streamEl && beforeHeight > 0) {
        await nextTick();
        animateContainerResize(streamEl, beforeHeight, 220);
    }
}

const ambientPreviewSize = 4;
const ambientStepCounts = new WeakMap<AmbientDisplayItem[], number>();
function getAmbientStepCount(entry: PlanEntry): number {
    const items = getAmbientDisplayItems(entry);
    let count = ambientStepCounts.get(items);
    if (count === undefined) {
        count = items.reduce((sum, item) => sum + Number(item.type === "step" || item.type === "repeat-group"), 0);
        ambientStepCounts.set(items, count);
    }
    return count;
}

function shouldShowAmbientExpandBtn(entry: PlanEntry): boolean {
    // Only the live turn follows execution. Starting it must not expand saved turns.
    return !(props.isRunning && !entry.runId) && getAmbientStepCount(entry) > ambientPreviewSize;
}

function shouldCollapseAmbientStream(entry: PlanEntry): boolean {
    return !isAmbientStreamExpanded(entry.id) && shouldShowAmbientExpandBtn(entry);
}

function visibleAmbientItems(entry: PlanEntry): AmbientDisplayItem[] {
    const items = getAmbientDisplayItems(entry);
    return shouldCollapseAmbientStream(entry) ? items.slice(0, ambientPreviewSize) : items;
}

function getDirName(filePath?: string): string {
    if (!filePath) return '';
    const clean = filePath.replace(/\\/g, '/');
    const lastSlash = clean.lastIndexOf('/');
    if (lastSlash <= 0) return '';
    const dir = clean.substring(0, lastSlash);
    const parts = dir.split('/').filter(Boolean);
    if (parts.length === 0) return '';
    if (parts.length >= 2) {
        return parts.slice(-2).join('/') + '/';
    }
    return parts[parts.length - 1] + '/';
}

function isMcpStep(step: AgentStepItem, op?: StepOperationDisplay): boolean {
    if (!step) return false;
    const localTool = (step.tool || step.action || '').trim().toLowerCase();
    if (['local_file', 'local_shell', 'parallel', 'pipeline', 'commands', 'plan_tree', 'work'].includes(localTool)) return false;
    if (step.source === 'MCP') return true;
    if (op?.badgeIcon === '🧩' || op?.badgeLabel === 'MCP') return true;
    const t = (step.tool || '').toLowerCase();
    const act = (step.action || '').toLowerCase();
    if (t.startsWith('mcp_') || t.includes('/') || act.startsWith('mcp_') || act.includes('/')) return true;
    if (t.includes('worksheet') || t.includes('workbook') || t.includes('format_range') || t.includes('create_workbook') || t.includes('get_workbook')) return true;
    return false;
}

function isAmbientKeyStep(step: AgentStepItem): boolean {
    if (!step) return false;
    const tool = (step.tool || '').toLowerCase();
    const desc = (step.description || '').trim();

    // 1. 内部核心调度 (core, agent_core) 过滤；但子代理、并发与协同等待 (parallel, wait_jobs, dispatch) 必须保留
    const isSub = isSubAgentTool(step.tool) || isSubAgentTool(step.action) || isWaitJobsTool(step.tool) || isWaitJobsTool(step.action) || tool === 'parallel' || tool === 'dispatch';
    if ((tool === 'core' || tool === 'agent_core') && !isSub) {
        return false;
    }
    // 过滤无实质内容的纯流水账心跳描述 (仅当不是关键子任务/协同任务时过滤)
    if ((desc === '执行下一步操作' || desc === '执行操作' || desc === '推进阶段目标') && !isSub) {
        if (tool === 'core' || !tool) return false;
    }

    // 2. 纯风险阻碍或执行异常保留展示
    if (step.status === 'failed' || step.status === 'challenged' || step.findingKind === 'warning' || step.findingKind === 'blocker') {
        return true;
    }

    // 3. 常规阶段结论/思考/计划不作为动作行展示 (由顶层 narrative 叙事段落统领，避免重复报账)
    if (!tool || tool === 'thought' || tool === 'thinking' || tool === 'plan' || tool === 'milestone' || tool === 'summary') {
        return false;
    }

    // 4. 有文件操作 (修改、新建、读取、Diff)
    if (hasFileOperation(step)) return true;

    // 5. 其余产生动作行为的步骤 (MCP / 终端 / 网页等)
    return true;
}

// 详细视图收起时只保留最近一次明示的进展，展开后按原步骤逐条显示。
function latestPlanFinding(entry: PlanEntry): string {
    for (let i = entry.steps.length - 1; i >= 0; i--) {
        const text = entry.steps[i].finding?.trim();
        if (text) return text;
    }
    return '';
}

// 兼容早期使用 thought 的步骤，不从模型的 thinking 流生成解说。
function stepNarrative(step: AgentStepItem): string {
    const narr = (step.thought || '').trim();
    if (!narr) return '';
    const desc = (step.description || '').trim();
    if (narr === desc) return '';
    return narr;
}

function getTimelineRepeat(step: AgentStepItem) {
    const repeat = timelineRepeat(step);
    if (!repeat || stepNarrative(step) || stepInterventions.value.has(step)) return;
    if (repeat.kind === 'wait' && (
        getAmbientWorkerRows(step).length || getStepReviewRows(step).length || getStepHistoricalReviews(step).length
    )) return;
    return repeat;
}

function buildAmbientDisplayItems(entry: PlanEntry): AmbientDisplayItem[] {
    const rawSteps = entry.steps || [];
    const items: AmbientDisplayItem[] = [];

    let i = 0;
    let lastNarrative = '';

    while (i < rawSteps.length) {
        const step = rawSteps[i];

        // 互斥兜底：本步 finding 将渲染时，thought 解说不再单独渲染（防同一步两段大白话）
        const finding = (step.finding || '').trim();
        // 风险和阻塞已有专用动作行。缺少分类的进展也保留正文。
        const findingRenderable = !!finding && step.findingKind !== 'warning' && step.findingKind !== 'blocker';

        // 🌟 阶段解说与持续思考流：允许呈现不同阶段思考，解除单次置位封锁，配合 trim 去除微小扰动重复
        const narr = findingRenderable ? '' : stepNarrative(step);
        const cleanNarr = narr.trim();
        if (cleanNarr && cleanNarr !== lastNarrative) {
            lastNarrative = cleanNarr;
            items.push({ type: 'narrative', id: `narr-${step.id}`, text: cleanNarr, timestamp: step.timestamp });
        }

        // 🌟 用户需求：关键突破/阶段总结/突破发现直接与开头总结一样展示为纯文本叙事段落，不加特效卡片与小标签
        if (findingRenderable) {
            const cleanFinding = finding.replace(/^[💡🎯📌🚀⚠️⚡✏️💭❌]\s*/, '').trim();
            if (cleanFinding && cleanFinding !== lastNarrative) {
                lastNarrative = cleanFinding;
                items.push({ type: 'narrative', id: `finding-${step.id}`, text: cleanFinding, timestamp: step.timestamp });
            }
        }

        if (!isAmbientKeyStep(step)) {
            // 非关键步骤（如 ask_human 提问本身可能无独立行）仍可能有应答——原位补出行
            pushAmbientInterventions(step, items);
            i++;
            continue;
        }
        const action = getAmbientAction(step);

        const repeat = getTimelineRepeat(step);
        if (repeat) {
            let end = i + 1;
            while (end < rawSteps.length && getTimelineRepeat(rawSteps[end])?.key === repeat.key) end++;
            if (end - i >= 2) {
                const steps = rawSteps.slice(i, end);
                const duration = steps.reduce((ms, row) => ms + (row.metrics?.toolDurationMs ?? 0), 0);
                const summary = repeat.kind === 'wait'
                    ? '同一批后台任务，这几次等待均未收到新结果'
                    : [action.fileName, action.capsuleBadge, action.explanation].filter(Boolean).join(' · ')
                        || action.capsuleTitle || step.description;
                items.push({
                    type: 'repeat-group',
                    id: `repeat-${entry.id}-${step.id}`,
                    kind: repeat.kind,
                    steps,
                    summary,
                    durationBadge: duration > 0 ? formatDurationSeconds(duration) : undefined,
                    timestamp: steps[steps.length - 1].timestamp,
                });
                i = end;
                continue;
            }
        }

        // 单个动作行
        items.push({
            type: 'step',
            id: step.id,
            step,
            action,
        });
        // 人工应答紧随提问步骤行之后——位置由结构决定，不受时间戳排序影响
        pushAmbientInterventions(step, items);
        i++;
    }

    return items;
}

/// 简报流内联人工应答：取挂在该步骤上的应答行，转为 intervention 展示项原位插入
function pushAmbientInterventions(step: AgentStepItem, items: AmbientDisplayItem[]) {
    const rows = stepInterventions.value.get(step);
    if (!rows) return;
    for (const r of rows) {
        items.push({ type: 'intervention', id: r.entryId, text: r.summary, question: r.question, timestamp: r.timestamp });
    }
}

const ambientActionMemo = new WeakMap<AgentStepItem, ComputedRef<AmbientActionDisplay>>();

function getAmbientAction(step: AgentStepItem): AmbientActionDisplay {
    if (!step) {
        return {
            actionKind: 'general',
            capsuleTitle: '执行操作',
            explanation: '',
            isWarning: false,
            isMilestone: false,
            tooltip: '',
        };
    }
    let cached = ambientActionMemo.get(step);
    if (!cached) {
        cached = computed(() => {
            const action = computeAmbientAction(step);
            if (!action.durationBadge && step.metrics?.toolDurationMs != null) {
                action.durationBadge = formatDurationSeconds(step.metrics.toolDurationMs);
            }
            const thought = (step.thought || '').trim();
            if (thought && thought !== action.explanation && !action.tooltip?.includes(thought)) {
                action.tooltip = action.tooltip ? `${action.tooltip} · ${thought}` : thought;
            }
            return action;
        });
        ambientActionMemo.set(step, cached);
    }
    return cached.value;
}

function computeAmbientAction(step: AgentStepItem): AmbientActionDisplay {
    const chip = getStepMiniChip(step);
    const op = formatStepOperation(step);
    const desc = (step.description || '').trim();
    const explicitFinding = (step.finding || '').trim();
    const kind = step.findingKind;
    const toolLower = (step.tool || '').toLowerCase();
    const actionLower = (step.action || '').toLowerCase();
    const delivery = deliveryLabel(step);
    if (delivery) {
        const blocked = step.status === 'challenged';
        const failed = step.status === 'failed';
        const receipt = typeof step.result === 'string' ? step.result.trim() : '';
        const detail = ((blocked || failed) && receipt) || (desc !== '执行操作' && desc) || op.actionText;
        return {
            actionKind: 'deliver',
            capsuleTitle: delivery,
            explanation: detail === delivery ? '' : detail,
            isIntercepted: blocked,
            isWarning: blocked || failed,
            isMilestone: delivery === '终态交付',
            tooltip: ((blocked || failed) && receipt) || delivery,
        };
    }

    // 1. 风险阻碍预警 (仅保留真正异常与阻塞情况的醒目预警；常规阶段结论统领于顶层叙事段落中，不生成冗余动作条)
    if (kind === 'warning' || kind === 'blocker') {
        let explanation = explicitFinding || desc;
        explanation = explanation.replace(/^[💡🎯📌🚀⚠️⚡✏️💭❌]\s*/, '').trim();

        return {
            actionKind: 'general',
            capsuleTitle: '风险预警',
            explanation,
            isWarning: true,
            isMilestone: false,
            tooltip: '风险预警 · 点击查看详情',
        };
    }

    // 2. 子智能体审查与独立子任务 (Reviewer / Subagent / Child Worker / Child Writer)
    // 🌟 核心保真：子审查拥有专属徽标与自身标识符号，绝不可误标为"编辑"或笼统"操作"
    const isSubAgent = isSubAgentTool(step.tool) || isSubAgentTool(step.action) ||
        op.badgeLabel === '子审查' || op.badgeLabel === '子代理' || op.badgeLabel === '子写入' || op.badgeLabel === '追问对质' ||
        toolLower.includes('reviewer') || actionLower.includes('reviewer');

    if (isSubAgent) {
        const isReviewer = toolLower.includes('reviewer') || actionLower.includes('reviewer') || op.badgeLabel === '子审查';
        const isWriter = toolLower.includes('writer') || actionLower.includes('writer') || op.badgeLabel === '子写入';
        const isResume = toolLower.includes('resume') || op.badgeLabel === '追问对质';

        let subagentTag = '🤖 子代理';
        if (isReviewer) {
            subagentTag = '🤖 子审查';
        } else if (isWriter) {
            subagentTag = '✍️ 子写入';
        } else if (isResume) {
            subagentTag = '🔄 追问对质';
        } else {
            const roleBadge = getSubAgentBadgeText(step);
            if (roleBadge && roleBadge !== '子任务' && roleBadge.length <= 10) {
                subagentTag = `🤖 ${roleBadge}`;
            }
        }

        const isChallenged = step.status === 'challenged';
        const isFailed = step.status === 'failed';
        const isWarning = isChallenged || isFailed;

        let explanation = (desc && desc !== '执行操作' ? desc : '') || op.actionText || extractSubagentTask(step);
        explanation = explanation.replace(/^[💡🎯📌🚀⚠️⚡✏️💭❌]\s*/, '').trim();
        explanation = explanation.replace(/^(子审查|子代理|审查|子任务|协同任务)[：:\s]*/i, '').trim();

        const fileName = chip?.fileName || op.fileName;
        // 如果没有特定目标文件，胶囊标题留空，避免和 subagentTag 重复显示
        const capsuleTitle = fileName || '';

        return {
            actionKind: 'subagent',
            subagentTag,
            capsuleTitle,
            fileName,
            filePath: op.filePath || chip?.path,
            iconKind: fileName ? 'code' : (isReviewer ? 'reviewer' : undefined),
            iconEmoji: isReviewer ? '🤖' : undefined,
            isIntercepted: isChallenged,
            isWarning,
            isMilestone: false,
            chip,
            additions: chip?.additions,
            deletions: chip?.deletions,
            hasDiff: !!(chip && ((chip.additions || 0) > 0 || (chip.deletions || 0) > 0)),
            explanation,
            tooltip: isChallenged ? '子审查提出质疑 / 门禁未闭合' : (isFailed ? '子任务执行失败' : (isReviewer ? '子智能体协同审查' : '子代理协同任务')),
        };
    }

    // 3. 异步挂起等待 (Wait Jobs)
    if (isWaitJobsTool(step.tool) || isWaitJobsTool(step.action)) {
        return {
            actionKind: 'subagent',
            subagentTag: '⏳ 协同等待',
            capsuleTitle: '',
            explanation: desc && desc !== '执行操作' ? desc : op.actionText,
            isWarning: step.status === 'failed',
            isMilestone: false,
            tooltip: '等待后台子任务完成',
        };
    }

    // 4. 发生错误 / 门禁拦截 / 挑战失败 (非子代理的常规工具执行失败或拦截)
    if (step.status === 'failed' || step.status === 'challenged' || chip?.isIntercepted) {
        const fileName = chip?.fileName || op.fileName;
        const isInter = chip?.isIntercepted || step.status === 'challenged';

        // 🌟 杜绝误标记：只有真正发生代码修改时才为 'edit'，其他工具保持自身语义或 general
        let actualKind: AmbientActionDisplay['actionKind'] = 'general';
        if (chip && ((chip.additions || 0) > 0 || (chip.deletions || 0) > 0)) {
            actualKind = 'edit';
        } else if (toolLower.includes('shell') || toolLower.includes('bash') || toolLower.includes('command')) {
            actualKind = 'shell';
        } else if (toolLower.includes('search') || toolLower.includes('grep')) {
            actualKind = 'search';
        } else if (isMcpStep(step, op)) {
            actualKind = 'mcp';
        } else if (toolLower.includes('read') || toolLower.includes('view') || op.badgeLabel === '读取') {
            actualKind = 'read';
        } else if (toolLower.includes('write') || toolLower.includes('create') || op.badgeLabel === '写入') {
            actualKind = 'write';
        } else if (toolLower.includes('get_step_output') || op.badgeLabel === '输出取回') {
            actualKind = 'recall';
        } else if (toolLower.includes('artifact') || op.badgeLabel === '交付产物') {
            actualKind = 'artifact';
        } else if (toolLower.includes('ask_human') || toolLower.includes('human') || op.badgeLabel === '人工交互') {
            actualKind = 'human';
        }

        return {
            actionKind: actualKind,
            capsuleTitle: fileName || op.badgeLabel || (isInter ? '门禁拦截' : '步骤异常'),
            fileName,
            filePath: op.filePath || chip?.path,
            iconKind: fileName ? 'code' : (actualKind === 'shell' ? 'terminal' : undefined),
            isIntercepted: isInter,
            isWarning: true,
            isMilestone: false,
            chip,
            explanation: (desc || (isInter ? '已被门禁规则安全拦截' : '执行遇到异常或阻碍')).replace(/^[💡🎯📌🚀⚠️⚡✏️💭❌]\s*/, '').trim(),
            tooltip: isInter ? '操作已被安全策略拦截' : '步骤执行失败',
        };
    }

    // 3. 代码修改 (Edit / Diff)
    if ((chip && ((chip.additions || 0) > 0 || (chip.deletions || 0) > 0)) || op.badgeLabel === '修改' || toolLower.includes('replace') || toolLower.includes('edit_file') || toolLower.includes('patch') || actionLower.startsWith('edit')) {
        const fileName = chip?.fileName || op.fileName || '代码变更';
        let reason = (step.explanation || desc).trim();
        const escapedFn = fileName.replace(/[.*+?^${}()|[\]\\]/g, '\\$&');
        // 去除开头重复的 "修改/编辑/写入 xxx (以/为了/来/用于/关于/针对)"
        reason = reason.replace(new RegExp(`^(修改|编辑|写入|更新|重构|调整)\\s*(${escapedFn}|[^\\s，,以为了]+)?\\s*(\\d+[-~到至]\\d+\\s*行)?\\s*(以|为了|来|用于|关于|针对|：|:)?\\s*`, 'i'), '').trim();
        reason = reason.replace(/^[💡🎯📌🚀⚠️⚡✏️💭❌]\s*/, '').trim();
        if (reason === fileName || reason === '执行操作') reason = '';

        return {
            actionKind: 'edit',
            capsuleTitle: fileName,
            fileName,
            filePath: op.filePath || chip?.path,
            iconKind: 'code',
            additions: chip?.additions || op.diffStat?.additions,
            deletions: chip?.deletions || op.diffStat?.deletions,
            hasDiff: true,
            chip,
            capsuleBadge: op.lineRange || undefined,
            explanation: reason,
            isWarning: false,
            isMilestone: false,
            tooltip: actionCardTitle(step),
        };
    }

    // 4. 新建 / 写入文件 (Write / Create)
    if (op.badgeLabel === '写入' || toolLower.includes('write') || toolLower.includes('create_file') || actionLower.startsWith('write')) {
        const fileName = op.fileName || chip?.fileName || '新文件';
        let reason = (step.explanation || desc).trim();
        const escapedFn = fileName.replace(/[.*+?^${}()|[\]\\]/g, '\\$&');
        reason = reason.replace(new RegExp(`^(写入|新建|创建)\\s*(${escapedFn}|[^\\s，,以为了]+)?\\s*(\\d+[-~到至]\\d+\\s*行)?\\s*(以|为了|来|用于|关于|针对|：|:)?\\s*`, 'i'), '').trim();
        reason = reason.replace(/^[💡🎯📌🚀⚠️⚡✏️💭❌]\s*/, '').trim();
        if (reason === fileName || reason === '写入文件' || reason === '执行操作') reason = '';

        return {
            actionKind: 'write',
            capsuleTitle: fileName,
            fileName,
            filePath: op.filePath || chip?.path,
            iconKind: 'create',
            capsuleBadge: op.diffStat?.additions ? `+${op.diffStat.additions}行` : undefined,
            additions: op.diffStat?.additions,
            hasDiff: op.hasDiff,
            chip,
            explanation: reason,
            isWarning: false,
            isMilestone: false,
            tooltip: op.filePath ? `写入 ${op.filePath}` : '新建/写入文件',
        };
    }

    // 5. 查看 / 读取文件与目录 (Read / List)
    if (toolLower.includes('read') || toolLower.includes('view') || toolLower.includes('cat') || op.badgeLabel === '读取' || op.badgeLabel === '目录' || toolLower.includes('list_dir')) {
        const isDir = op.badgeLabel === '目录' || toolLower.includes('list_dir') || toolLower.includes('tree');
        const fileName = isDir ? '目录' : (op.fileName || '文件内容');
        let reason = (step.explanation || desc).trim();
        const escapedFn = (op.fileName || '').replace(/[.*+?^${}()|[\]\\]/g, '\\$&');
        reason = reason.replace(new RegExp(`^(读取|查看|检查|分析|浏览|列出)\\s*(${escapedFn}|[^\\s，,以为了]+)?\\s*(\\d+[-~到至]\\d+\\s*行)?\\s*(以|为了|来|用于|关于|针对|：|:)?\\s*`, 'i'), '').trim();
        reason = reason.replace(/^[💡🎯📌🚀⚠️⚡✏️💭❌]\s*/, '').trim();
        if (reason === fileName || reason === '读取文件内容' || reason === '查看目录' || reason === '执行操作') reason = '';

        return {
            actionKind: 'read',
            capsuleTitle: fileName,
            fileName: isDir ? undefined : op.fileName,
            filePath: op.filePath || chip?.path,
            iconKind: isDir ? 'folder' : 'read',
            capsuleBadge: op.lineRange || undefined,
            explanation: reason,
            isWarning: false,
            isMilestone: false,
            tooltip: isDir ? (op.actionText || '查看目录') : (op.filePath ? `读取 ${op.filePath} ${op.lineRange || ''}` : '读取文件'),
        };
    }

    // 5.5 内部调度容器：并行 (Parallel)、串行 (Pipeline/Commands)、操作集合 (Batch/PlanTree)
    if (op.badgeLabel === '并行' || toolLower === 'parallel' || actionLower === 'parallel') {
        return {
            actionKind: 'parallel',
            capsuleTitle: '',
            branchCount: op.branchCount,
            durationBadge: step.metrics?.toolDurationMs != null
                ? formatDurationSeconds(step.metrics.toolDurationMs) : undefined,
            explanation: op.actionText,
            isWarning: false,
            isMilestone: false,
            tooltip: op.actionText || '并行执行多项操作',
        };
    }

    if (op.badgeLabel === '串行' || ['pipeline', 'commands'].includes(toolLower) || ['pipeline', 'commands'].includes(actionLower)) {
        return {
            actionKind: 'pipeline',
            capsuleTitle: '',
            durationBadge: step.metrics?.toolDurationMs != null
                ? formatDurationSeconds(step.metrics.toolDurationMs) : undefined,
            explanation: desc && desc !== '执行操作' ? desc : op.actionText,
            isWarning: false,
            isMilestone: false,
            tooltip: op.actionText || '串行流水线执行',
        };
    }

    if (op.badgeLabel === '操作集合' || toolLower === 'plan_tree' || actionLower === 'plan_tree') {
        return {
            actionKind: 'batch',
            capsuleTitle: '',
            durationBadge: step.metrics?.toolDurationMs != null
                ? formatDurationSeconds(step.metrics.toolDurationMs) : undefined,
            explanation: desc && desc !== '执行操作' ? desc : op.actionText,
            isWarning: false,
            isMilestone: false,
            tooltip: op.actionText || '操作集合',
        };
    }

    // 6. 终端命令与脚本 (Shell / Command)
    if (toolLower.includes('shell') || toolLower.includes('bash') || toolLower.includes('command') || toolLower.includes('exec') || toolLower.includes('terminal') || op.badgeLabel === '终端') {
        let cmd = '';
        const p: any = step.params || step.rawParams;
        if (p && typeof p === 'object') {
            cmd = String(p.CommandLine || p.command || p.cmd || p.script || '').trim();
        } else if (typeof p === 'string') {
            try {
                const parsed = JSON.parse(p);
                cmd = String(parsed.CommandLine || parsed.command || parsed.cmd || parsed.script || '').trim();
            } catch {
                cmd = p.trim();
            }
        }
        if (!cmd) cmd = op.actionText || '终端命令';
        const shortCmd = cmd.length > 36 ? cmd.slice(0, 33) + '…' : cmd;

        let durationBadge = '';
        if (step.metrics?.toolDurationMs != null) {
            durationBadge = formatDurationSeconds(step.metrics.toolDurationMs);
        }

        let explanation = desc && desc !== '执行操作' ? desc : '';
        explanation = explanation.replace(/^[💡🎯📌🚀⚠️⚡✏️💭❌]\s*/, '').trim();
        explanation = explanation.replace(/^(执行|运行|调用)\s*(终端命令|命令|shell)?\s*(以|为了|来|用于|关于|针对|：|:)?\\s*/i, '').trim();

        return {
            actionKind: 'shell',
            capsuleTitle: shortCmd,
            filePath: op.filePath,
            iconKind: 'terminal',
            durationBadge: durationBadge || undefined,
            explanation,
            isWarning: false,
            isMilestone: false,
            tooltip: cmd ? `执行: ${cmd}` : '执行终端命令',
        };
    }

    // 7. 全网搜索与网页抓取 (Web Search / Web Fetch) - 优先级必须高于通用 search 代码检索
    if (toolLower.includes('web_search') || toolLower.includes('web_fetch') || toolLower.includes('duckduckgo') || toolLower.includes('bing') || op.badgeLabel?.includes('全网')) {
        let query = '';
        const p: any = step.params || step.rawParams;
        if (p && typeof p === 'object') {
            query = String(p.query || p.q || p.url || p.Url || '').trim();
        } else if (typeof p === 'string') {
            try {
                const parsed = JSON.parse(p);
                query = String(parsed.query || parsed.q || parsed.url || parsed.Url || '').trim();
            } catch {
                query = p.trim();
            }
        }
        const isFetch = toolLower.includes('fetch') || toolLower.includes('read_url');
        let domainOrTarget = '';
        if (query) {
            try {
                if (query.startsWith('http://') || query.startsWith('https://')) {
                    const u = new URL(query);
                    domainOrTarget = u.hostname;
                }
            } catch {}
        }
        let explanation = desc && desc !== '执行操作' ? desc : (query ? (isFetch ? `抓取 ${query.length > 35 ? query.slice(0, 32) + '…' : query}` : `查询 "${query.length > 35 ? query.slice(0, 32) + '…' : query}"`) : '');
        explanation = explanation.replace(/^[💡🎯📌🚀⚠️⚡✏️💭❌]\s*/, '').trim();

        return {
            actionKind: 'web',
            capsuleTitle: domainOrTarget,
            iconEmoji: isFetch ? '🌍' : '🌐',
            explanation,
            isWarning: false,
            isMilestone: false,
            tooltip: query || op.actionText,
        };
    }

    // 8. 代码检索 / 全局搜索 (Search / Grep)
    if (toolLower.includes('search') || toolLower.includes('grep') || toolLower.includes('find') || toolLower.includes('ripgrep') || op.badgeLabel?.includes('检索')) {
        let pattern = '';
        const p: any = step.params || step.rawParams;
        if (p && typeof p === 'object') {
            pattern = String(p.query || p.pattern || p.Query || p.regex || '').trim();
        } else if (typeof p === 'string') {
            try {
                const parsed = JSON.parse(p);
                pattern = String(parsed.query || parsed.pattern || parsed.Query || parsed.regex || '').trim();
            } catch {
                pattern = p.trim();
            }
        }
        // 🌟 核心降噪：胶囊标题优先目标文件，若无文件则展示简短关键词或检索主题
        const fileName = op.fileName;
        const capsuleTitle = fileName || (pattern ? (pattern.length > 20 ? pattern.slice(0, 18) + '…' : pattern) : '代码检索');
        
        let explanation = desc && desc !== '执行操作' ? desc : (pattern ? `检索 "${pattern.length > 32 ? pattern.slice(0, 29) + '…' : pattern}"` : '检索相关代码');
        explanation = explanation.replace(/^[💡🎯📌🚀⚠️⚡✏️💭❌]\s*/, '').trim();
        explanation = explanation.replace(/^(检索|搜索|查找|检查)\s*(代码|相关代码|历史日志)?\s*(以|为了|来|用于|关于|针对|：|:)?\\s*/i, '').trim();

        return {
            actionKind: 'search',
            capsuleTitle,
            fileName,
            filePath: op.filePath,
            iconKind: fileName ? 'code' : 'search',
            capsuleBadge: undefined,
            explanation,
            isWarning: false,
            isMilestone: false,
            tooltip: pattern ? `检索: ${pattern}` : (op.actionText || '检索代码'),
        };
    }

    // 8.5 取回历史截断输出 (Recall / Step output)
    if (toolLower.includes('get_step_output') || toolLower.includes('search_step_output') || op.badgeLabel === '输出取回') {
        const p: any = step.params || step.rawParams;
        let outputId = '';
        if (p && typeof p === 'object') {
            outputId = String(p.output_id || p.id || '').trim();
        } else if (typeof p === 'string') {
            try {
                const parsed = JSON.parse(p);
                outputId = String(parsed.output_id || parsed.id || '').trim();
            } catch {}
        }
        return {
            actionKind: 'recall',
            capsuleTitle: outputId ? `#${outputId}` : '历史输出',
            explanation: desc && desc !== '执行操作' ? desc : (outputId ? `提取步骤 #${outputId} 输出` : '提取历史步骤输出'),
            isWarning: false,
            isMilestone: false,
            tooltip: outputId ? `提取步骤输出 #${outputId}` : '提取历史步骤输出',
        };
    }

    // 8.6 交付产物管理 (Artifact)
    if (toolLower.includes('artifact') || op.badgeLabel === '交付产物') {
        const p: any = step.params || step.rawParams;
        let title = '';
        if (p && typeof p === 'object') {
            title = String(p.title || p.name || '').trim();
        }
        return {
            actionKind: 'artifact',
            capsuleTitle: title || op.fileName || '交付产物',
            fileName: op.fileName,
            filePath: op.filePath,
            iconKind: op.fileName ? 'code' : undefined,
            explanation: desc && desc !== '执行操作' ? desc : op.actionText,
            isWarning: false,
            isMilestone: false,
            tooltip: op.actionText || '交付产物管理',
        };
    }

    // 8.7 人工交互与问询 (Human Question / Confirm)
    if (toolLower.includes('ask_human') || toolLower.includes('ask_question') || toolLower.includes('human') || op.badgeLabel === '人工交互') {
        const p: any = step.params || step.rawParams;
        let question = '';
        if (p && typeof p === 'object') {
            question = String(p.question || p.message || p.prompt || '').trim();
        }
        return {
            actionKind: 'human',
            capsuleTitle: '人工交互',
            explanation: question ? `呈报问询: "${question.slice(0, 36)}"` : (desc && desc !== '执行操作' ? desc : '请求人工决策'),
            isWarning: false,
            isMilestone: false,
            tooltip: question || '请求人工决策/交互',
        };
    }

    // 8.8 模型与平台管理 (Model Manager)
    if (toolLower.includes('model_manager') || op.badgeLabel === '模型管理') {
        return {
            actionKind: 'model',
            capsuleTitle: '模型配置',
            explanation: desc && desc !== '执行操作' ? desc : op.actionText,
            isWarning: false,
            isMilestone: false,
            tooltip: op.actionText || '模型配置管理',
        };
    }

    // 9. MCP 工具调用
    if (isMcpStep(step, op)) {
        const title = op.badgeLabel || step.tool || 'MCP 工具';
        let explanation = desc && desc !== '执行操作' ? desc : op.actionText;
        explanation = explanation.replace(/^[💡🎯📌🚀⚠️⚡✏️💭❌]\s*/, '').trim();

        let durationBadge = '';
        if (step.metrics?.toolDurationMs != null) {
            durationBadge = formatDurationSeconds(step.metrics.toolDurationMs);
        }

        return {
            actionKind: 'mcp',
            capsuleTitle: title,
            iconEmoji: '🧩',
            durationBadge: durationBadge || undefined,
            explanation,
            isWarning: false,
            isMilestone: false,
            tooltip: `调用 MCP 工具 · ${op.actionText}`,
        };
    }

    // 10. 常规兜底动作 (纯净优雅降级，杜绝千篇一律的闪电操作)
    let text = desc && desc !== '执行操作' ? desc : op.actionText || '执行操作';
    text = text.replace(/^[💡🎯📌🚀⚠️⚡✏️💭❌]\s*/, '').trim();
    const cleanTitle = (op.badgeLabel && op.badgeLabel !== '操作' && !op.badgeLabel.startsWith('⚡'))
        ? op.badgeLabel
        : ((step.tool && step.tool !== 'call_tool') ? step.tool : '工具');
    return {
        actionKind: 'general',
        capsuleTitle: cleanTitle,
        iconEmoji: '🔧',
        explanation: text,
        isWarning: false,
        isMilestone: false,
        tooltip: op.actionText || '查看详情',
    };
}

function handleAmbientChipClick(step: AgentStepItem, action: AmbientActionDisplay) {
    if (action.chip) {
        emit('open-diff', diffPayloadFromChip(action.chip));
        return;
    }
    if (action.hasDiff) {
        const diff = extractDiffFromStep(step);
        if (diff) {
            emit('open-diff', diff);
            return;
        }
    }
    if (action.actionKind === 'subagent') {
        const workers = getStepActiveWorkers(step);
        if (workers.length === 1) {
            emit('inspect-worker', workers[0].id, workers[0]);
            return;
        }
    }
    emit('select-step', step.id);
}

// ── 🌟 运行态计划步骤视窗滚动与智能吸底 ──
const planFollowTailState = reactive<Record<string, boolean>>({});
const planInnerRefs = shallowReactive<Record<string, HTMLElement | null>>({});

function setPlanInnerRef(planId: string, el: any) {
    if (el) {
        planInnerRefs[planId] = el as HTMLElement;
    } else {
        delete planInnerRefs[planId];
    }
}

function onPlanScroll(event: Event, entry: PlanEntry) {
    const target = event.currentTarget as HTMLElement;
    if (!target) return;
    const isNearBottom = target.scrollHeight - target.scrollTop - target.clientHeight <= 16;
    planFollowTailState[entry.id] = isNearBottom;
}

function pinPlanToLatest(planId: string) {
    const el = planInnerRefs[planId];
    if (!props.viewActive || !el?.clientHeight || planFollowTailState[planId] === false) return;
    el.scrollTop = el.scrollHeight;
}

function resumePlanFollow(entry: PlanEntry) {
    planFollowTailState[entry.id] = true;
    pinPlanToLatest(entry.id);
}

function getVisiblePlanSteps(entry: PlanEntry): AgentStepItem[] {
    return entry.steps;
}

function getRunningStateText(entry: PlanEntry): string {
    if (entry.isThinking) {
        return props.thought ? `✦ ${props.thought.slice(0, 80)}...` : '✦ 正在深入思考与规划下一步行动…';
    }
    const runningStep = entry.steps.find(s => s.status === 'running') || entry.steps[entry.steps.length - 1];
    if (runningStep) {
        const op = formatStepOperation(runningStep);
        const desc = (runningStep.description && runningStep.description !== '执行操作')
            ? runningStep.description
            : op.actionText;
        return `⚡ 正在执行: ${desc}`;
    }
    return '⚡ 正在协同执行任务中…';
}

interface PlanDigest {
    readCount: number;
    searchCount: number;
    editCount: number;
    failedCount: number;
    fileChips: FileChangeChip[];
    capsules: StageActionCapsule[];
    readFiles: string[];
    hasMoreChipsCount: number;
    reviewerVerdict?: ReviewerVerdict;
    completionTokens: number;
    durationMs: number;
}

const planDigestCache = new WeakMap<AgentStepItem[], ComputedRef<PlanDigest>>();
function getPlanDigest(steps: AgentStepItem[]): PlanDigest {
    let cached = planDigestCache.get(steps);
    if (!cached) {
        cached = computed(() => buildPlanDigest(steps));
        planDigestCache.set(steps, cached);
    }
    return cached.value;
}

function buildPlanDigest(steps: AgentStepItem[]): PlanDigest {
    let readCount = 0;
    let searchCount = 0;
    let failedCount = 0;
    let completionTokens = 0;
    let durationMs = 0;
    const rawChips: FileChangeChip[] = [];
    const readFiles: string[] = [];
    let reviewerVerdict: ReviewerVerdict | undefined;

    for (const s of steps) {
        if (s.status === 'failed') failedCount++;
        const parsed = parseStepFileChanges(s);
        readCount += parsed.readCount;
        searchCount += parsed.searchCount;
        if (parsed.chips && parsed.chips.length > 0) {
            rawChips.push(...parsed.chips);
        } else if (parsed.chip) {
            rawChips.push(parsed.chip);
        }
        if (parsed.readFiles && parsed.readFiles.length > 0) {
            for (const rf of parsed.readFiles) {
                if (!readFiles.includes(rf)) readFiles.push(rf);
            }
        }
        if (parsed.reviewerVerdict && !reviewerVerdict) {
            reviewerVerdict = parsed.reviewerVerdict;
        }
        if (s.metrics?.completionTokens) completionTokens += s.metrics.completionTokens;
        if (s.durationMs) durationMs += s.durationMs;
    }

    const aggregated = aggregateFileChips(rawChips);
    const hasMoreChipsCount = Math.max(0, aggregated.length - 4);
    const editCount = aggregated.length;
    const capsules = extractStageChronologicalCapsules(steps);

    if (durationMs === 0 && steps.length > 1) {
        const first = steps[0]?.timestamp;
        const last = steps[steps.length - 1]?.timestamp;
        if (first && last && last > first) {
            durationMs = last - first;
        }
    }

    return {
        readCount,
        searchCount,
        editCount,
        failedCount,
        fileChips: aggregated,
        capsules,
        readFiles,
        hasMoreChipsCount,
        reviewerVerdict,
        completionTokens,
        durationMs,
    };
}

function buildPlanOrderMap(entries: TimelineEntry[]) {
    const map = new Map<string, number>();
    let currentTurnPlanCount = 1;
    for (const entry of entries) {
        if (entry.type === 'user') {
            // 🌟 核心需求：每次开始新一轮对话/回合，大阶段序号重新从 1 开始独立排序
            currentTurnPlanCount = 1;
        } else if (entry.type === 'plan') {
            map.set(entry.id, currentTurnPlanCount++);
        }
    }
    return map;
}
const historicalPlanOrderMap = computed(() => buildPlanOrderMap(historyTimelineEntries.value));
const livePlanOrderMap = computed(() => buildPlanOrderMap(liveTimelineEntries.value));

function getStageDisplayTitle(entry: PlanEntry): string {
    const idx = historicalPlanOrderMap.value.get(entry.id) || livePlanOrderMap.value.get(entry.id) || 1;
    return formatStageTitle(entry.title, idx);
}

function getRunningProgressText(entry: PlanEntry): string {
    const total = entry.steps.length;
    const completed = entry.steps.filter((s) => s.status === 'succeeded').length;
    const current = Math.min(total, completed + 1);
    if (total > 0) {
        return `进行中 · 第 ${current}/${Math.max(total, current)} 步`;
    }
    return '进行中 · 准备中';
}

function getPlanRunningPreview(entry: PlanEntry): StageRunningPreview {
    return getRunningStagePreview(entry.steps, props.isThinking, props.isThinking ? props.thought : "", entry.title || props.currentGoal);
}

function getPlanMetaSummary(entry: PlanEntry, digest: PlanDigest): string {
    const parts: string[] = [];
    parts.push(`${entry.steps.length} 步`);
    if (digest.searchCount > 0) parts.push(`搜 ${digest.searchCount}`);
    if (digest.readCount > 0) parts.push(`读 ${digest.readCount}`);
    if (digest.editCount > 0) parts.push(`${digest.editCount} 编辑`);
    if (digest.completionTokens > 0) parts.push(`${formatTokenCount(digest.completionTokens)} tok`);
    if (digest.durationMs > 0) parts.push(formatStageDuration(digest.durationMs));
    return parts.join(' · ');
}

function isPlanExpanded(plan: PlanEntry): boolean {
    if (planExpandedState[plan.id] !== undefined) {
        return planExpandedState[plan.id];
    }
    if (props.workerPosition) return true;
    // 最后一步失败时默认展开，保留手动选择。
    if (plan.steps[plan.steps.length - 1]?.status === "failed") {
        return true;
    }
    // 2. 默认保持收拢态：
    //    - 运行中默认呈现 3 行流光紧凑摘要卡片 (图片 2)
    //    - 已完成默认呈现 2 行富摘要胶囊卡片 (图片 1)
    //    - 仅在用户手动点击后才展开完整步骤树
    return false;
}

function togglePlan(plan: PlanEntry) {
    const isCurrentlyExpanded = isPlanExpanded(plan);
    const willExpand = !isCurrentlyExpanded;
    planExpandedState[plan.id] = willExpand;
    if (willExpand && (plan.status === 'running' || isPlanRunning(plan))) {
        planFollowTailState[plan.id] = true;
    }
}

const BOTTOM_THRESHOLD_PX = 56;
function isNearBottom(element: HTMLElement) { return element.scrollHeight - element.scrollTop - element.clientHeight <= BOTTOM_THRESHOLD_PX; }
let scrollRafId: number | null = null;
let programmaticScrollTop: number | null = null;
let streamResizeObserver: ResizeObserver | null = null;
function pinToLatest() {
    const el = streamElement.value;
    if (!props.viewActive || !followLiveTail.value || !el?.clientHeight) return;
    const bottom = Math.max(0, el.scrollHeight - el.clientHeight);
    if (Math.abs(el.scrollTop - bottom) <= 0.5) return;
    el.scrollTop = bottom;
    programmaticScrollTop = el.scrollTop;
}
function followLatest() {
    if (props.viewActive && followLiveTail.value && streamElement.value && scrollRafId === null) {
        scrollRafId = requestAnimationFrame(() => {
            scrollRafId = null;
            pinToLatest();
        });
    }
}
function onStreamScroll(event: Event) {
    const el = event.currentTarget as HTMLElement;
    if (props.workerPosition && el.clientHeight > 0 && el.clientWidth > 0) {
        props.workerPosition.top = el.scrollTop;
    }
    const nearBottom = isNearBottom(el);
    if (navigationLeavingBottom) {
        programmaticScrollTop = null;
        followLiveTail.value = false;
        // Once away from the bottom, a later return can use the normal resume behavior.
        if (!nearBottom) navigationLeavingBottom = false;
    } else if (programmaticScrollTop !== null && Math.abs(el.scrollTop - programmaticScrollTop) <= 1) {
        programmaticScrollTop = null;
        if (!nearBottom && followLiveTail.value) followLatest();
    } else {
        programmaticScrollTop = null;
        followLiveTail.value = nearBottom;
    }
    scheduleQuestionPosition();
}
function resumeLiveFollow() { navigationLeavingBottom = false; followLiveTail.value = true; followLatest(); }
let savedScrollTop: number | null = null;
let savedAtBottom = false;
let restoringScroll = false;
let restoreScrollRaf: number | null = null;
function recordVisibleStreamScroll() {
    if (restoringScroll || !props.viewActive) return;
    const el = streamElement.value;
    if (!el || el.clientHeight <= 0 || el.clientWidth <= 0) return;
    savedScrollTop = el.scrollTop;
    savedAtBottom = isNearBottom(el);
}
function cancelPendingScrollRestore() {
    if (restoreScrollRaf !== null) {
        cancelAnimationFrame(restoreScrollRaf);
        restoreScrollRaf = null;
    }
    restoringScroll = false;
}
function applySavedStreamScroll(): boolean {
    const el = streamElement.value;
    if (!props.viewActive || !el || el.clientHeight <= 0 || el.clientWidth <= 0) return false;
    programmaticScrollTop = null;
    if (savedAtBottom) {
        const before = el.scrollTop;
        el.scrollTop = el.scrollHeight;
        if (el.scrollTop !== before) programmaticScrollTop = el.scrollTop;
    } else if (savedScrollTop !== null) {
        el.scrollTop = savedScrollTop;
    } else {
        return false;
    }
    followLiveTail.value = isNearBottom(el);
    scheduleQuestionPosition();
    return true;
}
watch(() => props.viewActive, (active, prev) => {
    if (!active && prev) {
        const el = streamElement.value;
        if (el && el.clientHeight > 0 && el.clientWidth > 0) {
            savedScrollTop = el.scrollTop;
            savedAtBottom = isNearBottom(el);
        }
        restoringScroll = true;
    }
}, { flush: "sync" });
let thoughtScrollRaf: number | null = null;
let thoughtScrollRetries = 0;
// 用户手动上翻过的思考面板：脱离自动追尾，滚回底部附近时恢复
// 判定用真实手势（wheel/touchmove），不用 scroll 事件——程序性
// scrollTop 写入也触发 scroll，且新内容到达时距底距离会瞬时拉大，会误伤
const detachedThoughtPanes = new WeakSet<HTMLElement>();
function paneFromEvent(event: Event): HTMLElement | null {
    const el = event.target as HTMLElement;
    if (!(el instanceof HTMLElement)) return null;
    return el.matches(".active-thought-content, .thought-expanded-body") ? el : null;
}
function onPaneWheelCapture(event: Event) {
    const el = paneFromEvent(event);
    if (el && (event as WheelEvent).deltaY < 0) detachedThoughtPanes.add(el); // 上滚=主动离开底部
}
function onPaneTouchCapture(event: Event) {
    const el = paneFromEvent(event);
    if (!el) return;
    if (el.scrollHeight - el.clientHeight - el.scrollTop > 12) detachedThoughtPanes.add(el);
}
function onPaneScrollCapture(event: Event) {
    const el = paneFromEvent(event);
    if (!el) return;
    if (el.scrollHeight - el.clientHeight - el.scrollTop < 12) detachedThoughtPanes.delete(el); // 回底→恢复
}
function clearStreamSelection() {
    const stream = streamElement.value;
    if (stream) getSelectionIn(stream)?.removeAllRanges();
}
function onSelectionEscape(event: KeyboardEvent) {
    if (event.key === "Escape" && !event.defaultPrevented && !event.isComposing) {
        clearStreamSelection();
    }
}
// History can arrive after the initial compact task snapshot.
watch(() => props.steps[0]?.id, id => {
    const el = streamElement.value;
    if (props.workerPosition?.top != null && el && id?.startsWith("history-")) {
        el.scrollTop = props.workerPosition.top;
        followLiveTail.value = isNearBottom(el);
    }
}, { flush: "post" });
let unbindChatSelection: (() => void) | undefined;
onMounted(() => {
    if (props.workerPosition && streamElement.value) {
        const el = streamElement.value;
        el.scrollTop = props.workerPosition.top ?? (props.isRunning ? el.scrollHeight : 0);
        followLiveTail.value = isNearBottom(el);
    }
    // Covers late Markdown/image layout, and viewport changes from the composer or inspector.
    if (streamElement.value && streamContentElement.value && typeof ResizeObserver !== "undefined") {
        streamResizeObserver = new ResizeObserver(() => {
            // Live steps and saved Markdown can both resize after the Vue patch.
            pinToLatest();
        });
        streamResizeObserver.observe(streamElement.value);
        streamResizeObserver.observe(streamContentElement.value);
    }
    if (streamShell.value) unbindChatSelection = bindChatSelection(streamShell.value);
    // The anchored tooltip can stop Escape before it reaches the document.
    window.addEventListener("keydown", onSelectionEscape, true);
    streamElement.value?.addEventListener("scroll", recordVisibleStreamScroll, { passive: true });
    streamElement.value?.addEventListener("wheel", cancelPendingScrollRestore, { capture: true, passive: true });
    streamElement.value?.addEventListener("touchmove", cancelPendingScrollRestore, { capture: true, passive: true });
    streamElement.value?.addEventListener("wheel", onPaneWheelCapture, { capture: true, passive: true });
    streamElement.value?.addEventListener("touchmove", onPaneTouchCapture, { capture: true, passive: true });
    streamElement.value?.addEventListener("scroll", onPaneScrollCapture, true);
});
onBeforeUnmount(() => {
    const el = streamElement.value;
    if (props.workerPosition && el && el.clientHeight > 0 && el.clientWidth > 0) {
        props.workerPosition.top = el.scrollTop;
    }
    cancelPendingScrollRestore();
    streamResizeObserver?.disconnect();
    unbindChatSelection?.();
    window.removeEventListener("keydown", onSelectionEscape, true);
    streamElement.value?.removeEventListener("scroll", recordVisibleStreamScroll);
    streamElement.value?.removeEventListener("wheel", cancelPendingScrollRestore, true);
    streamElement.value?.removeEventListener("touchmove", cancelPendingScrollRestore, true);
    streamElement.value?.removeEventListener("wheel", onPaneWheelCapture, true);
    streamElement.value?.removeEventListener("touchmove", onPaneTouchCapture, true);
    streamElement.value?.removeEventListener("scroll", onPaneScrollCapture, true);
    if (thoughtScrollRaf !== null) { cancelAnimationFrame(thoughtScrollRaf); thoughtScrollRaf = null; }
    if (scrollRafId !== null) { cancelAnimationFrame(scrollRafId); scrollRafId = null; }
    programmaticScrollTop = null;
    for (const frame of typewriterAnimFrames.values()) cancelAnimationFrame(frame);
    typewriterAnimFrames.clear();
    typewriterTargets.clear();
    typewriterDoneIds.clear();
    typewriterSkippedIds.clear();
    typewriterLastTime.clear();
    typewriterCarry.clear();
    activeTypewriterId.value = null;
});
function followThoughtTail() {
    // 已有一个滚动动画在跑就不用再起——tick 每帧会重新读 scrollHeight，
    // 新内容来了自动把剩余距离拉大 → 步长自动变大，天然"追不上就加速"
    if (!props.viewActive || thoughtScrollRaf !== null) return;
    let lastTime: number | null = null;
    const tick = (now: number) => {
        if (!props.viewActive) {
            thoughtScrollRaf = null;
            return;
        }
        const dt = lastTime === null ? 16.67 : Math.min(48, Math.max(4, now - lastTime));
        lastTime = now;
        const scale = dt / 16.67;
        // 折叠态的 .active-thought-content 与展开态的 .thought-expanded-body
        // 都可能存在，一起追底（展开面板此前没人滚，一直钉在第一行）
        const els = streamElement.value?.querySelectorAll<HTMLElement>(
            ".active-thought-content, .thought-expanded-body"
        );
        if (!els || els.length === 0) {
            // 思考面板还没挂载（条目晚于内容到达）：短窗口内重试几帧
            if (thoughtScrollRetries++ < 10) {
                thoughtScrollRaf = requestAnimationFrame(tick);
            } else {
                thoughtScrollRaf = null;
                thoughtScrollRetries = 0;
            }
            return;
        }
        thoughtScrollRetries = 0;
        let settled = true;
        els.forEach((el) => {
            // 用户在该面板里手动上翻后松手——不打断阅读，回到底部附近再恢复追尾
            if (detachedThoughtPanes.has(el)) return;
            const target = el.scrollHeight - el.clientHeight;
            const remaining = target - el.scrollTop;
            if (remaining <= 1) {
                if (el.scrollTop !== target) el.scrollTop = target;
                return;
            }
            settled = false;
            // 限速追赶滚：按帧耗时归一化，60Hz/120Hz 保持一致的柔和滚动节奏
            const rate = remaining > 600 ? 0.45 : 0.14;
            let step = Math.ceil(remaining * (1 - Math.pow(1 - rate, scale)));
            const maxStep = Math.ceil(26 * scale);
            const minStep = Math.max(1, Math.round(3 * scale));
            step = Math.min(step, maxStep);
            if (step < minStep) step = minStep;
            if (step > remaining) step = remaining;
            el.scrollTop += step;
        });
        thoughtScrollRaf = settled ? null : requestAnimationFrame(tick);
    };
    thoughtScrollRaf = requestAnimationFrame(tick);
}
const liveTermBodyRef = ref<HTMLElement | null>(null);
// 小框位于阶段 v-for 内：字符串 ref 会被 Vue 收成数组，用函数 ref 取单元素
// 简报流实时输出吸底
function followAmbientTermViews() {
    if (!props.viewActive) return;
    streamElement.value?.querySelectorAll<HTMLElement>(".ambient-term-live").forEach((el) => {
        el.scrollTop = el.scrollHeight;
    });
}
watch(
    () => props.liveShellOutput?.tail,
    () => {
        if (props.viewActive) nextTick(followAmbientTermViews);
    },
);

function setLiveTermBodyRef(el: unknown) {
    liveTermBodyRef.value = el instanceof HTMLElement ? el : null;
}
let liveTermFollowBottom = true;
function onLiveTermScroll() {
    const el = liveTermBodyRef.value;
    if (!el) return;
    liveTermFollowBottom = el.scrollHeight - el.scrollTop - el.clientHeight < 24;
}
watch(
    () => props.liveShellOutput?.tail,
    async (tail, prev) => {
        if (tail === undefined) {
            liveTermFollowBottom = true;
            return;
        }
        if (prev === undefined) liveTermFollowBottom = true;
        await nextTick();
        const el = liveTermBodyRef.value;
        if (props.viewActive && el && liveTermFollowBottom) el.scrollTop = el.scrollHeight;
    },
    { flush: "post" }
);
watch(() => props.viewActive, async (active) => {
    if (!active) {
        if (restoreScrollRaf !== null) {
            cancelAnimationFrame(restoreScrollRaf);
            restoreScrollRaf = null;
        }
        restoringScroll = true;
        if (questionNavRaf !== null) cancelAnimationFrame(questionNavRaf);
        questionNavRaf = null;
        if (scrollRafId !== null) cancelAnimationFrame(scrollRafId);
        scrollRafId = null;
        if (thoughtScrollRaf !== null) cancelAnimationFrame(thoughtScrollRaf);
        thoughtScrollRaf = null;
        thoughtScrollRetries = 0;
        for (const id of [...typewriterAnimFrames.keys()]) finishTypewriterInstantly(id, typewriterTargets.get(id));
        return;
    }
    await nextTick();
    if (!props.viewActive) return;
    applySavedStreamScroll();
    if (restoreScrollRaf !== null) cancelAnimationFrame(restoreScrollRaf);
    restoreScrollRaf = requestAnimationFrame(() => {
        restoreScrollRaf = null;
        applySavedStreamScroll();
        restoringScroll = false;
    });
    scheduleQuestionPosition();
    if (props.isRunning) {
        followLatest();
        followThoughtTail();
    }
    followAmbientTermViews();
    const el = liveTermBodyRef.value;
    if (el && liveTermFollowBottom) el.scrollTop = el.scrollHeight;
}, { flush: "post" });
watch(() => props.isThinking, (running, wasRunning) => { if (running && !wasRunning) activeThoughtStartedAt.value = Date.now(); if (!running && wasRunning) activeThoughtStartedAt.value = null; }, { immediate: true });

function formatMetricTokenCount(n: number): string {
    if (n >= 1000000) return (n / 1000000).toFixed(1) + 'M';
    if (n >= 1000) return (n / 1000).toFixed(1) + 'k';
    return String(n);
}

function getStepMetricsPill(step: AgentStepItem): string {
    const m = step.metrics;
    if (!m && step.durationMs == null) return '';
    const parts: string[] = [];
    if (m?.completionTokens) {
        parts.push(`${formatMetricTokenCount(m.completionTokens)} tok`);
    }
    if (m?.totalDurationMs != null) {
        parts.push(formatMilliseconds(m.totalDurationMs));
    } else if (step.durationMs != null) {
        parts.push(formatMilliseconds(step.durationMs));
    }
    return parts.join(' · ');
}

function getStepMetricsTooltip(step: AgentStepItem): string {
    const m = step.metrics;
    if (!m) return '';
    const lines: string[] = [];
    if (m.promptTokens) lines.push(`📥 输入上下文: ${m.promptTokens.toLocaleString()} tok (缓存命中: ${m.cacheHitRate || 0}%)`);
    if (m.completionTokens) lines.push(`📤 输出生成: ${m.completionTokens.toLocaleString()} tok`);
    if (m.thinkingDurationMs != null) lines.push(`🧠 思考耗时: ${formatDurationSeconds(m.thinkingDurationMs)}`);
    if (m.toolDurationMs != null) lines.push(`⚡ 工具耗时: ${formatDurationSeconds(m.toolDurationMs)}`);
    if (m.tokensPerSecond) lines.push(`💨 吐字速率: ${m.tokensPerSecond.toFixed(1)} tok/s`);
    return lines.join('\n');
}

// --- 🌟 真正的实时流式 Markdown 增量渲染与光标 ---
// isStreamingSummary 已移除：解耦光标与富文本内容，避免末尾方块符号与二次全量重绘卡顿

watch(
    () => [props.steps.length, props.isRunning, props.completionPending, props.finalSummary, props.thought],
    () => {
        if (props.isRunning) {
            // 思考窗格始终自追尾——外层向上翻历史不该把它钉在第一行
            followThoughtTail();
            if (followLiveTail.value) followLatest();
        }
    }
);

function isPlanRunning(entry: PlanEntry): boolean {
    if (!entry || (entry.status !== "running" && !entry.isThinking)) return false;
    if (!props.isRunning) return false;
    // 只有已提交的最终结果才停止阶段运行态；生成候选总结不等于验收完成。
    if (props.finalSummary && props.finalSummary.trim().length > 0) return false;
    if (props.completionMessage && props.completionMessage.trim().length > 0) return false;
    return true;
}

function planStatus(steps: AgentStepItem[]): AgentToolStatus {
    // 同一编号可能包含多条回执，后续成功不能覆盖已记录的失败。
    if (steps.some(s => s.status === "failed")) return "failed";
    if (steps.some(s => s.status === "challenged")) return "challenged";
    return steps.every(s => s.status === "succeeded") ? "succeeded" : "pending";
}
function planEntries(steps: AgentStepItem[], prefix: string, active = false, runId?: string): PlanEntry[] {
    const isLive = prefix === "live";
    const isTaskActive = isLive && props.isRunning && !props.finalSummary?.trim() && !props.completionMessage?.trim();
    const rawPlans: PlanEntry[] = [];
    let currentPlan: (PlanEntry & { _key: string }) | null = null;
    let planIndex = 0;

    for (const step of steps.filter((item) => Boolean(item.description || item.tool || item.action))) {
        const key = step.planId || "plan-default";
        // 🌟 核心修复：按时间轴顺序连续分段聚合！
        // 只有连续相邻且相同 planId 的步骤才合并在同一阶段。
        // 若 planId 发生切换（例如：排查 -> 准备环境 -> 排查），在时间轴上必然是新的后续阶段，
        // 绝不能使用全局 Map 跨越时间倒流合并到之前的旧阶段中，否则会导致：
        // 1. 中间阶段（如"工作区准备环境"）被永久固定在底部；
        // 2. 后续执行的新步骤被逆向追加到上方的旧阶段中，颠倒时间线与视觉顺序；
        // 3. 运行状态错误：已结束的历史阶段被标为 running，而最新正在运行的阶段被标为 succeeded。
        if (currentPlan && currentPlan._key === key) {
            currentPlan.steps.push(step);
            currentPlan.timestamp = Math.min(currentPlan.timestamp, step.timestamp);
            if (step.planTitle) currentPlan.title = step.planTitle;
        } else {
            planIndex++;
            const paddedIndex = String(planIndex).padStart(4, "0");
            currentPlan = {
                _key: key,
                id: `${prefix}-plan-${paddedIndex}-${key}`,
                type: "plan" as const,
                runId,
                timestamp: step.timestamp,
                title: step.planTitle || "执行任务",
                status: step.status,
                steps: [step],
                isThinking: false,
            };
            rawPlans.push(currentPlan);
        }
    }
    const plans = rawPlans.map((plan, idx) => {
        const isLatest = idx === rawPlans.length - 1;
        // 最新阶段在两次工具调用之间保持运行态，其余阶段只显示已记录的结果。
        const status: AgentToolStatus = isTaskActive && isLatest ? "running" : planStatus(plan.steps);
        return {
            ...plan,
            status,
        };
    });
    if (active && isTaskActive && (props.isThinking || Boolean(props.thought))) {
        const last = plans[plans.length - 1];
        if (last && (props.isThinking || !last.steps.some(s => s.thought))) {
            last.isThinking = true;
            last.thinkingTimestamp = activeThoughtStartedAt.value || Date.now();
        }
    }
    return plans;
}

function completionArtifacts(value: unknown): AgentArtifactInput[] {
    if (!Array.isArray(value)) return [];
    return value.filter((item) => {
        if (!item) return false;
        if (typeof item === "string" && (item.trim() === "[object Object]" || !item.trim())) return false;
        return true;
    });
}
const liveFinalReviewIds = computed(() => props.reviewProgress.flatMap(review => review.childRunId || []).join(" "));
// 完成通知先于历史回写。停止运行后仍由同一实时视图展示提问、步骤和回答，
// 直到该运行的终态快照接管。只按运行身份交接，不按提问文本去重。
function liveTimelineOwner() {
    if (!showLiveTimeline.value) return null;
    return props.isRunning ? props.activeRunId : props.liveRunId;
}

// 历史步骤全部已出现在同一运行的实时视图时，才隐藏该回合。
function isHistoryTurnCoveredByLive(turn: HistoryTurn): boolean {
    if (turn.id !== liveTimelineOwner()) return false;
    if (!props.steps.length) return false;
    if (turn.messages.some(message => message.role === "user") || turn.reviewers?.length || turn.summary || turn.artifacts.length) return false;
    return historyStepsNotCoveredByLive(turn).length === 0;
}

function historyStepsNotCoveredByLive(turn: HistoryTurn): AgentStepItem[] {
    if (turn.id !== liveTimelineOwner()) return turn.steps;
    const liveCounts = new Map<string, number>();
    const historyCounts = new Map<string, number>();
    for (const step of props.steps) if (step.outputId) liveCounts.set(step.outputId, (liveCounts.get(step.outputId) || 0) + 1);
    for (const step of turn.steps) if (step.outputId) historyCounts.set(step.outputId, (historyCounts.get(step.outputId) || 0) + 1);
    return turn.steps.filter(step => !step.outputId || liveCounts.get(step.outputId) !== 1 || historyCounts.get(step.outputId) !== 1);
}

function compareTurnEntries(a: TimelineEntry, b: TimelineEntry) {
    const order = a.timestamp - b.timestamp
        || Number(a.type === "message" && a.isHuman) - Number(b.type === "message" && b.isHuman);
    if (order) return order;
    // Date.parse discards sub-millisecond precision. Preserve insertion order
    // for simultaneous user messages instead of sorting their random IDs.
    const key = (entry: TimelineEntry) => entry.type === "message" && entry.role === "user" && !entry.isHuman
        ? "inbox" : entry.id;
    return key(a).localeCompare(key(b));
}

const historyTimelineEntries = computed<TimelineEntry[]>(() => {
    const timeline: TimelineEntry[] = [];
    // 过滤掉当前正在实时运行中的回合，由 live 视图独立渲染，防止双份重复
    const turnsToRender = props.historyTurns.filter((turn) => {
        if (isHistoryTurnCoveredByLive(turn)) return false;
        return true;
    });
    const activeReviewIds = liveFinalReviewIds.value.split(" ");

    let report = 0;
    for (const turn of [...turnsToRender].sort((a, b) => a.startedAt - b.startedAt)) {
        while (report < workReports.value.length && workReports.value[report].timestamp <= turn.startedAt) {
            timeline.push(workReports.value[report++]);
        }
        const hasLiveGoal = liveTimelineOwner() === turn.id && Boolean(props.currentGoal);
        if (!hasLiveGoal) timeline.push({ id: `history-user-${turn.id}`, type: "user", timestamp: turn.startedAt, content: turn.goal });
        // 过滤掉最终已由 completion 展示的助手消息，只保留人工干预记录
        const humanMessages = turn.messages.filter(m => m.role === "user" && !liveHumanMessageIds.value.has(m.id));
        const plans = planEntries(historyStepsNotCoveredByLive(turn), `history-${turn.id}`, false, turn.id);
        const stepToPlan = new Map<string, PlanEntry>();
        for (const p of plans) for (const s of p.steps) stepToPlan.set(s.id, p);
        const middle: TimelineEntry[] = [...plans];
        for (const message of turn.messages.filter(m => m.role === "assistant" && m.content.trim())) {
            middle.push({ id: `history-message-${turn.id}-${message.id}`, type: "message", timestamp: message.timestamp, role: message.role, content: message.content, isHuman: false });
        }
        for (const message of humanMessages) {
            if (message.id.startsWith("inbox-")) {
                middle.push({ id: `history-message-${turn.id}-${message.id}`, type: "message",
                    timestamp: message.timestamp, role: "user", content: message.content, isHuman: false });
                continue;
            }
            const anchorStep = savedHumanReplySteps.value.get(turn.id)?.get(message.id);
            const row: StepInterventionRow = {
                entryId: `history-message-${turn.id}-${message.id}`,
                summary: interventionSummary(message.content),
                timestamp: message.timestamp,
                question: humanQuestionFromStep(anchorStep) || undefined,
            };
            const plan = anchorStep ? stepToPlan.get(anchorStep.id) : undefined;
            if (plan) {
                // 有归属：挂进阶段卡内部渲染（收起态卡尾/展开态步骤内行/简报态步骤行后）
                (plan.interventions ||= []).push(row);
            } else {
                // 无归属兜底：维持独立 marker 行，按时间戳落位
                middle.push({ id: row.entryId, type: "message", timestamp: message.timestamp, role: message.role, content: message.content, isHuman: true, question: row.question });
            }
        }
        for (const p of plans) p.interventions?.sort((a, b) => a.timestamp - b.timestamp);
        middle.sort(compareTurnEntries);
        assignInterventionAnchors(middle);
        timeline.push(...middle);
        const linkedReviews = new Set([...turn.steps.flatMap(getStepJobIds), ...activeReviewIds, ...historicalStepReviewers.value.placedIds]);
        const unplaced = (turn.reviewers || []).filter(worker => !linkedReviews.has(worker.id));
        if (unplaced.length) timeline.push({ id: `history-reviews-${turn.id}`, type: 'review', timestamp: turn.completedAt, workers: unplaced });
        if (!["succeeded", "failed", "cancelled"].includes(turn.status) && turn.artifacts.length) {
            timeline.push({ id: `history-${turn.id}-artifacts`, type: "artifacts", timestamp: turn.completedAt, artifacts: completionArtifacts(turn.artifacts) });
        }
        if (["succeeded", "failed", "cancelled"].includes(turn.status)) {
            const isCancelled = turn.status === "cancelled";
            const failed = turn.status === "failed" || isCancelled;
            const title = isCancelled
                ? "任务已手动停止"
                : (turn.status === "failed" ? (turn.summary || "任务未能顺利完成") : "任务已由 AI 标记完成");
            timeline.push({
                id: `history-completion-${turn.id}`,
                type: "completion",
                evidenceSteps: turn.steps,
                facts: turn.deliveryFacts,
                timestamp: turn.completedAt || turn.startedAt,
                title,
                summary: turn.summary,
                artifacts: completionArtifacts(turn.artifacts),
                failed,
                outcome: isCancelled ? 'cancelled' : (failed ? 'failed' : 'succeeded'),
            });
        }
    }
    timeline.push(...workReports.value.slice(report));
    return timeline;
});

function currentTimeline(): TimelineEntry[] {
    const timeline: TimelineEntry[] = [];
    if (!showLiveTimeline.value) return timeline;

    const plans = planEntries(props.steps, "live", props.isThinking);
    const firstTimestamp = plans[0]?.timestamp || Date.now();
    if (props.currentGoal) timeline.push({ id: "live-user-goal", type: "user", timestamp: firstTimestamp - 1, content: props.currentGoal });
    const stepToPlan = new Map<string, PlanEntry>();
    for (const p of plans) for (const s of p.steps) stepToPlan.set(s.id, p);
    const middle: TimelineEntry[] = [...plans];
    props.humanInterventions.forEach((item, index) => {
        if (item.messageId?.startsWith("inbox-")) {
            middle.push({ id: item.messageId, type: "message", timestamp: item.timestamp,
                role: "user", content: item.message, isHuman: false });
            return;
        }
        const row: StepInterventionRow = {
            entryId: `live-human-${item.timestamp}-${index}`,
            summary: interventionSummary(item.message),
            timestamp: item.timestamp,
            question: item.question || undefined,
        };
        // 有归属：挂进阶段卡内部渲染；无归属兜底：独立 marker 行按时间戳落位
        const plan = item.stepId ? stepToPlan.get(item.stepId) : undefined;
        if (plan) {
            (plan.interventions ||= []).push(row);
        } else {
            middle.push({ id: row.entryId, type: "message", timestamp: item.timestamp, role: "user", content: item.message, isHuman: true, question: item.question });
        }
    });
    for (const p of plans) p.interventions?.sort((a, b) => a.timestamp - b.timestamp);
    middle.sort(compareTurnEntries);
    assignInterventionAnchors(middle);
    timeline.push(...middle);
    if ((props.isThinking || Boolean(props.thought) || props.isRunning) && !plans.length) {
        timeline.push({ id: "active-thought", type: "active-thought", timestamp: activeThoughtStartedAt.value || Date.now() });
    }
    // 仅完成/失败通知可以发布终态正文。停止运行、流式草稿和产物存在均不代表交付。
    if (props.completionMessage) {
        timeline.push({ id: "live-completion", type: "completion", evidenceSteps: props.steps, facts: props.deliveryFacts, timestamp: Date.now(), title: props.completionMessage, summary: props.finalSummary || props.completionMessage, artifacts: props.finalArtifacts, failed: props.hasError || props.runState === "failed" || props.runState === "cancelled", outcome: props.runState === 'cancelled' ? 'cancelled' : (props.hasError || props.runState === 'failed' ? 'failed' : 'succeeded') });
    }
    return timeline;
}

const liveTimelineEntries = computed<TimelineEntry[]>(currentTimeline);
// The detailed plan has its own fixed-height viewport. Its contents can grow
// without resizing the outer stream (thoughts, terminal output, delayed layout).
const runningPlanId = computed(() => {
    if (!props.viewActive || !props.isRunning || streamViewMode.value !== "detailed") return;
    return liveTimelineEntries.value.find(entry => entry.type === "plan" && isPlanRunning(entry))?.id;
});
watch(() => runningPlanId.value && planInnerRefs[runningPlanId.value], (pane, _, cleanup) => {
    const id = runningPlanId.value;
    if (!id || !pane) return;
    pinPlanToLatest(id);
    if (typeof ResizeObserver === "undefined") return;
    const observer = new ResizeObserver(() => pinPlanToLatest(id));
    observer.observe(pane);
    if (pane.firstElementChild) observer.observe(pane.firstElementChild, { box: "border-box" });
    cleanup(() => observer.disconnect());
}, { flush: "post" });

const baseTimelineEntries = computed<TimelineEntry[]>(() => {
    const history = historyTimelineEntries.value;
    const live = liveTimelineEntries.value;
    const owner = liveTimelineOwner();
    if (!owner) return [...history, ...live];
    const prefix = `history-${owner}-`;
    const belongsToCurrent = (entry: TimelineEntry) => entry.id.startsWith(prefix)
        || entry.id.startsWith(`history-message-${owner}-`)
        || entry.id === `history-reviews-${owner}`
        || entry.id === `history-completion-${owner}`;
    const previous = history.filter(entry => !belongsToCurrent(entry));
    const current = history.filter(belongsToCurrent);
    const goal = live.filter(entry => entry.id === "live-user-goal");
    const activity = [...current, ...live.filter(entry => entry.id !== "live-user-goal" && entry.type !== "completion")];
    activity.sort((a, b) => a.timestamp - b.timestamp);
    return [...previous, ...goal, ...activity, ...live.filter(entry => entry.type === "completion")];
});
const historyEntryIds = computed(() => new Set(historyTimelineEntries.value.map(entry => entry.id)));
// 只以身份/锚点变更重算位置；心跳和片段计数不重建步骤分组。
const reviewLocationKey = computed(() => JSON.stringify(props.reviewProgress.map(review => ({ id: review.id, anchor: review.anchor }))));
const reviewPlacement = computed<ReturnType<typeof placeReviewRows>>((previous) => {
    const reviews = JSON.parse(reviewLocationKey.value) as ReviewLocation[];
    const next = placeReviewRows(reviews, reviews.length ? baseTimelineEntries.value : []);
    const sameIds = (left: string[], right: string[]) => left.length === right.length && left.every((id, index) => id === right[index]);
    if (previous && sameIds(next.unplaced, previous.unplaced) && next.owners.size === previous.owners.size
        && [...next.owners].every(([id, rows]) => sameIds(rows, previous.owners.get(id) || []))) return previous;
    return next;
});
const reviewById = computed(() => new Map(props.reviewProgress.map(review => [review.id, review])));
const unplacedReviews = computed(() => reviewPlacement.value.unplaced.flatMap(id => reviewById.value.get(id) || []));
const unplacedReviewEntry: TimelineEntry = { id: 'unplaced-final-review', type: 'review', timestamp: 0 };
function getStepReviewRows(step: AgentStepItem): ReviewProgressItem[] {
    return (reviewPlacement.value.owners.get(step.id) || []).flatMap(id => reviewById.value.get(id) || []);
}
const timelineEntries = computed<TimelineEntry[]>(() => {
    const entries = [...baseTimelineEntries.value];
    if (reviewPlacement.value.unplaced.length || unplacedLiveReviewers.value.length) {
        const liveCompletion = entries.findIndex(entry => entry.id === 'live-completion');
        const lastCompletion = props.isRunning ? -1 : entries.map(entry => entry.type).lastIndexOf('completion');
        const index = liveCompletion >= 0 ? liveCompletion : lastCompletion >= 0 ? lastCompletion : entries.length;
        // 缺少可靠归属时仍放在交付之前的步骤区，绝不粘在答案/产物之后。
        entries.splice(index, 0, unplacedReviewEntry);
    }
    return entries;
});
// Stable history props keep its slot render effect separate from the live list.
// Preserve the review marker's original position, including before a saved completion.
const timelineSections = computed<{ history: TimelineEntry[]; live: TimelineEntry[] }>((previous) => {
    const entries = timelineEntries.value;
    const history = historyTimelineEntries.value;
    const lastHistoryId = history[history.length - 1]?.id;
    const boundary = lastHistoryId ? entries.findIndex(entry => entry.id === lastHistoryId) + 1 : 0;
    const reuse = (next: TimelineEntry[], old: TimelineEntry[] | undefined) =>
        old && next.length === old.length && next.every((entry, index) => entry === old[index]) ? old : next;
    return {
        history: reuse(entries.slice(0, boundary), previous?.history),
        live: reuse(entries.slice(boundary), previous?.live),
    };
});
// 只投影已显示的用户提问和回答；子任务心跳、取证与人工确认不生成额外刻度。
// 稳定的字符串投影避免每个思考片段都重新生成全部问答预览。
function questionNavigationEntries(entries: TimelineEntry[], running: boolean): QuestionNavigationEntry[] {
    const result: QuestionNavigationEntry[] = [];
    for (const entry of entries) {
        if (entry.type === 'user') result.push({ id: entry.id, kind: 'question', text: entry.content, pending: entry.id === 'live-user-goal' && running });
        else if (entry.type === 'message' && !entry.isHuman) {
            if (entry.role === 'user') result.push({ id: entry.id, kind: 'question', text: entry.content });
            else if (['agent', 'assistant'].includes(entry.role)) result.push({ id: entry.id, kind: 'answer', text: entry.content });
        } else if (entry.type === 'completion') result.push({ id: entry.id, kind: 'answer', text: entry.summary });
    }
    return result;
}

const historicalQuestionNavigationKey = computed(() => {
    const entries: QuestionNavigationEntry[] = [];
    for (const message of visibleLegacyMessages.value) {
        if (message.role === 'user') entries.push({ id: `legacy-${message.id}`, kind: 'question', text: message.content });
        else if (['agent', 'assistant'].includes(message.role)) entries.push({ id: `legacy-${message.id}`, kind: 'answer', text: message.content });
    }
    entries.push(...questionNavigationEntries(historyTimelineEntries.value, false));
    return JSON.stringify(entries);
});
const liveQuestionNavigationKey = computed(() => JSON.stringify(questionNavigationEntries(liveTimelineEntries.value, props.isRunning)));
const questionMarks = computed(() => buildQuestionMarks([
    ...JSON.parse(historicalQuestionNavigationKey.value),
    ...JSON.parse(liveQuestionNavigationKey.value),
]));
watch(questionMarks, () => {
    questionAnchorOrderDirty = true;
    scheduleQuestionPosition();
}, { flush: 'post' });
watch(streamViewMode, scheduleQuestionPosition, { flush: 'post' });
// Cache grouping/operation parsing independently of child-agent token streams.
const ambientDisplayItems = new WeakMap<PlanEntry, ComputedRef<AmbientDisplayItem[]>>();
function getAmbientDisplayItems(entry: PlanEntry): AmbientDisplayItem[] {
    let cached = ambientDisplayItems.get(entry);
    if (!cached) {
        cached = computed(() => buildAmbientDisplayItems(entry));
        ambientDisplayItems.set(entry, cached);
    }
    return cached.value;
}

function statusLabel(status: AgentToolStatus) { return { pending: "等待", running: "执行中", succeeded: "完成", failed: "失败", challenged: "验证未闭合" }[status] || "未知"; }
function isSubAgentTool(tool?: string): boolean {
    const t = (tool || "").toLowerCase();
    return (
        t.includes("child_reviewer") ||
        t.includes("child_writer") ||
        t.includes("child_worker") ||
        t.includes("sub_agent") ||
        t.includes("invoke_subagent") ||
        t.includes("reviewer")
    );
}
// 子 agent / 挂起等待步骤 → 匹配活跃 worker 的实时动作行
// 痛点修复：以前"派发审查"步骤只显示死文案"后台协同中"，
// 实时文本优先使用事件入口维护的增量预览，没有文本时才显示 currentStep。
// 不在 computed 内扫描完整 thought；同一 worker 的多个步骤共享一份活行。
// 匹配不限步骤状态：异步派发下父步骤常抢先报 succeeded 而 worker 仍在跑，
// 只按 running 过滤会让活行永远不出现。只看当前 run 的 props.steps，不碰历史。
const workerLiveLines = computed(() => {
    const map = new Map<string, { key: string; text: string }>();
    const byWorker = new Map<string, { key: string; text: string }>();
    for (const step of props.steps) {
        const isSub = isSubAgentTool(step.tool);
        const isWait = isWaitJobsTool(step.tool);
        if (!isSub && !isWait) continue;
        const w = getStepActiveWorkers(step).find(w => w.status === 'running');
        if (!w) continue;
        let line = byWorker.get(w.id);
        if (!line) {
            line = getWorkerLiveLine(w);
            byWorker.set(w.id, line);
        }
        map.set(step.id, line);
    }
    return map;
});
function getStepWorkerLiveLine(step: AgentStepItem) {
    // A historical step never displays the current run's live worker text.
    if (historicalStepWorkers.value.has(step)) return undefined;
    return workerLiveLines.value.get(step.id);
}

function getSubAgentBadgeText(step: any): string {
    const tool = (step?.tool || step?.action || "").toLowerCase();
    const isReviewer = tool.includes("child_reviewer") || tool.includes("reviewer");
    const isWriter = tool.includes("child_writer");
    const isWorker = tool.includes("child_worker") || tool.includes("sub_agent");
    const defaultKindLabel = isReviewer ? "审查" : isWriter ? "写入" : isWorker ? "侦察" : "子任务";

    const params = step?.params || step?.params_summary;
    let roleLabel = "";
    if (params) {
        let p: any = params;
        if (typeof params === "string") {
            try { p = JSON.parse(params); } catch {}
        }
        if (p && typeof p === "object") {
            roleLabel = String(p.role_label || p.roleLabel || p.card_label || p.role || "").trim();
        }
    }

    if (!roleLabel && (step?.description || step?.action)) {
        const full = `${step.description || ""} ${step.action || ""}`;
        const match = full.match(/(?:专家角色|挂载专家|角色)[：:]\s*([^\s，,）)\n]+)/);
        if (match && match[1]) {
            roleLabel = match[1].trim();
        }
    }

    if (roleLabel) {
        if (roleLabel.length <= 10) {
            return `${roleLabel} · ${defaultKindLabel}`;
        }
        return roleLabel;
    }

    return isReviewer ? "子审查" : isWriter ? "子写入" : "子代理";
}
function isWaitJobsTool(tool?: string): boolean {
    const t = (tool || "").toLowerCase();
    return t.includes("wait_jobs") || t.includes("wait_job");
}
// wait_jobs 瓷砖文案按真实结果区分：空超时（无新完成）≠ 回收成功。
// 此前完成态一律显示"已唤醒并回收全部结论"，把满屏空等待渲染成了成功假象。
function waitJobsTileText(step: AgentStepItem): string {
    if (step.status === "running") return "⏳ 当前协程已反应式挂起等待后台通知，0 Token 0 CPU 消耗…";
    const out = [step.result, step.rawResult].map((v) => (typeof v === "string" ? v : "")).join(" ");
    if (out.includes("无新完成")) return "⏱️ 等待窗口超时——任务仍在后台运行（本窗口未收到新结论）";
    if (out.includes("尚未回收")) return "📬 后台任务已终态，结论待回收——请再次 wait_jobs 收取";
    if (out.includes("消费完毕")) return "☑️ 全部结论已交付消费，无挂起任务";
    if (out.includes("没有已派发")) return "ℹ️ 当前无已派发后台任务";
    return "✅ 后台任务已完成，已唤醒并回收全部结论";
}
function formatConversationTime(value: string) { const date = new Date(value); return Number.isNaN(date.getTime()) ? "" : date.toLocaleString("zh-CN", { hour: "2-digit", minute: "2-digit", month: "numeric", day: "numeric" }); }
watch(() => props.historyTurns, (turns) => {
    if (!Array.isArray(turns)) return;
    for (const turn of turns) {
        // 运行中快照也会进入历史列表，等正文落盘后再接管实时打字进度。
        if (turn.status !== "succeeded" || !turn.summary) continue;
        const historyId = `history-completion-${turn.id}`;
        if (typewriterDoneIds.has(historyId) || typewriterAnimFrames.has(historyId) || typewriterTexts[historyId] !== undefined) {
            continue;
        }
        const liveActive = turn.id === props.liveRunId
            && !typewriterDoneIds.has("live-completion")
            && !typewriterSkippedIds.has("live-completion")
            && typewriterTexts["live-completion"] !== undefined;
        const liveShown = liveActive ? typewriterTexts["live-completion"] : "";
        const turnSummary = turn.summary || "";
        if (liveActive && liveShown.length > 0 && liveShown.length < turnSummary.length && turnSummary.startsWith(liveShown)) {
            const liveFrame = typewriterAnimFrames.get("live-completion");
            if (liveFrame !== undefined) {
                cancelAnimationFrame(liveFrame);
                typewriterAnimFrames.delete("live-completion");
            }
            typewriterLastTime.delete("live-completion");
            typewriterCarry.delete("live-completion");
            typewriterDoneIds.add("live-completion");
            typewriterTexts[historyId] = liveShown;
            typewriterTargets.set(historyId, turnSummary);
            activeTypewriterId.value = historyId;
            updateSmoothStream(historyId, turnSummary);
        } else {
            typewriterDoneIds.add(historyId);
        }
    }
}, { immediate: true, flush: "sync" });
watch([
    () => props.steps.length, () => props.steps.at(-1)?.id, () => props.steps.at(-1)?.status,
    () => timelineEntries.value.length, () => timelineEntries.value.at(-1)?.id,
    () => props.completionMessage, () => props.historyTurns.length, showLiveTimeline,
    // WebKit can clamp scrollTop while the typewriter replaces Markdown nodes.
    // Pin in the same patch, before that scroll can disable follow ahead of ResizeObserver.
    () => typewriterTexts["live-completion"],
    () => activeTypewriterId.value ? typewriterTexts[activeTypewriterId.value] : undefined,
], () => {
    // Pin after the patch, before a scroll event from a temporarily shorter
    // timeline can be mistaken for the reader leaving the bottom.
    if (runningPlanId.value) pinPlanToLatest(runningPlanId.value);
    pinToLatest();
}, { flush: "post" });
watch(reviewLocationKey, () => { if (props.isRunning && followLiveTail.value) followLatest(); }, { flush: "post" });
watch(() => props.isRunning, (running, wasRunning) => {
    if (running && !wasRunning) {
        for (const id of ['live-completion']) {
            const frame = typewriterAnimFrames.get(id);
            if (frame !== undefined) {
                cancelAnimationFrame(frame);
                typewriterAnimFrames.delete(id);
            }
            typewriterDoneIds.delete(id);
            typewriterSkippedIds.delete(id);
            delete typewriterTexts[id];
            typewriterTargets.delete(id);
            typewriterLastTime.delete(id);
            typewriterCarry.delete(id);
            if (activeTypewriterId.value === id) activeTypewriterId.value = null;
        }
        // Live plan IDs can be reused in the next turn.
        for (const id of Object.keys(planFollowTailState)) delete planFollowTailState[id];
        navigationLeavingBottom = false;
        followLiveTail.value = true;
        if (runningPlanId.value) pinPlanToLatest(runningPlanId.value);
        pinToLatest();
    }
    if (!running && wasRunning) followLatest();
}, { flush: "post" });

// 仅在新节点挂载时入场。跳过首次渲染、历史回放和连续到达的执行步骤。
let streamReady = false;
let lastStepEntrance = -Infinity;
onMounted(() => { streamReady = true; });
const vLiveEntry = {
    mounted(el: HTMLElement, { value: id }: { value: string }) {
        if (!streamReady || !props.viewActive || !id.startsWith("live-")) return;
        const reply = id === "live-completion";
        const thought = id === "live-active-thought";
        const step = id.startsWith("live-plan-");
        if ((step && !props.isRunning) || document.documentElement.dataset.appearance !== "v3"
            || !el.animate || window.matchMedia("(prefers-reduced-motion: reduce)").matches) return;
        if (step) {
            const now = performance.now();
            if (now - lastStepEntrance < 200) return;
            lastStepEntrance = now;
        }
        el.animate([
            {
                opacity: 0,
                transform: reply
                    ? "translateY(8px)"
                    : step || thought
                        ? "translateY(6px)"
                        : "translateY(10px) scale(0.985)",
            },
            { opacity: 1, transform: "none" },
        ], {
            duration: reply ? 220 : step || thought ? 180 : 200,
            easing: "cubic-bezier(.2, .8, .2, 1)",
        });
    },
};
</script>
<style scoped src="./agent-chat-stream.css"></style>

