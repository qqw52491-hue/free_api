<template>
  <div class="manager-layout">
    <!-- 顶部主标签页切换 -->
    <header class="top-nav-bar">
      <div class="nav-left-group">
        <button class="back-btn" type="button" title="返回对话" @click="goBack">
          <svg width="15" height="15" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.2" stroke-linecap="round" stroke-linejoin="round">
            <line x1="19" y1="12" x2="5" y2="12"></line>
            <polyline points="12 19 5 12 12 5"></polyline>
          </svg>
          <span>返回对话</span>
        </button>
        <div class="nav-tabs">
          <div class="nav-tab-btn active">
            <span>🌐 渠道与模型管理</span>
            <span class="tab-badge">{{ platforms.length }} 平台</span>
          </div>
        </div>
      </div>
      <div class="nav-right-group">
        <ModelConfigTransfer @imported="onConfigImported" />
      </div>
    </header>

    <!-- 主体内容区 -->
    <main class="main-content-body">
      <p v-if="configRefreshError" class="form-error" role="alert">{{ configRefreshError }}</p>
      <!-- ==================== 渠道与模型管理 ==================== -->
      <div class="tab-content-wrap platforms-view">
        <!-- 左侧: 平台列表 -->
        <aside class="platform-panel">
          <div class="panel-header">
            <h3 class="panel-title">🌐 AI 平台</h3>
            <button class="btn btn-primary btn-sm" @click="showAddPlatform = true">
              <svg width="12" height="12" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.5"><path d="M12 5v14M5 12h14"/></svg>
              添加平台
            </button>
          </div>

          <div class="platform-list">
            <div v-if="platforms.length === 0" class="empty-hint">
              <span style="font-size:28px;opacity:0.4">🔗</span>
              <span>点击上方添加平台</span>
            </div>
            <div
              v-for="p in platforms" :key="p.id"
              class="platform-item"
              :class="{ active: selectedPlatformId === p.id }"
              @click="selectPlatform(p.id)"
            >
              <div class="p-header-row">
                <div class="p-left">
                  <div class="p-icon">{{ getPlatformEmoji(p.name) }}</div>
                  <div class="p-name-line">
                    <span class="p-name" :title="p.name">{{ p.name }}</span>
                    <span v-if="getKeyBadge(p.api_key).total > 0" class="p-key-badge" :class="{ 'has-disabled': getKeyBadge(p.api_key).disabled > 0 }" :title="getKeyBadge(p.api_key).title">
                      🔑 {{ getKeyBadge(p.api_key).label }}
                    </span>
                  </div>
                </div>
                <div class="p-actions">
                  <button class="btn-icon btn-xs" @click.stop="openFetchRemoteModelsModal(p.id)" title="从接口拉取模型">
                    <svg width="12" height="12" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2"><path d="M21.5 2v6h-6M2.5 22v-6h6M2 11.5a10 10 0 0 1 18.8-4.3M22 12.5a10 10 0 0 1-18.8 4.2"/></svg>
                  </button>
                  <button class="btn-icon btn-xs" @click.stop="editPlatform(p)" title="编辑">
                    <svg width="12" height="12" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2"><path d="M11 4H4a2 2 0 0 0-2 2v14a2 2 0 0 0 2 2h14a2 2 0 0 0 2-2v-7"/><path d="M18.5 2.5a2.121 2.121 0 0 1 3 3L12 15l-4 1 1-4 9.5-9.5z"/></svg>
                  </button>
                  <button class="btn-icon btn-xs btn-del" @click.stop="confirmDeletePlatform(p)" title="删除">
                    <svg width="12" height="12" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2"><polyline points="3 6 5 6 21 6"/><path d="M19 6v14a2 2 0 0 1-2 2H7a2 2 0 0 1-2-2V6m3 0V4a1 1 0 0 1 1-1h4a1 1 0 0 1 1 1v2"/></svg>
                  </button>
                </div>
              </div>
              <div class="p-meta-row">
                <span class="p-model-count">{{ getModelCount(p.id) }} 个模型</span>
                <span class="p-url" :title="p.base_url">{{ p.base_url }}</span>
              </div>
            </div>
          </div>
        </aside>

        <!-- 右侧: 模型列表 -->
        <section class="model-panel">
          <div v-if="!selectedPlatformId || !currentPlatform" class="panel-header">
            <div>
              <h3 class="panel-title">模型管理</h3>
              <p class="panel-subtitle">请先从左侧选择一个平台，再管理其模型与连通性。</p>
            </div>
            <div class="model-header-actions">
              <button class="btn btn-primary btn-sm" type="button" data-testid="test-current-platform" disabled>检测当前平台</button>
            </div>
          </div>
          <template v-if="selectedPlatformId && currentPlatform">
            <div class="panel-header">
              <div>
                <h3 class="panel-title">{{ currentPlatform.name }} — 模型管理</h3>
                <p class="panel-subtitle">模型共用平台的 Key 和地址。点击「配置」可设置上下文窗口、档位和请求 JSON。</p>
              </div>
              <div class="model-header-actions" style="flex-wrap: wrap; justify-content: flex-end">
                <PlatformKeyUsage :key="currentPlatform.id" :platform-id="currentPlatform.id" :name="currentPlatform.name" />
                <button class="btn btn-accent btn-sm btn-fetch-models" type="button" :disabled="isFetchingRemoteModels" @click="openFetchRemoteModelsModal(selectedPlatformId)" title="通过 GET /v1/models 自动拉取平台所有可用模型">
                  <svg width="12" height="12" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.5" :class="{ spinning: isFetchingRemoteModels }">
                    <path d="M21.5 2v6h-6M2.5 22v-6h6M2 11.5a10 10 0 0 1 18.8-4.3M22 12.5a10 10 0 0 1-18.8 4.2"/>
                  </svg>
                  <span>{{ isFetchingRemoteModels ? '正在拉取…' : '🔄 从接口拉取模型' }}</span>
                </button>
                <span v-if="batchTestSummary && batchTestPlatformId === selectedPlatformId" class="batch-test-summary" data-testid="batch-test-summary" role="status" aria-live="polite">{{ batchTestSummary }}</span>
                <button class="btn btn-primary btn-sm" type="button" data-testid="test-current-platform"
                  title="逐个使用已保存的默认档发送测试请求，可能消耗额度"
                  :disabled="isTestingCurrentPlatform || !models.length || models.some(m => m.status === 'testing')"
                  :aria-busy="isTestingCurrentPlatform ? 'true' : 'false'" @click="testCurrentPlatform">
                  {{ isTestingCurrentPlatform ? `检测中 ${batchTestCompleted}/${batchTestTotal}` : '检测当前平台' }}
                </button>
              </div>
            </div>

            <!-- 快速添加模型栏 -->
            <div class="add-model-container">
              <div class="add-model-bar">
                <div class="add-model-input-wrap">
                  <svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2"><path d="M12 5v14M5 12h14"/></svg>
                  <input
                    class="add-model-input"
                    v-model="newModelName"
                    ref="newModelInput"
                    placeholder="输入平台调用的 API 模型标识（Model ID）"
                    @keydown.enter="addModel"
                  />
                </div>

                <button class="btn btn-primary" @click="addModel" :disabled="!newModelName.trim()">
                  添加模型
                </button>
              </div>
            </div>

            <!-- 模型列表 -->
            <div class="model-grid" v-if="models.length > 0">
              <div v-for="m in models" :key="m.id" class="model-card">
                <div class="m-left">
                  <div class="m-icon-box" :class="m.status">
                    <span class="status-dot"></span>
                  </div>
                  <div class="m-info">
                    <div class="m-name">{{ m.name }}</div>
                    <div class="m-meta">
                      <span v-if="m.status === 'online'" class="badge badge-online">在线 {{ m.latency_ms }}ms</span>
                      <span v-else-if="m.status === 'offline'" class="badge badge-offline" :title="m.error_msg || '离线'">离线</span>
                      <span v-else-if="m.status === 'testing'" class="badge badge-testing">检测中…</span>
                      <span v-else class="badge badge-unknown">未检测</span>
                      <button v-if="m.status === 'offline' || m.diagnostics" type="button" class="btn-diag-badge" @click="openDiagnostics(m)" title="查看详细网络与请求头诊断">
                        🔍 诊断详情
                      </button>
                      <span v-if="m.request_timeout_secs" class="m-tokens">超时 {{ m.request_timeout_secs }} 秒</span>
                      <span class="m-tokens">输出上限: {{ m.max_tokens > 0 ? m.max_tokens : DEFAULT_MODEL_MAX_TOKENS }} tok</span>
                      <span class="m-tokens" :style="{ color: m.context_window > 0 ? 'var(--accent-light)' : 'var(--text-4)' }">
                        上下文窗口: {{ m.context_window > 0 ? formatTok(m.context_window) : '默认 ' + formatTok(DEFAULT_MODEL_CONTEXT_WINDOW) }}
                      </span>
                    </div>
                  </div>
                </div>
                <div class="m-actions">
                  <button class="btn btn-ghost btn-sm" @click="editingModel = m" title="配置">
                    <svg width="11" height="11" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2"><path d="M11 4H4a2 2 0 0 0-2 2v14a2 2 0 0 0 2 2h14a2 2 0 0 0 2-2v-7"/><path d="M18.5 2.5a2.121 2.121 0 0 1 3 3L12 15l-4 1 1-4 9.5-9.5z"/></svg>
                    配置
                  </button>
                  <button class="btn btn-success btn-sm" title="使用已保存的默认档发送测试请求，可能消耗额度"
                    @click="testSingleModel(m)" :disabled="m.status === 'testing' || (isTestingCurrentPlatform && m.platform_id === batchTestPlatformId)">
                    <svg width="11" height="11" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" :class="{ spinning: m.status === 'testing' }">
                      <path d="M21 2v6h-6M3 12a9 9 0 0 1 15-6.7L21 8"/>
                    </svg>
                    检测
                  </button>
                  <button class="btn btn-danger btn-sm" @click="confirmDeleteModel(m)">
                    <svg width="11" height="11" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2"><polyline points="3 6 5 6 21 6"/><path d="M19 6v14a2 2 0 0 1-2 2H7a2 2 0 0 1-2-2V6"/></svg>
                    删除
                  </button>
                </div>
              </div>
            </div>
            <div v-else class="empty-models">
              <span style="font-size:36px;opacity:0.3">🤖</span>
              <p>此平台下暂无模型</p>
              <p style="font-size:12px;color:var(--text-4)">你可以手动输入模型标识，或者直接点击下方按钮从平台接口自动拉取并写入</p>
              <button class="btn btn-primary" style="margin-top:14px;gap:8px" @click="openFetchRemoteModelsModal(selectedPlatformId)" :disabled="isFetchingRemoteModels">
                <svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.5" :class="{ spinning: isFetchingRemoteModels }">
                  <path d="M21.5 2v6h-6M2.5 22v-6h6M2 11.5a10 10 0 0 1 18.8-4.3M22 12.5a10 10 0 0 1-18.8 4.2"/>
                </svg>
                <span>{{ isFetchingRemoteModels ? '正在拉取远端模型…' : '🔄 从接口一键拉取全部模型' }}</span>
              </button>
            </div>
          </template>

          <!-- 未选中平台时 -->
          <div v-else class="select-hint">
            <div class="hint-glow">
              <span style="font-size:48px">⚡</span>
            </div>
            <h3>选择一个平台开始管理模型</h3>
            <p>在左侧添加或选择一个兼容接口平台，<br/>然后在右侧快速录入该平台支持的模型与上下文参数</p>
          </div>
        </section>
      </div>
    </main>

    <!-- ==================== 弹窗区 ==================== -->
    <Teleport to="body">
      <!-- 弹窗: 添加/编辑平台 -->
      <Transition name="fade">
        <div class="modal-overlay" v-if="showAddPlatform || editingPlatform" @click.self="closePlatformModal">
          <div class="modal">
            <div class="modal-header">
              <span class="modal-title">{{ editingPlatform ? '编辑平台' : '添加新平台' }}</span>
              <button class="btn-icon" @click="closePlatformModal">
                <svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2"><path d="M18 6L6 18M6 6l12 12"/></svg>
              </button>
            </div>
            <div class="modal-body">
              <div class="form-group">
                <label class="form-label">平台名称 *</label>
                <input class="form-input" v-model="pForm.name" placeholder="例如：默认接口、代理网关、本地推理服务" />
              </div>
              <div class="form-group">
                <label class="form-label">API 地址 (Base URL) *</label>
                <input class="form-input" v-model="pForm.base_url" placeholder="https://api.example.com/v1" />
              </div>
              <div class="form-group">
                <label class="form-label" for="key-policy">Key 分配方式</label>
                <select id="key-policy" class="form-input" v-model="pForm.key_round_robin">
                  <option :value="false">会话固定（默认）</option>
                  <option :value="true">每次请求轮询</option>
                </select>
                <div class="form-tip">{{ pForm.key_round_robin ? '按平台顺序轮换，跳过冷却中的 Key。' : '新会话优先分配给并发较少的 Key，同负载时轮询。原 Key 不可用时切换，成功后沿用新 Key。重启应用后重新分配。' }}</div>
                <label class="form-label" style="margin-top: 10px">
                  <input type="checkbox" v-model="pForm.shared_rate_limit" /> 所有 Key 共享限额
                </label>
                <div class="form-tip">同一项目共用额度时建议勾选。遇到 429 时整个平台一起冷却，否则只冷却当前 Key。优先遵守 Retry-After，缺省 60 秒。</div>
              </div>
              <div class="form-group">
                <div class="key-header-row">
                  <label class="form-label" style="margin-bottom:0">API Key 管理 *</label>
                  <div class="key-header-actions">
                    <span v-if="currentKeyItems.length > 0" class="key-count-badge" :class="{ 'has-disabled': disabledKeyCount > 0 }">
                      ⚡ {{ enabledKeyCount }}/{{ currentKeyItems.length }} 启用 {{ disabledKeyCount > 0 ? `(${disabledKeyCount} 个已禁用/跳过)` : '(全部启用)' }}
                    </span>
                    <button
                      type="button"
                      class="btn-text-action"
                      @click="rawKeyInputMode = !rawKeyInputMode"
                      :title="rawKeyInputMode ? '切换到卡片式开关列表' : '切换到纯文本批量输入'"
                    >
                      {{ rawKeyInputMode ? '📱 开关列表' : '📝 批量编辑' }}
                    </button>
                  </div>
                </div>

                <!-- 模式 A：卡片式列表与开关 (默认当有Key且非批量模式时展示) -->
                <div v-if="!rawKeyInputMode && currentKeyItems.length > 0" class="key-management-box">
                  <div class="key-items-list">
                    <div
                      v-for="(item, idx) in currentKeyItems"
                      :key="idx"
                      class="key-item-card"
                      :class="{ 'is-disabled': !item.enabled }"
                    >
                      <div class="key-item-left">
                        <span class="key-idx">#{{ idx + 1 }}</span>
                        <span class="key-text" :title="item.key">
                          {{ showKey ? item.key : maskKey(item.key) }}
                        </span>
                      </div>
                      <div class="key-item-right">
                        <span class="key-state-tag" :class="{ active: item.enabled }">
                          {{ item.enabled ? '🟢 已启用' : '⚪ 已跳过' }}
                        </span>
                        <button
                          type="button"
                          class="key-switch-btn"
                          :class="{ active: item.enabled }"
                          :title="item.enabled ? '点击临时禁用该 Key (轮询调度时将跳过)' : '点击重新启用该 Key'"
                          @click="toggleKeyItem(idx)"
                        >
                          <span class="key-switch-thumb"></span>
                        </button>
                        <button
                          type="button"
                          class="btn-icon-xs btn-del-key"
                          title="删除此 Key"
                          @click="removeKeyItem(idx)"
                        >
                          <svg width="12" height="12" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2"><line x1="18" y1="6" x2="6" y2="18"/><line x1="6" y1="6" x2="18" y2="18"/></svg>
                        </button>
                      </div>
                    </div>
                  </div>

                  <!-- 快捷添加单条 Key -->
                  <div class="add-key-inline">
                    <input
                      v-model="newKeyInput"
                      class="form-input form-input-sm"
                      placeholder="输入新的 API Key"
                      @keydown.enter.prevent="addSingleKey"
                    />
                    <button
                      type="button"
                      class="btn btn-secondary btn-sm"
                      :disabled="!newKeyInput.trim()"
                      @click="addSingleKey"
                    >
                      + 添加 Key
                    </button>
                  </div>
                </div>

                <!-- 模式 B：纯文本多行编辑器 -->
                <div v-else class="key-wrap">
                  <textarea
                    class="form-textarea key-textarea"
                    v-model="pForm.api_key"
                    :style="{ filter: showKey ? 'none' : 'blur(4.5px)', transition: 'filter 0.2s ease' }"
                    placeholder="支持配置多个 API Key (每行一个或逗号/分号隔开)&#10;sk-key1...&#10;sk-key2..."
                    rows="3"
                  ></textarea>
                  <button class="key-toggle" @click="showKey = !showKey" type="button" :title="showKey ? '隐藏 API Key' : '显示 API Key'">
                    <svg v-if="!showKey" width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2"><path d="M1 12s4-8 11-8 11 8 11 8-4 8-11 8-11-8-11-8z"/><circle cx="12" cy="12" r="3"/></svg>
                    <svg v-else width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2"><path d="M17.94 17.94A10.07 10.07 0 0 1 12 20c-7 0-11-8-11-8a18.45 18.45 0 0 1 5.06-5.94M9.9 4.24A9.12 9.12 0 0 1 12 4c7 0 11 8 11 8"/><path d="M1 1l22 22"/></svg>
                  </button>
                </div>

                <div class="form-tip">
                  💡 <strong>每个 Key 均带独立开关</strong>：默认全部开启。临时关闭某个 Key 后，在模型调用与轮询时会自动跳过它，无须删除 Key。
                </div>
              </div>
              <div v-if="formError" class="form-error">⚠️ {{ formError }}</div>
            </div>
            <div class="modal-footer">
              <button class="btn btn-ghost" @click="closePlatformModal">取消</button>
              <button class="btn btn-primary" @click="savePlatform">
                {{ editingPlatform ? '更新' : '添加' }}
              </button>
            </div>
          </div>
        </div>
      </Transition>

      <ModelConfigDialog
        v-if="editingModel"
        :key="editingModel.id"
        :model="editingModel"
        :platform-name="currentPlatform?.name"
        @close="editingModel = null"
        @saved="onModelSaved"
      />

      <!-- 确认删除弹窗 (平台 / 模型) -->
      <Transition name="fade">
        <div class="modal-overlay" v-if="deletingPlatform || deletingModelItem" @click.self="clearAllDeleteModals">
          <div class="modal" style="max-width:400px">
            <div class="modal-header">
              <span class="modal-title">⚠️ 确认删除操作</span>
            </div>
            <div class="modal-body">
              <p v-if="deletingPlatform" style="color:var(--text-2)">
                确定要删除平台 <strong style="color:var(--text-1)">{{ deletingPlatform.name }}</strong> 吗？<br/>
                该平台下的所有模型也会被一同删除。
              </p>
              <p v-else-if="deletingModelItem" style="color:var(--text-2)">
                确定要删除模型 <strong style="color:var(--text-1)">{{ deletingModelItem.name }}</strong> 吗？
              </p>
            </div>
            <div class="modal-footer">
              <button class="btn btn-ghost" @click="clearAllDeleteModals">取消</button>
              <button class="btn btn-danger" @click="executeConfirmedDelete">确认删除</button>
            </div>
          </div>
        </div>
      </Transition>

      <!-- 请求与连通性诊断详情弹窗 -->
      <Transition name="fade">
        <div class="modal-overlay" v-if="diagModalModel" @click.self="diagModalModel = null">
          <div class="modal diag-modal" style="max-width:680px">
            <div class="modal-header">
              <div style="display:flex;align-items:center;gap:8px">
                <span style="font-size:18px">🔍</span>
                <span class="modal-title">API 请求诊断 — {{ diagModalModel.name }}</span>
              </div>
              <button class="btn-icon btn-xs" @click="diagModalModel = null">
                <svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.2"><line x1="18" y1="6" x2="6" y2="18"/><line x1="6" y1="6" x2="18" y2="18"/></svg>
              </button>
            </div>
            <div class="modal-body" style="display:flex;flex-direction:column;gap:14px;max-height:75vh;overflow-y:auto">
              <!-- 概览栏 -->
              <div class="diag-overview-box">
                <div class="diag-row">
                  <span class="diag-label">目标地址:</span>
                  <code class="diag-code">{{ diagModalModel.diagnostics?.endpoint_url || '未知' }}</code>
                </div>
                <div class="diag-row">
                  <span class="diag-label">HTTP 状态:</span>
                  <span :class="diagModalModel.status === 'online' ? 'status-text-online' : 'status-text-offline'">
                    {{ diagModalModel.diagnostics?.http_status ? `HTTP ${diagModalModel.diagnostics.http_status}` : (diagModalModel.status === 'online' ? 'HTTP 200 OK' : '连接失败 (网络/超时/拒绝)') }}
                    <template v-if="diagModalModel.diagnostics?.upstream_status && diagModalModel.diagnostics.upstream_status !== diagModalModel.diagnostics.http_status">
                      · 上游 HTTP {{ diagModalModel.diagnostics.upstream_status }}
                    </template>
                  </span>
                  <span style="margin-left:auto;font-size:11.5px;color:var(--text-3)">耗时: {{ diagModalModel.latency_ms }} ms</span>
                </div>
                <p v-if="diagModalModel.error_msg" class="diag-code">{{ diagModalModel.error_msg }}</p>
                <p v-for="warning in diagModalModel.test_warnings" :key="warning" class="diag-code">{{ warning }}</p>
              </div>

              <!-- 智能排查建议 -->
              <div v-if="diagModalModel.status === 'offline'" class="diag-suggestion-box">
                <div class="diag-suggestion-title">💡 排查分析与建议:</div>
                <ul class="diag-suggestion-list">
                  <li v-if="diagnosticStatus === 422">
                    上游拒绝了请求。请在「配置 → 请求预览」核对当前档位发送的参数。
                  </li>
                  <li v-else-if="diagnosticStatus === 401">
                    <strong>401 Unauthorized</strong>: API Key 错误或已过期。请确认中转站填写的令牌是否正确。
                  </li>
                  <li v-else-if="diagnosticStatus === 402 || diagModalModel.diagnostics?.response_body?.includes('insufficient')">
                    <strong>402 Insufficient Balance</strong>: <strong>中转站账户钱包余额不足</strong>。请前往中转站控制台充值。
                  </li>
                  <li v-else-if="diagnosticStatus === 404">
                    <strong>404 Not Found</strong>: 接口路径不存在。请检查平台 Base URL 是否遗漏了 <code>/v1</code>。
                  </li>
                  <li v-else-if="diagnosticStatus === 429">
                    <strong>429 Rate Limit / Quota</strong>: 触发频率限制或中转站额度耗尽。
                  </li>
                  <li v-else-if="diagModalModel.diagnostics?.raw_error?.includes('error sending request') || !diagModalModel.diagnostics?.http_status">
                    <strong>网络连接异常</strong>: 请求未能到达目标服务器，请检查代理网络或域名拼写。
                  </li>
                  <li v-else>
                    请检查下方服务器返回的原始响应，核对模型名称是否与中转站后台一致。
                  </li>
                </ul>
              </div>

              <!-- 请求头与认证 -->
              <div class="diag-section">
                <div class="diag-section-header">📋 发送的 HTTP 请求头 (Headers)</div>
                <pre class="diag-pre"><code>{{ JSON.stringify(diagModalModel.diagnostics?.headers || {}, null, 2) }}</code></pre>
              </div>

              <!-- 请求体 Payload -->
              <div class="diag-section">
                <div class="diag-section-header">📦 发送的请求体 (JSON Body)</div>
                <pre class="diag-pre"><code>{{ JSON.stringify(diagModalModel.diagnostics?.payload || {}, null, 2) }}</code></pre>
              </div>

              <!-- 服务端原始响应 -->
              <div class="diag-section">
                <div class="diag-section-header">💬 服务端返回 / 底层报错详情</div>
                <pre class="diag-pre error-pre"><code>{{ diagModalModel.diagnostics?.response_body || diagModalModel.diagnostics?.raw_error || diagModalModel.error_msg || '无响应内容' }}</code></pre>
              </div>
            </div>
            <div class="modal-footer" style="justify-content:space-between">
              <button class="btn btn-ghost btn-sm" @click="copyDiagnosticsText">
                <span>{{ copiedDiag ? '✅ 已复制完整诊断 JSON' : '📋 复制完整诊断数据' }}</span>
              </button>
              <button class="btn btn-primary btn-sm" @click="diagModalModel = null">关闭</button>
            </div>
          </div>
        </div>
      </Transition>

      <!-- 弹窗: 从接口拉取与批量导入模型 -->
      <Transition name="fade">
        <div class="modal-overlay" v-if="showRemoteModelsModal" @click.self="showRemoteModelsModal = false">
          <div class="modal remote-models-modal">
            <div class="modal-header">
              <div class="modal-title-wrap">
                <span class="modal-title">🔄 从接口同步可用模型</span>
                <span class="platform-badge" v-if="targetPlatformForFetch">{{ targetPlatformForFetch.name }}</span>
              </div>
              <button class="btn-icon" @click="showRemoteModelsModal = false">
                <svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2"><path d="M18 6L6 18M6 6l12 12"/></svg>
              </button>
            </div>

            <!-- Loading 状态 -->
            <div class="modal-body modal-loading-state" v-if="isFetchingRemoteModels">
              <div class="loading-spinner-large"></div>
              <h4>正在向平台接口获取模型列表…</h4>
              <p class="text-sub">正在请求 <code>{{ targetPlatformForFetch?.base_url }}/models</code></p>
              <p class="text-sub-hint">正在解析平台返回的模型列表与默认参数</p>
            </div>

            <!-- 报错状态 -->
            <div class="modal-body modal-error-state" v-else-if="remoteModelFetchError">
              <div class="error-icon">⚠️</div>
              <h4>拉取模型列表失败</h4>
              <p class="error-detail">{{ remoteModelFetchError }}</p>
              <div class="error-actions">
                <button class="btn btn-ghost" @click="showRemoteModelsModal = false">关闭</button>
                <button class="btn btn-primary" @click="retryFetchRemoteModels">重新拉取</button>
              </div>
            </div>

            <!-- 成功获取到模型列表 -->
            <div class="modal-body remote-models-body" v-else-if="remoteFetchResult">
              <div class="fetch-summary-bar">
                <div class="endpoint-indicator">
                  <span class="method-tag">GET</span>
                  <span class="endpoint-url" :title="remoteFetchResult.endpoint_url">{{ remoteFetchResult.endpoint_url }}</span>
                </div>
                <div class="fetch-stats">
                  <span>共检索到 <strong>{{ remoteFetchResult.total }}</strong> 个模型</span>
                  <span class="badge-new-count" v-if="remoteFetchResult.new_count > 0">新模型 +{{ remoteFetchResult.new_count }}</span>
                </div>
              </div>

              <div class="remote-toolbar">
                <div class="remote-search-box">
                  <input
                    v-model="remoteModelSearchQuery"
                    class="form-input remote-search-input"
                    placeholder="🔍 搜索过滤模型标识或名称..."
                  />
                </div>
                <div class="remote-batch-buttons">
                  <button type="button" class="btn-tool" @click="selectAllRemoteModels(true)">全选</button>
                  <button type="button" class="btn-tool" @click="selectAllRemoteModels(false)">全不选</button>
                  <button type="button" class="btn-tool" @click="selectOnlyNewRemoteModels" v-if="remoteFetchResult.new_count > 0">
                    仅选新模型 ({{ remoteFetchResult.new_count }})
                  </button>
                </div>
              </div>

              <!-- 模型列表卡片 -->
              <div class="remote-models-list">
                <div
                  v-for="m in filteredRemoteModels"
                  :key="m.id"
                  class="remote-model-row"
                  :class="{ 'is-selected': m.selected, 'is-existing': m.exists }"
                  @click="m.selected = !m.selected"
                >
                  <div class="remote-col-check">
                    <input type="checkbox" v-model="m.selected" @click.stop class="custom-checkbox" />
                  </div>

                  <div class="remote-col-info">
                    <div class="remote-model-name-row">
                      <span class="remote-model-id">{{ m.name }}</span>
                      <span v-if="!m.exists" class="badge-tag badge-tag-new">✨ 新增</span>
                      <span v-else class="badge-tag badge-tag-exist">✓ 已在库中</span>
                      <span v-if="m.supports_thinking" class="badge-tag badge-tag-thinking">🧠 深度思考</span>
                    </div>
                    <div class="remote-model-sub-row">
                      <template v-if="!m.exists || m.matched_spec_id">
                        <span class="param-tag">窗口: {{ formatTok(m.context_window) }}</span>
                        <span class="param-tag">输出: {{ formatTok(m.max_tokens) }}</span>
                      </template>
                      <span v-else class="param-tag">保留已配置的窗口和输出上限</span>
                      <span class="param-tag">温度: {{ m.temperature }}</span>
                    </div>
                  </div>
                </div>
                <div v-if="filteredRemoteModels.length === 0" class="empty-search-hint">
                  未找到匹配 "{{ remoteModelSearchQuery }}" 的模型
                </div>
              </div>

              <div v-if="importSuccessMsg" class="import-success-toast">
                {{ importSuccessMsg }}
              </div>
            </div>

            <!-- Footer -->
            <div class="modal-footer remote-modal-footer" v-if="!isFetchingRemoteModels && !remoteModelFetchError">
              <div class="footer-left-hint">
                <span>已选中 <strong>{{ selectedRemoteModelsCount }}</strong> / {{ remoteFetchResult?.total || 0 }} 个模型</span>
              </div>
              <div class="footer-actions">
                <button class="btn btn-ghost" @click="showRemoteModelsModal = false">取消</button>
                <button
                  class="btn btn-primary"
                  :disabled="selectedRemoteModelsCount === 0 || isImportingRemoteModels"
                  @click="executeImportRemoteModels"
                >
                  <svg v-if="isImportingRemoteModels" class="spinning" width="13" height="13" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.5"><path d="M21 12a9 9 0 1 1-6.219-8.56"/></svg>
                  <span>{{ isImportingRemoteModels ? '正在写入数据库…' : `导入选中的 ${selectedRemoteModelsCount} 个模型到 SQLite` }}</span>
                </button>
              </div>
            </div>
          </div>
        </div>
      </Transition>
    </Teleport>
  </div>
