<template>
    <footer class="manus-composer-wrap">
        <div
            class="manus-composer"
            :data-session-composer="sessionId"
            :class="{ waiting: isWaitingForHuman, 'is-dragging': isDraggingOver }"
            @click="handleComposerClick"
            @dragover.prevent="isDraggingOver = true"
            @dragleave.prevent="isDraggingOver = false"
            @drop.prevent="handleFileDrop"
        >
            <!-- 🌟 顶部槽位：文件改动预览栏 (Progress Deck) -->
            <slot name="deck" />
            <ConversationChips :items="conversationRefs" removable
                @open="emit('inspect-conversation', $event)" @remove="removeConversation" />

            <!-- 📎 附件缩略图与文件卡片预览托盘 (Attachment Tray) -->
            <div v-if="attachments.length > 0" class="composer-attachments-tray">
                <AttachmentCard
                    v-for="(item, idx) in attachments"
                    :key="idx"
                    :attachment="item"
                    :session-id="sessionId"
                    :removable="true"
                    @preview-image="openImagePreview"
                    @preview-doc="openDocPreview"
                    @unpack="unpackSnippet"
                    @remove="removeAttachment(idx)"
                />
            </div>

            <!-- ⏳ 排队队列提示栏 (Queued Goals Tray) -->
            <div v-if="queuedGoals && queuedGoals.length > 0" class="composer-queue-tray">
                <span class="queue-icon">⏳</span>
                <span class="queue-label">待执行队列 ({{ queuedGoals.length }})：</span>
                <div class="queue-items-scroll">
                    <div v-for="(q, idx) in queuedGoals" :key="q.id" class="queue-pill">
                        <span class="q-idx">#{{ idx + 1 }}</span>
                        <span class="q-text" :title="q.text">{{ q.text }}</span>
                        <button type="button" class="q-del-btn" @click.stop="$emit('cancel-queue', idx)" title="取消此排队任务">✕</button>
                    </div>
                </div>
            </div>

            <div v-if="taskStartMode === 'resume'" class="composer-mode-guide-banner">
                <div class="mode-guide-text">
                    <span class="mode-guide-title">原任务已记录的流程（只读）</span>
                    <span class="mode-guide-desc">{{ workflowSnapshotText }}</span>
                </div>
            </div>

            <!-- 💡 模式切换放行机制温和引导提示 -->
            <transition name="mode-guide-fade">
                <div v-if="activeModeGuide" class="composer-mode-guide-banner" :class="`is-${activeModeGuide.mode}`">
                    <div class="mode-guide-left">
                        <span class="mode-guide-icon">{{ activeModeGuide.mode === 'cross_review' ? '🔍' : '🛡️' }}</span>
                        <div class="mode-guide-text">
                            <span class="mode-guide-title">{{ activeModeGuide.title }}</span>
                            <span class="mode-guide-desc">{{ activeModeGuide.mechanism }}</span>
                        </div>
                    </div>
                    <button type="button" class="mode-guide-close-btn" @click.stop="dismissModeGuide" title="关闭提示">✕</button>
                </div>
            </transition>

            <!-- 拖拽高亮提示 -->
            <div v-if="isDraggingOver" class="drag-drop-overlay">
                <div class="drag-drop-content">
                    <span class="drag-icon">📥</span>
                    <strong>松开鼠标附加文件到会话</strong>
                    <small>支持图片缩略预览、Excel、PDF、Word 与代码</small>
                </div>
            </div>

            <div class="composer-input-surface">
                <textarea
                    ref="textareaRef"
                    :value="draft"
                    :disabled="isSending"
                    :placeholder="placeholderText"
                    rows="1"
                    @input="handleInput"
                    @paste="handlePaste"
                    @keydown.enter="handleComposerEnter"
                />
                <div class="composer-bottom-row">
                    <div class="composer-tools">
                        <button
                            type="button"
                            class="composer-tool-btn attach-btn"
                            title="上传/附加数据文件 (图片、Excel、Word、PDF、代码...)"
                            :disabled="isRunning || stopRequested"
                            @click="promptAttachFiles"
                        >
                            <svg viewBox="0 0 24 24"><path d="M12 5v14M5 12h14"/></svg>
                        </button>
                        <button type="button" class="composer-tool-btn conversation-picker" aria-label="引用对话"
                            title="查看并引用其他对话，也可从左栏拖入" @click.stop="emit('inspect-conversation')">
                            <svg viewBox="0 0 24 24" aria-hidden="true"><path d="M20 14a3 3 0 0 1-3 3H9l-5 4V6a3 3 0 0 1 3-3h10a3 3 0 0 1 3 3zM8 8h8M8 12h5"/></svg>
                        </button>

                        <!-- 模型路由与工位装配浮层卡片 -->
                        <div class="model-picker-wrap" ref="modelPickerRef">
                            <button
                                class="model-chip"
                                type="button"
                                :class="{ active: modelMenuOpen }"
                                :title="modelChipTooltip"
                                :disabled="isRunning || stopRequested"
                                @click="toggleModelMenu"
                            >
                                <span class="model-name-text">{{ currentModelName }}</span>
                                <span v-if="workflowLocked" class="chip-gate-badge custom" title="续跑时按原任务流程执行">原任务流程</span>
                                <span v-else-if="isStageReviewerDisabled" class="chip-gate-badge disabled" title="中途阶段审查关闭；方案审查和终审分别按配置执行">阶段审查关</span>
                                <span v-else class="chip-gate-badge custom" :title="modelChipTooltip">{{ stageReviewerBadgeText }}</span>
                                <svg viewBox="0 0 24 24" class="chevron-icon"><path d="m7 14 5-5 5 5"/></svg>
                            </button>

                        <Teleport to="body">
                            <div
                                v-if="modelMenuOpen"
                                class="model-routing-popover is-teleported"
                                :class="`placement-${popoverPlacement}`"
                                :style="popoverFixedStyle"
                                @click.stop
                            >
                                <div class="popover-header">
                                    <div class="header-left">
                                        <div class="popover-title">🤖 模型与分工</div>
                                        <div class="popover-sub">选择规划、执行与其他分工使用的模型</div>
                                    </div>
                                    <div class="header-actions">
                                        <button
                                            type="button"
                                            class="sync-all-btn"
                                            :title="`将执行与视觉模型一键设为当前规划模型 (${currentModelName})`"
                                            @click="syncAllToPro"
                                        >
                                            一键同款
                                        </button>
                                        <button
                                            type="button"
                                            class="close-popover-btn"
                                            title="关闭 (Esc)"
                                            @click="modelMenuOpen = false"
                                        >
                                            <svg viewBox="0 0 24 24"><path d="M18 6 6 18M6 6l12 12"/></svg>
                                        </button>
                                    </div>
                                </div>

                                <!-- 🌟 顶部工具条：独立 4 工位 Tab + 横排分流模式开关 -->
                                <div class="routing-top-toolbar">
                                    <div class="routing-tabs-nav station-tabs-nav">
                                        <button
                                            type="button"
                                            class="routing-tab-btn"
                                            :class="{ active: activeRoutingTab === 'brain' }"
                                            @click="activeRoutingTab = 'brain'"
                                        >
                                            <span class="tab-btn-icon">🧠</span>
                                            <span class="tab-btn-text">模型</span>
                                        </button>
                                        <button
                                            type="button"
                                            class="routing-tab-btn"
                                            :class="{ active: activeRoutingTab === 'writer' }"
                                            @click="activeRoutingTab = 'writer'"
                                        >
                                            <span class="tab-btn-icon">✍️</span>
                                            <span class="tab-btn-text">写入</span>
                                            <span v-if="writerRoleCards.length > 0" class="tab-count-badge" :class="{ 'is-custom': isWriterCustom }">
                                                {{ writerActiveCardsCount }}/{{ writerRoleCards.length }}
                                            </span>
                                        </button>
                                        <button
                                            type="button"
                                            class="routing-tab-btn"
                                            :class="{ active: activeRoutingTab === 'reviewer' }"
                                            @click="activeRoutingTab = 'reviewer'"
                                        >
                                            <span class="tab-btn-icon">🛡️</span>
                                            <span class="tab-btn-text">审查</span>
                                            <span v-if="isStageReviewerDisabled" class="tab-count-badge disabled">阶段关</span>
                                            <span v-else-if="reviewerRoleCards.length > 0" class="tab-count-badge" :class="{ 'is-custom': isReviewerCustom }">
                                                {{ reviewerActiveCardsCount }}/{{ reviewerRoleCards.length }}
                                            </span>
                                        </button>
                                        <button
                                            type="button"
                                            class="routing-tab-btn"
                                            :class="{ active: activeRoutingTab === 'scout' }"
                                            @click="activeRoutingTab = 'scout'"
                                        >
                                            <span class="tab-btn-icon">🔎</span>
                                            <span class="tab-btn-text">探针</span>
                                            <span v-if="scoutRoleCards.length > 0" class="tab-count-badge" :class="{ 'is-custom': isScoutCustom }">
                                                {{ scoutActiveCardsCount }}/{{ scoutRoleCards.length }}
                                            </span>
                                        </button>
                                    </div>

                                    <!-- 顶部右侧的路由分流模式开关 (横排保证文字绝不竖着折行) -->
                                    <div class="top-mode-switch" title="分流模式：决定每步任务由强模型还是快模型处理">
                                        <span class="mode-switch-label">🎚️ 分流:</span>
                                        <div class="mode-switch-group">
                                            <button
                                                type="button"
                                                class="mode-switch-btn"
                                                :class="{ active: routingMode === 'rules' }"
                                                title="规则分流：首步规划与失败救场走强模型，其余走快模型"
                                                :disabled="isRunning"
                                                @click="setRoutingMode('rules')"
                                            >
                                                规则
                                            </button>
                                            <button
                                                type="button"
                                                class="mode-switch-btn"
                                                :class="{ active: routingMode === 'scored' }"
                                                title="难度打分：按契约/连续失败/观测体量加权评分，≥阈值升维强模型"
                                                :disabled="isRunning"
                                                @click="setRoutingMode('scored')"
                                            >
                                                打分
                                            </button>
                                        </div>
                                    </div>
                                </div>

                                <div class="popover-body">
                                    <!-- Station 1: 🧠 主脑算力基线 (推理规划、极速执行、视觉模型) -->
                                    <div v-if="activeRoutingTab === 'brain'" class="tab-pane-content models-unified-pane">
                                        <p class="model-choice-note">规划和执行都需要选择，可使用同一个已配置模型，无需名称中带 Pro 或 Flash。</p>
                                        <!-- 1. 推理规划模型 (Pro / 模型 1) -->
                                        <div class="route-item pro-tier">
                                            <div class="route-item-head">
                                                <div class="head-left">
                                                    <span class="route-badge pro">🧠 规划模型（必选）</span>
                                                    <small>负责制定方案与复杂推理</small>
                                                </div>
                                                <div class="effort-segmented-wrap" title="思考档位切换">
                                                    <span class="effort-label">思考:</span>
                                                    <div class="effort-slider-group">
                                                        <button
                                                            v-for="eff in reasoningEffortOptions"
                                                            :key="eff.value"
                                                            type="button"
                                                            class="effort-step-btn"
                                                            :class="{ active: (modelRouting.pro_reasoning_effort || 'auto') === eff.value }"
                                                            :title="eff.tooltip"
                                                            :disabled="isRunning"
                                                            @click="setReasoningEffort('pro', eff.value)"
                                                        >
                                                            {{ eff.label }}
                                                        </button>
                                                    </div>
                                                </div>
                                            </div>
                                            <div class="route-controls">
                                                <ModelSelectDropdown
                                                    :model-value="modelRouting.pro"
                                                    :models="allModels"
                                                    :auto-fetch="false"
                                                    :disabled="isRunning"
                                                    placeholder="请选择用于规划的模型"
                                                    clear-option-label="清除模型选择"
                                                    @open="emit('refresh-models')"
                                                    @update:model-value="updateRouteValue('pro', $event)"
                                                    size="md"
                                                />
                                            </div>
                                        </div>

                                        <!-- 2. 极速执行模型 (Flash / 模型 2) -->
                                        <div class="route-item flash-tier">
                                            <div class="route-item-head">
                                                <div class="head-left">
                                                    <span class="route-badge flash">⚡ 执行模型（必选）</span>
                                                    <small>高频工具调用与快速推进</small>
                                                </div>
                                                <div class="effort-segmented-wrap" title="思考档位切换">
                                                    <span class="effort-label">思考:</span>
                                                    <div class="effort-slider-group">
                                                        <button
                                                            v-for="eff in reasoningEffortOptions"
                                                            :key="eff.value"
                                                            type="button"
                                                            class="effort-step-btn"
                                                            :class="{ active: (modelRouting.flash_reasoning_effort || 'auto') === eff.value }"
                                                            :title="eff.tooltip"
                                                            :disabled="isRunning"
                                                            @click="setReasoningEffort('flash', eff.value)"
                                                        >
                                                            {{ eff.label }}
                                                        </button>
                                                    </div>
                                                </div>
                                            </div>
                                            <div class="route-controls">
                                                <ModelSelectDropdown
                                                    :model-value="modelRouting.flash"
                                                    :models="allModels"
                                                    :auto-fetch="false"
                                                    :disabled="isRunning"
                                                    placeholder="请选择用于执行的模型"
                                                    clear-option-label="清除模型选择"
                                                    @open="emit('refresh-models')"
                                                    @update:model-value="updateRouteValue('flash', $event)"
                                                    size="md"
                                                />
                                            </div>
                                        </div>

                                        <!-- 3. 多模态视觉模型 (Vision) -->
                                        <div class="route-item vision-tier">
                                            <div class="route-item-head">
                                                <div class="head-left">
                                                    <span class="route-badge vision">👁️ 视觉模型（可选）</span>
                                                    <small>截图分析与图表识别</small>
                                                </div>
                                                <div class="effort-segmented-wrap" title="思考档位切换">
                                                    <span class="effort-label">思考:</span>
                                                    <div class="effort-slider-group">
                                                        <button
                                                            v-for="eff in reasoningEffortOptions"
                                                            :key="eff.value"
                                                            type="button"
                                                            class="effort-step-btn"
                                                            :class="{ active: (modelRouting.vision_reasoning_effort || 'auto') === eff.value }"
                                                            :title="eff.tooltip"
                                                            :disabled="isRunning"
                                                            @click="setReasoningEffort('vision', eff.value)"
                                                        >
                                                            {{ eff.label }}
                                                        </button>
                                                    </div>
                                                </div>
                                            </div>
                                            <div class="route-controls">
                                                <ModelSelectDropdown
                                                    :model-value="modelRouting.vision"
                                                    :models="allModels"
                                                    :auto-fetch="false"
                                                    :disabled="isRunning"
                                                    placeholder="选择视觉模型..."
                                                    clear-option-label="清除模型选择"
                                                    @open="emit('refresh-models')"
                                                    @update:model-value="updateRouteValue('vision', $event)"
                                                    size="md"
                                                />
                                            </div>
                                        </div>
                                    </div>

                                    <!-- Station 2: ✍️ 改码写入工位 (Writer) -->
                                    <div v-else-if="activeRoutingTab === 'writer'" class="tab-pane-content station-pane">
                                        <div class="squad-section station-section">
                                            <div class="section-head">
                                                <div class="section-title-wrap">
                                                    <div class="section-title-row">
                                                        <span class="section-title">✍️ 改码写入工位 (Writer)</span>
                                                        <span
                                                            class="section-badge-count"
                                                            :class="{ 'is-custom': isWriterCustom }"
                                                        >
                                                            {{ isWriterCustom ? `出战: ${writerActiveCardsCount} / ${writerRoleCards.length}` : `🌟 全员就绪 (${writerRoleCards.length})` }}
                                                        </span>
                                                    </div>
                                                    <span class="section-desc">
                                                        负责编写与修改代码。此处排除角色仅在改码生效，绝不影响审查与探针。
                                                    </span>
                                                </div>
                                                <div class="squad-head-actions">
                                                    <button
                                                        v-if="isWriterCustom"
                                                        type="button"
                                                        class="squad-action-pill-btn reset"
                                                        title="恢复该工种全部专家出战"
                                                        :disabled="isRunning"
                                                        @click="resetSlotToAllActive('writer')"
                                                    >
                                                        <span>🌟 恢复全员</span>
                                                    </button>
                                                    <button
                                                        v-else
                                                        type="button"
                                                        class="squad-action-pill-btn exclude-all"
                                                        title="改码写入排除所有角色，本次任务改码直接使用工位模型"
                                                        :disabled="isRunning"
                                                        @click="hibernateAllCardsForSlot('writer')"
                                                    >
                                                        <span>🚫 全部排除</span>
                                                    </button>
                                                    <button
                                                        type="button"
                                                        class="manage-roles-link-btn"
                                                        title="打开 Agent 专家工坊"
                                                        @click="openRoleManager"
                                                    >
                                                        <span>工坊管理</span>
                                                        <svg viewBox="0 0 24 24" class="link-icon"><path d="m9 18 6-6-6-6"/></svg>
                                                    </button>
                                                </div>
                                            </div>

                                            <!-- 💻 该工位绑定算力 -->
                                            <div class="station-model-bar">
                                                <div class="station-model-label">
                                                    <span class="bar-icon">💻</span>
                                                    <span>写入算力:</span>
                                                </div>
                                                <div class="station-model-picker">
                                                    <button type="button" class="slot-choice-pill"
                                                        :class="{ active: !getSlotChoice('writer') }"
                                                        title="角色卡未绑定模型时，继承父 Agent 本次实际使用的模型"
                                                        :disabled="isRunning" @click="setSlotChoice('writer', '')">继承父模型</button>
                                                    <button
                                                        type="button"
                                                        class="slot-choice-pill"
                                                        :class="{ active: getSlotChoice('writer') === 'pro' }"
                                                        :title="`使用规划模型: ${getModelDisplayName(modelRouting.pro)}`"
                                                        :disabled="isRunning"
                                                        @click="setSlotChoice('writer', 'pro')"
                                                    >
                                                        🧠 规划
                                                    </button>
                                                    <button
                                                        type="button"
                                                        class="slot-choice-pill"
                                                        :class="{ active: getSlotChoice('writer') === 'flash' || !getSlotChoice('writer') }"
                                                        :title="`使用执行模型: ${getModelDisplayName(modelRouting.flash)}`"
                                                        :disabled="isRunning"
                                                        @click="setSlotChoice('writer', 'flash')"
                                                    >
                                                        ⚡ 执行
                                                    </button>
                                                    <ModelSelectDropdown
                                                        class="slot-model-picker"
                                                        :class="{ active: isCustomSpecificModel('writer') }"
                                                        :model-value="isCustomSpecificModel('writer') ? getSlotChoice('writer') : ''"
                                                        :models="allModels"
                                                        :disabled="isRunning"
                                                        placeholder="搜索并指定写入模型…"
                                                        size="sm"
                                                        @update:model-value="onSlotSelectChange('writer', $event)"
                                                    />
                                                    <button v-if="isCustomSpecificModel('writer')" type="button" class="slot-choice-pill"
                                                        :disabled="isRunning" @click="onSlotSelectChange('writer', '')">恢复默认</button>
                                                </div>
                                            </div>

                                            <!-- 写入专家卡片网格 -->
                                            <div v-if="writerRoleCards.length > 0" class="squad-cards-grid">
                                                <div
                                                    v-for="card in writerRoleCards"
                                                    :key="card.id"
                                                    class="squad-member-card"
                                                    :class="{
                                                        'is-active': !isCardHibernatedForSlot(card.name, 'writer'),
                                                        'is-hibernated': isCardHibernatedForSlot(card.name, 'writer'),
                                                    }"
                                                    :title="`${card.label || card.name} (${card.name})\n${card.persona_prompt || card.scope_hints || '通用改码写入角色卡'}\n${card.is_system ? '系统基础卡常驻，不可休眠' : '点击切换改码出战/排除'}`" @click="toggleSessionCardForSlot(card.name, 'writer')"
                                                >
                                                    <div class="member-card-header">
                                                        <div class="member-identity">
                                                            <div
                                                                class="member-checkbox"
                                                                :class="{ checked: !isCardHibernatedForSlot(card.name, 'writer') }"
                                                            >
                                                                <svg v-if="!isCardHibernatedForSlot(card.name, 'writer')" viewBox="0 0 24 24" class="check-icon"><path d="M20 6 9 17l-5-5"/></svg>
                                                            </div>
                                                            <div class="member-name-block">
                                                                <strong class="member-label">{{ card.label || card.name }}{{ card.is_system ? ' · 常驻基础卡' : '' }}</strong>
                                                                <span class="member-slug">{{ card.name }}</span>
                                                            </div>
                                                        </div>
                                                        <button
                                                            type="button"
                                                            class="session-toggle-btn"
                                                            :class="{ active: !isCardHibernatedForSlot(card.name, 'writer'), hibernated: isCardHibernatedForSlot(card.name, 'writer') }"
                                                            :title="card.is_system ? '系统基础卡常驻，不可休眠' : (isCardHibernatedForSlot(card.name, 'writer') ? '点击恢复改码出战' : '点击在写入中排除')"
                                                            :disabled="isRunning || card.is_system"
                                                             @click.stop="toggleSessionCardForSlot(card.name, 'writer')"
                                                        >
                                                            <span class="status-indicator"></span>
                                                            <span>{{ isCardHibernatedForSlot(card.name, 'writer') ? '✕ 排除' : '✓ 出战' }}</span>
                                                        </button>
                                                    </div>

                                                    <div class="member-badges-row">
                                                        <div class="member-model-tag" :title="card.model_id ? `${card.model_locked ? '已锁定' : '角色默认'} · ${getCardModelName(card.model_id)}` : '跟随写入算力'">
                                                            <span class="model-icon">🎯</span>
                                                            <span class="model-text">{{ card.model_id ? (card.model_locked ? '锁定 · ' : '默认 · ') + getCardModelName(card.model_id) : '跟随算力' }}</span>
                                                        </div>
                                                        <span v-if="card.default_test_command" class="scope-fence-badge" :title="`默认测试命令: ${card.default_test_command}`">
                                                            🧪 {{ card.default_test_command }}
                                                        </span>
                                                    </div>
                                                </div>
                                            </div>

                                            <div v-else class="squad-empty-box">
                                                <span class="empty-icon">✍️</span>
                                                <div class="empty-text">
                                                    <strong>暂无改码写入专属角色卡</strong>
                                                    <p>当前改码写入使用基础工位模型。可前往专家工坊创建专精前端组件、后端 API 等专精改码角色。</p>
                                                </div>
                                                <button
                                                    type="button"
                                                    class="load-preset-btn"
                                                    @click="openRoleManager"
                                                >
                                                    👉 前往「Agent 专家工坊」管理角色卡
                                                </button>
                                            </div>
                                        </div>
                                    </div>

                                    <!-- Station 3: 🛡️ 阶段审查工位 (Reviewer) -->
                                    <div v-else-if="activeRoutingTab === 'reviewer'" class="tab-pane-content station-pane">
                                        <StageSettingsFields :model-value="modelRouting.stages" :disabled="workflowLocked" :approval="currentPlanMode === 'plan_approval'" :requires-plan="currentPlanMode === 'cross_review'" :legacy-stage-review-disabled="isStageReviewerDisabled" @stage-change="setFixedStage" />
                                        <p class="section-desc">{{ workflowLocked ? '当前显示的是界面上的新任务设置；续跑使用原任务检查点，不能修改流程。可切换模型，或选择新任务再调整。' : '新任务使用此配置。自动沿用已有策略，关闭不自动重开。' }}</p>
                                        <div class="squad-section gate-section">
                                            <div class="section-head">
                                                <div class="section-title-wrap">
                                                    <span class="section-title">🛡️ 审查人数</span>
                                                    <span class="section-desc">方案、终审和按需发起的阶段审查共用人数选择</span>
                                                </div>
                                                <div
                                                    class="gate-current-status-tag"
                                                    :class="{
                                                        'status-disabled': isStageReviewerDisabled,
                                                        'status-committee': !isStageReviewerDisabled && isCommitteeMode,
                                                        'status-default': !isStageReviewerDisabled && !isCommitteeMode,
                                                    }"
                                                >
                                                    <span v-if="isCommitteeMode">👥 多人审查 · 最多 3 位</span>
                                                    <span v-else>👤 自适应单审 · 1 位</span>
                                                </div>
                                            </div>

                                            <div class="gate-controls-row">
                                                <div class="gate-config-group">
                                                    <span class="gate-group-label">审查人数（方案 / 终审 / 已触发的阶段审查）:</span>
                                                    <div class="gate-mode-pills">
                                                        <button
                                                            type="button"
                                                            class="gate-mode-pill-btn"
                                                            :class="{ active: !isCommitteeMode }"
                                                            title="每次审查使用 1 位，按角色与材料选择；不会自动升级多人"
                                                            :disabled="workflowLocked"
                                                            @click="setConcurrencyMode('adaptive')"
                                                        >
                                                            <span class="btn-icon">👤</span>
                                                            <span>自适应单审（1 位）</span>
                                                        </button>
                                                        <button
                                                            type="button"
                                                            class="gate-mode-pill-btn btn-committee"
                                                            :class="{ active: isCommitteeMode }"
                                                            title="明确选择多人：正式方案审查与终审最多 3 位；不额外触发阶段审查。可用专家不足时披露实际人数。"
                                                            :disabled="workflowLocked"
                                                            @click="setConcurrencyMode('committee')"
                                                        >
                                                            <span class="btn-icon">👥</span>
                                                            <span>多人审查（最多 3 位）</span>
                                                        </button>
                                                    </div>
                                                </div>

                                                <div v-if="isStageReviewerDisabled" class="gate-policy-banner disabled">
                                                    中途阶段审查已关闭；下面的人数选择仍适用于正式方案审查和终审。
                                                </div>
                                                <div v-else-if="modelRouting.stages?.stage_review === true" class="gate-policy-banner adaptive">
                                                    阶段审查已开启。变更提醒会列出近期文件，模型自行选择复核时机。
                                                </div>
                                                <div v-if="isCommitteeMode" class="gate-policy-banner committee">
                                                    <strong>多人审查已选择</strong>：正式方案审查与终审最多 3 位；模型主动发起的阶段审查也可使用多人。
                                                    当前专家库有 {{ activeReviewerCards.length }} 位候选，并非已派发人数；不足 2 位或派发受限时会说明实际人数。同一模型可承担多个独立审查角色，不保证模型不同。
                                                </div>
                                                <div v-else class="gate-policy-banner adaptive">
                                                    <strong>自适应单审已选择</strong>：每次审查挑选 1 位角色，不自动增加人数。
                                                    当前有 {{ activeReviewerCards.length }} 位候选；没有可用角色卡时按基础审查模型处理。
                                                </div>
                                            </div>
                                        </div>

                                        <div class="squad-section station-section">
                                            <div class="section-head">
                                                <div class="section-title-wrap">
                                                    <div class="section-title-row">
                                                        <span class="section-title">👥 审查专家库与算力 (Reviewer)</span>
                                                        <span
                                                            class="section-badge-count"
                                                            :class="{ 'is-custom': isReviewerCustom }"
                                                        >
                                                            {{ isReviewerCustom ? `出战: ${reviewerActiveCardsCount} / ${reviewerRoleCards.length}` : `🌟 全员就绪 (${reviewerRoleCards.length})` }}
                                                        </span>
                                                    </div>
                                                    <span class="section-desc">
                                                        负责阶段交付物验收。独立启用/排除审查角色，绝不影响改码写入与调研探针。
                                                    </span>
                                                </div>
                                                <div class="squad-head-actions">
                                                    <button
                                                        v-if="isReviewerCustom"
                                                        type="button"
                                                        class="squad-action-pill-btn reset"
                                                        title="恢复该工种全部专家出战"
                                                        :disabled="isRunning"
                                                        @click="resetSlotToAllActive('reviewer')"
                                                    >
                                                        <span>🌟 恢复全员</span>
                                                    </button>
                                                    <button
                                                        v-else
                                                        type="button"
                                                        class="squad-action-pill-btn exclude-all"
                                                        title="排除候选角色；无可用角色时按基础审查模型处理"
                                                        :disabled="isRunning"
                                                        @click="hibernateAllCardsForSlot('reviewer')"
                                                    >
                                                        <span>🚫 全部排除</span>
                                                    </button>
                                                    <button
                                                        type="button"
                                                        class="manage-roles-link-btn"
                                                        title="打开 Agent 专家工坊"
                                                        @click="openRoleManager"
                                                    >
                                                        <span>工坊管理</span>
                                                        <svg viewBox="0 0 24 24" class="link-icon"><path d="m9 18 6-6-6-6"/></svg>
                                                    </button>
                                                </div>
                                            </div>

                                            <!-- 💻 该工位绑定算力 -->
                                            <div class="station-model-bar">
                                                <div class="station-model-label">
                                                    <span class="bar-icon">💻</span>
                                                    <span>审查算力:</span>
                                                </div>
                                                <div class="station-model-picker">
                                                    <button
                                                        type="button"
                                                        class="slot-choice-pill heter"
                                                        :class="{ active: !getSlotChoice('reviewer') }"
                                                        title="角色卡未绑定模型时，继承父 Agent 本次实际使用的模型；不是故障备用模型"
                                                        :disabled="isRunning"
                                                        @click="setSlotChoice('reviewer', '')"
                                                    >
                                                        继承父模型
                                                    </button>
                                                    <button
                                                        type="button"
                                                        class="slot-choice-pill"
                                                        :class="{ active: getSlotChoice('reviewer') === 'pro' }"
                                                        :title="`使用规划模型: ${getModelDisplayName(modelRouting.pro)}`"
                                                        :disabled="isRunning"
                                                        @click="setSlotChoice('reviewer', 'pro')"
                                                    >
                                                        🧠 规划
                                                    </button>
                                                    <button
                                                        type="button"
                                                        class="slot-choice-pill"
                                                        :class="{ active: getSlotChoice('reviewer') === 'flash' }"
                                                        :title="`使用执行模型: ${getModelDisplayName(modelRouting.flash)}`"
                                                        :disabled="isRunning"
                                                        @click="setSlotChoice('reviewer', 'flash')"
                                                    >
                                                        ⚡ 执行
                                                    </button>
                                                    <ModelSelectDropdown
                                                        class="slot-model-picker"
                                                        :class="{ active: isCustomSpecificModel('reviewer') }"
                                                        :model-value="isCustomSpecificModel('reviewer') ? getSlotChoice('reviewer') : ''"
                                                        :models="allModels"
                                                        :disabled="isRunning"
                                                        placeholder="搜索并指定审查模型…"
                                                        size="sm"
                                                        @update:model-value="onSlotSelectChange('reviewer', $event)"
                                                    />
                                                    <button v-if="isCustomSpecificModel('reviewer')" type="button" class="slot-choice-pill"
                                                        :disabled="isRunning" @click="onSlotSelectChange('reviewer', '')">恢复默认</button>
                                                </div>
                                            </div>

                                            <div class="station-model-bar" title="仅使用你指定的备用；为空不自动换模型。备用失败后停止并保留进度。">
                                                <span class="station-model-label">审查备用:</span>
                                                <ModelSelectDropdown class="slot-model-picker"
                                                    :model-value="modelRouting.reviewer_backup_model || ''"
                                                    :models="allModels" :disabled="isRunning" size="sm"
                                                    placeholder="不启用备用（默认）"
                                                    @update:model-value="setReviewerBackup($event)" />
                                                <button v-if="modelRouting.reviewer_backup_model" type="button" class="slot-choice-pill"
                                                    :disabled="isRunning" @click="setReviewerBackup('')">关闭备用</button>
                                                <span class="reviewer-backup-hint">未配置或备用失败：停止并保留进度</span>
                                            </div>

                                            <!-- 审查卡片网格 -->
                                            <div v-if="reviewerRoleCards.length > 0" class="squad-cards-grid">
                                                <div
                                                    v-for="card in reviewerRoleCards"
                                                    :key="card.id"
                                                    class="squad-member-card"
                                                    :class="{
                                                        'is-active': !isCardHibernatedForSlot(card.name, 'reviewer'),
                                                        'is-hibernated': isCardHibernatedForSlot(card.name, 'reviewer'),
                                                    }"
                                                    :title="`${card.label || card.name} (${card.name})\n${card.persona_prompt || card.scope_hints || '通用质检验收角色卡'}\n${card.focus_domains ? '材料: ' + card.focus_domains : ''}\n${card.is_system ? '系统基础卡常驻，不可休眠' : '点击切换审查出战/排除'}`" @click="toggleSessionCardForSlot(card.name, 'reviewer')"
                                                >
                                                    <div class="member-card-header">
                                                        <div class="member-identity">
                                                            <div
                                                                class="member-checkbox"
                                                                :class="{ checked: !isCardHibernatedForSlot(card.name, 'reviewer') }"
                                                            >
                                                                <svg v-if="!isCardHibernatedForSlot(card.name, 'reviewer')" viewBox="0 0 24 24" class="check-icon"><path d="M20 6 9 17l-5-5"/></svg>
                                                            </div>
                                                            <div class="member-name-block">
                                                                <strong class="member-label">{{ card.label || card.name }}{{ card.is_system ? ' · 常驻基础卡' : '' }}</strong>
                                                                <span class="member-slug">{{ card.name }}</span>
                                                            </div>
                                                        </div>
                                                        <button
                                                            type="button"
                                                            class="session-toggle-btn"
                                                            :class="{ active: !isCardHibernatedForSlot(card.name, 'reviewer'), hibernated: isCardHibernatedForSlot(card.name, 'reviewer') }"
                                                            :title="card.is_system ? '系统基础卡常驻，不可休眠' : (isCardHibernatedForSlot(card.name, 'reviewer') ? '点击恢复审查出战' : '点击在此工位排除')"
                                                            :disabled="isRunning || card.is_system"
                                                             @click.stop="toggleSessionCardForSlot(card.name, 'reviewer')"
                                                        >
                                                            <span class="status-indicator"></span>
                                                            <span>{{ isCardHibernatedForSlot(card.name, 'reviewer') ? '✕ 排除' : '✓ 出战' }}</span>
                                                        </button>
                                                    </div>

                                                    <div class="member-badges-row">
                                                        <div class="member-model-tag" :title="card.model_id ? `${card.model_locked ? '已锁定' : '角色默认'} · ${getCardModelName(card.model_id)}` : '跟随审查算力'">
                                                            <span class="model-icon">🎯</span>
                                                            <span class="model-text">{{ card.model_id ? (card.model_locked ? '锁定 · ' : '默认 · ') + getCardModelName(card.model_id) : '跟随算力' }}</span>
                                                        </div>
                                                        <span v-if="card.focus_domains && card.focus_domains !== '[]'" class="scope-fence-badge" :title="`预装材料: ${card.focus_domains}`">
                                                            📦 预装材料
                                                        </span>
                                                        <span v-if="card.custom_schema" class="scope-fence-badge" title="定义了自定义契约字段">
                                                            📑 特化契约
                                                        </span>
                                                    </div>
                                                </div>
                                            </div>

                                            <div v-else class="squad-empty-box">
                                                <span class="empty-icon">🛡️</span>
                                                <div class="empty-text">
                                                    <strong>暂无审查验收专属角色卡</strong>
                                                    <p>当前使用基础审查模型；跨家族优选仅在对应配置开启时生效。可前往专家工坊创建前端门禁官、后端架构审查等角色卡。</p>
                                                </div>
                                                <button
                                                    type="button"
                                                    class="load-preset-btn"
                                                    @click="openRoleManager"
                                                >
                                                    👉 前往「Agent 专家工坊」管理角色卡
                                                </button>
                                            </div>
                                        </div>
                                    </div>

                                    <!-- Station 4: 🔎 调研探针工位 (Scout / Worker) -->
                                    <div v-else-if="activeRoutingTab === 'scout'" class="tab-pane-content station-pane">
                                        <div class="squad-section station-section">
                                            <div class="section-head">
                                                <div class="section-title-wrap">
                                                    <div class="section-title-row">
                                                        <span class="section-title">🔎 调研探针工位 (Scout / Worker)</span>
                                                        <span
                                                            class="section-badge-count"
                                                            :class="{ 'is-custom': isScoutCustom }"
                                                        >
                                                            {{ isScoutCustom ? `出战: ${scoutActiveCardsCount} / ${scoutRoleCards.length}` : `🌟 全员就绪 (${scoutRoleCards.length})` }}
                                                        </span>
                                                    </div>
                                                    <span class="section-desc">
                                                        负责跨文件探索、长文本检索与只读探针。独立配置，不影响改码与审查。
                                                    </span>
                                                </div>
                                                <div class="squad-head-actions">
                                                    <button
                                                        v-if="isScoutCustom"
                                                        type="button"
                                                        class="squad-action-pill-btn reset"
                                                        title="恢复该工种全部专家出战"
                                                        :disabled="isRunning"
                                                        @click="resetSlotToAllActive('worker')"
                                                    >
                                                        <span>🌟 恢复全员</span>
                                                    </button>
                                                    <button
                                                        v-else
                                                        type="button"
                                                        class="squad-action-pill-btn exclude-all"
                                                        title="探针排除所有角色，本次任务探针直接使用工位模型"
                                                        :disabled="isRunning"
                                                        @click="hibernateAllCardsForSlot('worker')"
                                                    >
                                                        <span>🚫 全部排除</span>
                                                    </button>
                                                    <button
                                                        type="button"
                                                        class="manage-roles-link-btn"
                                                        title="打开 Agent 专家工坊"
                                                        @click="openRoleManager"
                                                    >
                                                        <span>工坊管理</span>
                                                        <svg viewBox="0 0 24 24" class="link-icon"><path d="m9 18 6-6-6-6"/></svg>
                                                    </button>
                                                </div>
                                            </div>

                                            <!-- 💻 该工位绑定算力 -->
                                            <div class="station-model-bar">
                                                <div class="station-model-label">
                                                    <span class="bar-icon">💻</span>
                                                    <span>探针算力:</span>
                                                </div>
                                                <div class="station-model-picker">
                                                    <button type="button" class="slot-choice-pill"
                                                        :class="{ active: !getSlotChoice('scout') }"
                                                        title="角色卡未绑定模型时，继承父 Agent 本次实际使用的模型"
                                                        :disabled="isRunning" @click="setSlotChoice('scout', '')">继承父模型</button>
                                                    <button
                                                        type="button"
                                                        class="slot-choice-pill"
                                                        :class="{ active: getSlotChoice('scout') === 'pro' }"
                                                        :title="`使用规划模型: ${getModelDisplayName(modelRouting.pro)}`"
                                                        :disabled="isRunning"
                                                        @click="setSlotChoice('scout', 'pro')"
                                                    >
                                                        🧠 规划
                                                    </button>
                                                    <button
                                                        type="button"
                                                        class="slot-choice-pill"
                                                        :class="{ active: getSlotChoice('scout') === 'flash' }"
                                                        :title="`使用执行模型: ${getModelDisplayName(modelRouting.flash)}`"
                                                        :disabled="isRunning"
                                                        @click="setSlotChoice('scout', 'flash')"
                                                    >
                                                        ⚡ 执行
                                                    </button>
                                                    <ModelSelectDropdown
                                                        class="slot-model-picker"
                                                        :class="{ active: isCustomSpecificModel('scout') }"
                                                        :model-value="isCustomSpecificModel('scout') ? getSlotChoice('scout') : ''"
                                                        :models="allModels"
                                                        :disabled="isRunning"
                                                        placeholder="搜索并指定探针模型…"
                                                        size="sm"
                                                        @update:model-value="onSlotSelectChange('scout', $event)"
                                                    />
                                                    <button v-if="isCustomSpecificModel('scout')" type="button" class="slot-choice-pill"
                                                        :disabled="isRunning" @click="onSlotSelectChange('scout', '')">恢复默认</button>
                                                </div>
                                            </div>

                                            <!-- 探针卡片网格 -->
                                            <div v-if="scoutRoleCards.length > 0" class="squad-cards-grid">
                                                <div
                                                    v-for="card in scoutRoleCards"
                                                    :key="card.id"
                                                    class="squad-member-card"
                                                    :class="{
                                                        'is-active': !isCardHibernatedForSlot(card.name, 'worker'),
                                                        'is-hibernated': isCardHibernatedForSlot(card.name, 'worker'),
                                                    }"
                                                    :title="`${card.label || card.name} (${card.name})\n${card.persona_prompt || card.scope_hints || '通用调研探针角色卡'}\n${card.is_system ? '系统基础卡常驻，不可休眠' : '点击切换探针出战/排除'}`" @click="toggleSessionCardForSlot(card.name, 'worker')"
                                                >
                                                    <div class="member-card-header">
                                                        <div class="member-identity">
                                                            <div
                                                                class="member-checkbox"
                                                                :class="{ checked: !isCardHibernatedForSlot(card.name, 'worker') }"
                                                            >
                                                                <svg v-if="!isCardHibernatedForSlot(card.name, 'worker')" viewBox="0 0 24 24" class="check-icon"><path d="M20 6 9 17l-5-5"/></svg>
                                                            </div>
                                                            <div class="member-name-block">
                                                                <strong class="member-label">{{ card.label || card.name }}{{ card.is_system ? ' · 常驻基础卡' : '' }}</strong>
                                                                <span class="member-slug">{{ card.name }}</span>
                                                            </div>
                                                        </div>
                                                        <button
                                                            type="button"
                                                            class="session-toggle-btn"
                                                            :class="{ active: !isCardHibernatedForSlot(card.name, 'worker'), hibernated: isCardHibernatedForSlot(card.name, 'worker') }"
                                                            :title="card.is_system ? '系统基础卡常驻，不可休眠' : (isCardHibernatedForSlot(card.name, 'worker') ? '点击恢复探针出战' : '点击在此工位排除')"
                                                            :disabled="isRunning || card.is_system"
                                                             @click.stop="toggleSessionCardForSlot(card.name, 'worker')"
                                                        >
                                                            <span class="status-indicator"></span>
                                                            <span>{{ isCardHibernatedForSlot(card.name, 'worker') ? '✕ 排除' : '✓ 出战' }}</span>
                                                        </button>
                                                    </div>

                                                    <div class="member-badges-row">
                                                        <div class="member-model-tag" :title="card.model_id ? `${card.model_locked ? '已锁定' : '角色默认'} · ${getCardModelName(card.model_id)}` : '跟随探针算力'">
                                                            <span class="model-icon">🎯</span>
                                                            <span class="model-text">{{ card.model_id ? (card.model_locked ? '锁定 · ' : '默认 · ') + getCardModelName(card.model_id) : '跟随算力' }}</span>
                                                        </div>
                                                    </div>
                                                </div>
                                            </div>

                                            <div v-else class="squad-empty-box">
                                                <span class="empty-icon">🔎</span>
                                                <div class="empty-text">
                                                    <strong>暂无调研探针专属角色卡</strong>
                                                    <p>当前调研探针使用基础工位模型。可前往专家工坊创建文档查阅、网络抓取、安全侦察等探针角色。</p>
                                                </div>
                                                <button
                                                    type="button"
                                                    class="load-preset-btn"
                                                    @click="openRoleManager"
                                                >
                                                    👉 前往「Agent 专家工坊」管理角色卡
                                                </button>
                                            </div>
                                        </div>
                                    </div>
                                </div>
                            </div>
                        </Teleport>
                    </div>
                    
                    <!-- 状态卡只调整随请求携带的任务信息，历史归档由宿主统一处理。 -->
                    <div class="state-card-picker" ref="cardPickerRef">
                        <button
                            class="state-card-chip"
                            type="button"
                            :class="{ active: cardMenuOpen }"
                            :disabled="isRunning"
                            :title="`状态卡 · ${currentCardLevel.label}，${currentCardLevel.description}`"
                            :aria-label="`状态卡 · ${currentCardLevel.label}`"
                            :aria-expanded="cardMenuOpen"
                            @click="toggleCardMenu"
                        >
                            <span>状态卡<span class="state-card-level"> · {{ currentCardLevel.label }}</span></span>
                            <svg viewBox="0 0 24 24" class="chevron-icon"><path d="m7 14 5-5 5 5"/></svg>
                        </button>

                        <Teleport to="body">
                            <div
                                v-if="cardMenuOpen"
                                class="state-card-dropdown-menu is-teleported"
                                :class="`placement-${cardPlacement}`"
                                :style="cardFixedStyle"
                                @click.stop
                            >
                                <div class="state-card-menu-header">状态卡携带量</div>
                                <button
                                    v-for="opt in cardLevels"
                                    :key="opt.id"
                                    type="button"
                                    class="state-card-menu-item"
                                    :class="{ selected: opt.id === currentCardLevel.id }"
                                    @click="selectCardLevel(opt.id)"
                                >
                                    <div class="opt-text">
                                        <div class="opt-title">
                                            <strong>{{ opt.label }}</strong>
                                        </div>
                                        <small class="opt-sub">{{ opt.description }}</small>
                                    </div>
                                    <svg v-if="opt.id === currentCardLevel.id" class="check-icon" viewBox="0 0 24 24"><path d="M20 6 9 17l-5-5"/></svg>
                                </button>
                            </div>
                        </Teleport>
                    </div>

                    <!-- ⌨️ 快捷键提示小问号 -->
                    <div class="composer-shortcut-hint-wrap">
                        <button
                            type="button"
                            class="composer-tool-btn shortcut-hint-btn"
                            title="键盘快捷键与发送模式说明"
                            @mouseenter="showShortcutTooltip = true"
                            @mouseleave="showShortcutTooltip = false"
                            @click="showShortcutTooltip = !showShortcutTooltip"
                        >
                            <svg viewBox="0 0 24 24" class="hint-q-icon"><circle cx="12" cy="12" r="9"/><path d="M9.09 9a3 3 0 0 1 5.83 1c0 2-3 3-3 3M12 17h.01"/></svg>
                        </button>
                        <div v-if="showShortcutTooltip" class="shortcut-popover-card">
                            <div class="shortcut-popover-title">⌨️ 发送与控制快捷键</div>
                            <div class="shortcut-row">
                                <div class="shortcut-keys"><kbd>↵</kbd></div>
                                <div class="shortcut-desc">运行中默认补充消息，下一步一起处理</div>
                            </div>
                            <div class="shortcut-row">
                                <div class="shortcut-keys"><kbd>Ctrl</kbd> + <kbd>↵</kbd></div>
                                <div class="shortcut-desc"><strong class="text-red">⚡ 立即打断</strong>：中断前序，立即切换新任务</div>
                            </div>
                            <div class="shortcut-row">
                                <div class="shortcut-keys"><kbd>Alt</kbd> + <kbd>↵</kbd></div>
                                <div class="shortcut-desc"><strong class="text-amber">⏳ 排队执行</strong>：当前完成后自动无缝执行</div>
                            </div>
                            <div class="shortcut-row">
                                <div class="shortcut-keys"><kbd>Shift</kbd> + <kbd>↵</kbd></div>
                                <div class="shortcut-desc">在输入框中换行</div>
                            </div>
                        </div>
                    </div>
                </div>
                <div class="composer-actions">
                    <!-- 🚀 全自动 vs 🔍 交叉审查 vs 🛡️ 方案审批 门禁模式下拉选择 -->
                    <div class="plan-mode-picker" ref="planPickerRef">
                        <button
                            type="button"
                            class="composer-tool-btn plan-mode-toggle-btn"
                            :class="{
                                'is-plan-first': currentPlanMode === 'plan_approval',
                                'is-cross-review': currentPlanMode === 'cross_review',
                                active: planMenuOpen,
                            }"
                            :title="workflowLocked ? '原任务流程已固定；选择新任务后可调整' : planModeTooltip"
                            :disabled="workflowLocked"
                            @click="togglePlanMenu"
                        >
                            <svg viewBox="0 0 24 24" class="plan-mode-svg"><path d="M12 3 5 6v5c0 4.5 3 8.2 7 10 4-1.8 7-5.5 7-10V6l-7-3z"/></svg>
                            <span class="plan-mode-label">{{ workflowLocked ? '原任务流程' : planModeLabel }}</span>
                            <svg viewBox="0 0 24 24" class="chevron-icon"><path d="m7 14 5-5 5 5"/></svg>
                        </button>

                        <Teleport to="body">
                            <div
                                v-if="planMenuOpen"
                                class="plan-dropdown-menu is-teleported"
                                :class="`placement-${planPlacement}`"
                                :style="planFixedStyle"
                                @click.stop
                            >
                                <div class="plan-menu-header">执行与方案审批门禁</div>
                                <button
                                    v-for="opt in planModes"
                                    :key="opt.id"
                                    type="button"
                                    class="plan-menu-item"
                                    :class="[
                                        `mode-${opt.id}`,
                                        { selected: opt.id === currentPlanMode },
                                    ]"
                                    @click="selectPlanMode(opt.id)"
                                >
                                    <span class="opt-icon">{{ opt.icon }}</span>
                                    <div class="opt-text">
                                        <div class="opt-title">
                                            <strong>{{ opt.label }}</strong>
                                            <span class="opt-tag" :class="`tag-${opt.id}`">{{ opt.tag }}</span>
                                        </div>
                                        <small class="opt-sub">{{ opt.description }}</small>
                                    </div>
                                    <svg v-if="opt.id === currentPlanMode" class="check-icon" viewBox="0 0 24 24"><path d="M20 6 9 17l-5-5"/></svg>
                                </button>
                            </div>
                        </Teleport>
                    </div>


                    <!-- 上下文水位圆环：最近一次调用 prompt 占窗口比（悬浮看分桶明细，静默态回显上次值） -->
                    <div
                        v-if="ringPercent !== null"
                        class="context-ring"
                        :class="contextLevelClass"
                        @mouseenter="contextDetailOpen = true"
                        @mouseleave="contextDetailOpen = false"
                    >
                        <svg viewBox="0 0 36 36" class="context-ring-svg">
                            <circle class="ring-track" cx="18" cy="18" r="15.9155" />
                            <circle
                                class="ring-fill"
                                cx="18" cy="18" r="15.9155"
                                :stroke-dasharray="`${Math.min(100, ringPercent)} 100`"
                            />
                        </svg>
                        <span class="ring-pct">{{ Math.round(ringPercent) }}%</span>
                        <div v-if="contextDetailOpen" class="context-detail-pop">
                            <div class="cd-title">上下文构成 · {{ formatTokens(ringTokens) }} tok</div>
                            <div v-for="row in ringBreakdown" :key="row.name" class="cd-row">
                                <span class="cd-name">{{ row.name }}</span>
                                <span class="cd-bar-wrap"><span class="cd-bar" :style="{ width: row.pct + '%' }"></span></span>
                                <span class="cd-val">{{ row.pct }}%</span>
                            </div>
                            <div v-if="ringBreakdown.length === 0" class="cd-empty">暂无分段数据（下一次调用后产生）</div>
                        </div>
                    </div>
                    <button v-if="isRunning || stopRequested" class="stop-control" type="button" :disabled="stopRequested" @click="$emit('stop')">{{ stopRequested ? '停止中' : '停止' }}</button>
                    
                    <!-- 任务意图是结构化选择，不通过“继续”等自然语言猜测。 -->
                    <div v-if="taskStartMode" class="resume-actions">
                        <button
                            type="button"
                            class="mode-switch-pill"
                            :title="stoppedTaskMode === 'resume' ? '保留原目标、方案和审查状态；点击改为新任务' : '开始新任务，重新分流；点击改为继续原任务'"
                            @click.stop="stoppedTaskMode = stoppedTaskMode === 'resume' ? 'new' : 'resume'"
                        >
                            {{ stoppedTaskMode === 'resume' ? '↪ 继续原任务' : '＋ 新任务' }}
                        </button>
                        <div v-if="canDisableSavedStageReview" ref="resumeReviewMenuRef" class="resume-review-picker">
                            <button
                                type="button"
                                class="resume-review-button resume-review-trigger"
                                title="续跑审查选项"
                                aria-label="续跑审查选项"
                                :aria-expanded="resumeReviewMenuOpen"
                                :disabled="savingReviewChange"
                                @click.stop="resumeReviewMenuOpen = !resumeReviewMenuOpen"
                            >
                                <span aria-hidden="true">···</span>
                            </button>
                            <div v-if="resumeReviewMenuOpen" class="plan-dropdown-menu resume-review-menu" @click.stop>
                                <button
                                    type="button"
                                    class="plan-menu-item"
                                    :disabled="savingReviewChange"
                                    @click="resumeReviewMenuOpen = false; emit('disable-saved-stage-review')"
                                >
                                    关闭本任务阶段审查
                                </button>
                            </div>
                        </div>
                        <button
                            v-if="taskStartMode === 'resume' && !stopRequested && taskWorkflowSnapshot?.can_take_over_final_review"
                            type="button"
                            class="resume-review-button resume-review-takeover"
                            :disabled="savingReviewChange"
                            title="AI 终审未取得结论"
                            @click.stop="emit('take-over-saved-final-review')"
                        >
                            转人工验收
                        </button>
                    </div>

                    <div v-if="isRunning && !isWaitingForHuman" ref="sendModePicker" class="resume-review-picker">
                        <button type="button" class="mode-switch-pill"
                            :class="{ 'is-queue': submitMode === 'queue', 'is-message': submitMode === 'message' }"
                            :data-submit-mode="submitMode" :aria-expanded="sendMenuOpen" :title="submitHint"
                            :aria-label="'运行中发送方式，当前' + sendModes[submitMode].label"
                            @click.stop="sendMenuOpen = !sendMenuOpen">
                            {{ sendModes[submitMode].label }}
                            <svg width="10" height="10" viewBox="0 0 12 12" fill="none" stroke="currentColor" aria-hidden="true">
                                <path d="m2 8 4-4 4 4" stroke-linecap="round" stroke-linejoin="round" stroke-width="1.4"/>
                            </svg>
                        </button>
                        <div v-if="sendMenuOpen" class="plan-dropdown-menu resume-review-menu send-mode-menu"
                            role="group" aria-label="运行中发送方式" @click.stop>
                            <button v-for="(item, mode) in sendModes" :key="mode" type="button"
                                class="plan-menu-item" :class="{ selected: submitMode === mode }"
                                :aria-pressed="submitMode === mode" :data-send-mode="mode"
                                :disabled="mode === 'message' && hasPhysicalAttachment"
                                @click="selectSendMode(mode)">
                                <span>{{ item.label }}</span>
                                <small>{{ mode === 'message' && hasPhysicalAttachment ? '文件需随新任务载入' : item.hint }}</small>
                            </button>
                        </div>
                    </div>

                    <button
                        v-if="isRunning && isWaitingForHuman"
                        type="button"
                        class="mode-switch-pill"
                        :disabled="!canSubmit || isSending || Boolean(modelSetupHint)"
                        title="结束当前任务，把输入作为新任务发送并重新评估流程"
                        @click.stop="submit('new')"
                    >
                        停止后另起任务
                    </button>

                    <button
                        class="submit-control"
                        :class="{
                            'is-queue-submit': isRunning && !isWaitingForHuman && submitMode === 'queue',
                            'is-interrupt-submit': isRunning && !isWaitingForHuman && submitMode === 'interrupt'
                        }"
                        type="button"
                        :disabled="!canSubmit || isSending"
                        :title="stopRequested ? '正在停止，请等待当前任务结束' : !isRunning && modelSetupHint ? modelSetupHint : isRunning ? (isWaitingForHuman ? '回答当前请求' : submitHint) : (taskStartMode === 'resume' ? '继续原任务，保留审查状态' : '开始新任务')"
                        @click="submit"
                    >
                        <svg viewBox="0 0 24 24"><path d="m7 12 5-5 5 5M12 7v10"/></svg>
                    </button>
                </div>
                </div>
            </div>
        </div>

        <div v-if="!isRunning && modelSetupHint" class="model-setup-hint" role="status">
            {{ modelSetupHint }}
        </div>

        <!-- 📎 全局全屏附件预览弹窗 (Teleport 到 body，杜绝容器 backdrop-filter 遮挡) -->
        <AttachmentPreviewModal
            :image-modal="previewImageModal"
            :doc-modal="previewDocModal"
            @close-image="previewImageModal = null"
            @close-doc="previewDocModal = null"
            @unpack-doc="unpackSnippet"
            @update-doc="updateSnippet"
        />
    </footer>
