<template>
    <div class="app-layout" data-appearance="v3">
        <!-- 移动端抽屉遮罩 -->
        <div
            v-if="mobileSidebarOpen"
            class="mobile-sidebar-backdrop"
            @click="mobileSidebarOpen = false"
        ></div>

        <!-- 侧边栏：集成对话、项目树、LLM 平台管理、插件、定时任务与技能库 -->
        <aside class="app-sidebar" :style="{ '--nav-width': navigation.width + 'px' }"
            :class="{ collapsed: sidebarCollapsed, resizing: sidebarDrag !== null, 'mobile-open': mobileSidebarOpen }">
            <div v-if="!sidebarCollapsed" class="nav-divider" role="separator" tabindex="0"
                aria-label="导航栏宽度" aria-orientation="vertical"
                :aria-valuemin="navigationMin" :aria-valuemax="navigation.max" :aria-valuenow="navigation.width"
                title="拖动或按左右方向键调整导航栏，双击或按 Home 恢复默认宽度"
                @pointerdown="startSidebarDrag" @pointermove="moveSidebarDrag"
                @pointerup="endSidebarDrag" @lostpointercapture="endSidebarDrag"
                @dblclick="sidebarWidth = navigationDefault"
                @keydown.home.prevent="sidebarWidth = navigationDefault"
                @keydown.left.prevent="sidebarWidth = Math.max(navigationMin, navigation.width - 16)"
                @keydown.right.prevent="sidebarWidth = Math.min(navigation.max, navigation.width + 16)"
            ></div>
            <header class="sidebar-brand-row">
                <div v-if="!sidebarCollapsed" class="brand-lockup">
                    <span class="brand-symbol"><svg aria-hidden="true" width="16" height="16" viewBox="0 0 24 24" fill="currentColor"><path d="M14 2 4 14h7l-1 8 10-12h-7z"/></svg></span>
                    <strong>free api</strong>
                </div>
                <button
                    v-if="!sidebarCollapsed"
                    class="brand-toggle-btn" aria-expanded="true"
                    type="button"
                    title="收起侧栏"
                    @click="toggleSidebar"
                >
                    <svg width="17" height="17" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round">
                        <rect x="3" y="4" width="18" height="16" rx="2"/>
                        <path d="M9 4v16"/>
                    </svg>
                </button>
                <button
                    v-else
                    class="brand-collapsed-logo" aria-expanded="false"
                    type="button"
                    title="展开侧边栏"
                    @click="toggleSidebar"
                >
                    <span class="brand-symbol"><svg aria-hidden="true" width="16" height="16" viewBox="0 0 24 24" fill="currentColor"><path d="M14 2 4 14h7l-1 8 10-12h-7z"/></svg></span>
                    <span class="expand-icon-wrap" aria-label="展开侧边栏">
                        <svg viewBox="0 0 24 24"><rect x="3" y="4" width="18" height="16" rx="2"/><path d="M9 4v16"/></svg>
                    </span>
                </button>
            </header>

            <!-- 顶部主功能导航 -->
            <nav class="primary-nav">
                <button
                    type="button"
                    class="nav-row new-task"
                    title="新建独立对话 (输入指令后自动持久化)"
                    @click="createNewTask()"
                >
                    <svg viewBox="0 0 24 24"><path d="M12 5v14M5 12h14"/></svg>
                    <span>新建对话</span>
                </button>
                <button
                    type="button" class="nav-row dot-entry" title="Dot" :class="{ active: currentNavView === 'dot' }"
                    :aria-label="dotUnread ? 'Dot，有新消息' : 'Dot'" :aria-current="currentNavView === 'dot' ? 'page' : undefined"
                    @click="openDot"
                >
                    <svg viewBox="0 0 24 24" aria-hidden="true">
                        <path d="M12 3C17.8 3 21 7.1 21 12s-3.3 8.8-9 8.8c-1.9 0-3.2-.4-4.7-1.2L3 21l1.3-4.3A9 9 0 0 1 3 12c0-5 3.6-9 9-9Z"/>
                        <path stroke-linecap="round" stroke-width="2.6" d="M9.3 10.6v2m5.4-2v2"/>
                    </svg>
                    <span>Dot</span><i v-if="dotUnread" class="dot-badge"></i>
                </button>
                <button
                    type="button"
                    class="nav-row"
                    :class="{ active: currentNavView === 'agent' }"
                    title="Agent 对话"
                    @click="currentNavView = 'agent'"
                >
                    <svg viewBox="0 0 24 24"><rect x="4" y="4" width="16" height="16" rx="4"/><circle cx="9" cy="10" r="1.5" fill="currentColor"/><circle cx="15" cy="10" r="1.5" fill="currentColor"/><path d="M9 15h6"/></svg>
                    <span>Agent</span>
                </button>
                <button
                    type="button"
                    class="nav-row"
                    :class="{ active: currentNavView === 'llm' }"
                    title="平台与模型管理 (LLM 管理)"
                    @click="currentNavView = 'llm'"
                >
                    <svg viewBox="0 0 24 24"><path d="M12 2v4M12 18v4M4.93 4.93l2.83 2.83M16.24 16.24l2.83 2.83M2 12h4M18 12h4M4.93 19.07l2.83-2.83M16.24 7.76l2.83-2.83"/><circle cx="12" cy="12" r="4"/></svg>
                    <span>LLM 管理</span>
                </button>
                <button
                    type="button"
                    class="nav-row"
                    :class="{ active: currentNavView === 'roles' }"
                    title="Agent 角色工坊与专家团队"
                    @click="currentNavView = 'roles'"
                >
                    <svg viewBox="0 0 24 24"><path d="M17 21v-2a4 4 0 0 0-4-4H5a4 4 0 0 0-4 4v2"/><circle cx="9" cy="7" r="4"/><path d="M23 21v-2a4 4 0 0 0-3-3.87"/><path d="M16 3.13a4 4 0 0 1 0 7.75"/></svg>
                    <span>Roles 角色</span>
                </button>
                <button type="button" class="nav-row" :class="{ active: currentNavView === 'child-workflow' }" title="子任务默认流程" @click="currentNavView = 'child-workflow'">
                    <svg viewBox="0 0 24 24"><rect x="8" y="2" width="8" height="5" rx="1"/><path d="M12 7v5M5 16v-4h14v4"/><rect x="2" y="16" width="6" height="5" rx="1"/><rect x="16" y="16" width="6" height="5" rx="1"/></svg>
                    <span>子任务流程</span>
                </button>
                <button type="button" class="nav-row" :class="{ active: currentNavView === 'external-agents' }" title="外部 Agent" @click="openExternalAgents(false)">
                    <svg viewBox="0 0 24 24" aria-hidden="true"><rect x="3" y="4" width="18" height="14" rx="3"/><path d="m7 9 3 2-3 2m6 0h4m-9 8h8"/></svg>
                    <span>外部 Agent</span>
                </button>
                <button
                    type="button"
                    class="nav-row"
                    :class="{ active: currentNavView === 'plugins' }"
                    title="能力、技能库与 MCP 插件"
                    @click="currentNavView = 'plugins'"
                >
                    <svg viewBox="0 0 24 24"><path d="M9 2v4M15 2v4M9 18v4M15 18v4"/><rect x="5" y="6" width="14" height="12" rx="3"/></svg>
                    <span>Plugins</span>
                </button>
                <button
                    type="button"
                    class="nav-row"
                    :class="{ active: currentNavView === 'scheduled' }"
                    title="定时任务"
                    @click="currentNavView = 'scheduled'"
                >
                    <svg viewBox="0 0 24 24"><circle cx="12" cy="12" r="9"/><path d="M12 7v5l3 2"/></svg>
                    <span>Scheduled</span>
                </button>
                <button
                    type="button"
                    class="nav-row"
                    :class="{ active: currentNavView === 'wechat' }"
                    title="微信绑定与通道配置"
                    @click="currentNavView = 'wechat'"
                >
                    <svg viewBox="0 0 24 24"><path d="M8.5 3C5 3 2 5.6 2 8.9c0 1.9 1 3.5 2.5 4.6l-.7 2.3 2.6-1.3c.7.2 1.4.3 2.1.3h.4A5.7 5.7 0 0 1 8.5 13c0-3.3 3-5.9 6.7-5.9h.3C14.8 4.6 11.9 3 8.5 3z"/><path d="M22 15.4c0-2.8-2.6-5-5.8-5s-5.8 2.2-5.8 5 2.6 5 5.8 5c.7 0 1.4-.1 2-.3l2.3 1.2-.6-2.1A5 5 0 0 0 22 15.4z"/></svg>
                    <span>微信绑定</span>
                </button>
            </nav>

            <!-- 项目和任务共用滚动区域 -->
            <SidebarSessionDrag @move="moveSidebarSession" @reference="referenceSidebarSession">
                <!-- 1. 📁 项目树形区域 (Projects 树形折叠展开) -->
                <div class="sidebar-section projects-tree-section">
                    <ProjectSidebarTree
                        ref="projectTreeRef"
                        :all-models="allModels"
                        :active-session-id="activeTabId"
                        :active-project-id="currentNavView === 'project' ? selectedProjectId : undefined"
                        :visible-session-ids="effectiveSplit ? workbench.visibleSessionIds.value : [activeTabId]"
                        :drafts="tabs"
                        @select-project="handleSelectProject"
                        @open-session="openTreeSession"
                        @open-session-split="openTreeSessionSplit"
                        @new-project-session="handleNewProjectSession"
                        @close-session="closeTab"
                        @delete-session="requestDeleteSession"
                        @fork-session="(s) => forkSessionDirectly(s.id)"
                    />
                </div>

                <!-- 2. 💬 独立任务与对话列表 (Tasks 扁平列表) -->
                <div class="sidebar-section tasks-section" data-session-target="">
                    <div class="section-title">
                        <span>Tasks ({{ independentTabs.length }})</span>
                        <button v-if="taskSearchQuery" type="button" class="clear-search-btn" title="清空搜索" @click="taskSearchQuery = ''">✕</button>
                        <span v-else class="list-control">☷</span>
                    </div>
                    <div v-if="tabs.length > 2 || taskSearchQuery" class="task-search-bar">
                        <svg viewBox="0 0 24 24"><circle cx="11" cy="11" r="8"></circle><line x1="21" y1="21" x2="16.65" y2="16.65"></line></svg>
                        <input v-model="taskSearchQuery" type="text" placeholder="搜索历史任务..." class="task-search-input" />
                    </div>
                    <div class="task-list">
                        <div
                            v-for="tab in independentTabs"
                            :key="tab.id"
                            class="task-row"
                            :data-move-session="tab.running || renamingId === tab.id ? undefined : tab.id"
                            :data-reference-session="tab.isDraft || renamingId === tab.id ? undefined : tab.id"
                            :data-reference-title="tab.label"
                            :class="{
                                active: currentNavView === 'agent' && activeTabId === tab.id,
                                'split-visible': currentNavView === 'agent' && effectiveSplit && isTabDisplayed(tab.id) && activeTabId !== tab.id,
                                'is-draft': tab.isDraft,
                            }"
                            tabindex="0"
                            @click="selectTask(tab.id)"
                            @keydown.enter.self.prevent="selectTask(tab.id)"
                            @dblclick="startRename(tab)"
                        >
                            <span class="task-state" :class="{ running: tab.running }"></span>
                            <input
                                v-if="renamingId === tab.id"
                                v-model="renameText"
                                class="task-rename-box"
                                @blur="doRename(tab.id)"
                                @keydown.enter.prevent="doRename(tab.id)"
                                @click.stop
                            />
                            <span v-else class="task-label" :title="tab.label">{{ tab.label }}</span>
                            <button
                                type="button"
                                class="task-action-btn split-btn"
                                title="在右侧分屏打开"
                                aria-label="在右侧分屏打开"
                                @click.stop="openSessionInRightSplit(tab.id)"
                            >
                                <svg width="12" height="12" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round">
                                    <rect x="3" y="4" width="18" height="16" rx="2" />
                                    <path d="M12 4v16" />
                                </svg>
                            </button>
                            <button
                                v-if="!tab.isDraft"
                                type="button"
                                class="task-action-btn fork-btn"
                                title="分叉此任务（完整克隆全部历史与状态为新会话）"
                                @click.stop="forkSessionDirectly(tab.id)"
                            >
                                <svg width="12" height="12" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round">
                                    <circle cx="6" cy="6" r="2.5" /><circle cx="18" cy="6" r="2.5" /><circle cx="6" cy="18" r="2.5" />
                                    <path d="M6 8.5v7" /><path d="M18 8.5c0 4-4 4-8.5 5.5" />
                                </svg>
                            </button>
                            <button v-if="activeTabId === tab.id || tab.isDraft" type="button" class="task-close" title="关闭对话面板" aria-label="关闭对话面板" @click.stop="closeTab(tab.id)">×</button>
                            <button v-if="!tab.isDraft" type="button" class="task-action-btn task-delete" title="删除会话" aria-label="删除会话" @click.stop="requestDeleteSession(tab.id, tab.label)">
                                <svg width="12" height="12" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" aria-hidden="true">
                                    <path d="M3 6h18M9 6V3h6v3m4 0-1 15H6L5 6m5 4v7m4-7v7"/>
                                </svg>
                            </button>
                        </div>
                    </div>
                </div>
            </SidebarSessionDrag>

            <footer class="sidebar-footer">
                <AppUpdateControl :collapsed="sidebarCollapsed" />
                <ThemeToggle />
            </footer>
        </aside>

        <!-- 右侧主工作区 (动态切换 Agent 对话、Project 工作区、LLM 管理、插件或技能库) -->
        <main class="app-main-content">
            <!-- 📱 移动端极简顶部栏 (汉堡菜单呼出与当前标签指示) -->
            <header class="mobile-top-bar mobile-only">
                <button type="button" class="mobile-menu-trigger" @click="mobileSidebarOpen = true" title="打开菜单">
                    <svg width="20" height="20" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round">
                        <line x1="3" y1="12" x2="21" y2="12"></line>
                        <line x1="3" y1="6" x2="21" y2="6"></line>
                        <line x1="3" y1="18" x2="21" y2="18"></line>
                    </svg>
                </button>
                <div class="mobile-brand-title">
                    <span class="brand-dot">⚡</span>
                    <strong>free api</strong>
                </div>
                <button type="button" class="mobile-new-chat-btn" @click="createNewTask()" title="新建对话">
                    <svg width="18" height="18" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2">
                        <path d="M12 5v14M5 12h14" />
                    </svg>
                </button>
            </header>
            <WorkNotices v-show="currentNavView !== 'dot'" ref="workNotices" @open="openTreeSession" />
            <DotChat v-if="dotMounted" ref="dotChatRef" v-show="currentNavView === 'dot'"
                :active="currentNavView === 'dot'" :models="allModels"
                @open="openTreeSession" @models="currentNavView = 'llm'" />
            <!-- 1. 🤖 Agent 对话主面板（顶部会话 Tab + 可选左右双屏） -->
            <div
                v-show="currentNavView === 'agent'"
                ref="agentWorkspaceEl"
                class="full-view-panel agent-workbench-root"
                :class="{ 'is-split': effectiveSplit, 'is-split-dragging': Boolean(splitDrag) }"
                :style="workbenchGridStyle"
            >
                <AgentSessionTabBar
                    class="workbench-tabbar-left"
                    pane="left"
                    :tabs="effectiveSplit ? leftPaneTabs : singleBarTabs"
                    :active-id="effectiveSplit ? workbench.leftActiveId.value : activeTabId"
                    :is-split="effectiveSplit"
                    :focused="workbench.focusedPane.value === 'left'"
                    :can-split="splitLayout.canSplit"
                    @select="effectiveSplit ? workbench.openSession($event, 'left') : workbench.openSession($event)"
                    @close="handleCloseOpenTab"
                    @new-tab="createNewTask(effectiveSplit ? 'left' : undefined)"
                    @split-right="handleSplitRight"
                    @move-to-other="workbench.moveTabToPane($event, 'right')"
                    @reorder="(from, to) => workbench.reorderTab('left', from, to)"
                    @drop-from-other="(sid, to) => workbench.moveTabToPane(sid, 'left', to)"
                    @focus-pane="workbench.focusPane('left')"
                />

                <div
                    v-if="effectiveSplit"
                    class="workbench-split-divider"
                    role="separator"
                    aria-orientation="vertical"
                    tabindex="0"
                    aria-label="调整左右分栏宽度"
                    title="拖动调整分栏宽度，双击重置为均分"
                    @pointerdown="startSplitDrag"
                    @pointermove="moveSplitDrag"
                    @pointerup="endSplitDrag"
                    @pointercancel="endSplitDrag"
                    @dblclick="splitRatio = 0.5"
                    @keydown.left.prevent="nudgeSplitRatio(-0.04)"
                    @keydown.right.prevent="nudgeSplitRatio(0.04)"
                ></div>

                <AgentSessionTabBar
                    v-if="effectiveSplit"
                    class="workbench-tabbar-right"
                    pane="right"
                    :tabs="rightPaneTabs"
                    :active-id="workbench.rightActiveId.value"
                    :is-split="true"
                    :focused="workbench.focusedPane.value === 'right'"
                    :can-split="true"
                    @select="workbench.openSession($event, 'right')"
                    @close="handleCloseOpenTab"
                    @new-tab="createNewTask('right')"
                    @close-split="workbench.closeSplit(workbench.focusedPane.value)"
                    @swap-panes="workbench.swapPanes()"
                    @move-to-other="workbench.moveTabToPane($event, 'left')"
                    @reorder="(from, to) => workbench.reorderTab('right', from, to)"
                    @drop-from-other="(sid, to) => workbench.moveTabToPane(sid, 'right', to)"
                    @focus-pane="workbench.focusPane('right')"
                />

                <template v-for="tab in tabs" :key="tab.uid">
                    <div
                        v-if="activatedPanelIds.has(tab.id)"
                        v-show="isTabDisplayed(tab.id)"
                        class="agent-panel-frame"
                        :class="{
                            'is-active': activeTabId === tab.id,
                            'is-right-pane': effectiveSplit && paneSlotFor(tab.id) === 'right',
                            'is-pane-focused': effectiveSplit && paneSlotFor(tab.id) === workbench.focusedPane.value,
                        }"
                        :style="panelGridStyle(tab.id)"
                        @mousedown.capture="handlePanePointerFocus(tab.id)"
                    >
                        <AgentPanel
                            :view-active="currentNavView === 'agent' && isTabDisplayed(tab.id)"
                            :pane-focused="!effectiveSplit || paneSlotFor(tab.id) === workbench.focusedPane.value"
                            :split-active="effectiveSplit"
                            :ref="(el) => { if (el) panelRefs[tab.id] = el }"
                            :panel-id="tab.id"
                            :project-id="tab.projectId"
                            :all-models="allModels"
                            @new-session="createNewTask(paneSlotFor(tab.id))"
                            @open-plugins="currentNavView = 'plugins'"
                            @open-roles="currentNavView = 'roles'"
                            @refresh-models="loadAllModels"
                            @update:running="(val) => { tab.running = val; }"
                            @update:title="(title) => { updateTabTitle(tab.id, title); }"
                            @promoted="handleSessionPromoted"
                            @moved="handleSessionMoved"
                            @forked="handleForked"
                            @show-toast="(text, type) => showToast(text, type)"
                            :initial-draft="forkDrafts[tab.id]"
                        />
                    </div>
                </template>
            </div>

            <!-- 2. 📁 Project 工作区面板 (类似 Manus Project Dashboard) -->
            <div
                v-if="selectedProjectId && (currentNavView === 'project' || (currentNavView === 'external-agents' && externalAgentsOpenedFromProject))"
                v-show="currentNavView === 'project'"
                class="full-view-panel"
            >
                <ProjectWorkspace
                    ref="projectWorkspaceRef"
                    :project-id="selectedProjectId"
                    :view-active="currentNavView === 'project'"
                    :all-models="allModels"
                    @open-session="openTreeSession"
                    @start-task="handleStartProjectTask"
                    @project-deleted="handleProjectDeleted"
                    @delete-session="requestDeleteSession"
                    @refresh-projects="projectTreeRef?.refreshProjects()"
                    @refresh-models="loadAllModels"
                    @manage-external-agents="openExternalAgents(true)"
                />
            </div>

            <!-- 3. ⚙️ LLM 平台与模型管理面板 -->
            <div v-if="currentNavView === 'llm'" class="full-view-panel">
                <ApiManager @models-updated="loadAllModels" @back="currentNavView = 'agent'" />
            </div>

            <!-- 4. 🎭 专家工坊与角色卡配置 -->
            <div v-if="currentNavView === 'roles'" class="full-view-panel">
                <RoleManagerView @open-child-workflow="currentNavView = 'child-workflow'" />
            </div>

            <div v-if="currentNavView === 'child-workflow'" class="full-view-panel"><ChildWorkflowView /></div>

            <div v-if="currentNavView === 'external-agents'" class="full-view-panel">
                <ExternalAgentsView :can-return-to-project="externalAgentsOpenedFromProject" @return-to-project="currentNavView = 'project'" />
            </div>

            <!-- 5. 🔌 插件与技能库 -->
            <div v-if="currentNavView === 'plugins'" class="full-view-panel">
                <PluginView @back="currentNavView = 'agent'" />
            </div>

            <!-- 6. ⏱️ Scheduled 定时任务 -->
            <div v-if="currentNavView === 'scheduled'" class="full-view-panel">
                <ScheduledView />
            </div>

            <!-- 7. 📱 微信绑定与通道配置 -->
            <div v-if="currentNavView === 'wechat'" class="full-view-panel">
                <WeChatBindView />
            </div>
        </main>

        <!-- 🌟 全屏智能拖拽悬停毛玻璃蒙层 -->
        <transition name="fade-drop">
            <div v-if="isDraggingOver" class="global-drag-overlay" :class="`view-${currentNavView}`">
                <div class="drag-glass-card">
                    <div class="drag-icon-pulse">
                        <span v-if="currentNavView === 'project'">📁</span>
                        <span v-else>📥</span>
                    </div>
                    <div class="drag-text-group">
                        <h3 v-if="currentNavView === 'project'">松开将数据文件添加至项目受管资源</h3>
                        <h3 v-else-if="currentNavView === 'dot'">松开将文件添加到 Dot 草稿，发送前可选择后台工作</h3>
                        <h3 v-else>松开将文件附加至当前会话</h3>
                        <p>
                            <span class="hint-highlight">💡 无论何处，拖入文件夹将自动识别并创建/导入本地新项目</span>
                        </p>
                        <div class="drag-badge-tags">
                            <span>🖼️ 图片视觉预览</span>
                            <span>📊 Excel / Word / PDF</span>
                            <span>💻 代码工程与日志</span>
                            <span>📁 本地项目文件夹</span>
                        </div>
                    </div>
                </div>
            </div>
        </transition>

        <!-- 🌟 全局轻量浮动操作 Toast -->
        <transition name="toast-slide">
            <div v-if="floatingToast" class="global-floating-toast" :class="`is-${floatingToast.type}`">
                <span class="toast-icon">
                    <template v-if="floatingToast.type === 'success'">✓</template>
                    <template v-else-if="floatingToast.type === 'warning'">⚠️</template>
                    <template v-else>ℹ️</template>
                </span>
                <span class="toast-text">{{ floatingToast.text }}</span>
            </div>
        </transition>
    </div>