</template>

<script setup lang="ts">
import { ref, computed, onMounted } from 'vue'
import { invoke } from '@tauri-apps/api/core'
import PlatformKeyUsage from '../components/PlatformKeyUsage.vue'
import ModelConfigTransfer from '../components/ModelConfigTransfer.vue'
import { DEFAULT_MODEL_CONTEXT_WINDOW, DEFAULT_MODEL_MAX_TOKENS } from '../utils/modelConfigTransfer'
import ModelConfigDialog from '../components/ModelConfigDialog.vue'
import type { ConfigurableModel, ModelDiagnostics, ModelTestResult } from '../utils/modelCapabilities'

const emit = defineEmits<{
  'models-updated': [];
  'back': [];
}>()

const goBack = () => {
  emit('back');
}

interface PlatformData {
  id: string; name: string; base_url: string; api_key: string; key_round_robin: boolean; shared_rate_limit: boolean; created_at: string;
}

interface ModelData extends ConfigurableModel {
  platform_id: string; temperature: number; enabled: boolean; status: string; latency_ms: number;
  error_msg?: string;
  diagnostics?: ModelDiagnostics;
  test_warnings?: string[];
}

interface RemoteModelItem {
  id: string;
  name: string;
  display_name: string;
  exists: boolean;
  existing_id: string | null;
  matched_spec_id: string | null;
  matched_spec_name: string | null;
  context_window: number;
  max_tokens: number;
  temperature: number;
  supports_thinking: boolean;
  description?: string | null;
  selected?: boolean;
}