</template>

<script setup lang="ts">
import StageSettingsFields from "./StageSettingsFields.vue";
import { stageReviewerIsDisabled, withFixedStageChange } from "./stageSettings";
import { formatFileSize, formatTokens } from "./formatUtils";
import { computed, nextTick, onBeforeUnmount, onMounted, ref, watch } from "vue";
import { invoke } from "@tauri-apps/api/core";
import { open as openDialog } from "@tauri-apps/plugin-dialog";
import ModelSelectDropdown from "../common/ModelSelectDropdown.vue";
import AttachmentCard from "./AttachmentCard.vue";
import ConversationChips from "./ConversationChips.vue";
import { conversationPointer, withConversationReferences, type ConversationReference } from "./conversationReferences";
import AttachmentPreviewModal from "./AttachmentPreviewModal.vue";
import {
    DEFAULT_STATE_CARD_LEVEL,
    STATE_CARD_LEVELS,
    type AgentHumanForm,
    type AgentModelOption,
    type AgentSessionTelemetry,
    type ModelRouting,
    type PlanExecutionMode,
    type ReasoningEffort,
    type RoleCard,
    type StateCardLevel,
    type StageSettings,
    type TaskWorkflowSnapshot,
} from "./types";

const props = defineProps<{
    draft: string;
    sessionId: string;
    isRunning: boolean;
    messageRunId?: string | null;
    isWaitingForHuman: boolean;
    humanWaitKey?: string | null;
    isSending: boolean;
    stopRequested: boolean;
    canStart: boolean;
    canResumeTask?: boolean;
    taskWorkflowSnapshot?: TaskWorkflowSnapshot | null;
    savingReviewChange?: boolean;
    pauseReason: string;
    humanForm: AgentHumanForm | null;
    allModels: AgentModelOption[];
    modelRouting: ModelRouting;
    telemetry?: AgentSessionTelemetry | null;
    totalTurns?: number;
    currentTurn?: number;
    totalStages?: number;
    totalSteps?: number;
    queuedGoals?: Array<{ id: string; text: string; createdAt: number }>;
    autoPilot?: boolean;
    planMode?: PlanExecutionMode;
    slotBarHeight?: number | string;
}>();
const emit = defineEmits<{
    "update:draft": [value: string];
    "update:model-routing": [routing: ModelRouting];
    "update:autoPilot": [value: boolean];
    "update:planMode": [mode: PlanExecutionMode];
    submit: [payload?: { text: string; attachments: ParsedAttachment[]; mode?: "message" | "interrupt" | "queue" | "new"; messageRunId?: string | null; taskStartMode?: "resume" | "new"; humanWaitKey?: string | null; onRejected?: () => void }];
    "cancel-queue": [index: number];
    stop: [];
    "disable-saved-stage-review": [];
    "take-over-saved-final-review": [];
    "open-settings": [];
    "open-roles": [];
    "refresh-models": [];
    "attach-files": [paths: string[]];
    "inspect-conversation": [item?: ConversationReference];
}>();