</template>

<script setup lang="ts">
import { useElementSize, useStorage, useWindowSize } from "@vueuse/core";
import { navigationDefault, navigationLayout, navigationMin, splitDividerWidth, splitPaneLayout } from "../components/agent/workbenchLayout";
import { useSessionWorkbench, type WorkbenchPane } from "../components/agent/useSessionWorkbench";
import SidebarSessionDrag from "../components/agent/SidebarSessionDrag.vue";
import WorkNotices from "../components/agent/WorkNotices.vue";
import type { ConversationReference } from "../components/agent/conversationReferences";
import AgentSessionTabBar, { type SessionTabBarItem } from "../components/agent/AgentSessionTabBar.vue";
import { computed, defineAsyncComponent, nextTick, onMounted, onUnmounted, reactive, ref, watch } from "vue";
import { invoke } from "@tauri-apps/api/core";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";
import { ask } from "@tauri-apps/plugin-dialog";
import AgentPanel from "../components/AgentPanel.vue";
import AppUpdateControl from "../components/AppUpdateControl.vue";
import ThemeToggle from "../components/common/ThemeToggle.vue";
import ProjectSidebarTree, { type AgentProject, type TreeSessionItem } from "../components/ProjectSidebarTree.vue";
import ProjectWorkspace from "../components/ProjectWorkspace.vue";
import { useGlobalFileDrop, type DraggedPathItem } from "../composables/useGlobalFileDrop";
import { fillDefaultModelRoutes } from "../composables/useModelRoutingPreferences";
import { createSerialRefresher } from "../components/agent/delegatedTaskState";