interface FetchRemoteModelsResult {
  endpoint_url: string;
  total: number;
  new_count: number;
  models: RemoteModelItem[];
}

// 响应式数据
const platforms = ref<PlatformData[]>([])
const models = ref<ModelData[]>([])
const listProbes = new Map<string, symbol>()
const selectedPlatformId = ref('')

// 远程拉取模型状态
const showRemoteModelsModal = ref(false)
const isFetchingRemoteModels = ref(false)
const isImportingRemoteModels = ref(false)
const remoteFetchPlatformId = ref('')
const remoteFetchResult = ref<FetchRemoteModelsResult | null>(null)
const remoteModelSearchQuery = ref('')
const remoteModelFetchError = ref('')
const importSuccessMsg = ref('')

// 模态弹窗状态
const showAddPlatform = ref(false)
const editingPlatform = ref<PlatformData | null>(null)
const editingModel = ref<ModelData | null>(null)

// 删除确认
const deletingPlatform = ref<PlatformData | null>(null)
const deletingModelItem = ref<ModelData | null>(null)

// 诊断模态
const diagModalModel = ref<ModelData | null>(null)
const diagnosticStatus = computed(() => {
  const data = diagModalModel.value?.diagnostics
  return data?.upstream_status ?? data?.http_status
})
const copiedDiag = ref(false)