const stoppedTaskMode = ref<"resume" | "new">("resume");
watch(() => [props.sessionId, props.canResumeTask], () => { stoppedTaskMode.value = "resume"; });
const taskStartMode = computed<"resume" | "new" | undefined>(() =>
    props.isRunning ? undefined : props.canResumeTask ? stoppedTaskMode.value : undefined,
);
const resumeReviewMenuOpen = ref(false);
const resumeReviewMenuRef = ref<HTMLElement | null>(null);
const canDisableSavedStageReview = computed(() =>
    taskStartMode.value === "resume" && !props.stopRequested && !!props.taskWorkflowSnapshot?.can_disable_stage_review,
);
watch([() => props.sessionId, canDisableSavedStageReview], () => { resumeReviewMenuOpen.value = false; });
const workflowLocked = computed(() => props.isRunning || taskStartMode.value === "resume");
const workflowSnapshotText = computed(() => {
    const cp = props.taskWorkflowSnapshot;
    if (!cp) return '尚未读取到检查点配置；续跑以宿主检查点为准，不会使用下方的新任务流程设置。';
    const mode = ({ auto: '智能分发', cross_review: '交叉审查', plan_approval: '方案审批' } as Record<string, string>)[cp.plan_mode || ''] || '未记录';
    const stageValue = (value: boolean | undefined | null) => value === true ? '开启' : value === false ? '关闭' : '自动/未单独指定';
    const stages = cp.stages;
    const legacyStage = cp.task_review_routing?.stage_reviewer_override?.trim().toLowerCase();
    const effectiveStage = stages?.stage_review == null && (legacyStage === 'disabled' || legacyStage === 'none') ? '关闭（旧配置）' : stageValue(stages?.stage_review);
    const effectiveFinal = cp.manual_final_review_at ? '人工验收' : stageValue(stages?.final_review);
    const stageText = stages ? `方案 ${stageValue(stages.plan)}，方案审查 ${stageValue(stages.plan_review)}，阶段审查 ${effectiveStage}，最终审查 ${effectiveFinal}` : '工作环节未读取到';
    const routing = cp.task_review_routing;
    const reviewText = routing ? `审查人数：${routing.stage_review_committee ? '多人（最多3位）' : '自适应单人'}；旧阶段审查覆盖：${routing.stage_reviewer_override || '未指定'}` : '旧任务未保存审查人数和阶段审查覆盖，首次续跑将采用当前设置并记录';
    return `已记录模式：${mode}；${stageText}；${reviewText}。实际审查仍需满足触发条件。`;
});
watch(workflowLocked, locked => { if (locked) planMenuOpen.value = false; });