const ApiManager = defineAsyncComponent(() => import("./ApiManager.vue"));
const PluginView = defineAsyncComponent(() => import("./PluginView.vue"));
const WeChatBindView = defineAsyncComponent(() => import("./WeChatBindView.vue"));
const ScheduledView = defineAsyncComponent(() => import("./ScheduledView.vue"));
const ChildWorkflowView = defineAsyncComponent(() => import("./ChildWorkflowView.vue"));
const RoleManagerView = defineAsyncComponent(() => import("./RoleManagerView.vue"));
const ExternalAgentsView = defineAsyncComponent(() => import("./ExternalAgentsView.vue"));

import type { AgentModelOption as ModelOption } from "../components/agent/types";
interface ChatSessionRow { id: string; title: string; model_id: string; created_at: string; updated_at: string; message_count: number; project_id?: string | null; }
interface TabInfo { uid: string; id: string; label: string; running: boolean; projectId?: string; isDraft?: boolean; dotSubtask?: boolean; }
interface FloatingToast { id: number; text: string; type: "success" | "info" | "warning"; }

const DotChat = defineAsyncComponent(() => import("../components/dot/DotChat.vue"));
const dotChatRef = ref<{ attachFiles: (paths: string[]) => void } | null>(null);
const dotMounted = ref(false);
const dotUnread = ref(false);
const currentNavView = ref<"agent" | "dot" | "project" | "llm" | "roles" | "child-workflow" | "external-agents" | "plugins" | "scheduled" | "wechat">("agent");
function openDot() {
    dotMounted.value = true;
    currentNavView.value = "dot";
    dotUnread.value = false;
    mobileSidebarOpen.value = false;
}
const selectedProjectId = ref<string>("");
const externalAgentsOpenedFromProject = ref(false);
const allModels = ref<ModelOption[]>([]);
const desktopCollapsed = ref(false);
const sidebarWidth = useStorage("agent.navigation-width", navigationDefault);
const { width: viewportWidth } = useWindowSize();
const sidebarDrag = ref<{ pointer: number; offset: number; width: number } | null>(null);
const navigation = computed(() => navigationLayout(viewportWidth.value, sidebarDrag.value?.width ?? sidebarWidth.value));

function startSidebarDrag(event: PointerEvent) {
    if (!event.isPrimary || event.button !== 0 || sidebarDrag.value) return;
    (event.currentTarget as HTMLElement).setPointerCapture(event.pointerId);
    const width = navigation.value.width;
    sidebarDrag.value = { pointer: event.pointerId, offset: event.clientX - width, width };
}
function moveSidebarDrag(event: PointerEvent) {
    const drag = sidebarDrag.value;
    if (drag?.pointer === event.pointerId) drag.width = event.clientX - drag.offset;
}
function endSidebarDrag(event: PointerEvent) {
    if (sidebarDrag.value?.pointer !== event.pointerId) return;
    sidebarWidth.value = navigation.value.width;
    sidebarDrag.value = null;
}

const mobileSidebarOpen = ref(false);
const sidebarCollapsed = computed(() => desktopCollapsed.value && viewportWidth.value > 768);
watch(() => viewportWidth.value > 768, desktop => {
    if (desktop) mobileSidebarOpen.value = false;
});
const projectNamesById = ref<Record<string, string>>({});
function syncProjectNames(list?: AgentProject[]) {
    if (!Array.isArray(list)) return;
    const next: Record<string, string> = {};
    for (const project of list) {
        if (project?.id && project?.name) next[project.id] = project.name;
    }
    projectNamesById.value = next;
}
async function loadProjectNames() {
    try {
        const list = await invoke<AgentProject[]>("list_agent_projects");
        syncProjectNames(list);
    } catch {
        // Ignore project listing failures when running outside Tauri.
    }
}
const renamingId = ref<string | null>(null);
const renameText = ref("");
const tabs = ref<TabInfo[]>([]);
const workbench = useSessionWorkbench();
const activeTabId = computed({
    get: () => workbench.activeSessionId.value,
    set: (id: string) => {
        if (id) workbench.openSession(id);
    },
});
const taskSearchQuery = ref("");
const panelRefs = reactive<Record<string, any>>({});
// AgentPanel 懒挂载：只有被激活过的 tab 才渲染面板。每个 panel 挂载即拉取历史消息、
// 注册事件监听——全量挂载数百条会话会拖垮启动。watch visibleSessionIds 覆盖单栏及双屏激活路径。
const activatedPanelIds = reactive(new Set<string>());
watch(
    () => workbench.visibleSessionIds.value,
    (ids) => {
        for (const id of ids) {
            if (id) activatedPanelIds.add(id);
        }
    },
    { immediate: true },
);

const agentWorkspaceEl = ref<HTMLElement | null>(null);
// 只在点击时切换一次布局。阅读区按新旧中心的差值平移，不在动画中逐帧改变宽度。
let sidebarMotion: Animation | undefined;
async function toggleSidebar() {
    const column = currentNavView.value === "agent" && !workbench.isSplit.value
        && !window.matchMedia("(prefers-reduced-motion: reduce)").matches
        ? agentWorkspaceEl.value?.querySelector<HTMLElement>(".agent-panel-frame.is-active .chat-column")
        : null;
    const before = column?.getBoundingClientRect();
    sidebarMotion?.cancel();
    sidebarMotion = undefined;
    desktopCollapsed.value = !desktopCollapsed.value;
    await nextTick();
    if (!column?.isConnected || !before?.width || !column.animate) return;
    const after = column.getBoundingClientRect();
    const dx = (before.left + before.right - after.left - after.right) / 2;
    if (!dx || !after.width) return;
    const motion = column.animate(
        [{ transform: `translateX(${dx}px)` }, { transform: "none" }],
        { duration: 180, easing: "cubic-bezier(.2, .8, .2, 1)" },
    );
    sidebarMotion = motion;
    motion.onfinish = () => {
        if (sidebarMotion === motion) sidebarMotion = undefined;
    };
}

const { width: agentWorkspaceWidth } = useElementSize(agentWorkspaceEl);
const effectiveWorkspaceWidth = computed(() => {
    if (agentWorkspaceWidth.value > 0) return agentWorkspaceWidth.value;
    const navW = sidebarCollapsed.value ? 64 : navigation.value.width;
    return Math.max(0, viewportWidth.value - navW);
});
const splitRatio = useStorage("agent.split-ratio", 0.5);
const splitDrag = ref<{ pointer: number; startX: number; startLeft: number; ratio: number } | null>(null);
const splitLayout = computed(() =>
    splitPaneLayout(effectiveWorkspaceWidth.value, splitDrag.value?.ratio ?? splitRatio.value),
);
const effectiveSplit = computed(() => workbench.isSplit.value && splitLayout.value.canSplit);

const workbenchGridStyle = computed(() => {
    if (!effectiveSplit.value) {
        return {
            gridTemplateColumns: "minmax(0, 1fr)",
            gridTemplateRows: "auto minmax(0, 1fr)",
        };
    }
    return {
        gridTemplateColumns: `${splitLayout.value.leftWidth}px ${splitDividerWidth}px minmax(0, 1fr)`,
        gridTemplateRows: "auto minmax(0, 1fr)",
    };
});