// 快速添加模型
const newModelName = ref('')
const newModelInput = ref<HTMLInputElement | null>(null)
const showKey = ref(false)
const formError = ref('')

// 批量测试
const isTestingCurrentPlatform = ref(false)
const batchTestCompleted = ref(0)
const batchTestTotal = ref(0)
const batchTestSummary = ref('')
const batchTestPlatformId = ref('')
const configRefreshError = ref('')

// 表单对象
const pForm = ref({ name: '', base_url: '', api_key: '', key_round_robin: false, shared_rate_limit: false })

// 计算属性
const currentPlatform = computed(() => platforms.value.find(p => p.id === selectedPlatformId.value))

interface ApiKeyItem {
  key: string;
  enabled: boolean;
}

const rawKeyInputMode = ref(false)
const newKeyInput = ref('')

function maskKey(key: string): string {
  const clean = (key || '').trim()
  if (clean.length > 12) {
    return clean.slice(0, 6) + '...' + clean.slice(-4)
  }
  return clean ? '******' : ''
}

function parseKeyItems(raw: string): ApiKeyItem[] {
  if (!raw) return []
  const trimmed = raw.trim()
  if (trimmed.startsWith('[') && trimmed.endsWith(']')) {
    try {
      const arr = JSON.parse(trimmed)
      if (Array.isArray(arr)) {
        const list: ApiKeyItem[] = []
        for (const item of arr) {
          if (typeof item === 'string') {
            const clean = item.trim()
            if (clean) list.push({ key: clean, enabled: true })
          } else if (item && typeof item === 'object') {
            const k = String(item.key || item.api_key || item.token || '').trim()
            const enabled = item.enabled !== false && item.disabled !== true
            if (k) list.push({ key: k, enabled })
          }
        }
        if (list.length > 0) return list
      }
    } catch {}
  }
  return trimmed
    .split(/[\n\r,;，；]+/)
    .map(s => s.trim())
    .filter(Boolean)
    .map(s => ({ key: s, enabled: true }))
}