const currentPlanMode = computed<PlanExecutionMode>(() => {
    if (props.planMode) return props.planMode;
    return props.autoPilot === false ? "plan_approval" : "auto";
});

const planModeLabel = computed(() => {
    switch (currentPlanMode.value) {
        case "plan_approval":
            return "方案审批";
        case "cross_review":
            return "交叉审查";
        case "auto":
        default:
            return "智能分发";
    }
});

const planModeTooltip = computed(() => {
    switch (currentPlanMode.value) {
        case "plan_approval":
            return "当前模式: 🛡️ 方案审批 (Plan First) - 方案就绪后须经您确认方可写入代码。点击切换";
        case "cross_review":
            return "当前模式：交叉审查；具体流程仍受工作环节配置和触发条件约束。点击切换";
        case "auto":
        default:
            return "当前模式：智能分发；执行仍受宿主权限和工作环节配置约束。点击切换";
    }
});

interface PlanModeOption {
    id: PlanExecutionMode;
    icon: string;
    label: string;
    tag: string;
    description: string;
}

const planModes: PlanModeOption[] = [
    {
        id: "auto",
        icon: "🚀",
        label: "智能分发",
        tag: "推荐默认",
        description: "按任务与已有工作环节配置安排执行",
    },
    {
        id: "cross_review",
        icon: "🔍",
        label: "交叉审查",
        tag: "独立审查",
        description: "采用交叉审查模式；具体行为受方案及审查环节配置约束",
    },
    {
        id: "plan_approval",
        icon: "🛡️",
        label: "方案审批",
        tag: "人工确认",
        description: "动笔前必须呈报完整技术方案，经您在界面确认批准后才放行",
    },
];