function toBarItems(ids: string[]): SessionTabBarItem[] {
    const map = new Map(tabs.value.map((t) => [t.id, t]));
    const items: SessionTabBarItem[] = [];
    for (const id of ids) {
        const tab = map.get(id);
        if (!tab) continue;
        items.push({
            id: tab.id,
            label: tab.label,
            running: tab.running,
            isDraft: tab.isDraft,
            projectId: tab.projectId,
            projectName: tab.projectId ? projectNamesById.value[tab.projectId] : undefined,
        });
    }
    return items;
}

const leftPaneTabs = computed(() => toBarItems(workbench.leftTabIds.value));
const rightPaneTabs = computed(() => toBarItems(workbench.rightTabIds.value));
const singleBarTabs = computed(() => toBarItems(workbench.allOpenTabIds.value));

function isTabDisplayed(id: string): boolean {
    if (!id) return false;
    if (!effectiveSplit.value) {
        return id === activeTabId.value;
    }
    return id === workbench.leftActiveId.value || id === workbench.rightActiveId.value;
}

function paneSlotFor(id: string): WorkbenchPane {
    if (effectiveSplit.value && workbench.paneOf(id) === "right") {
        return "right";
    }
    return "left";
}

function panelGridStyle(id: string) {
    if (!effectiveSplit.value) {
        return { gridColumn: "1", gridRow: "2" };
    }
    return {
        gridColumn: paneSlotFor(id) === "right" ? "3" : "1",
        gridRow: "2",
    };
}

function handlePanePointerFocus(id: string) {
    if (!effectiveSplit.value) return;
    workbench.focusPane(paneSlotFor(id));
}

function startSplitDrag(event: PointerEvent) {
    if (!event.isPrimary || event.button !== 0 || !effectiveSplit.value || splitDrag.value) return;
    (event.currentTarget as HTMLElement).setPointerCapture(event.pointerId);
    splitDrag.value = {
        pointer: event.pointerId,
        startX: event.clientX,
        startLeft: splitLayout.value.leftWidth,
        ratio: splitLayout.value.ratio,
    };
}

function moveSplitDrag(event: PointerEvent) {
    const drag = splitDrag.value;
    if (!drag || drag.pointer !== event.pointerId) return;
    const usable = Math.max(1, effectiveWorkspaceWidth.value - splitDividerWidth);
    const nextLeft = drag.startLeft + (event.clientX - drag.startX);
    drag.ratio = nextLeft / usable;
}

function endSplitDrag(event: PointerEvent) {
    if (splitDrag.value?.pointer !== event.pointerId) return;
    splitRatio.value = splitLayout.value.ratio;
    splitDrag.value = null;
}

function nudgeSplitRatio(delta: number) {
    if (!effectiveSplit.value) return;
    splitRatio.value = Math.min(0.75, Math.max(0.25, splitLayout.value.ratio + delta));
}
const projectTreeRef = ref<InstanceType<typeof ProjectSidebarTree> | null>(null);
const projectWorkspaceRef = ref<InstanceType<typeof ProjectWorkspace> | null>(null);
watch(() => projectTreeRef.value?.projects, (list) => syncProjectNames(list), { immediate: true, deep: true });

const floatingToast = ref<FloatingToast | null>(null);
let toastTimer: ReturnType<typeof setTimeout> | null = null;

function showToast(text: string, type: "success" | "info" | "warning" = "success") {
    if (toastTimer) clearTimeout(toastTimer);
    floatingToast.value = { id: Date.now(), text, type };
    toastTimer = setTimeout(() => {
        floatingToast.value = null;
    }, 3500);
}

async function handleGlobalDrop(paths: string[]) {
    if (!paths || paths.length === 0) return;
    try {
        const items = await invoke<DraggedPathItem[]>("inspect_dragged_paths", { paths });
        if (!items || items.length === 0) return;

        // 1. 优先检查是否包含文件夹 (Directory)
        const dirItem = items.find((i) => i.is_dir);
        if (dirItem) {
            // 无论当前在哪个页面，拖入文件夹一律触发创建/导入本地项目
            desktopCollapsed.value = false;
            projectTreeRef.value?.promptCreateProjectWithDir(dirItem.path);
            showToast(`已识别本地项目目录: ${dirItem.name}，请确认导入`, "info");
            return;
        }

        // 2. 全为文件：提取有效路径
        const validFilePaths = items.filter((i) => !i.is_dir && i.exists).map((i) => i.path);
        if (validFilePaths.length === 0) {
            showToast("拖入的文件不存在或已被移除", "warning");
            return;
        }

        // 2a. 场景 A: 当前在项目详情工作区 (Project Workspace)
        if (currentNavView.value === "project" && selectedProjectId.value) {
            const count = await projectWorkspaceRef.value?.addResourcesByPaths(validFilePaths);
            const prj = projectWorkspaceRef.value?.project;
            const prjName = prj?.name || "当前项目";
            showToast(`已成功为【${prjName}】导入 ${count || validFilePaths.length} 个数据文件`, "success");
            return;
        }

        // 2b. 场景 B: 当前在 Agent 对话主面板
        if (currentNavView.value === "agent" && activeTabId.value) {
            const panel = panelRefs[activeTabId.value];
            if (panel && typeof panel.attachFiles === "function") {
                const count = await panel.attachFiles(validFilePaths);
                showToast(`已为当前会话附加 ${count || validFilePaths.length} 个文件`, "success");
                return;
            }
        }

        if (currentNavView.value === "dot") {
            if (dotChatRef.value) dotChatRef.value.attachFiles(validFilePaths);
            else showToast("Dot 还在加载，请稍后再拖入附件。", "info");
            return;
        }
        // 2c. 场景 C: 其他视图或无活跃会话，自动切回对话并附加
        currentNavView.value = "agent";
        if (!activeTabId.value) {
            createNewTask();
        }
        await nextTick();
        setTimeout(async () => {
            const panel = panelRefs[activeTabId.value];
            if (panel && typeof panel.attachFiles === "function") {
                const count = await panel.attachFiles(validFilePaths);
                showToast(`已切换至会话并附加 ${count || validFilePaths.length} 个文件`, "success");
            }
        }, 150);
    } catch (err) {
        console.error("处理拖拽文件失败:", err);
        showToast("处理拖拽文件失败: " + String(err), "warning");
    }
}

const { isDraggingOver } = useGlobalFileDrop({
    onDropPaths: handleGlobalDrop,
});

// 独立会话列表过滤：只保留未与任何项目绑定的独立任务
const independentTabs = computed(() => {
    const query = taskSearchQuery.value.trim().toLowerCase();
    return tabs.value.filter((tab) => {
        if (tab.projectId || tab.dotSubtask) return false;
        if (!query) return true;
        return tab.label.toLowerCase().includes(query) || tab.id.toLowerCase().includes(query);
    });
});

function asTab(session: ChatSessionRow, projectId?: string): TabInfo {
    return {
        uid: `tab-${session.id}`,
        id: session.id,
        label: session.title || "未命名对话",
        running: false,
        projectId: projectId ?? session.project_id ?? undefined,
        isDraft: false
    };
}

// 点击项目节点：切换到 Manus 风格的 Project 工作区主面板
function handleSelectProject(project: AgentProject) {
    selectedProjectId.value = project.id;
    currentNavView.value = "project";
}

function openExternalAgents(fromProject: boolean) {
    externalAgentsOpenedFromProject.value = fromProject;
    mobileSidebarOpen.value = false;
    currentNavView.value = "external-agents";
}

function handleProjectDeleted(deletedProjectId: string) {
    if (selectedProjectId.value === deletedProjectId) {
        selectedProjectId.value = "";
        currentNavView.value = "agent";
    }
    projectTreeRef.value?.refreshProjects();
    void loadProjectNames();
}

// 在 Project 工作区直接发起任务
async function handleStartProjectTask(projectId: string, goal: string) {
    const draftId = `draft-${Date.now()}`;
    tabs.value.unshift({
        uid: `tab-${draftId}`,
        id: draftId,
        label: "新对话",
        running: false,
        projectId: projectId,
        isDraft: true,
    });
    activeTabId.value = draftId;
    currentNavView.value = "agent";

    if (goal.trim()) {
        await nextTick();
        setTimeout(() => {
            const panel = panelRefs[draftId];
            if (panel) {
                if (typeof panel.runAgent === "function") {
                    void panel.runAgent(goal.trim());
                } else if (panel.session?.runAgent) {
                    void panel.session.runAgent(goal.trim());
                }
            }
        }, 50);
    }
}

let draftSeq = 0;
function nextDraftId() {
    let id = `draft-${Date.now()}`;
    if (tabs.value.some((t) => t.id === id)) {
        id = `${id}-${++draftSeq}`;
    }
    return id;
}

// 新建独立对话：未发消息前仅在前端保留草稿，不写数据库
function createNewTask(targetPane?: WorkbenchPane) {
    currentNavView.value = "agent";
    const target = targetPane ?? (effectiveSplit.value ? workbench.focusedPane.value : "left");
    const existingDraft = tabs.value.find((t) => {
        if (t.projectId || !t.isDraft || t.running) return false;
        const pane = workbench.paneOf(t.id);
        return pane === null || pane === target;
    });
    if (existingDraft) {
        workbench.openSession(existingDraft.id, target);
        return;
    }
    const draftId = nextDraftId();
    tabs.value.unshift({
        uid: `tab-${draftId}`,
        id: draftId,
        label: "新对话",
        running: false,
        isDraft: true,
    });
    workbench.openSession(draftId, target);
}

function handleSplitRight() {
    if (!splitLayout.value.canSplit) {
        showToast("当前窗口较窄，拉宽窗口或收起左侧栏后可开启左右分屏", "info");
        return;
    }
    const leftSet = new Set(workbench.leftTabIds.value);
    const fallback = tabs.value.find((t) => !leftSet.has(t.id) && !t.dotSubtask && !t.isDraft)
        ?? tabs.value.find((t) => !leftSet.has(t.id) && !t.dotSubtask);
    const res = workbench.splitRight(fallback?.id);
    if (res.status === "needs_new_draft") {
        createNewTask("right");
    }
}

function openSessionInRightSplit(sessionId: string) {
    currentNavView.value = "agent";
    if (!splitLayout.value.canSplit) {
        showToast("当前窗口较窄，拉宽窗口或收起左侧栏后可开启左右分屏", "info");
        workbench.openSession(sessionId, "left");
        return;
    }
    const res = workbench.openSession(sessionId, "right");
    if (res.status === "already_sole_left") {
        showToast("该会话已在左侧显示，请选择另一个会话在右侧分屏打开", "info");
    }
}