function serializeKeyItems(items: ApiKeyItem[]): string {
  if (items.length === 0) return ''
  const hasDisabled = items.some(i => !i.enabled)
  if (hasDisabled) {
    return JSON.stringify(items.map(i => ({ key: i.key.trim(), enabled: i.enabled })))
  }
  if (items.length === 1) {
    return items[0].key.trim()
  }
  return items.map(i => i.key.trim()).join('\n')
}

const currentKeyItems = computed(() => parseKeyItems(pForm.value.api_key || ''))
const enabledKeyCount = computed(() => currentKeyItems.value.filter(i => i.enabled).length)
const disabledKeyCount = computed(() => currentKeyItems.value.length - enabledKeyCount.value)


function getKeyBadge(rawKey: string) {
  const items = parseKeyItems(rawKey)
  const total = items.length
  const enabled = items.filter(i => i.enabled).length
  const disabled = total - enabled
  let label = ''
  let title = ''
  if (total === 0) {
    label = '0 Key'
    title = '未配置 API Key'
  } else if (disabled === 0) {
    label = `${total} ${total === 1 ? 'Key' : 'Keys'}`
    title = `已配置 ${total} 个 API Key (全部启用，自动故障转移)`
  } else {
    label = `${enabled}/${total} Keys`
    title = `已配置 ${total} 个 API Key (${enabled} 个启用，${disabled} 个已禁用/跳过)`
  }
  return { total, enabled, disabled, label, title }
}