function selectPlanMode(mode: PlanExecutionMode) {
    if (workflowLocked.value) return;
    if (mode !== 'auto' && props.modelRouting.stages?.plan === false) emit('update:model-routing', { ...props.modelRouting, stages: { ...props.modelRouting.stages, plan: true } });
    emit("update:planMode", mode);
    emit("update:autoPilot", mode !== "plan_approval");
    planMenuOpen.value = false;

    if (mode === "plan_approval") {
        activeModeGuide.value = {
            mode: "plan_approval",
            title: "方案审批模式已就绪",
            mechanism: "放行机制：AI 制定完技术方案后会暂停并呈报审批卡片，经您在界面确认批准后才放行代码修改。",
        };
    } else {
        activeModeGuide.value = null;
    }
}

interface ModeGuideTip {
    mode: "cross_review" | "plan_approval";
    title: string;
    mechanism: string;
}

const activeModeGuide = ref<ModeGuideTip | null>(null);

function dismissModeGuide() {
    activeModeGuide.value = null;
}

const sendModes = {
    message: { label: "补充消息", hint: "继续当前任务，下一步处理" },
    queue: { label: "排队执行", hint: "本轮结束后开始新任务" },
    interrupt: { label: "立即打断", hint: "停止当前任务，切换目标" },
} as const;
type LiveSubmitMode = keyof typeof sendModes;
const sendModePicker = ref<HTMLElement | null>(null);
const sendMenuOpen = ref(false);
const selectedMode = ref<LiveSubmitMode>("message");
watch([() => props.messageRunId, () => props.isWaitingForHuman], () => {
    sendMenuOpen.value = false;
    selectedMode.value = "message";
});
function selectSendMode(mode: LiveSubmitMode) {
    selectedMode.value = mode;
    sendMenuOpen.value = false;
    textareaRef.value?.focus();
}
const showShortcutTooltip = ref(false);

const textareaRef = ref<HTMLTextAreaElement | null>(null);

interface ParsedAttachment {
    file_name: string;
    file_path: string;
    size_bytes: number;
    content_type: string;
    prompt_text: string;
    image_data_url?: string | null;
    raw_preview?: string | null;
    is_pasted_snippet?: boolean;
    upload_failed?: boolean;
}

const attachments = ref<ParsedAttachment[]>([]);
const hasPhysicalAttachment = computed(() => attachments.value.some(file => !file.is_pasted_snippet));
// File grants and attachment mounting are established at task entry.
const submitMode = computed<LiveSubmitMode>(() =>
    hasPhysicalAttachment.value && selectedMode.value === "message" ? "queue" : selectedMode.value);
const submitHint = computed(() => submitMode.value === "message"
    ? "补充到当前任务，下一步一起处理"
    : submitMode.value === "interrupt" ? "立即打断当前任务并切换为新目标"
    : hasPhysicalAttachment.value ? "文件需要在任务启动时载入，将排队执行" : "加入队列，等当前任务完成后自动执行");
const conversationRefs = ref<ConversationReference[]>([]);

function referenceConversation(item: ConversationReference) {
    if (!item.session_id || item.session_id === props.sessionId) return;
    if (!conversationRefs.value.some(ref => ref.session_id === item.session_id)) {
        conversationRefs.value.push(conversationPointer(item));
    }
    nextTick(() => textareaRef.value?.focus());
}
function removeConversation(id: string) {
    conversationRefs.value = conversationRefs.value.filter(item => item.session_id !== id);
}
const isDraggingOver = ref(false);
const previewImageModal = ref<ParsedAttachment | null>(null);
const previewDocModal = ref<ParsedAttachment | null>(null);

// 异步落盘任务登记簿：submit 前做有界等待，避免极速回车丢掉尚未完成的附件
const pendingAttachmentSaves = new Set<Promise<void>>();

function trackAttachmentSave(task: Promise<void>) {
    pendingAttachmentSaves.add(task);
    void task.finally(() => pendingAttachmentSaves.delete(task));
}

function readFileAsDataUrl(file: File): Promise<string | null> {
    return new Promise((resolve) => {
        const reader = new FileReader();
        reader.onload = (event) => resolve((event.target?.result as string) || null);
        reader.onerror = () => resolve(null);
        reader.readAsDataURL(file);
    });
}

// 后端契约：save_and_parse_uploaded_attachment(sessionId, fileName, base64Data)。
// 失败返回 null，由调用方决定降级形态——绝不在这里静默吞掉假装成功。
async function saveUploadedAttachment(fileName: string, base64Data: string): Promise<ParsedAttachment | null> {
    try {
        return await invoke<ParsedAttachment>("save_and_parse_uploaded_attachment", {
            sessionId: props.sessionId,
            fileName,
            base64Data,
        });
    } catch (err) {
        console.warn("附件落盘失败:", err);
        return null;
    }
}

// 落盘失败的图片仍可作为本条消息的多模态数据发送，但打 upload_failed 标记如实披露
function fallbackImageAttachment(fileName: string, sizeBytes: number, contentType: string, dataUrl: string): ParsedAttachment {
    return {
        file_name: fileName,
        file_path: fileName,
        size_bytes: sizeBytes,
        content_type: contentType,
        prompt_text: `【用户已上传图片附件: \`${fileName}\`】(格式: ${contentType}, 大小: ${(sizeBytes / 1024).toFixed(1)} KB)\n*(图片数据已作为视觉多模态消息携带；落盘未成功，历史记录中无法按路径回显)*\n`,
        image_data_url: dataUrl,
        raw_preview: null,
        upload_failed: true,
    };
}

function openImagePreview(item: ParsedAttachment) {
    previewImageModal.value = item;
}

function openDocPreview(item: ParsedAttachment) {
    previewDocModal.value = item;
}

function removeAttachment(index: number) {
    attachments.value.splice(index, 1);
}