function openTreeSessionSplit(session: TreeSessionItem) {
    const existing = tabs.value.find((tab) => tab.id === session.id);
    if (!existing) {
        tabs.value.unshift({
            uid: `tab-${session.id}`,
            id: session.id,
            label: session.title || "未命名对话",
            running: false,
            isDraft: session.isDraft,
            projectId: session.projectId,
        });
    } else {
        if (session.projectId && !existing.projectId) {
            existing.projectId = session.projectId;
        }
        if (session.title && (existing.label === "未命名对话" || !existing.label)) {
            existing.label = session.title;
        }
    }
    openSessionInRightSplit(session.id);
}

// 在项目下新建对话：未发消息前仅在前端保留草稿，绑定该项目
function handleNewProjectSession(project: AgentProject) {
    currentNavView.value = "agent";
    const existingDraft = tabs.value.find((t) => t.projectId === project.id && t.isDraft && !t.running);
    if (existingDraft) {
        activeTabId.value = existingDraft.id;
        return;
    }
    const draftId = `draft-${Date.now()}`;
    tabs.value.unshift({
        uid: `tab-${draftId}`,
        id: draftId,
        label: "新对话",
        running: false,
        projectId: project.id,
        isDraft: true,
    });
    activeTabId.value = draftId;
}

// 打开树形菜单中的会话
function openTreeSession(session: TreeSessionItem) {
    const existing = tabs.value.find((tab) => tab.id === session.id);
    if (!existing) {
        tabs.value.unshift({
            uid: `tab-${session.id}`,
            id: session.id,
            label: session.title || "未命名对话",
            running: false,
            isDraft: session.isDraft,
            projectId: session.projectId,
            dotSubtask: session.dotSubtask,
        });
    } else {
        // 已存在的 tab 提到最前——增量合并后新会话沉在列表末尾，
        // 打开（含 fork 落地）必须保证其在 Tasks 顶部可见
        const idx = tabs.value.indexOf(existing);
        if (idx > 0) {
            tabs.value.splice(idx, 1);
            tabs.value.unshift(existing);
        }
        if (session.projectId && !existing.projectId) {
            existing.projectId = session.projectId;
        }
        if (session.title && (existing.label === "未命名对话" || !existing.label)) {
            existing.label = session.title;
        }
    }
    activeTabId.value = session.id;
    currentNavView.value = "agent";
}

// ⑂ 分叉产物：打开新会话 tab，并把分叉点消息正文预填进它的输入框
interface ForkReport {
    new_session_id: string;
    title: string;
    prompt_seed?: string | null;
}
const forkDrafts = ref<Record<string, string>>({});
async function handleForked(payload: { sessionId: string; title: string; promptSeed?: string | null }) {
    if (payload.promptSeed) {
        forkDrafts.value[payload.sessionId] = payload.promptSeed;
    }
    await loadSessions();
    openTreeSession({ id: payload.sessionId, title: payload.title, isDraft: false });
    projectTreeRef.value?.refreshProjects();
    showToast(payload.promptSeed ? "已成功在此分叉新会话" : "已成功克隆并打开新会话", "success");
}

async function forkSessionDirectly(sessionId: string) {
    if (sessionId.startsWith("draft-")) return;
    const tab = tabs.value.find((t) => t.id === sessionId);
    if (tab?.running) {
        showToast("该会话正在执行任务，请等待完成或停止后再分叉", "warning");
        return;
    }
    try {
        const report = await invoke<ForkReport>("fork_agent_session", {
            sessionId,
            beforeMessageId: null,
            beforeTimestampMs: null,
            upToMessageId: null,
            upToTimestampMs: null,
        });
        await handleForked({
            sessionId: report.new_session_id,
            title: report.title,
            promptSeed: report.prompt_seed,
        });
    } catch (e) {
        console.error("[forkSessionDirectly] failed:", e);
        showToast("分叉会话失败: " + String(e), "warning");
    }
}

// 草稿会话在用户发送第一条消息后成功持久化，升级为正式数据库会话
function handleSessionPromoted(oldId: string, newId: string, title: string, projectId?: string) {
    const tab = tabs.value.find((t) => t.id === oldId);
    if (tab) {
        tab.id = newId;
        tab.label = title;
        tab.isDraft = false;
        if (projectId) tab.projectId = projectId;
        activatedPanelIds.delete(oldId);
        activatedPanelIds.add(newId);
    }
    workbench.promoteSession(oldId, newId);
    if (panelRefs[oldId]) {
        panelRefs[newId] = panelRefs[oldId];
        delete panelRefs[oldId];
    }
    projectTreeRef.value?.refreshProjects();
}

function referenceSidebarSession(item: ConversationReference, destination: string) {
    if (currentNavView.value !== "agent" || !isTabDisplayed(destination) || item.session_id === destination) return;
    handlePanePointerFocus(destination);
    panelRefs[destination]?.referenceConversation(item);
}

const movingSessions = new Set<string>();
async function moveSidebarSession(id: string, previous?: string, target?: string) {
    if (previous === target || movingSessions.has(id)) return;
    const tab = tabs.value.find(t => t.id === id);
    if (tab?.running || channelRuns.has(id)) {
        showToast("任务结束后可移动对话", "info");
        return;
    }
    if (tab?.isDraft) {
        // Drafts acquire their project on first save. Keep the existing editor and text.
        tab.projectId = target;
        projectTreeRef.value?.sessionMoved(id, previous, target);
        if (!target) taskSearchQuery.value = "";
        return;
    }
    movingSessions.add(id);
    try {
        await invoke("move_agent_session_to_project", {
            sessionId: id, previousProjectId: previous ?? null, projectId: target ?? null,
        });
        handleSessionMoved(id, target, previous);
    } catch (error) {
        showToast(`移动对话失败：${String(error)}`, "warning");
        scheduleSidebarRefresh(id);
    } finally {
        movingSessions.delete(id);
    }
}

function handleSessionMoved(id: string, project?: string, previous?: string) {
    sessionListRequest++;
    const tab = tabs.value.find(t => t.id === id);
    previous ??= tab?.projectId;
    if (tab) tab.projectId = project;
    if (!project) {
        taskSearchQuery.value = "";
        if (tab) tabs.value = [tab, ...tabs.value.filter(t => t !== tab)];
    }
    projectTreeRef.value?.sessionMoved(id, previous, project);
    if (selectedProjectId.value && [previous, project].includes(selectedProjectId.value)) {
        void projectWorkspaceRef.value?.loadProject();
    }
    scheduleSidebarRefresh(id);
    showToast(project ? "已移动对话，聊天记录已保留" : "已移回 Tasks，聊天记录已保留", "success");
}

let sessionListRequest = 0;
function handleSessionDeleted(sessionId: string) {
    // A listing read before deletion cannot put the removed row back.
    sessionListRequest++;
    const index = tabs.value.findIndex((t) => t.id === sessionId);
    if (index >= 0) {
        tabs.value.splice(index, 1);
        activatedPanelIds.delete(sessionId);
        delete panelRefs[sessionId];
        delete forkDrafts.value[sessionId];
    }
    const stillHasOpen = workbench.pruneDeleted(sessionId);
    if (!stillHasOpen) {
        const fallback = tabs.value.find((t) => !t.isDraft && !t.dotSubtask) ?? tabs.value.find(t => !t.dotSubtask);
        if (fallback) {
            workbench.openSession(fallback.id, "left");
        }
    }
}

function selectTask(tabId: string) {
    activeTabId.value = tabId;
    currentNavView.value = "agent";
}

let modelLoadSequence = 0;
async function loadAllModels() {
    const sequence = ++modelLoadSequence;
    try {
        const models = await invoke<ModelOption[]>("get_all_models_with_platform");
        if (sequence === modelLoadSequence) {
            fillDefaultModelRoutes(models);
            allModels.value = models;
        }
    } catch {
        // Keep the last successful catalog if a refresh fails.
    }
}