function toggleKeyItem(index: number) {
  const list = parseKeyItems(pForm.value.api_key || '')
  if (index >= 0 && index < list.length) {
    list[index].enabled = !list[index].enabled
    pForm.value.api_key = serializeKeyItems(list)
  }
}

function removeKeyItem(index: number) {
  const list = parseKeyItems(pForm.value.api_key || '')
  if (index >= 0 && index < list.length) {
    list.splice(index, 1)
    pForm.value.api_key = serializeKeyItems(list)
  }
}

function addSingleKey() {
  const raw = newKeyInput.value.trim()
  if (!raw) return
  const newItems = parseKeyItems(raw)
  const list = parseKeyItems(pForm.value.api_key || '')
  for (const item of newItems) {
    if (!list.some(existing => existing.key === item.key)) {
      list.push(item)
    }
  }
  pForm.value.api_key = serializeKeyItems(list)
  newKeyInput.value = ''
}

function formatTok(tokens: number) {
  if (!tokens || tokens <= 0) return '0'
  if (tokens >= 1000000) return (tokens / 1000000).toFixed(tokens % 1000000 === 0 ? 0 : 1) + 'M'
  if (tokens >= 1000) return (tokens / 1000).toFixed(tokens % 1000 === 0 ? 0 : 0) + 'k'
  return tokens.toLocaleString()
}