async function attachFilePaths(paths: string[]): Promise<number> {
    const validPaths = paths.filter((p): p is string => typeof p === "string" && !!p);
    if (validPaths.length === 0) return 0;

    emit("attach-files", validPaths);
    let successCount = 0;

    for (const p of validPaths) {
        try {
            const parsed = await invoke<ParsedAttachment>("parse_attachment_file", { path: p });
            if (parsed) {
                attachments.value.push(parsed);
                successCount++;
            }
        } catch (err) {
            console.warn("解析文件失败，使用路径降级:", err);
            const fileName = p.split(/[\\/]/).pop() || p;
            attachments.value.push({
                file_name: fileName,
                file_path: p,
                size_bytes: 0,
                content_type: "file",
                prompt_text: `【附加文件】: ${p}`,
                image_data_url: null,
                raw_preview: null,
            });
            successCount++;
        }
    }
    return successCount;
}

async function promptAttachFiles() {
    try {
        const selected = await openDialog({
            multiple: true,
            title: "选择要附加到会话的文件 (图片、Excel、Word、PDF、代码...)",
        });
        if (!selected) return;
        const paths = Array.isArray(selected) ? selected : [selected];
        await attachFilePaths(paths);
    } catch (e) {
        console.error("选择文件失败:", e);
    }
}

async function handleFileDrop(e: DragEvent) {
    isDraggingOver.value = false;
    const files = e.dataTransfer?.files;
    if (!files || files.length === 0) return;

    for (const file of Array.from(files)) {
        const task = (async () => {
            const base64Data = await readFileAsDataUrl(file);
            if (!base64Data) return;
            const saved = await saveUploadedAttachment(file.name, base64Data);
            if (saved) {
                attachments.value.push({
                    ...saved,
                    image_data_url: saved.image_data_url ?? (file.type.startsWith("image/") ? base64Data : null),
                });
            } else if (file.type.startsWith("image/")) {
                // 图片仍可作为本条消息的多模态数据携带，但必须如实标记落盘失败
                attachments.value.push(fallbackImageAttachment(file.name, file.size, file.type || "image/png", base64Data));
            }
            // 非图片文件没有可携带的内存数据，落盘失败即不可用——不制造"看似成功"的裸名附件
        })();
        trackAttachmentSave(task);
    }
}

async function handlePaste(e: ClipboardEvent) {
    if (props.isSending) return;
    // WebKitGTK 下 clipboardData 可能为 null——不能直接 return，
    // 那正是需要走原生剪贴板回退的场景。
    const clipboard = e.clipboardData;
    // 诊断锚点：若粘贴仍失效，控制台这行能区分"事件未触发"与"剪贴板无图像数据"
    console.debug(
        "[paste] clipboardData types:",
        clipboard ? Array.from(clipboard.types) : null,
        "items:", clipboard?.items?.length ?? 0,
        "files:", clipboard?.files?.length ?? 0
    );

    // 1. 优先检查剪贴板是否携带图片 (截图或从资源管理器复制的图片文件)
    const imageFiles: File[] = [];
    const seenKeys = new Set<string>();
    const isImageFile = (f: File) => {
        if (!f) return false;
        if (f.type && f.type.startsWith("image/")) return true;
        if (f.name && /\.(png|jpe?g|gif|webp|bmp|svg)$/i.test(f.name)) return true;
        // 部分系统/工具截图无扩展名且类型为空，但有尺寸与 File 实例
        return !f.type && (!f.name || f.name === "image.png");
    };
    const addImageFile = (f: File | null) => {
        if (!f || !isImageFile(f)) return;
        const key = `${f.name || 'img'}_${f.size}_${f.lastModified || 0}`;
        if (seenKeys.has(key)) return;
        seenKeys.add(key);
        imageFiles.push(f);
    };

    if (clipboard) {
        // 1.1 优先提取 clipboard.items (现代浏览器截图优先在 items)
        if (clipboard.items && clipboard.items.length > 0) {
            for (let i = 0; i < clipboard.items.length; i++) {
                const item = clipboard.items[i];
                if (item.kind === "file" || item.type.startsWith("image/")) {
                    try {
                        const f = item.getAsFile();
                        if (f) addImageFile(f);
                    } catch (err) {
                        console.warn("从 clipboard.items 获取文件异常:", err);
                    }
                }
            }
        }

        // 1.2 补充/降级提取 clipboard.files
        if (clipboard.files && clipboard.files.length > 0) {
            for (let i = 0; i < clipboard.files.length; i++) {
                addImageFile(clipboard.files[i]);
            }
        }
    }

    if (imageFiles.length > 0) {
        e.preventDefault();
        for (const file of imageFiles) {
            const task = (async () => {
                const base64Data = await readFileAsDataUrl(file);
                if (!base64Data) return;
                const timestamp = new Date().toTimeString().split(" ")[0].replace(/:/g, "");
                const fileName = file.name && file.name !== "image.png" ? file.name : `screenshot_${timestamp}.png`;
                const contentType = file.type || "image/png";
                const saved = await saveUploadedAttachment(fileName, base64Data);
                attachments.value.push(saved
                    ? { ...saved, image_data_url: saved.image_data_url ?? base64Data }
                    : fallbackImageAttachment(fileName, file.size, contentType, base64Data));
            })();
            trackAttachmentSave(task);
        }
        return;
    }

    // 1.3 原生剪贴板回退：截图(image/*)与文件管理器复制(uri-list)都走这里。
    // 快照当前文本——默认粘贴可能已把 uri/路径文本插进输入框，命中原生数据后回滚。
    // （不能在 await 后才 preventDefault：那时默认动作早已执行完）
    const ta = textareaRef.value;
    const preValue = ta ? ta.value : props.draft;
    const caret = ta ? ta.selectionStart : preValue.length;
    try {
        const payload = await invoke<{ data_urls: string[]; file_paths: string[] } | null>("read_clipboard_image");
        if (payload && (payload.data_urls.length > 0 || payload.file_paths.length > 0)) {
            // 撤销默认粘贴刚插入的文本（uri-list 场景常见：路径被当文本塞进来）
            if (ta && ta.value !== preValue) {
                ta.value = preValue;
                emit("update:draft", preValue);
                await nextTick();
                ta.setSelectionRange(caret, caret);
            }
            for (const dataUrl of payload.data_urls) {
                const task = (async () => {
                    const mime = dataUrl.slice(5, dataUrl.indexOf(";")) || "image/png";
                    const ext = mime === "image/jpeg" ? "jpg" : (mime.split("/")[1] || "png");
                    const timestamp = new Date().toTimeString().split(" ")[0].replace(/:/g, "");
                    const fileName = `screenshot_${timestamp}.${ext}`;
                    const sizeBytes = Math.round((dataUrl.length * 3) / 4);
                    const saved = await saveUploadedAttachment(fileName, dataUrl);
                    attachments.value.push(saved
                        ? { ...saved, image_data_url: saved.image_data_url ?? dataUrl }
                        : fallbackImageAttachment(fileName, sizeBytes, mime, dataUrl));
                })();
                trackAttachmentSave(task);
            }
            // 文件管理器复制的文件复用附件解析管道（图片会生成缩略图卡片）
            if (payload.file_paths.length > 0) {
                await attachFilePaths(payload.file_paths);
            }
            return;
        }
    } catch (err) {
        console.debug("原生剪贴板图片回退检测跳过或未支持:", err);
    }

    // 2. 检查纯文本内容：短文本正常进入输入框光标处；长文本/大段代码智能折叠为虚拟卡片
    if (!clipboard) return;
    const text = clipboard.getData("text/plain");
    if (!text) return;

    const lines = text.split("\n").length;
    const charLen = text.length;

    // 智能判定分水岭：行数 >= 15 或 字符数 >= 500 时，折叠为虚拟文件保护输入框视野
    if (lines >= 15 || charLen >= 500) {
        e.preventDefault();

        // 智能嗅探文件类型扩展名
        let ext = "txt";
        const trimmed = text.trim();
        if ((trimmed.startsWith("{") && trimmed.endsWith("}")) || (trimmed.startsWith("[") && trimmed.endsWith("]"))) {
            try {
                JSON.parse(trimmed);
                ext = "json";
            } catch {
                // ignore
            }
        } else if (trimmed.startsWith("<!DOCTYPE html") || trimmed.startsWith("<html")) {
            ext = "html";
        } else if (trimmed.startsWith("# ") || trimmed.includes("\n## ")) {
            ext = "md";
        } else if (trimmed.includes("fn main(") || trimmed.includes("pub fn ") || trimmed.includes("impl ")) {
            ext = "rs";
        } else if (trimmed.includes("import React") || trimmed.includes("export default") || trimmed.includes("const ") || trimmed.includes("function ")) {
            ext = "ts";
        } else if (trimmed.includes("def ") && trimmed.includes(":\n")) {
            ext = "py";
        }

        const snippetIndex = attachments.value.filter((a) => a.is_pasted_snippet).length + 1;
        const fileName = ext === "json"
            ? `pasted_data_${snippetIndex}.json`
            : ext === "md"
                ? `pasted_notes_${snippetIndex}.md`
                : `pasted_snippet_${snippetIndex}.${ext}`;

        const sizeBytes = new Blob([text]).size;
        attachments.value.push({
            file_name: fileName,
            file_path: `virtual://pasted/${fileName}`,
            size_bytes: sizeBytes,
            content_type: ext === "json" ? "application/json" : "text/plain",
            prompt_text: text,
            image_data_url: null,
            raw_preview: text.slice(0, 500),
            is_pasted_snippet: true,
        });
    }
}

function unpackSnippet(item: ParsedAttachment) {
    const idx = attachments.value.findIndex((a) => a === item || (a.file_name === item.file_name && a.prompt_text === item.prompt_text));
    if (idx !== -1) {
        attachments.value.splice(idx, 1);
    }
    const textToInsert = item.prompt_text || item.raw_preview || "";
    if (!textToInsert) return;

    const el = textareaRef.value;
    if (el && typeof el.selectionStart === "number") {
        const start = el.selectionStart;
        const end = el.selectionEnd;
        const currentDraft = props.draft;
        const before = currentDraft.slice(0, start);
        const after = currentDraft.slice(end);
        const separator = before.length > 0 && !before.endsWith("\n") ? "\n\n" : "";
        const newDraft = before + separator + textToInsert + after;
        emit("update:draft", newDraft);
        nextTick(() => {
            el.focus();
            const newPos = start + separator.length + textToInsert.length;
            el.setSelectionRange(newPos, newPos);
            autoResizeTextarea();
        });
    } else {
        const currentDraft = props.draft.trim();
        const newDraft = currentDraft ? `${currentDraft}\n\n${textToInsert}` : textToInsert;
        emit("update:draft", newDraft);
        nextTick(() => {
            el?.focus();
            autoResizeTextarea();
        });
    }
}

function updateSnippet(item: ParsedAttachment, newText: string) {
    const target = attachments.value.find((a) => a === item || (a.file_name === item.file_name && a.file_path === item.file_path));
    if (target) {
        target.prompt_text = newText;
        target.size_bytes = new Blob([newText]).size;
        target.raw_preview = newText.slice(0, 500);
    }
}

const modelPickerRef = ref<HTMLElement | null>(null);
const modelMenuOpen = ref(false);
const activeRoutingTab = ref<"brain" | "writer" | "reviewer" | "scout">("brain");
const cardPickerRef = ref<HTMLElement | null>(null);
const cardMenuOpen = ref(false);
const planPickerRef = ref<HTMLElement | null>(null);
const planMenuOpen = ref(false);
const planPlacement = ref<"top" | "bottom">("top");
const planCoords = ref<{ top: number; left: number; width: number; maxHeight: number }>({
    top: 0,
    left: 0,
    width: 290,
    maxHeight: 320,
});

const allRoleCards = ref<RoleCard[]>([]);
const reviewerCards = ref<RoleCard[]>([]);

async function loadAllRoleCards() {
    try {
        const cards = await invoke<RoleCard[]>("list_role_cards");
        allRoleCards.value = cards || [];
        reviewerCards.value = (cards || []).filter((c) => {
            if (!c.enabled) return false;
            const kinds = c.allowed_kinds?.trim() || "";
            if (!kinds || kinds === "*") return true;
            return kinds.split(/[,;，；\s]+/).map(s => s.trim().toLowerCase()).includes("reviewer");
        });
    } catch {
        allRoleCards.value = [];
        reviewerCards.value = [];
    }
}

const allEnabledRoleCards = computed(() => {
    return allRoleCards.value.filter((c) => c.enabled);
});

function getCardModelName(modelId?: string): string {
    if (!modelId) return "跟随执行模型";
    const found = props.allModels.find((m) => m.id === modelId);
    return found ? (found.display_name || found.name) : modelId;
}

function getModelDisplayName(modelId?: string): string {
    return getCardModelName(modelId);
}

function getSlotChoice(slotKey: string): string {
    const roleModels = props.modelRouting?.role_models || {};
    if (roleModels[slotKey] !== undefined) {
        return roleModels[slotKey];
    }
    if (["reviewer", "writer", "scout"].includes(slotKey)) return "";
    if (slotKey === "planner") return "pro";
    return "flash";
}

function isCustomSpecificModel(slotKey: string): boolean {
    const choice = getSlotChoice(slotKey);
    return choice !== "" && choice !== "pro" && choice !== "flash" && choice !== "vision";
}

function setReviewerBackup(modelId: string) {
    if (props.isRunning) return;
    emit("update:model-routing", { ...props.modelRouting, reviewer_backup_model: modelId });
}

function setSlotChoice(slotKey: string, choice: string) {
    if (props.isRunning) return;
    const roleModels = { ...(props.modelRouting?.role_models || {}) };
    if (choice === "" && slotKey === "reviewer") {
        delete roleModels[slotKey];
    } else if (choice) {
        roleModels[slotKey] = choice;
    } else {
        delete roleModels[slotKey];
    }
    emit("update:model-routing", {
        ...props.modelRouting,
        role_models: roleModels,
    });
}