function extractSmartTitle(text: string): string {
    const trimmed = text.trim();
    if (!trimmed) return "";
    const clean = trimmed
        .replace(/^[\{\[\"\'\s#\->`]+/, "")
        .replace(/^(你好[呀啊吗~！!，,]*|请问[一下]*|请帮我[一下]*|帮我[一下]*|我想[要]*|请[您]*)+/i, "")
        .replace(/[\r\n]+/g, " ")
        .trim();
    if (!clean) return trimmed.slice(0, 18);
    if (clean.length <= 20) return clean;
    return `${clean.slice(0, 19)}…`;
}

async function backfillSessionTitles(sessions: ChatSessionRow[]) {
    for (const session of sessions) {
        if (!session.title || session.title.startsWith("Agent 任务") || session.title.startsWith("未命名") || session.title.includes("#")) {
            try {
                const firstGoal = await invoke<string | null>("get_session_first_goal", { sessionId: session.id });
                const smartTitle = firstGoal && extractSmartTitle(firstGoal);
                if (smartTitle && smartTitle !== session.title) {
                    session.title = smartTitle;
                    await invoke("rename_session", { id: session.id, title: smartTitle });
                    const tab = tabs.value.find((t) => t.id === session.id);
                    if (tab) tab.label = smartTitle;
                    continue;
                }
                const msgs = await invoke<any[]>("get_messages", { sessionId: session.id });
                if (msgs && msgs.length > 0) {
                    const userMsg = msgs.find((m) => m.role === "user");
                    if (userMsg && userMsg.content) {
                        const smartTitle = extractSmartTitle(userMsg.content);
                        if (smartTitle && smartTitle !== session.title) {
                            session.title = smartTitle;
                            await invoke("rename_session", { id: session.id, title: smartTitle });
                            const tab = tabs.value.find((t) => t.id === session.id);
                            if (tab) tab.label = smartTitle;
                        }
                    }
                }
            } catch {
                // 忽略单个读取错误
            }
        }
    }
}

async function loadSessions() {
    const request = ++sessionListRequest;
    try {
        const sessions = await invoke<ChatSessionRow[]>("get_sessions");
        if (request !== sessionListRequest) return;
        
        // 增量合并现有 tabs：草稿与已激活(用户打开过)的 tab 永久保留——项目会话掉出
        // get_sessions 的 LIMIT 窗口也绝不被轮询踢掉并重置 activeTabId；
        // 仅驱逐"从未激活且已不在会话列表中"的纯列表条目（已删除会话的墓碑）
        const sessionIds = new Set(sessions.map((s) => s.id));
        const existingTabs = tabs.value.filter(
            (t) => t.isDraft || activatedPanelIds.has(t.id) || sessionIds.has(t.id)
        );
        const existingMap = new Map(existingTabs.map((t) => [t.id, t]));
        
        for (const s of sessions) {
            const existing = existingMap.get(s.id);
            if (existing) {
                // A promoted subtask keeps the same panel, session and run.
                existing.dotSubtask = false;
                if (s.project_id !== undefined) existing.projectId = s.project_id ?? undefined;
                if (s.title && s.title !== existing.label && !existing.label.includes("…")) {
                    existing.label = s.title;
                }
            } else {
                const newTab = asTab(s);
                existingTabs.push(newTab);
                existingMap.set(s.id, newTab);
            }
        }
        tabs.value = existingTabs;
        if (!tabs.value.length) {
            createNewTask();
            return;
        }
        workbench.syncAvailable(new Set(tabs.value.map((t) => t.id)), tabs.value.find(t => !t.dotSubtask)?.id);
        void backfillSessionTitles(sessions);
    } catch {}
}

function handleCloseOpenTab(id: string) {
    const tab = tabs.value.find((item) => item.id === id);
    if (!tab) {
        workbench.closeOpenTab(id);
        return;
    }
    if (tab.isDraft && tab.running) return;
    const stillHasOpen = workbench.closeOpenTab(id);
    if (tab.isDraft) {
        const idx = tabs.value.findIndex((t) => t.id === id);
        if (idx >= 0) tabs.value.splice(idx, 1);
        activatedPanelIds.delete(id);
        delete panelRefs[id];
        delete forkDrafts.value[id];
    }
    if (!stillHasOpen) {
        const fallback = tabs.value.find((t) => t.id !== id && !t.dotSubtask);
        if (fallback) {
            workbench.openSession(fallback.id, "left");
        } else {
            createNewTask("left");
        }
    }
}

function closeTab(id: string) {
    handleCloseOpenTab(id);
}

const pendingSessionDeletes = new Set<string>();
async function requestDeleteSession(id: string, title: string, projectId?: string) {
    if (pendingSessionDeletes.has(id)) return;
    if (tabs.value.find(tab => tab.id === id)?.running) {
        showToast("这个会话还有任务在运行，请先停止或等它结束。", "warning");
        return;
    }
    pendingSessionDeletes.add(id);
    try {
        if (!await ask(`永久删除「${title}」及其历史记录和附件？`, {
            title: "删除会话", kind: "warning", okLabel: "永久删除", cancelLabel: "取消",
        })) return;
        await invoke("delete_session", { id });
        handleSessionDeleted(id);
        if (!tabs.value.length) createNewTask();
        if (projectId) {
            void projectTreeRef.value?.refreshProjectSessions([projectId]);
            if (selectedProjectId.value === projectId) void projectWorkspaceRef.value?.loadProject();
        }
    } catch (error) {
        showToast(`删除会话失败：${String(error)}`, "warning");
    } finally {
        pendingSessionDeletes.delete(id);
    }
}

function startRename(tab: TabInfo) {
    if (tab.isDraft) return;
    renamingId.value = tab.id;
    renameText.value = tab.label;
    nextTick(() => (document.querySelector(".task-rename-box") as HTMLInputElement | null)?.focus());
}

async function doRename(id: string) {
    if (renamingId.value !== id) return;
    const title = renameText.value.trim();
    renamingId.value = null;
    if (!title) return;
    await invoke("rename_session", { id, title });
    const tab = tabs.value.find((item) => item.id === id);
    if (tab) tab.label = title;
    projectTreeRef.value?.refreshProjects();
}

async function updateTabTitle(id: string, newTitle: string) {
    const tab = tabs.value.find((item) => item.id === id);
    if (!tab) return;
    const cleanTitle = newTitle.trim();
    if (!cleanTitle || tab.label === cleanTitle) return;
    tab.label = cleanTitle;
    if (!id.startsWith("draft-")) {
        await invoke("rename_session", { id, title: cleanTitle });
    }
    projectTreeRef.value?.refreshProjects();
}

let unlistenRunStarted: UnlistenFn | undefined;
let unlistenRunDone: UnlistenFn | undefined;
let unlistenSessionChanged: UnlistenFn | undefined;
let sidebarPollTimer: number | undefined;
let sidebarDebounce: number | undefined;
let mounted = true;
const changedSessions = new Set<string>();
const promotedSessions = new Set<string>();
const channelRuns = new Map<string, string>();

const refreshSidebar = createSerialRefresher(async () => {
    if (!mounted) return;
    const ids = [...changedSessions];
    changedSessions.clear();
    const projectIds = new Set<string>();
    for (const tab of tabs.value) {
        if (tab.projectId && ids.includes(tab.id)) projectIds.add(tab.projectId);
    }
    await loadSessions();
    if (!mounted) return;
    for (const id of ids) {
        const tab = tabs.value.find(item => item.id === id);
        if (tab?.projectId) projectIds.add(tab.projectId);
        if (tab && channelRuns.has(id)) tab.running = true;
        // Place a promoted task at the top without switching out of Dot.
        if (promotedSessions.delete(id) && tab && !tab.dotSubtask) {
            const index = tabs.value.indexOf(tab);
            if (index > 0) tabs.value.unshift(...tabs.value.splice(index, 1));
        }
    }
    await Promise.all([
        loadProjectNames(),
        projectTreeRef.value?.refreshProjects(false),
        projectTreeRef.value?.refreshProjectSessions(projectIds),
    ]);
});

const workNotices = ref<InstanceType<typeof WorkNotices>>();

function scheduleSidebarRefresh(sessionId: string) {
    if (!mounted) return;
    changedSessions.add(sessionId);
    if (sidebarDebounce !== undefined) return;
    sidebarDebounce = window.setTimeout(() => {
        sidebarDebounce = undefined;
        void refreshSidebar.request();
    }, 80);
}

onMounted(async () => {
    try {
        unlistenRunStarted = await listen<{ session_id: string; run_id: string }>("channel-run-started", ({ payload }) => {
            if (!mounted || !payload?.session_id) return;
            channelRuns.set(payload.session_id, payload.run_id);
            const tab = tabs.value.find(item => item.id === payload.session_id);
            if (tab) tab.running = true;
            scheduleSidebarRefresh(payload.session_id);
        });
        unlistenRunDone = await listen<{ session_id: string; run_id?: string }>("channel-run-done", ({ payload }) => {
            if (!mounted || !payload?.session_id) return;
            const active = channelRuns.get(payload.session_id);
            if (active && payload.run_id && active !== payload.run_id) return;
            channelRuns.delete(payload.session_id);
            const tab = tabs.value.find(item => item.id === payload.session_id);
            if (tab) tab.running = false;
            scheduleSidebarRefresh(payload.session_id);
        });
        unlistenSessionChanged = await listen<{ session_id: string; kind: string }>("channel-session-event", ({ payload }) => {
            if (!mounted || !payload?.session_id) return;
            if (payload.session_id === "dot-home" && payload.kind === "message") {
                dotUnread.value = currentNavView.value !== "dot";
                return;
            }
            if (["waiting_human", "message", "start", "done", "failed", "cancelled", "deleted"].includes(payload.kind)) {
                void workNotices.value?.refresh();
            }
            if (payload.kind === "created" || payload.kind === "deleted" || payload.kind === "dot_promoted") {
                if (payload.kind === "dot_promoted") promotedSessions.add(payload.session_id);
                scheduleSidebarRefresh(payload.session_id);
                if (payload.kind === "deleted") {
                    const projectId = tabs.value.find(item => item.id === payload.session_id)?.projectId
                        ?? projectTreeRef.value?.findCachedSessionProject(payload.session_id);
                    if (projectId) void projectTreeRef.value?.refreshProjectSessions([projectId]);
                    handleSessionDeleted(payload.session_id);
                }
            }
        });
    } catch (error) {
        console.error("监听会话变更失败:", error);
    }
    if (!mounted) {
        unlistenRunStarted?.();
        unlistenRunDone?.();
        unlistenSessionChanged?.();
        return;
    }
    await Promise.all([loadAllModels(), loadProjectNames(), refreshSidebar.request()]);
    if (!mounted) return;
    window.addEventListener("focus", refreshSidebarOnFocus);
    sidebarPollTimer = window.setInterval(refreshSidebarOnFocus, 15000);
});

function refreshSidebarOnFocus() {
    if (!document.hidden) {
        void refreshSidebar.request();
        void workNotices.value?.refresh();
    }
}

onUnmounted(() => {
    mounted = false;
    if (sidebarPollTimer !== undefined) clearInterval(sidebarPollTimer);
    if (sidebarDebounce !== undefined) clearTimeout(sidebarDebounce);
    window.removeEventListener("focus", refreshSidebarOnFocus);
    unlistenRunStarted?.();
    unlistenRunDone?.();
    unlistenSessionChanged?.();
});
</script>

<style scoped>
.app-layout {
    display: flex;
    width: 100vw;
    height: 100vh;
    overflow: hidden;
    color: var(--theme-text-primary, #e4e4e7);
    background: var(--theme-bg-base, #141416);
    font-family: -apple-system, BlinkMacSystemFont, "Segoe UI", Roboto, sans-serif;
}

/* ── 侧边栏 ── */
.app-sidebar {
    display: flex;
    width: var(--nav-width);
    flex: 0 0 var(--nav-width);
    position: relative;
    min-width: 0;
    flex-direction: column;
    border-right: 1px solid rgba(var(--theme-foreground-rgb), 0.08);
    --rail-width: 64px;
    z-index: 10;
}

.app-sidebar.resizing { transition: none; user-select: none; }
.nav-divider {
    position: absolute;
    inset: 0 -4px 0 auto;
    width: 9px;
    z-index: 5;
    touch-action: none;
    cursor: col-resize;
}
.nav-divider::after {
    content: "";
    position: absolute;
    inset: 0 3px;
    background: transparent;
}
.nav-divider:is(:hover, :focus-visible)::after, .resizing .nav-divider::after {
    background: var(--theme-status-info);
}
.app-sidebar.collapsed {
    width: var(--rail-width);
    flex-basis: var(--rail-width);
}

.sidebar-brand-row {
    display: flex;
    height: 52px;
    flex-shrink: 0;
    align-items: center;
    justify-content: space-between;
    padding: 0 14px 0 18px;
    border-bottom: 1px solid rgba(var(--theme-foreground-rgb), 0.06);
}

.app-sidebar.collapsed .sidebar-brand-row {
    justify-content: center;
    padding: 0;
}

.brand-lockup {
    display: flex;
    align-items: center;
    gap: 10px;
}

.brand-symbol {
    display: grid;
    width: 28px;
    height: 28px;
    place-items: center;
    border-radius: 7px;
    color: var(--theme-status-warning, #fbbf24);
    background: rgba(251, 191, 36, 0.1);
    border: 1px solid rgba(251, 191, 36, 0.22);
    font-size: 14px;
    transition: all 0.15s;
}

.brand-lockup strong {
    color: var(--theme-text-primary, #f4f4f5);
    font-size: 15.5px;
    font-weight: 750;
    letter-spacing: -0.02em;
}

.brand-toggle-btn {
    display: grid;
    width: 30px;
    height: 30px;
    place-items: center;
    border: 0;
    border-radius: 6px;
    color: var(--theme-text-secondary, #a1a1aa);
    cursor: pointer;
    background: transparent;
    transition: all 0.15s;
}
.brand-toggle-btn:hover {
    color: var(--theme-text-primary, #ffffff);
    background: rgba(var(--theme-foreground-rgb), 0.08);
}
.brand-toggle-btn svg {
    width: 17px;
    height: 17px;
    fill: none;
    stroke: currentColor;
    stroke-width: 1.8;
}

.brand-collapsed-logo {
    position: relative;
    display: grid;
    width: 42px;
    height: 42px;
    place-items: center;
    border: 0;
    border-radius: 9px;
    cursor: pointer;
    background: transparent;
    transition: all 0.15s;
}

.brand-collapsed-logo .expand-icon-wrap {
    display: none;
    position: absolute;
    inset: 0;
    align-items: center;
    justify-content: center;
    background: var(--theme-bg-raised, #27272a);
    border-radius: 9px;
    border: 1px solid rgba(var(--theme-foreground-rgb), 0.12);
    color: var(--theme-text-primary, #ffffff);
}

.brand-collapsed-logo .expand-icon-wrap svg {
    width: 18px;
    height: 18px;
    fill: none;
    stroke: currentColor;
    stroke-width: 1.8;
}

.brand-collapsed-logo:hover .brand-symbol {
    opacity: 0;
}

.brand-collapsed-logo:hover .expand-icon-wrap {
    display: flex;
}

/* 收放共用图标、行距与左边距，避免点击时改变对齐方式。 */
.primary-nav {
    max-height: 49%;
    overflow-y: auto;
    overflow-x: hidden;
    display: flex;
    flex-direction: column;
    gap: 2.5px;
    padding: 8px;
    border-bottom: 1px solid rgba(var(--theme-foreground-rgb), 0.06);
    flex-shrink: 0;
}

.app-sidebar.collapsed .primary-nav {
    max-height: none;
    flex-shrink: 1;
}

.nav-row {
    flex-shrink: 0;
    display: flex;
    height: 33px;
    align-items: center;
    gap: 10px;
    padding: 0 14px;
    border: 1px solid transparent;
    border-radius: 6px;
    color: var(--theme-text-secondary, #a1a1aa);
    cursor: pointer;
    background: transparent;
    font-size: 13.5px;
    font-weight: 500;
    text-align: left;
    transition: background-color 0.12s, color 0.12s;
}

.nav-row svg {
    width: 17px;
    height: 17px;
    flex-shrink: 0;
    fill: none;
    stroke: currentColor;
    stroke-width: 1.8;
}

.nav-row:hover {
    color: var(--theme-text-primary, #f4f4f5);
    background: rgba(var(--theme-foreground-rgb), 0.05);
}

.dot-entry { position: relative; }
.dot-badge {
    margin-left: auto;
    background: #0ca4f5;
    border-radius: 50%;
    width: 7px;
    height: 7px;
}
.app-sidebar.collapsed .dot-badge { position: absolute; right: 3px; top: 4px; }

.nav-row.active {
    color: var(--theme-text-primary, #ffffff);
    background: var(--theme-bg-raised, #27272a);
    border-color: rgba(var(--theme-foreground-rgb), 0.08);
    font-weight: 600;
}

.nav-row.new-task {
    height: 33px;
    margin-bottom: 3px;
    color: var(--theme-text-primary, #f4f4f5);
    border: 1px solid rgba(var(--theme-foreground-rgb), 0.12);
    background: rgba(var(--theme-foreground-rgb), 0.05);
    font-weight: 600;
}
.nav-row.new-task:hover {
    background: rgba(var(--theme-foreground-rgb), 0.1);
}

.nav-row > span {
    white-space: nowrap;
    pointer-events: none;
}

.app-sidebar.collapsed .nav-row > span {
    opacity: 0;
}

@media (min-width: 769px) and (min-height: 540px) {
    /* 给收起中的文字留出淡出空间，短窗口仍允许滚动导航。 */
    .app-sidebar.collapsed .primary-nav { overflow: visible; }
}

/* 列表保持展开宽度与滚动位置。收起时立即隐藏，避免不可见的任务接收点击和键盘焦点。 */
@media (min-width: 769px) {
    .app-sidebar::before {
        content: "";
        position: absolute;
        inset: 0 auto 0 0;
        z-index: -1;
        width: var(--nav-width);
        background: var(--v3-rail, var(--theme-bg-panel, #18181b));
        pointer-events: none;
    }
    .app-sidebar.collapsed::before {
        transform: translateX(calc(var(--rail-width) - 100%));
    }
    .sidebar-scrollable-body {
        width: calc(var(--nav-width) - 1px);
    }
    .app-sidebar.collapsed .sidebar-scrollable-body {
        visibility: hidden;
        opacity: 0;
        transform: translateX(-12px);
    }
}

@media (min-width: 769px) and (prefers-reduced-motion: no-preference) {
    .app-sidebar::before {
        transition: transform 180ms var(--motion-ease), background-color 180ms ease;
    }
    .nav-row > span, .sidebar-scrollable-body {
        transition: opacity 120ms ease 40ms, transform 180ms var(--motion-ease);
    }
    .app-sidebar.collapsed .nav-row > span {
        transition: opacity 80ms ease;
    }
}

.sidebar-scrollable-body {
    flex: 1;
    min-height: 0;
    overflow-y: auto;
    overflow-x: hidden;
    display: flex;
    flex-direction: column;
}

/* 统一细窄平滑半透明暗黑滚动条 */
.sidebar-scrollable-body::-webkit-scrollbar {
    width: 4px;
}

.sidebar-scrollable-body::-webkit-scrollbar-track {
    background: transparent;
}

.sidebar-scrollable-body::-webkit-scrollbar-thumb {
    background: rgba(var(--theme-foreground-rgb), 0.12);
    border-radius: 4px;
}

.sidebar-scrollable-body::-webkit-scrollbar-thumb:hover {
    background: rgba(var(--theme-foreground-rgb), 0.28);
}

/* 侧边栏项目和任务 */
.sidebar-section {
    padding: 6px 8px 0;
}

.projects-tree-section {
    padding-top: 8px;
    border-bottom: 1px solid rgba(var(--theme-foreground-rgb), 0.06);
    flex-shrink: 0;
}

.section-title {
    display: flex;
    align-items: center;
    justify-content: space-between;
    padding: 0 8px 6px;
    color: var(--theme-text-secondary, #a1a1aa);
    font-size: 12px;
    font-weight: 700;
    text-transform: uppercase;
    letter-spacing: 0.05em;
    flex-shrink: 0;
}

.list-control { color: var(--theme-text-muted, #71717a); }

.tasks-section {
    min-height: 56px;
    padding-top: 8px;
    flex-shrink: 0;
    display: flex;
    flex-direction: column;
}

.task-search-bar {
    flex-shrink: 0;
    display: flex;
    align-items: center;
    gap: 6px;
    margin: 0 4px 8px;
    padding: 4px 8px;
    background: rgba(var(--theme-foreground-rgb), 0.04);
    border: 1px solid rgba(var(--theme-foreground-rgb), 0.08);
    border-radius: 6px;
}

.task-search-bar svg {
    width: 12px;
    height: 12px;
    stroke: var(--theme-text-muted, #71717a);
    stroke-width: 2;
    fill: none;
    flex-shrink: 0;
}

.task-search-input {
    width: 100%;
    border: none;
    outline: none;
    background: transparent;
    color: var(--theme-text-primary, #f4f4f5);
    font-size: 11.5px;
}

.clear-search-btn {
    border: none;
    background: transparent;
    color: var(--theme-text-muted, #71717a);
    cursor: pointer;
    font-size: 11px;
    padding: 0 4px;
}

.task-list {
    display: flex;
    flex-direction: column;
    gap: 2px;
}

.task-row {
    flex-shrink: 0;
    display: flex;
    height: 32px;
    align-items: center;
    gap: 8px;
    padding: 0 10px;
    border-radius: 7px;
    color: var(--theme-text-primary, #d4d4d8);
    cursor: pointer;
    transition: all 0.12s;
}

.task-row:hover {
    color: var(--theme-text-primary, #f4f4f5);
    background: rgba(var(--theme-foreground-rgb), 0.04);
}

.task-row.active {
    color: var(--theme-text-primary, #ffffff);
    background: var(--theme-bg-raised, #27272a);
    font-weight: 500;
}

.task-row.split-visible {
    color: var(--theme-text-primary, #e4e4e7);
    background: color-mix(in srgb, var(--v3-accent, #80d5bf) 10%, transparent);
    box-shadow: inset 2px 0 0 var(--v3-accent, #80d5bf);
}

.task-row.is-draft {
    color: var(--theme-text-secondary, #a1a1aa);
    font-style: italic;
}

.task-state {
    width: 6px;
    height: 6px;
    flex: 0 0 auto;
    border-radius: 50%;
    background: var(--theme-bg-muted, #52525b);
    transition: all 0.2s ease;
}

.task-state.running {
    background: #38bdf8;
    box-shadow: 0 0 6px rgba(56, 189, 248, 0.8);
    animation: task-pulse 1.2s ease-in-out infinite;
}

@keyframes task-pulse {
    0%, 100% { transform: scale(0.85); opacity: 0.6; }
    50% { transform: scale(1.2); opacity: 1; }
}

.task-label {
    min-width: 0;
    flex: 1;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    font-size: 13.5px;
}

.task-close,
.task-action-btn {
    display: none;
    width: 16px;
    height: 16px;
    padding: 0;
    border: 0;
    border-radius: 4px;
    color: var(--theme-text-muted, #71717a);
    cursor: pointer;
    background: transparent;
    align-items: center;
    justify-content: center;
    font-size: 13px;
    line-height: 1;
    transition: all 0.15s;
}

.task-row:hover .task-close, .task-row:focus-within .task-close { display: block; }
.task-row:hover .task-action-btn, .task-row:focus-within .task-action-btn { display: inline-flex; }
.task-close:hover { color: var(--theme-text-primary, #fff); background: rgba(var(--theme-foreground-rgb), 0.15); }
.task-action-btn:hover { color: var(--theme-status-accent, #a5b4fc); background: rgba(var(--highlight-rgb, 129, 140, 248), 0.15); }
.task-action-btn.task-delete:hover { color: var(--theme-status-danger, #ed9caa); }

.task-rename-box {
    min-width: 0;
    flex: 1;
    border: 1px solid rgba(var(--theme-foreground-rgb), 0.2);
    border-radius: 4px;
    outline: 0;
    padding: 2px 4px;
    color: var(--theme-text-primary, #f4f4f5);
    background: var(--theme-bg-panel, #18181b);
    font-size: 11.5px;
}

/* 底部状态 */
.sidebar-footer {
    display: flex;
    align-items: center;
    gap: 7px;
    padding: 12px 16px;
    border-top: 1px solid rgba(var(--theme-foreground-rgb), 0.06);
    color: var(--theme-text-secondary, #a1a1aa);
    font-size: 12px;
    margin-top: auto;
}

.app-sidebar.collapsed .sidebar-footer {
    flex-direction: column;
    align-items: center;
    justify-content: center;
    gap: 8px;
    padding: 12px 0;
}

/* 主内容区域 */
.app-main-content {
    display: flex;
    flex-direction: column;
    min-width: 0;
    min-height: 0;
    flex: 1;
    height: 100%;
    overflow: hidden;
    background: var(--theme-bg-base, #141416);
}

.full-view-panel {
    flex: 1;
    min-height: 0;
    width: 100%;
    height: 100%;
    overflow: hidden;
    animation: panel-enter 0.24s cubic-bezier(0.16, 1, 0.3, 1);
}

.agent-workbench-root {
    display: grid;
    min-width: 0;
    min-height: 0;
}

.workbench-tabbar-left {
    grid-column: 1;
    grid-row: 1;
}

.workbench-tabbar-right {
    grid-column: 3;
    grid-row: 1;
}

.workbench-split-divider {
    grid-column: 2;
    grid-row: 1 / -1;
    width: 6px;
    cursor: col-resize;
    position: relative;
    background: var(--theme-border, rgba(255, 255, 255, 0.08));
    transition: background-color 0.15s ease;
    touch-action: none;
}

.workbench-split-divider::after {
    content: "";
    position: absolute;
    inset: 0 -3px;
}

.workbench-split-divider:hover,
.agent-workbench-root.is-split-dragging .workbench-split-divider,
.workbench-split-divider:focus-visible {
    background: var(--v3-accent, #80d5bf);
    outline: none;
}

.agent-workbench-root.is-split-dragging {
    user-select: none;
}

.agent-panel-frame {
    width: 100%;
    height: 100%;
    min-width: 0;
    min-height: 0;
    overflow: hidden;
    animation: panel-enter 0.24s cubic-bezier(0.16, 1, 0.3, 1);
}

.agent-panel-frame.is-right-pane {
    animation: none;
}

@keyframes panel-enter {
    from {
        opacity: 0;
        transform: translateY(4px);
    }
    to {
        opacity: 1;
        transform: translateY(0);
    }
}

/* 定时任务占位 */
.scheduled-view {
    display: grid;
    height: 100%;
    place-items: center;
    padding: 30px;
}
.scheduled-card {
    display: grid;
    gap: 10px;
    max-width: 420px;
    padding: 28px;
    border-radius: 12px;
    background: var(--theme-bg-panel, #18181b);
    border: 1px solid rgba(var(--theme-foreground-rgb), 0.08);
    text-align: center;
    justify-items: center;
}
.scheduled-icon { font-size: 32px; }
.scheduled-card h3 { color: var(--theme-text-primary, #f4f4f5); font-size: 16px; margin: 0; }
.scheduled-card p { color: var(--theme-text-secondary, #8e8e93); font-size: 13px; line-height: 1.6; margin: 0; }

@media (max-width: 768px) {
    .app-layout {
        position: relative;
        width: 100vw;
        height: 100vh;
        overflow: hidden;
        padding-top: var(--safe-area-top);
        padding-bottom: var(--safe-area-bottom);
    }
    /* 手机端彻底隐藏桌面常驻侧边栏，释放 100% 屏幕宽度给工作区 */
    .nav-divider, .brand-toggle-btn { display: none; }
    .app-sidebar {
        position: fixed;
        top: 0;
        left: -280px;
        bottom: 0;
        width: 280px !important;
        flex-basis: 280px !important;
        z-index: 100;
        background: var(--theme-bg-base, #141416) !important;
        box-shadow: var(--theme-shadow, 16px 0 36px rgba(0, 0, 0, 0.7));
    }
    @media (prefers-reduced-motion: no-preference) {
        .app-sidebar { transition: transform 0.28s cubic-bezier(0.16, 1, 0.3, 1); }
    }
    .app-sidebar.mobile-open {
        transform: translateX(280px);
    }
    .app-main-content {
        width: 100% !important;
        flex: 1 !important;
        min-width: 0 !important;
        padding-top: 0 !important;
    }
    .mobile-sidebar-backdrop {
        position: fixed;
        inset: 0;
        background: rgba(0, 0, 0, 0.65);
        backdrop-filter: blur(4px);
        z-index: 95;
    }
    .mobile-top-bar {
        display: flex;
        align-items: center;
        justify-content: space-between;
        padding: 8px 14px;
        background: rgba(var(--theme-rgb-base, 20, 20, 22), 0.95);
        backdrop-filter: blur(16px);
        border-bottom: 1px solid rgba(var(--theme-foreground-rgb), 0.08);
        z-index: 20;
        flex-shrink: 0;
    }
    .mobile-menu-trigger, .mobile-new-chat-btn {
        display: flex;
        align-items: center;
        justify-content: center;
        width: 36px;
        height: 36px;
        border-radius: 8px;
        background: rgba(var(--theme-foreground-rgb), 0.05);
        border: 1px solid rgba(var(--theme-foreground-rgb), 0.1);
        color: var(--theme-text-primary, #f4f4f5);
        cursor: pointer;
    }
    .mobile-brand-title {
        display: flex;
        align-items: center;
        gap: 6px;
        font-size: 15px;
        font-weight: 700;
        letter-spacing: -0.02em;
        color: var(--theme-text-primary, #f4f4f5);
    }
}

/* 全屏智能拖拽悬停毛玻璃蒙层 */
.global-drag-overlay {
    position: fixed;
    inset: 0;
    z-index: 9999;
    background: rgba(var(--theme-rgb-deep, 10, 14, 23), 0.78);
    backdrop-filter: blur(14px) saturate(180%);
    display: flex;
    align-items: center;
    justify-content: center;
    pointer-events: none;
    padding: 32px;
}

.drag-glass-card {
    display: flex;
    flex-direction: column;
    align-items: center;
    text-align: center;
    padding: 36px 48px;
    background: linear-gradient(135deg, rgba(var(--theme-rgb-raised, 30, 41, 59), 0.85), rgba(var(--theme-rgb-panel, 15, 23, 42), 0.92));
    border: 2px dashed rgba(var(--highlight-rgb, 99, 102, 241), 0.65);
    border-radius: 20px;
    box-shadow: var(--theme-shadow, 0 20px 50px rgba(0, 0, 0, 0.6), 0 0 30px rgba(var(--highlight-rgb, 99, 102, 241), 0.2));
    animation: dragPulseBorder 2s ease-in-out infinite alternate;
    max-width: 520px;
}

@keyframes dragPulseBorder {
    0% {
        border-color: rgba(var(--highlight-rgb, 99, 102, 241), 0.5);
        box-shadow: var(--theme-shadow, 0 20px 50px rgba(0, 0, 0, 0.6), 0 0 20px rgba(var(--highlight-rgb, 99, 102, 241), 0.15));
    }
    100% {
        border-color: rgba(var(--highlight-rgb, 129, 140, 248), 0.9);
        box-shadow: var(--theme-shadow, 0 20px 50px rgba(0, 0, 0, 0.6), 0 0 40px rgba(var(--highlight-rgb, 129, 140, 248), 0.35));
    }
}

.drag-icon-pulse {
    font-size: 48px;
    line-height: 1;
    margin-bottom: 16px;
    filter: drop-shadow(0 4px 12px rgba(var(--highlight-rgb, 99, 102, 241), 0.5));
}

.drag-text-group h3 {
    margin: 0 0 8px 0;
    font-size: 19px;
    font-weight: 700;
    color: var(--theme-text-primary, #ffffff);
    letter-spacing: -0.01em;
}

.drag-text-group p {
    margin: 0 0 16px 0;
    font-size: 13px;
    color: var(--theme-status-info, #94a3b8);
}

.hint-highlight {
    display: inline-block;
    color: var(--theme-status-info, #38bdf8);
    background: rgba(56, 189, 248, 0.1);
    padding: 3px 10px;
    border-radius: 12px;
    border: 1px solid rgba(56, 189, 248, 0.25);
    font-weight: 500;
}

.drag-badge-tags {
    display: flex;
    flex-wrap: wrap;
    gap: 8px;
    justify-content: center;
}

.drag-badge-tags span {
    font-size: 11px;
    padding: 3px 9px;
    border-radius: 6px;
    background: rgba(var(--theme-foreground-rgb), 0.07);
    color: var(--theme-text-primary, #cbd5e1);
    border: 1px solid rgba(var(--theme-foreground-rgb), 0.08);
}

/* 全局飘窗 Toast */
.global-floating-toast {
    position: fixed;
    top: 20px;
    left: 50%;
    transform: translateX(-50%);
    z-index: 99999;
    display: flex;
    align-items: center;
    gap: 10px;
    padding: 10px 18px;
    border-radius: 12px;
    background: rgba(var(--theme-rgb-panel, 15, 23, 42), 0.92);
    border: 1px solid rgba(var(--theme-foreground-rgb), 0.12);
    backdrop-filter: blur(16px);
    box-shadow: var(--theme-shadow, 0 10px 30px rgba(0, 0, 0, 0.45));
    color: var(--theme-text-primary, #f8fafc);
    font-size: 13.5px;
    font-weight: 500;
    pointer-events: none;
}

.global-floating-toast.is-success {
    border-color: rgba(34, 197, 94, 0.35);
    background: linear-gradient(135deg, rgba(20, 83, 45, 0.9), rgba(var(--theme-rgb-panel, 15, 23, 42), 0.95));
}

.global-floating-toast.is-warning {
    border-color: rgba(245, 158, 11, 0.35);
    background: linear-gradient(135deg, rgba(120, 53, 15, 0.9), rgba(var(--theme-rgb-panel, 15, 23, 42), 0.95));
}

.global-floating-toast.is-info {
    border-color: rgba(56, 189, 248, 0.35);
    background: linear-gradient(135deg, rgba(12, 74, 110, 0.9), rgba(var(--theme-rgb-panel, 15, 23, 42), 0.95));
}

.global-floating-toast .toast-icon {
    font-weight: 700;
}

/* 动效 */
.fade-drop-enter-active,
.fade-drop-leave-active {
    transition: opacity 0.2s ease, transform 0.2s ease;
}
.fade-drop-enter-from,
.fade-drop-leave-to {
    opacity: 0;
    transform: scale(0.98);
}

.toast-slide-enter-active,
.toast-slide-leave-active {
    transition: all 0.25s cubic-bezier(0.16, 1, 0.3, 1);
}
.toast-slide-enter-from,
.toast-slide-leave-to {
    opacity: 0;
    transform: translate(-50%, -16px);
}

</style>

<style src="../components/agent/workbench-v3.css"></style>