function getPlatformEmoji(name: string) {
  const n = name.toLowerCase()
  if (n.includes('openrouter')) return '🌈'
  if (n.includes('deepseek')) return '🐋'
  if (n.includes('openai') || n.includes('chatgpt')) return '🟢'
  if (n.includes('claude') || n.includes('anthropic')) return '🟠'
  if (n.includes('google') || n.includes('gemini')) return '🔵'
  if (n.includes('硅基') || n.includes('siliconflow')) return '💎'
  return '🌐'
}

const platformModelCounts = ref<Record<string, number>>({})

async function refreshModelCounts() {
  try {
    const all = await invoke<ModelData[]>('get_models')
    const counts: Record<string, number> = {}
    for (const m of all) {
      counts[m.platform_id] = (counts[m.platform_id] || 0) + 1
    }
    platformModelCounts.value = counts
  } catch (e) {
    console.error('Failed to refresh model counts', e)
  }
}

function getModelCount(platformId: string) {
  return platformModelCounts.value[platformId] ?? 0
}

// ==================== 数据加载 ====================
async function onConfigImported() {
  configRefreshError.value = ''
  emit('models-updated')
  try {
    await loadPlatforms()
    const id = selectedPlatformId.value || platforms.value[0]?.id
    if (id) await selectPlatform(id)
  } catch (e) {
    configRefreshError.value = '配置已导入，刷新列表失败，请重新打开模型管理：' + String(e)
  }
}

async function loadPlatforms() {
  platforms.value = await invoke<PlatformData[]>('get_platforms')
  await refreshModelCounts()
}

async function selectPlatform(id: string) {
  if (id !== selectedPlatformId.value) models.value = []
  selectedPlatformId.value = id
  const rows = await invoke<ModelData[]>('get_models', { platformId: id })
  platformModelCounts.value[id] = rows.length
  if (id !== selectedPlatformId.value) return
  for (const row of rows) {
    if (listProbes.has(row.id)) row.status = 'testing'
  }
  models.value = rows
}

// ==================== 平台增删改 ====================
function editPlatform(p: PlatformData) {
  editingPlatform.value = p
  pForm.value = { name: p.name, base_url: p.base_url, api_key: p.api_key, key_round_robin: !!p.key_round_robin, shared_rate_limit: !!p.shared_rate_limit }
  showKey.value = false
  formError.value = ''
}

function closePlatformModal() {
  showAddPlatform.value = false
  editingPlatform.value = null
  pForm.value = { name: '', base_url: '', api_key: '', key_round_robin: false, shared_rate_limit: false }
  formError.value = ''
}

async function savePlatform() {
  formError.value = ''
  if (!pForm.value.name.trim()) { formError.value = '平台名称不能为空'; return }
  if (!pForm.value.base_url.trim()) { formError.value = 'API 地址不能为空'; return }
  if (!pForm.value.api_key.trim()) { formError.value = 'API Key 不能为空'; return }

  try {
    if (editingPlatform.value) {
      await invoke('update_platform', {
        id: editingPlatform.value.id,
        name: pForm.value.name,
        baseUrl: pForm.value.base_url,
        apiKey: pForm.value.api_key,
        keyRoundRobin: pForm.value.key_round_robin,
        sharedRateLimit: pForm.value.shared_rate_limit,
      })
    } else {
      await invoke('add_platform', {
        name: pForm.value.name,
        baseUrl: pForm.value.base_url,
        apiKey: pForm.value.api_key,
        keyRoundRobin: pForm.value.key_round_robin,
        sharedRateLimit: pForm.value.shared_rate_limit,
      })
    }
    closePlatformModal()
    await loadPlatforms()
    emit('models-updated')
  } catch (e: any) {
    formError.value = '保存失败: ' + (e?.message || e)
  }
}

function confirmDeletePlatform(p: PlatformData) {
  deletingPlatform.value = p
}

// ==================== 模型增删改 ====================
async function addModel() {
  if (!newModelName.value.trim() || !selectedPlatformId.value) return

  const modelName = newModelName.value.trim()
  await invoke('add_model_with_spec', {
    platformId: selectedPlatformId.value,
    name: modelName,
    displayName: modelName,
    maxTokens: DEFAULT_MODEL_MAX_TOKENS,
    temperature: 0.7,
    contextWindow: DEFAULT_MODEL_CONTEXT_WINDOW,
  })

  newModelName.value = ''
  await selectPlatform(selectedPlatformId.value)
  await refreshModelCounts()
  emit('models-updated')
}

function onModelSaved(updated: ConfigurableModel, requestChanged: boolean) {
  const target = models.value.find(model => model.id === updated.id)
  if (target) {
    Object.assign(target, updated)
    if (requestChanged) {
      listProbes.delete(updated.id)
      Object.assign(target, { status: 'unknown', latency_ms: 0, error_msg: '', diagnostics: undefined, test_warnings: [] })
      batchTestSummary.value = ''
    }
  }
  editingModel.value = null
  emit('models-updated')
}

function confirmDeleteModel(m: ModelData) {
  deletingModelItem.value = m
}

// ==================== 统一确认删除处理器 ====================
function clearAllDeleteModals() {
  deletingPlatform.value = null
  deletingModelItem.value = null
}

async function executeConfirmedDelete() {
  if (deletingPlatform.value) {
    await invoke('delete_platform', { id: deletingPlatform.value.id })
    if (selectedPlatformId.value === deletingPlatform.value.id) {
      selectedPlatformId.value = ''
      models.value = []
    }
    deletingPlatform.value = null
    await loadPlatforms()
    emit('models-updated')
  } else if (deletingModelItem.value) {
    await invoke('delete_model', { id: deletingModelItem.value.id })
    deletingModelItem.value = null
    if (selectedPlatformId.value) {
      await selectPlatform(selectedPlatformId.value)
    }
    await refreshModelCounts()
    emit('models-updated')
  }
}

// ==================== 诊断与测试 ====================
function openDiagnostics(m: ModelData) {
  diagModalModel.value = m
  copiedDiag.value = false
}