function onSlotSelectChange(slotKey: string, modelId: string) {
    if (!modelId) {
        setSlotChoice(slotKey, ['reviewer', 'writer', 'scout'].includes(slotKey) ? '' : 'flash');
        return;
    }
    setSlotChoice(slotKey, modelId);
}

function openRoleManager() {
    modelMenuOpen.value = false;
    emit("open-roles");
}

function isBasicRoleCard(name: string): boolean {
    return allRoleCards.value.some((c) => c.name === name && c.is_system);
}

function isCardHibernatedForSlot(name: string, slot: string): boolean {
    if (isBasicRoleCard(name)) return false;
    const list = props.modelRouting?.disabled_role_cards || [];
    const nameLower = name.toLowerCase();
    const slotPrefix = `${slot.toLowerCase()}:`;
    return list.some((d) => {
        const dLower = d.toLowerCase();
        if (dLower === nameLower) return true;
        if (dLower.startsWith(slotPrefix)) {
            return dLower.slice(slotPrefix.length) === nameLower;
        }
        if ((slot.toLowerCase() === 'scout' && dLower.startsWith('worker:')) ||
            (slot.toLowerCase() === 'worker' && dLower.startsWith('scout:'))) {
            return dLower.split(':')[1] === nameLower;
        }
        return false;
    });
}

function toggleSessionCardForSlot(name: string, slot: string) {
    if (props.isRunning || isBasicRoleCard(name)) return;
    const currentList = [...(props.modelRouting?.disabled_role_cards || [])];
    const nameLower = name.toLowerCase();
    const slotKey = `${slot.toLowerCase()}:${nameLower}`;
    const isCurrentlyHibernated = isCardHibernatedForSlot(name, slot);

    const filteredList = currentList.filter((d) => {
        const dLower = d.toLowerCase();
        if (dLower === nameLower) return false;
        if (dLower === slotKey) return false;
        if (slot === 'worker' && dLower === `scout:${nameLower}`) return false;
        if (slot === 'scout' && dLower === `worker:${nameLower}`) return false;
        return true;
    });

    const wasLegacyGlobal = currentList.some((d) => d.toLowerCase() === nameLower);
    if (wasLegacyGlobal) {
        const allSlots = ["writer", "reviewer", "worker"];
        for (const s of allSlots) {
            if (s !== slot.toLowerCase()) {
                filteredList.push(`${s}:${nameLower}`);
            }
        }
    }

    if (!isCurrentlyHibernated) {
        filteredList.push(slotKey);
    }

    emit("update:model-routing", {
        ...props.modelRouting,
        disabled_role_cards: filteredList,
    });
}

const writerRoleCards = computed(() => {
    return allEnabledRoleCards.value.filter((c) => {
        const raw = (c.allowed_kinds || "*").toLowerCase();
        return raw === "*" || raw.includes("writer");
    });
});

const reviewerRoleCards = computed(() => {
    return allEnabledRoleCards.value.filter((c) => {
        const raw = (c.allowed_kinds || "*").toLowerCase();
        return raw === "*" || raw.includes("reviewer");
    });
});

const scoutRoleCards = computed(() => {
    return allEnabledRoleCards.value.filter((c) => {
        const raw = (c.allowed_kinds || "*").toLowerCase();
        return raw === "*" || raw.includes("worker") || raw.includes("scout");
    });
});

const writerActiveCardsCount = computed(() => {
    return writerRoleCards.value.filter((c) => !isCardHibernatedForSlot(c.name, 'writer')).length;
});

const reviewerActiveCardsCount = computed(() => {
    return reviewerRoleCards.value.filter((c) => !isCardHibernatedForSlot(c.name, 'reviewer')).length;
});

const scoutActiveCardsCount = computed(() => {
    return scoutRoleCards.value.filter((c) => !isCardHibernatedForSlot(c.name, 'worker')).length;
});

const isWriterCustom = computed(() => {
    return writerRoleCards.value.some((c) => isCardHibernatedForSlot(c.name, "writer"));
});

const isReviewerCustom = computed(() => {
    return reviewerRoleCards.value.some((c) => isCardHibernatedForSlot(c.name, "reviewer"));
});

const isScoutCustom = computed(() => {
    return scoutRoleCards.value.some((c) => isCardHibernatedForSlot(c.name, "worker"));
});

function resetSlotToAllActive(slot: string) {
    if (props.isRunning) return;
    const currentList = [...(props.modelRouting?.disabled_role_cards || [])];
    const slotPrefix = `${slot.toLowerCase()}:`;
    const filtered = currentList.filter((d) => {
        const dLower = d.toLowerCase();
        if (dLower.startsWith(slotPrefix)) return false;
        if (slot === 'scout' && dLower.startsWith('worker:')) return false;
        if (slot === 'worker' && dLower.startsWith('scout:')) return false;
        return true;
    });
    emit("update:model-routing", {
        ...props.modelRouting,
        disabled_role_cards: filtered,
    });
}

function hibernateAllCardsForSlot(slot: string) {
    if (props.isRunning) return;
    const currentList = [...(props.modelRouting?.disabled_role_cards || [])];
    const cards = slot === 'writer' ? writerRoleCards.value : slot === 'reviewer' ? reviewerRoleCards.value : scoutRoleCards.value;
    const slotPrefix = `${slot.toLowerCase()}:`;
    for (const card of cards) {
        if (card.is_system) continue;
        const key = `${slotPrefix}${card.name.toLowerCase()}`;
        if (!currentList.some((d) => d.toLowerCase() === key)) {
            currentList.push(key);
        }
    }
    emit("update:model-routing", {
        ...props.modelRouting,
        disabled_role_cards: currentList,
    });
}

const isStageReviewerDisabled = computed(() => {
    return stageReviewerIsDisabled(props.modelRouting);
});

const isCommitteeMode = computed(() => {
    return props.modelRouting?.stage_review_committee === true;
});

const activeReviewerCards = computed(() => {
    return reviewerRoleCards.value.filter((c) => !isCardHibernatedForSlot(c.name, "reviewer"));
});

const stageReviewerBadgeText = computed(() => isCommitteeMode.value ? "多审" : "单审");

const modelChipTooltip = computed(() => {
    const people = isCommitteeMode.value ? "多人审查，最多3位" : "自适应单审，1位";
    const stage = isStageReviewerDisabled.value ? "阶段审查关闭" : "阶段审查由模型按需发起";
    return `当前规划: ${currentModelName.value} | ${people}，候选${activeReviewerCards.value.length}位 | ${stage}。人数选择适用于正式方案审查和终审；实际派发以运行回执为准。`;
});

function setFixedStage(key: keyof StageSettings, mode: string, stages: StageSettings) {
    if (workflowLocked.value) return;
    emit("update:model-routing", withFixedStageChange(props.modelRouting, key, mode, stages));
}

function setConcurrencyMode(mode: "adaptive" | "committee") {
    if (workflowLocked.value) return;
    emit("update:model-routing", {
        ...props.modelRouting,
        stage_review_committee: mode === "committee",
    });
}

const cardLevels = STATE_CARD_LEVELS;
const currentCardLevel = computed(() =>
    cardLevels.find(item => item.id === props.modelRouting?.state_card_level)
    ?? cardLevels.find(item => item.id === DEFAULT_STATE_CARD_LEVEL)!
);

const popoverPlacement = ref<"top" | "bottom">("top");
const popoverCoords = ref<{ top: number; left: number; width: number; maxHeight: number }>({
    top: 0,
    left: 0,
    width: 520,
    maxHeight: 480,
});

const cardPlacement = ref<"top" | "bottom">("top");
const cardCoords = ref<{ top: number; left: number; width: number; maxHeight: number }>({
    top: 0,
    left: 0,
    width: 260,
    maxHeight: 400,
});

function calculatePopoverPosition(triggerEl: HTMLElement | null) {
    if (!triggerEl) return;
    const rect = triggerEl.getBoundingClientRect();
    const spaceAbove = rect.top;
    const spaceBelow = window.innerHeight - rect.bottom;

    const targetWidth = Math.min(540, window.innerWidth - 24);
    let left = rect.left;
    if (left + targetWidth > window.innerWidth - 12) {
        left = Math.max(12, window.innerWidth - targetWidth - 12);
    }
    left = Math.max(12, left);

    const neededHeight = 490;
    let placement: "top" | "bottom" = "top";
    let top = 0;
    let maxHeight = 560;

    if (spaceAbove < neededHeight && spaceBelow > spaceAbove) {
        placement = "bottom";
        top = rect.bottom + 8;
        maxHeight = Math.max(300, Math.min(620, spaceBelow - 20));
    } else {
        placement = "top";
        top = rect.top - 8;
        maxHeight = Math.max(300, Math.min(620, spaceAbove - 20));
    }

    popoverPlacement.value = placement;
    popoverCoords.value = { top, left, width: targetWidth, maxHeight };
}

const popoverFixedStyle = computed(() => {
    const slotHeightValue = (() => {
        const val = props.slotBarHeight;
        if (typeof val === "number") return `${val}px`;
        if (typeof val === "string" && val.trim()) {
            return /^[0-9]+(\.[0-9]+)?$/.test(val.trim()) ? `${val.trim()}px` : val.trim();
        }
        return "28px";
    })();

    if (popoverPlacement.value === "top") {
        return {
            position: "fixed" as const,
            bottom: `${Math.max(10, window.innerHeight - popoverCoords.value.top)}px`,
            left: `${popoverCoords.value.left}px`,
            width: `${popoverCoords.value.width}px`,
            maxHeight: `${popoverCoords.value.maxHeight}px`,
            zIndex: 99999,
            "--station-bar-height": slotHeightValue,
        };
    }
    return {
        position: "fixed" as const,
        top: `${popoverCoords.value.top}px`,
        left: `${popoverCoords.value.left}px`,
        width: `${popoverCoords.value.width}px`,
        maxHeight: `${popoverCoords.value.maxHeight}px`,
        zIndex: 99999,
        "--station-bar-height": slotHeightValue,
    };
});

function calculateCardPosition(triggerEl: HTMLElement | null) {
    if (!triggerEl) return;
    const rect = triggerEl.getBoundingClientRect();
    const spaceAbove = rect.top;
    const spaceBelow = window.innerHeight - rect.bottom;
    const targetWidth = 260;

    let left = rect.left;
    if (left + targetWidth > window.innerWidth - 12) {
        left = Math.max(12, window.innerWidth - targetWidth - 12);
    }
    left = Math.max(12, left);

    let placement: "top" | "bottom" = "top";
    let top = 0;
    let maxHeight = 400;

    if (spaceAbove < 360 && spaceBelow > spaceAbove) {
        placement = "bottom";
        top = rect.bottom + 8;
        maxHeight = Math.max(200, Math.min(420, spaceBelow - 20));
    } else {
        placement = "top";
        top = rect.top - 8;
        maxHeight = Math.max(200, Math.min(420, spaceAbove - 20));
    }

    cardPlacement.value = placement;
    cardCoords.value = { top, left, width: targetWidth, maxHeight };
}

const cardFixedStyle = computed(() => {
    if (cardPlacement.value === "top") {
        return {
            position: "fixed" as const,
            bottom: `${Math.max(10, window.innerHeight - cardCoords.value.top)}px`,
            left: `${cardCoords.value.left}px`,
            width: `${cardCoords.value.width}px`,
            maxHeight: `${cardCoords.value.maxHeight}px`,
            zIndex: 99999,
        };
    }
    return {
        position: "fixed" as const,
        top: `${cardCoords.value.top}px`,
        left: `${cardCoords.value.left}px`,
        width: `${cardCoords.value.width}px`,
        maxHeight: `${cardCoords.value.maxHeight}px`,
        zIndex: 99999,
    };
});

function calculatePlanPosition(triggerEl: HTMLElement | null) {
    if (!triggerEl) return;
    const rect = triggerEl.getBoundingClientRect();
    const spaceAbove = rect.top;
    const spaceBelow = window.innerHeight - rect.bottom;
    const targetWidth = 290;

    let left = rect.left;
    if (left + targetWidth > window.innerWidth - 12) {
        left = Math.max(12, window.innerWidth - targetWidth - 12);
    }
    left = Math.max(12, left);

    let placement: "top" | "bottom" = "top";
    let top = 0;
    let maxHeight = 320;

    if (spaceAbove < 260 && spaceBelow > spaceAbove) {
        placement = "bottom";
        top = rect.bottom + 8;
        maxHeight = Math.max(180, Math.min(360, spaceBelow - 20));
    } else {
        placement = "top";
        top = rect.top - 8;
        maxHeight = Math.max(180, Math.min(360, spaceAbove - 20));
    }

    planPlacement.value = placement;
    planCoords.value = { top, left, width: targetWidth, maxHeight };
}

const planFixedStyle = computed(() => {
    if (planPlacement.value === "top") {
        return {
            position: "fixed" as const,
            bottom: `${Math.max(10, window.innerHeight - planCoords.value.top)}px`,
            left: `${planCoords.value.left}px`,
            width: `${planCoords.value.width}px`,
            maxHeight: `${planCoords.value.maxHeight}px`,
            zIndex: 99999,
        };
    }
    return {
        position: "fixed" as const,
        top: `${planCoords.value.top}px`,
        left: `${planCoords.value.left}px`,
        width: `${planCoords.value.width}px`,
        maxHeight: `${planCoords.value.maxHeight}px`,
        zIndex: 99999,
    };
});

function toggleModelMenu() {
    if (props.isRunning) return;
    if (!modelMenuOpen.value) {
        emit("refresh-models");
        void loadAllRoleCards();
        calculatePopoverPosition(modelPickerRef.value);
        cardMenuOpen.value = false;
        planMenuOpen.value = false;
        modelMenuOpen.value = true;
    } else {
        modelMenuOpen.value = false;
    }
}