function copyDiagnosticsText() {
  if (!diagModalModel.value) return
  const data = {
    model: diagModalModel.value.name,
    status: diagModalModel.value.status,
    latency_ms: diagModalModel.value.latency_ms,
    error_msg: diagModalModel.value.error_msg,
    diagnostics: diagModalModel.value.diagnostics
  }
  navigator.clipboard.writeText(JSON.stringify(data, null, 2)).then(() => {
    copiedDiag.value = true
    setTimeout(() => { copiedDiag.value = false }, 2000)
  })
}

async function testSingleModel(m: ModelData): Promise<boolean> {
  if (listProbes.has(m.id)) return false
  const probe = Symbol()
  listProbes.set(m.id, probe)
  // A platform switch can replace the rows, and saving can start a newer test.
  const row = () => models.value.find(model => model.id === m.id) ?? m
  const current = () => listProbes.get(m.id) === probe
  Object.assign(row(), { status: 'testing', error_msg: '', diagnostics: undefined, test_warnings: [] })
  try {
    const result = await invoke<ModelTestResult>('test_model', { modelId: m.id })
    if (!current()) return false
    const target = row()
    target.status = result.status
    target.latency_ms = result.latency_ms
    target.error_msg = result.status === 'offline' ? result.message : ''
    target.diagnostics = result.diagnostics
    target.test_warnings = result.warnings
    return result.status === 'online'
  } catch (err) {
    if (current()) Object.assign(row(), { status: 'offline', latency_ms: 0, error_msg: String(err) })
    return false
  } finally {
    if (current()) listProbes.delete(m.id)
  }
}

async function testCurrentPlatform() {
  if (isTestingCurrentPlatform.value || !selectedPlatformId.value) return
  const platformId = selectedPlatformId.value
  const targets = [...models.value]
  isTestingCurrentPlatform.value = true
  batchTestCompleted.value = 0
  batchTestTotal.value = targets.length
  batchTestSummary.value = ''
  batchTestPlatformId.value = platformId
  let onlineCount = 0
  try {
    for (const model of targets) {
      if (await testSingleModel(model)) onlineCount += 1
      batchTestCompleted.value += 1
    }
  } finally {
    isTestingCurrentPlatform.value = false
    batchTestSummary.value = `已检测 ${targets.length} 个：${onlineCount} 可用，${targets.length - onlineCount} 不可用`
  }
}

const targetPlatformForFetch = computed(() => {
  const pId = remoteFetchPlatformId.value || selectedPlatformId.value
  return platforms.value.find(p => p.id === pId)
})

const filteredRemoteModels = computed(() => {
  if (!remoteFetchResult.value) return []
  if (!remoteModelSearchQuery.value.trim()) return remoteFetchResult.value.models
  const q = remoteModelSearchQuery.value.toLowerCase()
  return remoteFetchResult.value.models.filter(m =>
    m.name.toLowerCase().includes(q) ||
    m.display_name.toLowerCase().includes(q) ||
    (m.matched_spec_name && m.matched_spec_name.toLowerCase().includes(q))
  )
})

const selectedRemoteModelsCount = computed(() => {
  if (!remoteFetchResult.value) return 0
  return remoteFetchResult.value.models.filter(m => m.selected).length
})

async function openFetchRemoteModelsModal(targetPlatformId?: string) {
  const pId = targetPlatformId || selectedPlatformId.value
  if (!pId) return

  remoteFetchPlatformId.value = pId
  showRemoteModelsModal.value = true
  isFetchingRemoteModels.value = true
  remoteModelFetchError.value = ''
  remoteFetchResult.value = null
  importSuccessMsg.value = ''
  remoteModelSearchQuery.value = ''

  try {
    const res = await invoke<FetchRemoteModelsResult>('fetch_remote_models', {
      platformId: pId,
      baseUrl: null,
      apiKey: null,
    })
    const hasNew = res.models.some(m => !m.exists)
    res.models.forEach(m => {
      m.selected = hasNew ? !m.exists : true
    })
    remoteFetchResult.value = res
  } catch (err: any) {
    remoteModelFetchError.value = typeof err === 'string' ? err : (err?.message || JSON.stringify(err))
  } finally {
    isFetchingRemoteModels.value = false
  }
}

async function retryFetchRemoteModels() {
  if (remoteFetchPlatformId.value) {
    await openFetchRemoteModelsModal(remoteFetchPlatformId.value)
  }
}

function selectAllRemoteModels(select: boolean) {
  if (!remoteFetchResult.value) return
  filteredRemoteModels.value.forEach(m => {
    m.selected = select
  })
}

function selectOnlyNewRemoteModels() {
  if (!remoteFetchResult.value) return
  remoteFetchResult.value.models.forEach(m => {
    m.selected = !m.exists
  })
}

async function executeImportRemoteModels() {
  const pId = remoteFetchPlatformId.value || selectedPlatformId.value
  if (!remoteFetchResult.value || !pId) return
  const selected = remoteFetchResult.value.models.filter(m => m.selected)
  if (selected.length === 0) return

  isImportingRemoteModels.value = true
  remoteModelFetchError.value = ''
  importSuccessMsg.value = ''

  try {
    // The remote model catalog does not describe local request profiles.
    const payload = selected.map(m => ({
      name: m.name,
      display_name: m.display_name,
      context_window: m.exists && !m.matched_spec_id ? undefined : m.context_window,
      max_tokens: m.exists && !m.matched_spec_id ? undefined : m.max_tokens,
      temperature: m.temperature,
    }))

    const res = await invoke<{ added_count: number; updated_count: number; total_processed: number }>('import_remote_models', {
      platformId: pId,
      models: payload,
    })

    importSuccessMsg.value = `🎉 成功新增 ${res.added_count} 个模型，更新 ${res.updated_count} 个已有模型！已保存至 SQLite 数据库`

    if (selectedPlatformId.value === pId) {
      await selectPlatform(pId)
    }
    await refreshModelCounts()
    emit('models-updated')

    setTimeout(() => {
      showRemoteModelsModal.value = false
    }, 1200)
  } catch (err: any) {
    remoteModelFetchError.value = `导入失败: ${typeof err === 'string' ? err : (err?.message || JSON.stringify(err))}`
  } finally {
    isImportingRemoteModels.value = false
  }
}

onMounted(async () => {
  await loadPlatforms()
  if (platforms.value.length > 0 && !selectedPlatformId.value) {
    await selectPlatform(platforms.value[0].id)
  }
})
</script>

<style scoped src="./api-manager.css"></style>