function handleComposerClick(e: MouseEvent) {
    const target = e.target as HTMLElement | null;
    if (
        target &&
        !target.closest("button") &&
        !target.closest(".model-routing-popover") &&
        !target.closest(".state-card-dropdown-menu") &&
        !target.closest(".plan-dropdown-menu")
    ) {
        textareaRef.value?.focus();
    }
}

function toggleCardMenu() {
    if (props.isRunning) return;
    if (!cardMenuOpen.value) {
        calculateCardPosition(cardPickerRef.value);
        modelMenuOpen.value = false;
        planMenuOpen.value = false;
        cardMenuOpen.value = true;
    } else {
        cardMenuOpen.value = false;
    }
}

function togglePlanMenu() {
    if (workflowLocked.value) return;
    if (!planMenuOpen.value) {
        calculatePlanPosition(planPickerRef.value);
        modelMenuOpen.value = false;
        cardMenuOpen.value = false;
        planMenuOpen.value = true;
    } else {
        planMenuOpen.value = false;
    }
}

const reasoningEffortOptions: Array<{ value: ReasoningEffort; label: string; tooltip: string }> = [
    { value: "auto", label: "自", tooltip: "自动：按模型自适应" },
    { value: "off", label: "关", tooltip: "关闭思考" },
    { value: "low", label: "低", tooltip: "低思考：更快、更省 Token" },
    { value: "medium", label: "中", tooltip: "中思考：平衡效率与质量" },
    { value: "high", label: "高", tooltip: "高思考：深入推理与规划" },
];

function updateRouteValue(role: "pro" | "flash" | "vision", modelId: string) {
    emit("update:model-routing", {
        ...props.modelRouting,
        [role]: modelId,
    });
}

function setReasoningEffort(role: "pro" | "flash" | "vision", value: ReasoningEffort) {
    const field = `${role}_reasoning_effort` as const;
    emit("update:model-routing", {
        ...props.modelRouting,
        [field]: value,
    });
}

const routingMode = computed(() => (props.modelRouting as { routing_mode?: string }).routing_mode || "rules");

function setRoutingMode(mode: "rules" | "scored") {
    emit("update:model-routing", {
        ...props.modelRouting,
        routing_mode: mode,
    } as ModelRouting);
}

function syncAllToPro() {
    emit("update:model-routing", {
        ...props.modelRouting,
        flash: props.modelRouting.pro,
        vision: props.modelRouting.pro,
    });
}

function selectCardLevel(level: StateCardLevel) {
    emit("update:model-routing", {
        ...props.modelRouting,
        state_card_level: level,
    });
    cardMenuOpen.value = false;
}

function handleClickOutside(e: MouseEvent) {
    const target = e.target as Node;
    if (!sendModePicker.value?.contains(target)) sendMenuOpen.value = false;
    if (resumeReviewMenuOpen.value && !resumeReviewMenuRef.value?.contains(target)) {
        resumeReviewMenuOpen.value = false;
    }
    // 如果点击的是被 Teleport 挂载到 body 上的模型下拉选择浮层，不要关闭外部的模型配置弹窗
    if (target instanceof Element && (target.closest('.model-dropdown-popover') || target.closest('.is-teleported'))) {
        return;
    }
    if (cardPickerRef.value && !cardPickerRef.value.contains(target)) {
        cardMenuOpen.value = false;
    }
    if (modelPickerRef.value && !modelPickerRef.value.contains(target)) {
        modelMenuOpen.value = false;
    }
    if (planPickerRef.value && !planPickerRef.value.contains(target)) {
        planMenuOpen.value = false;
    }
}

function handleKeyDown(e: KeyboardEvent) {
    if (e.key === "Escape") {
        if (sendMenuOpen.value) {
            sendMenuOpen.value = false;
            sendModePicker.value?.querySelector("button")?.focus();
        }
        if (resumeReviewMenuOpen.value) {
            resumeReviewMenuOpen.value = false;
            resumeReviewMenuRef.value?.querySelector("button")?.focus();
        }
        if (modelMenuOpen.value) modelMenuOpen.value = false;
        if (cardMenuOpen.value) cardMenuOpen.value = false;
        if (planMenuOpen.value) planMenuOpen.value = false;
    }
}

function handleScrollOrResize() {
    if (modelMenuOpen.value) calculatePopoverPosition(modelPickerRef.value);
    if (cardMenuOpen.value) calculateCardPosition(cardPickerRef.value);
    if (planMenuOpen.value) calculatePlanPosition(planPickerRef.value);
}

onMounted(() => {
    document.addEventListener("click", handleClickOutside, true);
    window.addEventListener("keydown", handleKeyDown);
    window.addEventListener("scroll", handleScrollOrResize, true);
    window.addEventListener("resize", handleScrollOrResize);
    void loadAllRoleCards();
});
onBeforeUnmount(() => {
    document.removeEventListener("click", handleClickOutside, true);
    window.removeEventListener("keydown", handleKeyDown);
    window.removeEventListener("scroll", handleScrollOrResize, true);
    window.removeEventListener("resize", handleScrollOrResize);
});

function autoResizeTextarea() {
    nextTick(() => {
        const el = textareaRef.value;
        if (!el) return;
        el.style.height = "auto";
        el.style.height = `${Math.min(Math.max(el.scrollHeight, 40), 160)}px`;
    });
}

function handleInput(e: Event) {
    const val = (e.target as HTMLTextAreaElement).value;
    emit("update:draft", val);
    autoResizeTextarea();
}

watch(() => props.draft, autoResizeTextarea);
onMounted(autoResizeTextarea);

const selectedProModel = computed(() => props.allModels.find((model) => model.id === props.modelRouting.pro));
const selectedFlashModel = computed(() => props.allModels.find((model) => model.id === props.modelRouting.flash));
const currentModelName = computed(() =>
    selectedProModel.value?.display_name || selectedProModel.value?.name
    || (props.modelRouting.pro ? "规划模型不可用" : "未配置规划模型"),
);
const modelSetupHint = computed(() => {
    const missing = [];
    if (!selectedProModel.value) missing.push("规划模型");
    if (!selectedFlashModel.value) missing.push("执行模型");
    return missing.length ? `请选择${missing.join("和")}。` : "";
});
const placeholderText = computed(() => props.isRunning
    ? props.isWaitingForHuman
        ? "输入回答，点击发送提交到当前问题…"
        : submitMode.value === "message" ? "继续发消息，Agent 下一步会一起处理…"
        : (submitMode.value === "queue"
            ? (hasPhysicalAttachment.value ? "文件随下一任务载入，当前任务完成后自动开始…" : "输入后续任务，将在当前任务执行完毕后自动开始…")
            : "输入新任务，立即中断当前任务并以此为新目标执行…")
    : taskStartMode.value === "resume" ? "补充说明或输入继续，将保留原任务与审查状态…"
    : conversationRefs.value.length ? "想让 Agent 结合引用的对话做什么？" : "想让 Agent 帮你做什么？",
);
const canSubmit = computed(() => {
    return !props.stopRequested && (props.isRunning || Boolean(selectedProModel.value && selectedFlashModel.value))
        && (!props.isWaitingForHuman || Boolean(props.humanWaitKey))
        && (Boolean(props.draft.trim()) || attachments.value.length > 0);
});

function handleComposerEnter(event: KeyboardEvent) {
    if (event.isComposing || event.keyCode === 229 || event.defaultPrevented) return;
    const command = event.ctrlKey || event.metaKey;
    const queue = event.altKey || (command && event.shiftKey);
    // Keep plain Enter for multiline task drafts and explicit human replies.
    if (!queue && !command && (event.shiftKey || !props.isRunning || props.isWaitingForHuman)) return;
    event.preventDefault();
    if (!event.repeat) void submit(queue ? "queue" : command ? "interrupt" : undefined);
}

async function submit(explicitMode?: "interrupt" | "queue" | "new" | Event) {
    if (!canSubmit.value || props.isSending) return;

    const userText = props.draft.trim();
    const references = conversationRefs.value;
    conversationRefs.value = [];
    const replacing = explicitMode === "new";
    const messageRunId = props.messageRunId;
    const sessionAtSubmit = props.sessionId;
    const humanWaitKey = props.isWaitingForHuman ? props.humanWaitKey ?? null : undefined;
    const mode = typeof explicitMode === "string"
        ? explicitMode
        : props.isRunning && !props.isWaitingForHuman ? submitMode.value : undefined;

    // 先清输入框：等待落盘期间用户的新输入属于下一条消息，不能被本次提交吞掉
    emit("update:draft", "");

    // 极速回车竞态：粘贴/拖拽的落盘是异步的，提交前给在途任务一个有界等待窗口。
    // 窗口耗尽仍未完成的附件不阻塞发送——落盘失败的图片会以 upload_failed 标记如实降级。
    if (pendingAttachmentSaves.size > 0) {
        await Promise.race([
            Promise.allSettled([...pendingAttachmentSaves]),
            new Promise<void>((resolve) => setTimeout(resolve, 3000)),
        ]);
    }

    const currentAtts = [...attachments.value];
    const onRejected = () => {
        if (props.sessionId !== sessionAtSubmit) return;
        if (!props.draft.trim()) emit("update:draft", userText);
        else if (userText) emit("update:draft", userText + "\n" + props.draft);
        for (const item of references) referenceConversation(item);
        attachments.value = [...currentAtts, ...attachments.value];
    };
    const startMode = replacing ? "new" : taskStartMode.value;

    if (currentAtts.length > 0) {
        // 🌟 分流：粘贴的纯文本片段 (is_pasted_snippet) vs 物理附件 (拖拽或上传的文件/图片)
        const pastedSnippets = currentAtts.filter((a) => a.is_pasted_snippet);
        const realAttachments = currentAtts.filter((a) => !a.is_pasted_snippet);

        const promptParts: string[] = [];

        // 1. 真实物理文件：生成附件徽标（携带绝对路径，方便消息流组件精确定位与图片缩略图直接加载），并传递给后端走沙箱与分层挂载
        if (realAttachments.length > 0) {
            const briefBadges = realAttachments
                .map((a) => {
                    const pathInfo = a.file_path && a.file_path !== a.file_name ? ` | 路径: ${a.file_path}` : "";
                    return `📎 [附件: ${a.file_name} (${formatFileSize(a.size_bytes)})${pathInfo}]`;
                })
                .join("\n");
            promptParts.push(briefBadges);
        }

        // 2. 用户的提问文字
        if (userText) {
            promptParts.push(userText);
        }

        // 3. 粘贴的长文本/代码片段：直接作为纯文本/代码块输入给大模型，0延迟秒看秒答，绝不在本地写任何文件！
        if (pastedSnippets.length > 0) {
            const snippetBlocks = pastedSnippets
                .map((s) => {
                    const ext = s.file_name.split(".").pop() || "";
                    return `\`\`\`${ext}\n${s.prompt_text}\n\`\`\``;
                })
                .join("\n\n");
            promptParts.push(snippetBlocks);
        }

        const visiblePrompt = withConversationReferences(promptParts.join("\n\n"), references);
        attachments.value = [];
        emit("submit", { text: visiblePrompt, attachments: realAttachments, mode, messageRunId, taskStartMode: startMode, humanWaitKey, onRejected });
    } else {
        emit("submit", { text: withConversationReferences(userText, references), attachments: [], mode, messageRunId, taskStartMode: startMode, humanWaitKey, onRejected });
    }
}

const contextLevelClass = computed(() => {
    const p = ringPercent.value ?? 0;
    if (p >= 80) return "badge-danger";
    if (p >= 60) return "badge-warn";
    return "badge-safe";
});

// 上下文水位快照：运行中吃实时 telemetry，静默态回显库内最近值
const contextSnapshot = ref<any>(null);
const contextDetailOpen = ref(false);

// Never combine live counts with a previous request's persisted percentage.
const ringUsage = computed(() => {
    const live = props.telemetry;
    if (live && live.contextWindow > 0) {
        return { tokens: live.totalTokens, percent: live.contextUsagePercent };
    }
    if (props.isRunning || live?.totalTokens) return null;
    const snap = contextSnapshot.value?.latest;
    return snap?.context_window > 0
        ? { tokens: snap.total_tokens ?? snap.prompt_tokens, percent: snap.usage_percent }
        : null;
});
const ringPercent = computed<number | null>(() => ringUsage.value?.percent ?? null);
const ringTokens = computed(() => ringUsage.value?.tokens ?? 0);
const ringBreakdown = computed(() => {
    const sections = contextSnapshot.value?.breakdown?.sections;
    const total = contextSnapshot.value?.breakdown?.total_bytes;
    if (!sections || !total) return [];
    return Object.entries(sections)
        .map(([name, bytes]: [string, any]) => ({ name, pct: Math.round((bytes / total) * 100) }))
        .sort((a, b) => b.pct - a.pct);
});

watch([() => props.sessionId, () => props.isRunning, () => props.telemetry?.totalTokens],
    async ([sessionId, running, tokens], previous, onCleanup) => {
        if (sessionId !== previous[0] || (running && !previous[1])) {
            contextSnapshot.value = null;
            contextDetailOpen.value = false;
        }
        if (!sessionId || (!tokens && (running || previous[1]))) return;
        let stale = false;
        onCleanup(() => { stale = true; });
        try {
            const snapshot = await invoke("get_context_snapshot", { sessionId });
            if (!stale) contextSnapshot.value = snapshot;
        } catch { /* 快照失败仅影响展示，静默降级 */ }
    }, { immediate: true });

defineExpose({
    attachFilePaths,
    referenceConversation,
    attachments,
});
</script>

<style scoped src="./agent-composer.css"></style>
<style scoped>
.manus-composer[data-drag-over] {
    outline: 2px solid var(--v3-accent, #53ad99);
    outline-offset: 2px;
}
.manus-composer > .conversation-chips { margin: 4px 10px 6px; max-height: 110px; overflow-y: auto; }
.conversation-picker svg { fill: none; stroke: currentColor; stroke-width: 1.7; stroke-linejoin: round; }
.reviewer-backup-hint { font-size: 11px; color: var(--text-muted, #888); }
</style>
