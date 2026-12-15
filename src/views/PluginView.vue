<template>
  <div class="plugin-container">
    <div class="header">
      <div class="header-left">
        <button class="back-btn" type="button" title="返回对话" @click="goBack">
          <svg width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round">
            <line x1="19" y1="12" x2="5" y2="12"></line>
            <polyline points="12 19 5 12 12 5"></polyline>
          </svg>
          <span>返回对话</span>
        </button>
        <div class="title-group">
          <h1>能力管理</h1>
          <p class="subtitle">维护 MCP 外部工具与工作区 Skill 指令；支持单个/批量极速接入与大模型自动提纯能力卡并写入 SQLite。</p>
        </div>
      </div>
      <div class="header-actions">
        <button class="add-btn" v-if="activeTab === 'installed'" @click="openAddModal">
          <span class="icon">+</span> 接入 MCP
        </button>
      </div>
    </div>

    <!-- 页面级 Tabs：市场发现 / 已接入管理 / Skill 库 -->
    <nav class="page-tabs" aria-label="能力管理分区">
      <button type="button" class="page-tab" :class="{ active: activeTab === 'installed' }" @click="activeTab = 'installed'">
        🔌 已接入 <span v-if="plugins.length" class="tab-count">{{ plugins.length }}</span>
      </button>
      <button type="button" class="page-tab" :class="{ active: activeTab === 'market' }" @click="activeTab = 'market'">
        🛒 MCP 市场
      </button>
      <button type="button" class="page-tab" :class="{ active: activeTab === 'skills' }" @click="activeTab = 'skills'">
        📝 Skill 库 <span v-if="customInstructions.length" class="tab-count">{{ customInstructions.length }}</span>
      </button>
    </nav>

    <section v-if="activeTab === 'installed' || activeTab === 'market'" class="runtime-env-bar" aria-label="本地 MCP 运行环境">
      <div class="runtime-env-main">
        <span class="runtime-env-label">运行环境</span>
        <div class="runtime-chips">
          <div class="runtime-chip" :class="{ ready: runtimeStatus?.uv?.ready }" :title="runtimeStatus?.uv?.path || '用于 Python / uvx MCP；首次用到时也会自动下载'">
            <span class="runtime-dot" :class="{ ready: runtimeStatus?.uv?.ready }"></span>
            <span class="runtime-name">uv (Python)</span>
            <span v-if="runtimeStatus?.uv?.ready" class="runtime-state">{{ runtimeSourceLabel(runtimeStatus.uv.source) }}</span>
            <template v-else>
              <span class="runtime-state missing">未就绪</span>
              <button type="button" class="runtime-install-btn" :disabled="Boolean(installingRuntime)" @click="preinstallRuntime('uv')">
                {{ installingRuntime === 'uv' ? '安装中…' : '一键预装' }}
              </button>
            </template>
          </div>

          <div class="runtime-chip" :class="{ ready: runtimeStatus?.node?.ready }" :title="runtimeStatus?.node?.path || '用于 Node.js / npx MCP；首次用到时也会自动下载'">
            <span class="runtime-dot" :class="{ ready: runtimeStatus?.node?.ready }"></span>
            <span class="runtime-name">Node.js (npx)</span>
            <span v-if="runtimeStatus?.node?.ready" class="runtime-state">{{ runtimeSourceLabel(runtimeStatus.node.source) }}</span>
            <template v-else>
              <span class="runtime-state missing">未就绪</span>
              <button type="button" class="runtime-install-btn" :disabled="Boolean(installingRuntime)" @click="preinstallRuntime('node')">
                {{ installingRuntime === 'node' ? '安装中…' : '一键预装' }}
              </button>
            </template>
          </div>

          <div class="runtime-chip" :class="{ ready: runtimeStatus?.chrome?.ready }" :title="runtimeStatus?.chrome?.path || '未检测到系统 Chrome/Edge；浏览器 MCP 可复用本机 Chrome 或自动使用 Playwright 内核'">
            <span class="runtime-dot" :class="{ ready: runtimeStatus?.chrome?.ready }"></span>
            <span class="runtime-name">Chrome</span>
            <span v-if="runtimeStatus?.chrome?.ready" class="runtime-state">{{ runtimeSourceLabel(runtimeStatus.chrome.source) }}</span>
            <span v-else class="runtime-state missing">未检测到</span>
          </div>
        </div>
        <button type="button" class="runtime-refresh-btn" :disabled="runtimeLoading || Boolean(installingRuntime)" title="重新检测本地运行环境" @click="refreshRuntimeStatus">
          {{ runtimeLoading ? '检测中…' : '刷新' }}
        </button>
      </div>
      <p v-if="runtimeNotice" class="runtime-feedback is-ok" role="status">{{ runtimeNotice }}</p>
      <p v-if="runtimeError" class="runtime-feedback is-err" role="alert">⚠️ {{ runtimeError }}</p>
    </section>

    <section v-if="activeTab === 'installed'" class="capability-summary" aria-label="能力概览">
      <article class="capability-card">
        <div class="capability-card-heading"><span class="capability-kicker">MCP 连接</span><strong>{{ plugins.filter((plugin) => plugin.enabled).length }} 已启用</strong></div>
        <p>通过 Streamable HTTP、SSE 或本地 stdio 连接。支持单条或批量 JSON/清单导入，能力卡保存在 SQLite 中。</p>
      </article>
      <article class="capability-card">
        <div class="capability-card-heading"><span class="capability-kicker">WORKSPACE SKILLS</span><strong>自动加载</strong></div>
        <p>自定义 Skill 库支持批量提炼与单篇配置，提纯后的触发卡作为核心摘要直接注入系统提示词。</p>
      </article>
    </section>

    <section v-if="activeTab === 'skills'" class="instruction-library" aria-label="自定义提示词与 Skill 库">
      <div class="library-heading">
        <div>
          <span class="library-kicker">PROMPTS &amp; SKILLS</span>
          <h2>自定义提示词与 Skill</h2>
          <p>保存常用的工作方式、输出规范或领域流程；启用的内容会在下一次 Agent 任务中作为补充上下文加载。</p>
        </div>
        <div class="library-actions">
          <button class="library-add-btn" data-testid="custom-library-add" type="button" @click="openInstructionModal()">+ 添加 / 批量导入</button>
        </div>
      </div>
      <div v-if="customInstructions.length" class="instruction-grid" data-testid="custom-instruction-list">
        <article v-for="item in customInstructions" :key="item.id" class="instruction-card" :class="{ disabled: !item.enabled }">
          <div class="instruction-card-head">
            <div>
              <span class="instruction-kind" :class="instructionKindClass(item.kind)">{{ instructionKindLabel(item.kind) }}</span>
              <h3>{{ item.name }}</h3>
            </div>
            <label class="toggle-switch" :title="item.enabled ? '停用此条目' : '启用此条目'">
              <input type="checkbox" :checked="item.enabled" @change="toggleCustomInstruction(item, !item.enabled)">
              <span class="slider"></span>
            </label>
          </div>
          <div v-if="item.description" class="capability-card-badge">
            <span class="card-kicker">💡 技能卡:</span>
            <p class="card-desc">{{ item.description }}</p>
          </div>
          <pre class="instruction-preview">{{ instructionPreview(item.content) }}</pre>
          <div class="instruction-card-footer">
            <time>{{ formatDate(item.updated_at) }}</time>
            <div class="instruction-actions">
              <button type="button" class="text-btn" @click="openInstructionModal(item)">编辑</button>
              <button type="button" class="text-btn danger" @click="confirmDeleteCustomInstruction(item)">删除</button>
            </div>
          </div>
        </article>
      </div>
      <div v-else class="instruction-empty">
        <strong>还没有自定义内容</strong>
        <span>可添加“回答风格”等提示词，或添加“代码审查流程”等可复用 Skill。</span>
      </div>
    </section>

    <!-- 插件卡片网格 -->
    <div class="plugin-grid" v-if="activeTab === 'installed' && plugins.length > 0">
      <div v-for="p in plugins" :key="p.id" class="plugin-card" :class="{ disabled: !p.enabled }">
        <div class="card-header">
          <div class="plugin-icon" :class="{ active: p.enabled }">{{ p.name.charAt(0).toUpperCase() }}</div>
          <div class="plugin-info">
            <h3>
              {{ p.name }}
              <!-- 健康状态源真相：DB 持久列（last_error 红 > last_ok_at 绿 > 未验证灰）；
                   目录缓存仅在库列全空时作软提示 -->
              <span
                class="status-dot"
                :class="p.last_error ? 'err' : (p.last_ok_at ? 'ok' : 'idle')"
                :title="p.last_error
                  ? `上次连接失败：${p.last_error}`
                  : (p.last_ok_at ? `上次握手成功：${p.last_ok_at}${p.tool_count >= 0 ? `，${p.tool_count} 个工具` : ''}` : '尚未握手验证过——点击测试连接以读取工具列表')"
              ></span>
              <span v-if="p.tool_count >= 0" class="tool-count-badge" :class="{ 'warn': !!p.last_error }">{{ p.tool_count }} 工具</span>
              <span v-else-if="catalogOf(p.name)?.cached" class="tool-count-badge">{{ catalogOf(p.name).tool_count }} 工具</span>
            </h3>
            <code class="cmd-snippet">{{ p.command }} {{ p.args.join(' ') }}</code>
            <p v-if="refreshError[p.name] || p.last_error" class="refresh-error">{{ refreshError[p.name] || p.last_error }}</p>
          </div>
          <label class="toggle-switch">
            <input type="checkbox" :checked="p.enabled" @change="togglePlugin(p.name, !p.enabled)">
            <span class="slider"></span>
          </label>
        </div>
        <div class="card-body">
          <div v-if="p.capability_card" class="capability-card-badge">
            <span class="card-kicker">💡 能力卡 (SQLite 已持久化):</span>
            <p class="card-desc">{{ p.capability_card }}</p>
          </div>
          <div v-else class="capability-card-badge empty">
            <span class="card-kicker">💡 暂无能力卡 (点击编辑配置生成)</span>
          </div>
          <div class="arg-list">
            <span v-for="(arg, idx) in p.args" :key="idx" class="arg-tag">{{ arg }}</span>
          </div>
          <div class="env-badges" v-if="Object.keys(p.env || {}).length > 0">
            <span v-for="(val, key) in p.env" :key="key" class="badge">🔑 {{ key }}</span>
          </div>
        </div>
        <div class="card-footer">
          <span class="created-at">{{ formatDate(p.created_at) }}</span>
          <div class="footer-actions">
            <button class="text-btn" :disabled="!p.enabled || Boolean(refreshingName)" @click="refreshConnection(p.name)">
              {{ refreshingName === p.name ? '测试中…' : '测试连接' }}
            </button>
            <button class="text-btn" @click="openEditPlugin(p)">编辑配置</button>
            <button class="text-btn" :disabled="!p.enabled" @click="openReviewTools(p.name)">审查工具</button>
            <button class="delete-btn" @click="confirmDelete(p.name)">
              <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" width="14" height="14">
                <polyline points="3 6 5 6 21 6"></polyline>
                <path d="M19 6v14a2 2 0 0 1-2 2H7a2 2 0 0 1-2-2V6m3 0V4a2 2 0 0 1 2-2h4a2 2 0 0 1 2 2v2"></path>
              </svg>
              删除
            </button>
          </div>
        </div>
      </div>
    </div>

    <div v-if="reviewToolPlugin" class="modal-overlay" @click.self="closeReviewTools">
      <div class="modal-content plugin-modal" role="dialog" aria-modal="true" aria-labelledby="review-tools-title">
        <h2 id="review-tools-title">{{ reviewToolPlugin }} 的审查工具</h2>
        <p class="modal-hint">只勾选这个连接确实限制为只读的工具。方案、阶段和最终审查可以按需调用。</p>
        <div v-if="reviewToolsLoading" role="status">正在读取工具目录…</div>
        <div v-else class="form-group">
          <p v-if="!reviewToolChoices.length" class="form-tip">工具目录为空。请先刷新此插件的连接。</p>
          <label v-for="name in reviewToolChoices" :key="name" class="review-tool-option">
            <input v-model="reviewToolSelection" type="checkbox" :value="name">
            {{ name }}
          </label>
        </div>
        <p v-if="reviewToolsError" class="refresh-error" role="alert">{{ reviewToolsError }}</p>
        <div class="form-actions">
          <button class="cancel-btn" type="button" :disabled="reviewToolsSaving" @click="closeReviewTools">取消</button>
          <button class="save-btn" type="button" :disabled="!reviewToolsReady || reviewToolsSaving" @click="saveReviewTools">
            {{ reviewToolsSaving ? '保存中…' : '保存' }}
          </button>
        </div>
      </div>
    </div>

    <!-- 空状态 -->
    <div v-if="activeTab === 'installed' && plugins.length === 0" class="empty-state">
      <div class="empty-icon">🔌</div>
      <h3>还没有加载任何 MCP 插件</h3>
      <p>MCP 插件可以让你的 AI Agent 操作 Excel、搜索网页、管理文件等</p>
      <button class="add-btn" @click="openAddModal">立即接入第一个</button>
      <button class="text-btn market-link" @click="activeTab = 'market'">或去 MCP 市场逛逛 →</button>
    </div>

    <!-- MCP 市场：官方 Registry 在线检索 + 精选一键安装 -->
    <section v-if="activeTab === 'market'" class="market-section" aria-label="MCP 市场">
      <div class="library-heading">
        <div>
          <span class="library-kicker">MCP REGISTRY</span>
          <h2>MCP 市场</h2>
          <p>官方 Registry 在线检索。本地 Python (uvx) 与 Node.js (npx) 插件均支持按需自动拉取运行环境并握手验证（首次约数十秒），失败不入库；远程 HTTP 直连零安装。</p>
        </div>
      </div>
      <div class="market-search">
        <input v-model.trim="marketQuery" placeholder="搜索官方 MCP Registry（如 excel / powerpoint / filesystem）…" @keyup.enter="searchRegistry" />
        <button class="save-btn market-search-btn" type="button" :disabled="marketSearching || !marketQuery" @click="searchRegistry">
          {{ marketSearching ? '搜索中…' : '🔍 搜索' }}
        </button>
      </div>
      <p v-if="marketNotice" class="market-notice">{{ marketNotice }}</p>
      <p v-if="marketError" class="market-error">⚠️ {{ marketError }}</p>

      <h3 class="market-subhead">✨ 办公精选</h3>
      <div class="market-grid">
        <article v-for="f in featuredMcps" :key="f.name" class="market-card">
          <div class="market-card-head">
            <span class="market-icon">{{ f.icon }}</span>
            <h4>{{ f.title }}</h4>
            <span class="kind-badge">{{ f.install_kind }}</span>
          </div>
          <p class="market-desc">{{ f.desc }}</p>
          <div class="market-card-foot">
            <code class="pkg-tag">{{ f.package }}</code>
            <button v-if="isInstalled(f.name)" class="install-btn installed" type="button" disabled>✓ 已安装</button>
            <button v-else class="install-btn" type="button" :disabled="Boolean(installing)" @click="installEntry(f, {})">
              {{ installing === f.name ? '⏳ 拉包并握手中…' : '安装' }}
            </button>
          </div>
        </article>
      </div>

      <template v-if="marketSearched">
        <h3 class="market-subhead">🔍 搜索结果 <span v-if="marketResults.length" class="result-count">{{ marketResults.length }} 条</span></h3>
        <div v-if="!marketResults.length" class="instruction-empty">
          <strong>没有找到匹配项</strong>
          <span>换个关键词试试，或确认网络可访问 registry.modelcontextprotocol.io</span>
        </div>
        <div class="market-grid">
          <article v-for="r in marketResults" :key="r.name" class="market-card">
            <div class="market-card-head">
              <h4>{{ r.title }}</h4>
              <span class="kind-badge" :class="r.install_kind">{{ r.install_kind }}</span>
            </div>
            <p class="market-desc">{{ r.description || '（无描述）' }}</p>
            <div class="market-card-foot">
              <code class="pkg-tag">{{ r.package || r.remote_url || r.name }}<template v-if="r.version">@{{ r.version }}</template></code>
              <button class="detail-btn" type="button" @click="detailTarget = r">详情</button>
              <button v-if="isInstalled(r.name)" class="install-btn installed" type="button" disabled>✓ 已安装</button>
              <button v-else-if="r.install_kind !== 'unsupported' && r.install_kind !== 'mcpb'" class="install-btn" type="button" :disabled="Boolean(installing)" @click="openInstallModal(r)">
                {{ installing === r.name ? '⏳ 拉包并握手中…' : '安装' }}
              </button>
              <span v-else class="unsupported-tag">需手动接入</span>
            </div>
            <p v-if="r.required_secrets.length" class="secrets-hint">🔑 需要凭据: {{ r.required_secrets.join('、') }}</p>
          </article>
        </div>
      </template>
    </section>

    <!-- 市场安装确认弹窗（需要凭据/密钥时收集） -->
    <div v-if="installTarget" class="modal-overlay" @click.self="installTarget = null">
      <div class="modal-content plugin-modal">
        <h3 class="install-modal-title">安装 {{ installTarget.title || installTarget.name }}</h3>
        <p class="modal-hint">
          形态：<span class="kind-badge">{{ installTarget.install_kind }}</span>
          <code class="pkg-tag">{{ installTarget.package || installTarget.remote_url }}</code>
        </p>
        <template v-if="installTarget.required_secrets.length">
          <p class="modal-hint">该服务声明需要以下凭据（存入插件 env/headers，不会明文展示）：</p>
          <div v-for="s in installTarget.required_secrets" :key="s" class="form-group">
            <label>{{ s }}<span class="secret-location">{{ secretLocation(installTarget, s) }}</span></label>
            <p v-if="secretDesc(installTarget, s)" class="secret-desc">{{ secretDesc(installTarget, s) }}</p>
            <input v-model="installSecrets[s]" type="password" :placeholder="'填入 ' + s" />
          </div>
        </template>
        <div class="form-actions">
          <button class="cancel-btn" type="button" @click="installTarget = null">取消</button>
          <button class="save-btn" type="button" :disabled="Boolean(installing)" @click="installEntry(installTarget, installSecrets)">
            {{ installing ? '⏳ 拉包并握手中…' : '确认安装' }}
          </button>
        </div>
      </div>
    </div>

    <!-- 市场条目详情弹窗：装前看清全部形态/凭据/仓库信息 -->
    <div v-if="detailTarget" class="modal-overlay" @click.self="detailTarget = null">
      <div class="modal-content plugin-modal detail-modal">
        <h3 class="install-modal-title">{{ detailTarget.title || detailTarget.name }}</h3>
        <p class="detail-meta">
          <code>{{ detailTarget.name }}</code>
          <span class="kind-badge" :class="detailTarget.install_kind">{{ detailTarget.install_kind }}</span>
          <span v-if="detailTarget.version" class="detail-version">v{{ detailTarget.version }}</span>
          <span v-if="detailTarget.status && detailTarget.status !== 'active'" class="detail-status">{{ detailTarget.status }}</span>
        </p>
        <p class="detail-desc">{{ detailTarget.description || '（无描述）' }}</p>
        <dl class="detail-grid">
          <template v-if="detailTarget.repository_url">
            <dt>仓库</dt>
            <dd><a :href="detailTarget.repository_url" target="_blank" rel="noopener noreferrer">{{ detailTarget.repository_url }}</a></dd>
          </template>
          <template v-if="detailTarget.remote_url">
            <dt>远端地址</dt>
            <dd><code class="detail-code">{{ detailTarget.remote_url }}</code></dd>
          </template>
          <template v-if="detailTarget.package">
            <dt>安装包</dt>
            <dd><code class="detail-code">{{ detailTarget.package }}<template v-if="detailTarget.version">@{{ detailTarget.version }}</template></code></dd>
          </template>
          <template v-if="detailTarget.runtime_args?.length">
            <dt>运行参数</dt>
            <dd><code class="detail-code">{{ detailTarget.runtime_args.join(' ') }}</code></dd>
          </template>
          <template v-if="detailTarget.packages?.length">
            <dt>可选包形态</dt>
            <dd>
              <div v-for="(p, i) in detailTarget.packages" :key="i" class="detail-line">
                <code class="detail-code">{{ p.registry_type }}: {{ p.identifier }}<template v-if="p.version">@{{ p.version }}</template></code>
                <span class="detail-sub">{{ p.transport }}</span>
              </div>
            </dd>
          </template>
          <template v-if="detailTarget.remotes?.length">
            <dt>可选远端</dt>
            <dd>
              <div v-for="(rm, i) in detailTarget.remotes" :key="i" class="detail-line">
                <code class="detail-code">{{ rm.url }}</code>
                <span class="detail-sub">{{ rm.kind }}</span>
              </div>
            </dd>
          </template>
          <template v-if="detailTarget.secrets?.length">
            <dt>凭据声明</dt>
            <dd>
              <div v-for="s in detailTarget.secrets" :key="s.name" class="detail-line">
                <code class="detail-code">{{ s.name }}</code>
                <span class="detail-sub">{{ s.location === 'header' ? 'HTTP 头' : '环境变量' }} · {{ s.required ? '必填' : '可选' }}</span>
                <p v-if="s.description" class="secret-desc">{{ s.description }}</p>
              </div>
            </dd>
          </template>
        </dl>
        <div class="form-actions">
          <button class="cancel-btn" type="button" @click="detailTarget = null">关闭</button>
          <button
            v-if="!isInstalled(detailTarget.name) && detailTarget.install_kind !== 'unsupported' && detailTarget.install_kind !== 'mcpb'"
            class="save-btn" type="button" :disabled="Boolean(installing)"
            @click="openInstallModal(detailTarget); detailTarget = null">
            安装
          </button>
        </div>
      </div>
    </div>

    <!-- 自定义 Skill / 提示词弹窗 (支持单个与批量) -->
    <div v-if="showInstructionModal" class="modal-overlay" @click.self="closeInstructionModal">
      <div class="modal-content instruction-modal">
        <div class="modal-header-tabs">
          <button 
            type="button" 
            class="tab-btn" 
            :class="{ active: skillTab === 'single' }" 
            @click="skillTab = 'single'"
          >
            {{ editingInstructionId ? '编辑内容' : '📝 单个添加' }}
          </button>
          <button 
            v-if="!editingInstructionId" 
            type="button" 
            class="tab-btn" 
            :class="{ active: skillTab === 'batch' }" 
            @click="skillTab = 'batch'"
          >
            📋 批量导入 Skill
          </button>
        </div>

        <!-- 单个添加/编辑 -->
        <div v-if="skillTab === 'single'">
          <p class="modal-hint">自定义内容保存在本地 SQLite 中，启动任务时自动拼接入系统上下文。</p>
          <div class="form-group">
            <label>类型</label>
            <select v-model="instructionForm.kind">
              <option value="prompt">自定义提示词</option>
              <option value="skill">自定义 Skill</option>
              <option v-if="instructionForm.kind === 'system_skill'" value="system_skill">系统内置 Skill (Markdown 文件)</option>
            </select>
          </div>
          <div class="form-group">
            <label>名称</label>
            <input v-model.trim="instructionForm.name" maxlength="80" :placeholder="instructionForm.kind === 'skill' ? '例如：前端代码审查' : '例如：回答风格'" />
          </div>
          <div class="form-group">
            <div class="label-with-action">
              <label>技能触发卡 / 说明（保存至 SQLite，进系统提示词）</label>
              <div class="ai-gen-toolbar" v-if="instructionForm.kind === 'skill'">
                <ModelSelectDropdown v-model="instructionForm.selectedModelId" :models="allModels" size="sm" placeholder="默认模型" clear-option-label="默认模型" :auto-fetch="false" class="compact-model-select" />
                <button type="button" class="ai-gen-btn" :disabled="generatingSkillCard || !instructionForm.name.trim() || !instructionForm.content.trim()" @click="generateSkillCard">
                  {{ generatingSkillCard ? '提炼中…' : '🤖 AI 提炼技能卡' }}
                </button>
              </div>
            </div>
            <textarea v-model.trim="instructionForm.description" maxlength="240" rows="2" placeholder="说明适用场景与何时触发，支持手动输入或上方 AI 自动提炼" />
          </div>
          <div class="form-group">
            <label>完整内容</label>
            <textarea v-model="instructionForm.content" maxlength="12000" rows="8" :placeholder="instructionForm.kind === 'skill' ? '写清执行步骤、输入与输出要求。' : '写清希望 Agent 遵循的表达、格式或偏好。'"></textarea>
            <p class="form-tip">{{ instructionForm.content.length }}/12000。新任务会自动读取已启用的内容。</p>
          </div>
          <div class="form-actions">
            <button class="cancel-btn" type="button" @click="closeInstructionModal">取消</button>
            <button class="save-btn" type="button" :disabled="!instructionForm.name.trim() || !instructionForm.content.trim()" @click="saveCustomInstruction">保存</button>
          </div>
        </div>

        <!-- 批量导入 Skill -->
        <div v-else class="batch-panel">
          <p class="modal-hint">粘贴 JSON 列表 <code>[{"name": "...", "content": "..."}]</code>，或用 <code>### 技能名</code> 分隔多篇 Markdown。已有同名自定义 Skill 会跳过。</p>
          <div class="form-group">
            <div class="label-with-action">
              <label>AI 补充缺失说明（可选）</label>
              <ModelSelectDropdown v-model="batchSkillModelId" :models="allModels" size="sm" placeholder="仅导入原文" clear-option-label="仅导入原文" :auto-fetch="false" class="compact-model-select" />
            </div>
            <textarea v-model="batchSkillText" rows="10" placeholder="示例 Markdown 批量格式：&#10;### 代码审查规范&#10;这是代码审查步骤和检查清单...&#10;&#10;### 提交信息格式化&#10;这是 Git 提交规范..."></textarea>
          </div>
          <div v-if="batchSkillResults.length" class="batch-results-list">
            <h4>导入结果 ({{ batchSkillResults.filter(r => r.success).length }}/{{ batchSkillResults.length }} 成功):</h4>
            <div v-for="(r, idx) in batchSkillResults" :key="idx" class="batch-result-item" :class="{ success: r.success, fail: !r.success && !r.skipped }">
              <div class="result-head">
                <strong>{{ r.name }}</strong>
                <span class="status-badge">{{ r.skipped ? '已跳过' : (r.success ? '已导入' : '失败') }}</span>
              </div>
              <p v-if="r.description" class="result-card">💡 {{ r.description }}</p>
              <p v-if="r.warning" class="form-tip">{{ r.warning }}</p>
              <p v-if="r.error" class="result-err">{{ r.error }}</p>
            </div>
          </div>
          <p v-if="batchSkillError" class="result-err" role="alert">{{ batchSkillError }}</p>
          <div class="form-actions">
            <button class="cancel-btn" type="button" @click="closeInstructionModal">关闭</button>
            <button class="save-btn" type="button" :disabled="batchSkillLoading || !batchSkillText.trim()" @click="handleBatchImportSkills">
              {{ batchSkillLoading ? '正在导入…' : '导入 Skill' }}
            </button>
          </div>
        </div>
      </div>
    </div>

    <!-- MCP 接入与导入弹窗 (支持极速直连、标准配置与批量导入) -->
    <div v-if="showAddModal" class="modal-overlay" @click.self="closeMcpModal">
      <div class="modal-content plugin-modal">
        <h3 v-if="editingPluginName">{{ mcpTab === 'quick' ? '编辑远程 MCP' : '编辑本地 MCP' }}</h3>
        <div v-else class="modal-header-tabs">
          <button 
            type="button" 
            class="tab-btn" 
            :class="{ active: mcpTab === 'quick' }" 
            :disabled="Boolean(mcpDraftBusy)"
            @click="mcpTab = 'quick'"
          >
            ⚡️ 远程连接
          </button>
          <button 
            type="button" 
            class="tab-btn" 
            :class="{ active: mcpTab === 'ref' }" 
            :disabled="Boolean(mcpDraftBusy)"
            @click="mcpTab = 'ref'"
          >
            🔗 引用安装
          </button>
          <button 
            type="button" 
            class="tab-btn" 
            :class="{ active: mcpTab === 'custom' }" 
            :disabled="Boolean(mcpDraftBusy)"
            @click="mcpTab = 'custom'"
          >
            ⚙️ 本地命令
          </button>
          <button 
            v-if="!editingPluginName" 
            type="button" 
            class="tab-btn" 
            :class="{ active: mcpTab === 'batch' }" 
            :disabled="Boolean(mcpDraftBusy)"
            @click="mcpTab = 'batch'"
          >
            📋 批量导入
          </button>
        </div>

        <!-- 极速直连 Tab -->
        <div v-if="mcpTab === 'quick'">
          <p class="modal-hint">填写 MCP 服务的 HTTP 地址。测试连接会读取工具列表，保存后配置才会生效。</p>
          <div class="form-group">
            <label for="mcp-remote-name">插件名称</label>
            <input id="mcp-remote-name" v-model.trim="quickForm.name" :disabled="Boolean(editingPluginName)" placeholder="例如：remote-hub" />
          </div>
          <div class="form-group">
            <label for="mcp-remote-url">服务地址</label>
            <input id="mcp-remote-url" v-model.trim="quickForm.remoteUrl" type="url" placeholder="https://mcp.example.com/mcp" />
          </div>
          <div class="form-group">
            <label for="mcp-remote-token">访问令牌（可选）</label>
            <input id="mcp-remote-token" v-model.trim="quickForm.bearerToken" type="password"
              :placeholder="quickForm.hasBearerToken && !removeBearerToken ? '已设置，留空保留原令牌' : '服务要求 Bearer Token 时填写'" />
            <label v-if="quickForm.hasBearerToken && !quickForm.bearerToken" class="mcp-remove-token">
              <input v-model="removeBearerToken" type="checkbox" /> 移除原令牌
            </label>
          </div>
          <details class="form-group" :open="remoteHeaderRows.length > 0">
            <summary>自定义请求头（可选）</summary>
            <p class="modal-hint">按服务文档逐项填写名称和值，例如 X-API-Key。Authorization 只需填在一处。</p>
            <div v-for="(row, index) in remoteHeaderRows" :key="row.id" class="mcp-header-row">
              <input v-model.trim="row.name" :readonly="Boolean(row.savedName)" :aria-label="`请求头 ${index + 1} 名称`" placeholder="X-API-Key" />
              <input v-model="row.value" type="password" autocomplete="off" :aria-label="`请求头 ${index + 1} 的值`"
                :placeholder="row.savedName ? '已设置，留空保留' : '请求头的值'" />
              <button class="text-btn" type="button" @click="removeRemoteHeader(index)">移除</button>
            </div>
            <button class="text-btn" type="button" @click="addRemoteHeader()">＋ 添加请求头</button>
          </details>
          <details v-if="editingPluginName" class="form-group">
            <summary>能力说明</summary>
            <textarea v-model="form.capabilityCard" rows="4" placeholder="说明这个 MCP 适合做什么"></textarea>
          </details>
          <p v-if="mcpDraftFeedback" role="status" :class="{ 'refresh-error': mcpDraftFeedback.error }">{{ mcpDraftFeedback.text }}</p>
          <div class="form-actions">
            <button class="cancel-btn" type="button" :disabled="Boolean(mcpDraftBusy)" @click="closeMcpModal">取消</button>
            <button class="cancel-btn" type="button" :disabled="!remoteDraftReady || Boolean(mcpDraftBusy)" @click="testMcpDraft(true)">{{ mcpDraftBusy === 'test' ? '测试中…' : '测试连接' }}</button>
            <button class="save-btn" type="button" :disabled="!remoteDraftReady || Boolean(mcpDraftBusy)" @click="saveRemoteMcp">{{ mcpDraftBusy === 'save' ? '保存中…' : '保存配置' }}</button>
          </div>
        </div>

        <!-- 引用安装 Tab：粘贴包名/GitHub地址/本地目录 -->
        <div v-else-if="mcpTab === 'ref'">
          <p class="modal-hint">粘贴 <strong>包名</strong>（如 <code>excel-mcp-server</code>）、<strong>GitHub/Gitee 仓库地址</strong>、<strong>本地目录路径</strong>或 <strong>.mcpb 打包文件</strong>，自动解析运行方式并握手验证，装不上不落库。</p>
          <div class="form-group">
            <label>插件引用（必填）</label>
            <input v-model.trim="refForm.reference" placeholder="@scope/mcp-xxx 或 https://github.com/org/repo 或 /path/to/dir 或 ./xxx.mcpb" />
          </div>
          <div v-if="refResult" class="form-group" :class="{ 'ref-result-ok': refResult.ok, 'ref-result-fail': !refResult.ok }">
            <p v-if="refResult.ok">✅ 已安装「{{ refResult.name }}」（{{ refResult.toolCount }} 个工具，形态: {{ refResult.kind }}）<br><code class="cmd-snippet">{{ refResult.command }} {{ refResult.args.join(' ') }}</code></p>
            <p v-else>❌ {{ refResult.error }}</p>
          </div>
          <!-- 装完服务声明了必填 env → 就地收密钥，写库复用 save_mcp_plugin upsert -->
          <div v-if="refResult?.ok && refResult.requiredEnv?.length" class="form-group ref-env-box">
            <label>该服务声明了必填配置（密钥不落日志）：</label>
            <div v-for="key in refResult.requiredEnv" :key="key" class="ref-env-row">
              <span class="ref-env-key">{{ key }}</span>
              <input v-model="refSecrets[key]" type="password" :placeholder="'填入 ' + key" autocomplete="off" />
            </div>
            <button class="save-btn" type="button" :disabled="refSecretsSaving" @click="saveRefSecrets">
              {{ refSecretsSaving ? '保存中…' : '保存配置' }}
            </button>
            <p v-if="refSecretsSaved" class="ref-env-saved">✅ 配置已写入，将在下一次会话同步时生效</p>
          </div>
          <div class="form-actions">
            <button class="cancel-btn" @click="showAddModal = false">取消</button>
            <button class="save-btn" :disabled="!refForm.reference.trim() || refInstalling" @click="handleRefInstall">
              {{ refInstalling ? '⏳ 解析并握手中…（首次拉包可能数十秒）' : '🔗 解析并安装' }}
            </button>
          </div>
        </div>

        <!-- 本地 stdio 命令行 Tab -->
        <div v-else-if="mcpTab === 'custom'">
          <p class="modal-hint">填写本地启动命令和运行参数。测试连接会启动该命令并读取工具列表。</p>
          <div class="form-group">
            <label>插件名称</label>
            <input v-model.trim="form.name" :disabled="Boolean(editingPluginName)" placeholder="例如: excel, filesystem" />
          </div>
          <div class="form-group">
            <label>启动命令</label>
            <input v-model.trim="form.command" placeholder="npx, uvx, /usr/local/bin/go-mcp, python3" />
          </div>
          <div class="form-group">
            <label>运行参数（每行一个）</label>
            <textarea v-model="form.argsText" placeholder="excel-mcp-server&#10;stdio" rows="3"></textarea>
          </div>
          <div class="form-group">
            <label>环境变量（可选，每行 KEY=VALUE）</label>
            <textarea v-model="form.envText" placeholder="API_KEY=sk-xxx&#10;BASE_URL=https://..." rows="2"></textarea>
          </div>
          <details class="form-group capability-card-field">
            <summary>能力说明（可选）</summary>
            <div class="label-with-action">
              <label>AI 提炼模型</label>
              <div class="ai-gen-toolbar">
                <ModelSelectDropdown v-model="form.selectedModelId" :models="allModels" size="sm" placeholder="默认模型" clear-option-label="默认模型" :auto-fetch="false" class="compact-model-select" />
                <button type="button" class="ai-gen-btn" :disabled="Boolean(mcpDraftBusy) || generatingMcpCard || !form.name.trim() || !form.command.trim()" @click="generateMcpCard">
                  {{ generatingMcpCard ? '正在生成…' : '🤖 AI 提炼能力卡' }}
                </button>
              </div>
            </div>
            <textarea v-model.trim="form.capabilityCard" placeholder="点击右上角「AI 提炼能力卡」自动生成，或直接手动输入简明核心定位与适用场景..." rows="3"></textarea>
          </details>
          <p v-if="mcpDraftFeedback" role="status" :class="{ 'refresh-error': mcpDraftFeedback.error }">{{ mcpDraftFeedback.text }}</p>
          <div class="form-actions">
            <button class="cancel-btn" type="button" :disabled="Boolean(mcpDraftBusy)" @click="closeMcpModal">取消</button>
            <button class="cancel-btn" type="button" :disabled="!form.name || !form.command || Boolean(mcpDraftBusy) || generatingMcpCard" @click="testMcpDraft(false)">{{ mcpDraftBusy === 'test' ? '测试中…' : '测试连接' }}</button>
            <button class="save-btn" type="button" @click="savePlugin" :disabled="!form.name || !form.command || generatingMcpCard || Boolean(mcpDraftBusy)">
              保存配置
            </button>
          </div>
        </div>

        <!-- 批量导入 Tab -->
        <div v-else class="batch-panel">
          <p class="modal-hint">支持粘贴 <strong>Cursor / Claude Desktop 标准 JSON</strong>（含 <code>mcpServers</code> 对象）或多行 <code>https://... [Token]</code> 格式清单。</p>
          <div class="form-group">
            <div class="label-with-action">
              <label>提炼能力卡所用大模型</label>
              <ModelSelectDropdown v-model="batchMcpModelId" :models="allModels" size="sm" placeholder="自动提炼（无模型仅导入）" clear-option-label="自动提炼（无模型仅导入）" :auto-fetch="false" class="compact-model-select" />
            </div>
            <textarea v-model="batchMcpText" rows="9" placeholder='示例 1 (Cursor / Claude JSON 格式)：&#10;{&#10;  "mcpServers": {&#10;    "excel": { "command": "uvx", "args": ["excel-mcp-server", "stdio"] }&#10;  }&#10;}&#10;&#10;示例 2 (多行 HTTP URL 格式)：&#10;https://mcp.example.com/mcp sk-my-token-123 my-custom-mcp'></textarea>
          </div>
          <div v-if="batchMcpResults.length" class="batch-results-list">
            <h4>导入结果 ({{ batchMcpResults.filter(r => r.success).length }}/{{ batchMcpResults.length }} 成功):</h4>
            <div v-for="(r, idx) in batchMcpResults" :key="idx" class="batch-result-item" :class="{ success: r.success, fail: !r.success }">
              <div class="result-head">
                <strong>{{ r.name }} ({{ r.tool_count }} 个工具)</strong>
                <span class="status-badge">{{ r.success ? '✅ 成功' : '❌ 失败' }}</span>
              </div>
              <p v-if="r.capability_card" class="result-card">💡 {{ r.capability_card }}</p>
              <p v-if="r.error" class="result-err">{{ r.error }}</p>
            </div>
          </div>
          <div class="form-actions">
            <button class="cancel-btn" @click="showAddModal = false">关闭</button>
            <button class="save-btn" :disabled="batchMcpLoading || !batchMcpText.trim()" @click="handleBatchImportMcp">
              {{ batchMcpLoading ? '⏳ 批量连接提炼中…' : '🚀 开始批量导入' }}
            </button>
          </div>
        </div>
      </div>
    </div>
  </div>
</template>

<script setup>
import { computed, ref, onMounted, watch } from 'vue';
import { useRouter, useRoute } from 'vue-router';
import { invoke } from '@tauri-apps/api/core';
import ModelSelectDropdown from '../components/common/ModelSelectDropdown.vue';

const emit = defineEmits(['back']);
const router = useRouter();
const route = useRoute();

const goBack = () => {
  emit('back');
  if (route.path === '/plugins') {
    router.push('/agent');
  }
};

const plugins = ref([]);
const customInstructions = ref([]);
const allModels = ref([]);
const runtimeStatus = ref(null);
const runtimeLoading = ref(false);
const installingRuntime = ref('');
const runtimeNotice = ref('');
const runtimeError = ref('');

const runtimeSourceLabel = (source) => {
  if (source === 'managed') return '内置';
  if (source === 'system') return '系统';
  return '未就绪';
};

const refreshRuntimeStatus = async () => {
  runtimeLoading.value = true;
  try {
    runtimeStatus.value = await invoke('get_mcp_runtime_status');
  } catch (err) {
    console.warn('检测运行环境失败:', err);
  } finally {
    runtimeLoading.value = false;
  }
};

const preinstallRuntime = async (kind) => {
  if (installingRuntime.value) return;
  installingRuntime.value = kind;
  runtimeNotice.value = '';
  runtimeError.value = '';
  try {
    const cmd = kind === 'uv' ? 'ensure_uv_runtime' : 'ensure_node_runtime';
    const path = await invoke(cmd);
    runtimeNotice.value = `${kind === 'uv' ? 'uv (Python)' : 'Node.js (npx)'} 已就绪：${path}`;
    await refreshRuntimeStatus();
  } catch (err) {
    runtimeError.value = String(err);
  } finally {
    installingRuntime.value = '';
  }
};

// MCP Modal
const showAddModal = ref(false);
const mcpTab = ref('quick'); // 'quick' | 'ref' | 'custom' | 'batch'
const editingPluginName = ref('');
const mcpDraftBusy = ref('');
const mcpDraftFeedback = ref(null);
const editingPluginEnabled = ref(true);
const generatingMcpCard = ref(false);
const refInstalling = ref(false);
const refForm = ref({ reference: '' });
const refResult = ref(null);
const refSecrets = ref({});
const refSecretsSaving = ref(false);
const refSecretsSaved = ref(false);
const catalogMap = ref({});
const refreshError = ref({});
const refreshingName = ref('');
const reviewToolPlugin = ref('');
const reviewToolChoices = ref([]);
const reviewToolSelection = ref([]);
const reviewToolsLoading = ref(false);
const reviewToolsSaving = ref(false);
const reviewToolsReady = ref(false);
const reviewToolsError = ref('');
let reviewToolsRequest = 0;

const openReviewTools = async (name) => {
  const request = ++reviewToolsRequest;
  reviewToolPlugin.value = name;
  reviewToolChoices.value = [];
  reviewToolSelection.value = [];
  reviewToolsError.value = '';
  reviewToolsLoading.value = true;
  reviewToolsReady.value = false;
  try {
    const [selection, catalog] = await Promise.all([
      invoke('get_mcp_review_tools', { name }),
      invoke('get_mcp_tool_catalog', { name }),
    ]);
    if (request !== reviewToolsRequest) return;
    reviewToolSelection.value = selection;
    reviewToolChoices.value = [...new Set([...selection, ...(catalog[0]?.tools ?? []).map(tool => tool.name)])].sort();
    reviewToolsReady.value = true;
  } catch (error) {
    if (request === reviewToolsRequest) reviewToolsError.value = String(error);
  } finally {
    if (request === reviewToolsRequest) reviewToolsLoading.value = false;
  }
};

const closeReviewTools = () => {
  if (reviewToolsSaving.value) return;
  reviewToolsRequest++;
  reviewToolPlugin.value = '';
};

const saveReviewTools = async () => {
  reviewToolsSaving.value = true;
  reviewToolsError.value = '';
  try {
    await invoke('set_mcp_review_tools', {
      name: reviewToolPlugin.value,
      tools: reviewToolSelection.value,
    });
    reviewToolPlugin.value = '';
  } catch (error) {
    reviewToolsError.value = String(error);
  } finally {
    reviewToolsSaving.value = false;
  }
};

const quickForm = ref({
  name: '',
  remoteUrl: '',
  bearerToken: '',
  hasBearerToken: false,
});
const remoteHeaderRows = ref([]);
const removedRemoteHeaders = ref([]);
const removeBearerToken = ref(false);
let nextHeaderRowId = 0;
const addRemoteHeader = (savedName = '') => {
  remoteHeaderRows.value.push({ id: nextHeaderRowId++, name: savedName, value: '', savedName });
};
const removeRemoteHeader = (index) => {
  const [row] = remoteHeaderRows.value.splice(index, 1);
  if (row.savedName) removedRemoteHeaders.value.push(row.savedName);
};
const resetRemoteHeaders = (savedNames = []) => {
  remoteHeaderRows.value = [];
  removedRemoteHeaders.value = [];
  removeBearerToken.value = false;
  savedNames.forEach(addRemoteHeader);
};

const form = ref({
  name: '',
  command: '',
  argsText: '',
  envText: '',
  capabilityCard: '',
  selectedModelId: '',
});

// MCP Batch
const batchMcpText = ref('');
const batchMcpModelId = ref('');
const batchMcpLoading = ref(false);
const batchMcpResults = ref([]);

// Skill Modal
const showInstructionModal = ref(false);
const skillTab = ref('single'); // 'single' | 'batch'
const editingInstructionId = ref('');
const generatingSkillCard = ref(false);

const instructionForm = ref({
  kind: 'prompt',
  name: '',
  description: '',
  content: '',
  enabled: true,
  selectedModelId: '',
});

// Skill Batch
const batchSkillText = ref('');
const batchSkillModelId = ref('');
const batchSkillError = ref('');
const batchSkillLoading = ref(false);
const batchSkillResults = ref([]);

// 页面级 Tab：installed（已接入）/ market（市场）/ skills（Skill 库）
const activeTab = ref('installed');

// MCP 市场
const marketQuery = ref('');
const marketResults = ref([]);
const marketSearching = ref(false);
const marketSearched = ref(false);
const marketError = ref('');
const installing = ref('');
const installTarget = ref(null);
const installSecrets = ref({});
const detailTarget = ref(null);
const marketNotice = ref('');

// 已安装名集合：registry 全名截最后一段即本地名（与后端入库逻辑一致）
const installedLeaf = (name) => (name || '').split('/').pop();
const isInstalled = (name) =>
  plugins.value.some((p) => p.name === installedLeaf(name));

// 办公精选：本地内置清单——包名即安装依据，不依赖 Registry 查询
const featuredMcps = [
  {
    name: 'excel-mcp-server', icon: '📊', title: 'Excel 读写',
    desc: '读写工作簿、公式、图表、透视表与数据校验——无需安装 Office。',
    install_kind: 'uvx', package: 'excel-mcp-server', runtime_args: ['stdio'],
    remote_url: null, required_secrets: [],
  },
  {
    name: 'office-powerpoint-mcp-server', icon: '📽️', title: 'PowerPoint 生成',
    desc: '创建 PPT、加页、写标题/正文/图片，支持模板复用。',
    install_kind: 'uvx', package: 'office-powerpoint-mcp-server', runtime_args: [],
    remote_url: null, required_secrets: [],
  },
  {
    name: 'mcp-server-fetch', icon: '🌐', title: '网页抓取',
    desc: '官方 fetch 服务：抓取网页并提取可读正文喂给模型。',
    install_kind: 'uvx', package: 'mcp-server-fetch', runtime_args: [],
    remote_url: null, required_secrets: [],
  },
  {
    name: 'server-filesystem', icon: '📁', title: '文件系统',
    desc: '官方 filesystem 服务：读写指定目录下的文件（需 Node.js）。',
    install_kind: 'npx', package: '@modelcontextprotocol/server-filesystem', runtime_args: [],
    remote_url: null, required_secrets: [],
  },
];

const searchRegistry = async () => {
  if (!marketQuery.value.trim()) return;
  marketSearching.value = true;
  marketError.value = '';
  try {
    marketResults.value = await invoke('search_mcp_registry', { query: marketQuery.value.trim() });
    marketSearched.value = true;
  } catch (err) {
    marketError.value = String(err);
    marketResults.value = [];
    marketSearched.value = true;
  } finally {
    marketSearching.value = false;
  }
};

// 凭据详情查询：详情/安装弹窗共用——展示官方填法说明（如"Bearer <API_KEY>"）
const findSecret = (entry, name) =>
  (entry?.secrets || []).find((s) => s.name === name);
const secretDesc = (entry, name) => findSecret(entry, name)?.description || '';
const secretLocation = (entry, name) => {
  const loc = findSecret(entry, name)?.location;
  return loc === 'header' ? 'HTTP 头' : loc === 'env' ? '环境变量' : '';
};

// 有必填凭据 → 弹窗收集；否则直接装
const openInstallModal = (entry) => {
  if (entry.required_secrets?.length) {
    installSecrets.value = {};
    entry.required_secrets.forEach((s) => { installSecrets.value[s] = ''; });
    installTarget.value = entry;
  } else {
    installEntry(entry, {});
  }
};

const installEntry = async (entry, secrets) => {
  installing.value = entry.name;
  marketNotice.value = '';
  marketError.value = '';
  try {
    const res = await invoke('install_mcp_registry_entry', {
      name: entry.name,
      installKind: entry.install_kind,
      package: entry.package || null,
      runtimeArgs: entry.runtime_args || [],
      remoteUrl: entry.remote_url || null,
      bearerToken: null,
      envValues: entry.install_kind === 'http' ? {} : (secrets || {}),
      headerValues: entry.install_kind === 'http' ? (secrets || {}) : null,
    });
    installTarget.value = null;
    await loadPlugins();
    void refreshRuntimeStatus();
    // 留在市场页：卡片变"已安装"，顶部提示工具数——不抢跳页
    marketNotice.value = `✅ ${installedLeaf(entry.name)} 已安装并就绪（${res.tool_count} 个工具）——可在「已接入」页查看`;
  } catch (err) {
    marketError.value = '安装失败: ' + err;
  } finally {
    installing.value = '';
  }
};

const loadAllModels = async () => {
  try {
    allModels.value = await invoke('get_all_models_with_platform');
  } catch (err) {
    console.error('加载模型列表失败:', err);
  }
};

const loadPlugins = async () => {
  try {
    plugins.value = await invoke('get_mcp_plugins');
    // 目录状态合入（工具数/是否握手缓存过——不 spawn，零成本）
    const catalogs = await invoke('get_mcp_tool_catalog', { name: null });
    const map = {};
    for (const c of catalogs || []) map[c.name] = c;
    catalogMap.value = map;
  } catch (err) {
    console.error('加载插件失败:', err);
  }
};

const catalogOf = (name) => catalogMap.value[name] || null;
const refreshConnection = async (name) => {
  refreshingName.value = name;
  refreshError.value = { ...refreshError.value, [name]: '' };
  try {
    const updated = await invoke('refresh_mcp_plugin_connection', { name });
    catalogMap.value = { ...catalogMap.value, [name]: updated };
    await loadPlugins();
    void refreshRuntimeStatus();
  } catch (err) {
    refreshError.value = { ...refreshError.value, [name]: String(err) };
    await loadPlugins();
  } finally {
    refreshingName.value = '';
  }
};

const loadCustomInstructions = async () => {
  try {
    customInstructions.value = await invoke('get_agent_custom_instructions');
  } catch (err) {
    console.error('加载自定义提示词与 Skill 失败:', err);
  }
};

onMounted(() => {
  loadPlugins();
  loadCustomInstructions();
  loadAllModels();
  void refreshRuntimeStatus();
});

const openAddModal = () => {
  resetRemoteHeaders();
  editingPluginName.value = '';
  editingPluginEnabled.value = true;
  mcpDraftFeedback.value = null;
  mcpTab.value = 'quick';
  quickForm.value = {
    name: '',
    remoteUrl: '',
    bearerToken: '',
    hasBearerToken: false,
  };
  form.value = {
    name: '',
    command: '',
    argsText: '',
    envText: '',
    capabilityCard: '',
    selectedModelId: allModels.value[0]?.id || '',
  };
  batchMcpText.value = '';
  batchMcpResults.value = [];
  batchMcpModelId.value = allModels.value[0]?.id || '';
  showAddModal.value = true;
};

const openEditPlugin = (p) => {
  resetRemoteHeaders(p.header_names || []);
  editingPluginName.value = p.name;
  editingPluginEnabled.value = p.enabled;
  mcpDraftFeedback.value = null;
  mcpTab.value = p.url ? 'quick' : 'custom';
  quickForm.value = { name: p.name, remoteUrl: p.url || '', bearerToken: '', hasBearerToken: p.has_bearer_token };
  const envLines = Object.entries(p.env || {})
    .map(([k, v]) => `${k}=${v}`)
    .join('\n');
  form.value = {
    name: p.name,
    command: p.command,
    argsText: (p.args || []).join('\n'),
    envText: envLines,
    capabilityCard: p.capability_card || '',
    selectedModelId: allModels.value[0]?.id || '',
  };
  showAddModal.value = true;
};

const remoteDraftReady = computed(() => Boolean(quickForm.value.name && quickForm.value.remoteUrl));
watch([mcpTab, quickForm, form, remoteHeaderRows, removedRemoteHeaders, removeBearerToken], () => {
  mcpDraftFeedback.value = null;
}, { deep: true });
const closeMcpModal = () => {
  if (!mcpDraftBusy.value) showAddModal.value = false;
};

const mcpDraft = (remote) => remote ? {
  name: quickForm.value.name,
  remoteUrl: quickForm.value.remoteUrl,
  bearerToken: quickForm.value.bearerToken || null,
  customHeaders: remoteHeaderRows.value
    .filter(row => row.savedName ? row.value !== '' : row.name || row.value)
    .map(row => [row.name, row.value]),
  removedHeaders: [
    ...removedRemoteHeaders.value,
    ...(removeBearerToken.value && !quickForm.value.bearerToken ? ['Authorization'] : []),
  ],
  capabilityCard: form.value.capabilityCard,
} : {
  name: form.value.name,
  command: form.value.command,
  args: form.value.argsText.split('\n').map(line => line.trim()).filter(Boolean),
  env: Object.fromEntries(form.value.envText.split('\n').flatMap(line => {
    const separator = line.indexOf('=');
    return separator > 0 ? [[line.slice(0, separator).trim(), line.slice(separator + 1).trim()]] : [];
  })),
};

const testMcpDraft = async (remote) => {
  const draft = mcpDraft(remote);
  mcpDraftBusy.value = 'test';
  mcpDraftFeedback.value = null;
  try {
    const count = await invoke('configure_mcp_draft', { ...draft, save: false, editing: Boolean(editingPluginName.value) });
    if (JSON.stringify(draft) === JSON.stringify(mcpDraft(remote))) {
      mcpDraftFeedback.value = { text: `连接成功，发现 ${count} 个工具。这次测试未保存配置。` };
    }
    if (!remote) void refreshRuntimeStatus();
  } catch (error) {
    mcpDraftFeedback.value = { error: true, text: String(error) };
  } finally {
    mcpDraftBusy.value = '';
  }
};

const saveRemoteMcp = async () => {
  mcpDraftBusy.value = 'save';
  mcpDraftFeedback.value = null;
  try {
    await invoke('configure_mcp_draft', { ...mcpDraft(true), save: true, editing: Boolean(editingPluginName.value) });
    showAddModal.value = false;
    await loadPlugins();
  } catch (error) {
    mcpDraftFeedback.value = { error: true, text: String(error) };
  } finally {
    mcpDraftBusy.value = '';
  }
};

const handleRefInstall = async () => {
  const reference = refForm.value.reference.trim();
  if (!reference) return;
  refInstalling.value = true;
  refResult.value = null;
  try {
    const res = await invoke('install_mcp_from_ref', { reference });
    refResult.value = {
      ok: true,
      name: res.plugin_name,
      command: res.command,
      args: res.args,
      toolCount: res.tool_count,
      kind: res.resolved_kind,
      requiredEnv: res.required_env || [],
    };
    refSecretsSaved.value = false;
    refSecrets.value = {};
    (res.required_env || []).forEach((k) => { refSecrets.value[k] = ''; });
    await loadPlugins();
    void refreshRuntimeStatus();
  } catch (err) {
    refResult.value = { ok: false, error: String(err) };
  } finally {
    refInstalling.value = false;
  }
};

// 装完后补写必填 env：复用 save_mcp_plugin upsert（command/args 原样回写，只增 env）。
const saveRefSecrets = async () => {
  if (!refResult.value?.ok) return;
  refSecretsSaving.value = true;
  try {
    await invoke('save_mcp_plugin', {
      name: refResult.value.name,
      command: refResult.value.command,
      args: refResult.value.args,
      env: refSecrets.value,
      capabilityCard: null,
      enabled: true,
    });
    refSecretsSaved.value = true;
    await loadPlugins();
  } catch (err) {
    alert('保存配置失败: ' + err);
  } finally {
    refSecretsSaving.value = false;
  }
};

const handleBatchImportMcp = async () => {
  if (!batchMcpText.value.trim()) {
    alert('请先输入要导入的 JSON 或清单文本');
    return;
  }
  batchMcpLoading.value = true;
  batchMcpResults.value = [];
  try {
    const results = await invoke('batch_import_mcp_plugins', {
      importPayload: batchMcpText.value.trim(),
      modelId: batchMcpModelId.value || null,
    });
    batchMcpResults.value = results;
    await loadPlugins();
    void refreshRuntimeStatus();
  } catch (err) {
    alert('批量导入失败: ' + err);
  } finally {
    batchMcpLoading.value = false;
  }
};

const generateMcpCard = async () => {
  if (!form.value.name.trim() || !form.value.command.trim()) {
    alert('请先填写插件名称与启动命令');
    return;
  }
  generatingMcpCard.value = true;
  try {
    const args = form.value.argsText.split('\n').map(a => a.trim()).filter(Boolean);
    const env = {};
    form.value.envText.split('\n').forEach(line => {
      const idx = line.indexOf('=');
      if (idx > 0) env[line.substring(0, idx).trim()] = line.substring(idx + 1).trim();
    });
    const card = await invoke('generate_mcp_capability_card', {
      modelId: form.value.selectedModelId || null,
      name: form.value.name,
      command: form.value.command,
      args: args.length ? args : null,
      env: Object.keys(env).length ? env : null,
    });
    form.value.capabilityCard = card;
  } catch (err) {
    alert('提炼能力卡失败: ' + err);
  } finally {
    generatingMcpCard.value = false;
  }
};

const savePlugin = async () => {
  if (!editingPluginName.value && plugins.value.some(plugin => plugin.name === form.value.name)) {
    mcpDraftFeedback.value = { error: true, text: '该名称已存在，请从列表打开原配置编辑。' };
    return;
  }
  mcpDraftBusy.value = 'save';
  mcpDraftFeedback.value = null;
  try {
    await invoke('save_mcp_plugin', {
      ...mcpDraft(false),
      capabilityCard: form.value.capabilityCard || null,
      enabled: editingPluginEnabled.value,
    });
    showAddModal.value = false;
    await loadPlugins();
  } catch (error) {
    mcpDraftFeedback.value = { error: true, text: String(error) };
  } finally {
    mcpDraftBusy.value = '';
  }
};

const openInstructionModal = (item = null) => {
  editingInstructionId.value = item?.id || '';
  skillTab.value = 'single';
  batchSkillText.value = '';
  batchSkillResults.value = [];
  batchSkillModelId.value = '';
  batchSkillError.value = '';
  instructionForm.value = item
    ? {
        kind: item.kind,
        name: item.name,
        description: item.description || '',
        content: item.content,
        enabled: item.enabled,
        selectedModelId: allModels.value[0]?.id || '',
      }
    : {
        kind: 'skill',
        name: '',
        description: '',
        content: '',
        enabled: true,
        selectedModelId: allModels.value[0]?.id || '',
      };
  showInstructionModal.value = true;
};

const closeInstructionModal = () => {
  showInstructionModal.value = false;
  editingInstructionId.value = '';
};

const generateSkillCard = async () => {
  if (!instructionForm.value.name.trim() || !instructionForm.value.content.trim()) {
    alert('请先填写 Skill 名称与完整内容');
    return;
  }
  generatingSkillCard.value = true;
  try {
    const card = await invoke('generate_skill_capability_card', {
      modelId: instructionForm.value.selectedModelId || null,
      name: instructionForm.value.name,
      content: instructionForm.value.content,
    });
    instructionForm.value.description = card;
  } catch (err) {
    alert('提炼技能卡失败: ' + err);
  } finally {
    generatingSkillCard.value = false;
  }
};

const saveCustomInstruction = async () => {
  try {
    await invoke('save_agent_custom_instruction', {
      id: editingInstructionId.value || null,
      kind: instructionForm.value.kind,
      name: instructionForm.value.name,
      description: instructionForm.value.description || null,
      content: instructionForm.value.content,
      enabled: instructionForm.value.enabled,
    });
    closeInstructionModal();
    await loadCustomInstructions();
  } catch (err) {
    alert('保存自定义内容失败: ' + err);
  }
};

const handleBatchImportSkills = async () => {
  const text = batchSkillText.value.trim();
  if (!text) {
    alert('请先输入要批量导入的 Skill 内容');
    return;
  }
  batchSkillLoading.value = true;
  batchSkillError.value = '';
  batchSkillResults.value = [];

  try {
    const results = await invoke('batch_import_skills', {
      importPayload: text,
      modelId: batchSkillModelId.value || null,
    });
    batchSkillResults.value = results;
    await loadCustomInstructions();
  } catch (err) {
    batchSkillError.value = String(err);
  } finally {
    batchSkillLoading.value = false;
  }
};

const toggleCustomInstruction = async (item, enabled) => {
  try {
    await invoke('toggle_agent_custom_instruction', { id: item.id, enabled });
    await loadCustomInstructions();
  } catch (err) {
    alert('更新自定义内容失败: ' + err);
  }
};

const confirmDeleteCustomInstruction = async (item) => {
  if (!confirm(`确定要删除「${item.name}」吗？`)) return;
  try {
    await invoke('delete_agent_custom_instruction', { id: item.id });
    await loadCustomInstructions();
  } catch (err) {
    alert('删除自定义内容失败: ' + err);
  }
};

const instructionKindLabel = (kind) => {
  if (kind === 'system_skill') return 'BUILTIN SKILL';
  if (kind === 'skill') return 'CUSTOM SKILL';
  return 'CUSTOM PROMPT';
};

const instructionKindClass = (kind) => {
  if (kind === 'system_skill') return 'system-skill';
  if (kind === 'skill') return 'custom-skill';
  return 'custom-prompt';
};

const instructionPreview = (content) => content.length > 220 ? `${content.slice(0, 220)}…` : content;

const togglePlugin = async (name, enabled) => {
  try {
    await invoke('toggle_mcp_plugin', { name, enabled });
    await loadPlugins();
  } catch (err) {
    alert('切换失败: ' + err);
  }
};

const confirmDelete = async (name) => {
  if (confirm(`确定要删除插件「${name}」吗？`)) {
    try {
      await invoke('delete_mcp_plugin', { name });
      await loadPlugins();
    } catch (err) {
      alert('删除失败: ' + err);
    }
  }
};

const formatDate = (dateStr) => {
  if (!dateStr) return '';
  const date = new Date(dateStr);
  if (isNaN(date.getTime())) return dateStr;
  return date.toLocaleDateString('zh-CN', {
    month: 'short',
    day: 'numeric',
    hour: '2-digit',
    minute: '2-digit',
  });
};
</script>

<style scoped>
.plugin-container {
  padding: 24px;
  max-width: 1080px;
  margin: 0 auto;
  height: 100%;
  width: 100%;
  overflow-y: auto;
  box-sizing: border-box;
}

.header {
  display: flex;
  justify-content: space-between;
  align-items: center;
  margin-bottom: 24px;
}

.header-left {
  display: flex;
  align-items: center;
  gap: 14px;
}

.back-btn {
  display: inline-flex;
  align-items: center;
  gap: 6px;
  background: rgba(var(--theme-foreground-rgb), 0.06);
  border: 1px solid rgba(var(--theme-foreground-rgb), 0.12);
  color: var(--theme-text-primary, #e4e4e7);
  padding: 6px 12px;
  border-radius: 6px;
  font-size: 12.5px;
  font-weight: 500;
  cursor: pointer;
  transition: all 0.2s cubic-bezier(0.16, 1, 0.3, 1);
  white-space: nowrap;
}

.back-btn:hover {
  background: rgba(var(--theme-foreground-rgb), 0.14);
  border-color: rgba(var(--theme-foreground-rgb), 0.25);
  color: var(--theme-text-primary, #ffffff);
  transform: translateX(-2px);
}

h1 {
  font-size: 20px;
  font-weight: 700;
  color: var(--theme-text-primary, #f4f4f5);
  margin: 0 0 4px 0;
  letter-spacing: -0.02em;
}

.subtitle {
  color: var(--theme-text-secondary, #8e8e93);
  font-size: 12.5px;
  margin: 0;
}

.add-btn {
  background: var(--theme-inverse-bg, #f4f4f5);
  color: var(--theme-on-inverse, #18181b);
  border: none;
  padding: 6px 14px;
  border-radius: 6px;
  font-weight: 600;
  cursor: pointer;
  transition: all 0.15s;
  display: flex;
  align-items: center;
  gap: 6px;
  font-size: 12.5px;
}

.add-btn:hover {
  background: var(--theme-inverse-bg, #ffffff);
  transform: translateY(-1px);
  box-shadow: 0 2px 8px rgba(0, 0, 0, 0.2);
}

.runtime-env-bar {
  margin-bottom: 16px;
  padding: 10px 14px;
  border: 1px solid rgba(var(--theme-foreground-rgb), 0.08);
  border-radius: 10px;
  background: var(--theme-bg-panel, #18181b);
}
.runtime-env-main {
  display: flex;
  align-items: center;
  gap: 10px;
  flex-wrap: wrap;
}
.runtime-env-label {
  font-size: 11.5px;
  font-weight: 600;
  color: var(--theme-text-secondary, #a1a1aa);
  white-space: nowrap;
}
.runtime-chips {
  display: flex;
  align-items: center;
  gap: 8px;
  flex-wrap: wrap;
  flex: 1;
  min-width: 0;
}
.runtime-chip {
  display: inline-flex;
  align-items: center;
  gap: 6px;
  padding: 4px 10px;
  border-radius: 999px;
  border: 1px solid rgba(var(--theme-foreground-rgb), 0.1);
  background: rgba(var(--theme-foreground-rgb), 0.03);
  font-size: 11.5px;
  color: var(--theme-text-secondary, #a1a1aa);
}
.runtime-chip.ready {
  border-color: rgba(52, 211, 153, 0.25);
  background: rgba(52, 211, 153, 0.07);
}
.runtime-dot {
  width: 6px;
  height: 6px;
  border-radius: 50%;
  background: var(--theme-status-warning, #fbbf24);
  flex-shrink: 0;
}
.runtime-dot.ready {
  background: var(--theme-status-success, #34d399);
}
.runtime-name {
  color: var(--theme-text-primary, #e4e4e7);
  font-weight: 550;
}
.runtime-state {
  font-size: 11px;
  color: var(--theme-status-success, #34d399);
}
.runtime-state.missing {
  color: var(--theme-status-warning, #fbbf24);
}
.runtime-install-btn,
.runtime-refresh-btn {
  border: 1px solid rgba(var(--theme-foreground-rgb), 0.14);
  background: rgba(var(--theme-foreground-rgb), 0.06);
  color: var(--theme-text-primary, #e4e4e7);
  border-radius: 5px;
  padding: 2px 8px;
  font-size: 11px;
  font-weight: 550;
  cursor: pointer;
  white-space: nowrap;
  transition: background-color 0.12s ease, border-color 0.12s ease, opacity 0.12s ease;
}
.runtime-install-btn:hover:not(:disabled),
.runtime-refresh-btn:hover:not(:disabled) {
  background: rgba(var(--theme-foreground-rgb), 0.12);
  border-color: rgba(var(--theme-foreground-rgb), 0.24);
}
.runtime-install-btn:disabled,
.runtime-refresh-btn:disabled {
  opacity: 0.45;
  cursor: not-allowed;
}
.runtime-feedback {
  margin: 7px 0 0;
  font-size: 11.5px;
  line-height: 1.4;
  overflow-wrap: anywhere;
}
.runtime-feedback.is-ok {
  color: var(--theme-status-success, #34d399);
}
.runtime-feedback.is-err {
  color: var(--theme-status-danger, #fca5a5);
}

.capability-summary {
  display: grid;
  grid-template-columns: repeat(2, minmax(0, 1fr));
  gap: 12px;
  margin-bottom: 24px;
}
.capability-card {
  padding: 14px 16px;
  border: 1px solid rgba(var(--theme-foreground-rgb), 0.08);
  border-radius: 10px;
  background: var(--theme-bg-panel, #18181b);
}
.capability-card-heading {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 10px;
}
.capability-card-heading strong { color: var(--accent-light); font-size: 11px; font-weight: 600; }
.capability-kicker { color: var(--theme-text-secondary, #a1a1aa); font-size: 10px; font-weight: 700; letter-spacing: 0.06em; text-transform: uppercase; }
.capability-card p { margin: 6px 0 0; color: var(--theme-text-secondary, #8e8e93); font-size: 12px; line-height: 1.5; }

/* 提示词与 Skill 库 */
.instruction-library {
  margin-bottom: 24px;
  padding: 16px;
  border: 1px solid rgba(var(--theme-foreground-rgb), 0.08);
  border-radius: 10px;
  background: var(--theme-bg-panel, #18181b);
}
.library-heading {
  display: flex;
  justify-content: space-between;
  gap: 16px;
  align-items: flex-start;
  margin-bottom: 14px;
}
.library-kicker, .instruction-kind {
  color: var(--accent-light);
  font-size: 10px;
  font-weight: 700;
  letter-spacing: 0.06em;
  text-transform: uppercase;
}
.instruction-kind.system-skill {
  color: var(--theme-status-info, #38bdf8);
  background: rgba(56, 189, 248, 0.12);
  border: 1px solid rgba(56, 189, 248, 0.28);
  padding: 2px 6px;
  border-radius: 4px;
}
.instruction-kind.custom-skill {
  color: var(--theme-status-accent, #a78bfa);
  background: rgba(167, 139, 250, 0.12);
  border: 1px solid rgba(167, 139, 250, 0.28);
  padding: 2px 6px;
  border-radius: 4px;
}
.instruction-kind.custom-prompt {
  color: var(--theme-status-success, #34d399);
  background: rgba(52, 211, 153, 0.12);
  border: 1px solid rgba(52, 211, 153, 0.28);
  padding: 2px 6px;
  border-radius: 4px;
}
.library-heading h2 {
  margin: 3px 0 4px;
  color: var(--theme-text-primary, #f4f4f5);
  font-size: 15px;
  font-weight: 600;
}
.library-heading p {
  margin: 0;
  color: var(--theme-text-secondary, #8e8e93);
  font-size: 12px;
  line-height: 1.5;
}
.library-add-btn {
  border: 1px solid rgba(var(--theme-foreground-rgb), 0.12);
  border-radius: 6px;
  padding: 6px 12px;
  color: var(--theme-text-primary, #f4f4f5);
  cursor: pointer;
  background: rgba(var(--theme-foreground-rgb), 0.05);
  font-size: 12px;
  font-weight: 500;
  transition: all 0.12s;
  white-space: nowrap;
}
.library-add-btn:hover {
  background: rgba(var(--theme-foreground-rgb), 0.1);
}

.instruction-grid {
  display: grid;
  grid-template-columns: repeat(auto-fill, minmax(280px, 1fr));
  gap: 10px;
}
.instruction-card {
  display: flex;
  flex-direction: column;
  padding: 12px 14px;
  border: 1px solid rgba(var(--theme-foreground-rgb), 0.07);
  border-radius: 8px;
  background: var(--theme-bg-panel, #1f1f23);
  transition: all 0.15s;
}
.instruction-card:hover {
  border-color: rgba(var(--theme-foreground-rgb), 0.14);
}
.instruction-card.disabled { opacity: 0.45; }
.instruction-card-head { display: flex; justify-content: space-between; gap: 8px; }
.instruction-card h3 { margin: 3px 0 0; color: var(--theme-text-primary, #f4f4f5); font-size: 13.5px; font-weight: 600; }
.instruction-preview {
  display: -webkit-box;
  overflow: hidden;
  margin: 8px 0;
  padding: 8px 10px;
  border-radius: 6px;
  background: var(--theme-bg-base, #141416);
  border: 1px solid rgba(var(--theme-foreground-rgb), 0.05);
  color: var(--theme-text-secondary, #c9cad1);
  font: 11px/1.55 ui-monospace, SFMono-Regular, Menlo, monospace;
  white-space: pre-wrap;
  -webkit-box-orient: vertical;
  -webkit-line-clamp: 4;
}
.instruction-card-footer {
  display: flex;
  justify-content: space-between;
  gap: 8px;
  align-items: center;
  margin-top: auto;
  padding-top: 8px;
  border-top: 1px solid rgba(var(--theme-foreground-rgb), 0.06);
  color: var(--theme-text-muted, #71717a);
  font-size: 10.5px;
}
.instruction-actions { display: flex; gap: 4px; }
.text-btn {
  border: 0;
  padding: 3px 8px;
  border-radius: 4px;
  color: var(--accent-light);
  cursor: pointer;
  background: rgba(var(--theme-foreground-rgb), 0.04);
  font-size: 11px;
}
.text-btn:hover { background: rgba(var(--theme-foreground-rgb), 0.1); }
.text-btn.danger { color: var(--red-light); }
.text-btn.danger:hover { background: rgba(255, 71, 87, 0.1); }

.instruction-empty {
  display: grid;
  gap: 4px;
  padding: 20px;
  border: 1px dashed rgba(var(--theme-foreground-rgb), 0.1);
  border-radius: 8px;
  color: var(--theme-text-secondary, #8e8e93);
  font-size: 12px;
  text-align: center;
}
.instruction-empty strong { color: var(--theme-text-primary, #f4f4f5); }

/* 插件卡片网格 */
.plugin-grid {
  display: grid;
  grid-template-columns: repeat(auto-fill, minmax(320px, 1fr));
  gap: 12px;
}
.plugin-card {
  background: var(--theme-bg-panel, #18181b);
  border: 1px solid rgba(var(--theme-foreground-rgb), 0.08);
  border-radius: 10px;
  padding: 14px 16px;
  transition: border-color 0.15s;
}
.plugin-card:hover {
  border-color: rgba(var(--theme-foreground-rgb), 0.16);
}
.plugin-card.disabled { opacity: 0.5; }
.card-header {
  display: flex;
  align-items: center;
  gap: 12px;
  margin-bottom: 12px;
}
.plugin-icon {
  width: 34px;
  height: 34px;
  background: var(--theme-bg-raised, #27272a);
  border-radius: 8px;
  display: flex;
  align-items: center;
  justify-content: center;
  font-size: 14px;
  font-weight: 700;
  color: var(--theme-text-muted, #71717a);
  transition: all 0.15s;
}
.plugin-icon.active {
  background: linear-gradient(135deg, var(--accent), var(--accent-dark));
  color: var(--on-accent);
}
.plugin-info { flex: 1; min-width: 0; }
.plugin-info h3 { margin: 0 0 2px 0; font-size: 13.5px; font-weight: 600; color: var(--theme-text-primary, #f4f4f5); }
.cmd-snippet { font-family: ui-monospace, SFMono-Regular, Menlo, monospace; font-size: 11px; color: var(--theme-text-muted, #71717a); display: block; white-space: nowrap; overflow: hidden; text-overflow: ellipsis; }

/* Toggle Switch */
.toggle-switch { position: relative; width: 36px; height: 20px; flex-shrink: 0; }
.toggle-switch input { opacity: 0; width: 0; height: 0; }
.slider { position: absolute; cursor: pointer; inset: 0; background: var(--theme-bg-raised, #27272a); border: 1px solid rgba(var(--theme-foreground-rgb), 0.1); border-radius: 20px; transition: 0.2s; }
.slider::before { content: ""; position: absolute; height: 14px; width: 14px; left: 2px; bottom: 2px; background: var(--theme-bg-muted, #a1a1aa); border-radius: 50%; transition: 0.2s; }
input:checked + .slider { background: var(--accent); border-color: var(--accent); }
input:checked + .slider::before { background: var(--on-accent); transform: translateX(16px); }

.card-body { margin-bottom: 10px; }
.capability-card-badge {
  background: rgba(var(--highlight-rgb, 108, 99, 255), 0.08);
  border: 1px solid rgba(var(--highlight-rgb, 108, 99, 255), 0.2);
  border-radius: 6px;
  padding: 8px 10px;
  margin-bottom: 8px;
}
.capability-card-badge.empty {
  background: rgba(var(--theme-foreground-rgb), 0.02);
  border-color: rgba(var(--theme-foreground-rgb), 0.06);
}
.card-kicker { color: var(--accent-light); font-size: 10.5px; font-weight: 600; display: block; margin-bottom: 2px; }
.capability-card-badge.empty .card-kicker { color: var(--theme-text-muted, #71717a); }
.card-desc { margin: 0; color: var(--theme-text-primary, #e4e4e7); font-size: 11.5px; line-height: 1.45; }

.arg-list { display: flex; flex-wrap: wrap; gap: 4px; margin-bottom: 6px; }
.arg-tag { font-size: 10.5px; color: var(--theme-text-secondary, #a1a1aa); background: var(--theme-bg-base, #141416); border: 1px solid rgba(var(--theme-foreground-rgb), 0.06); padding: 2px 8px; border-radius: 4px; font-family: ui-monospace, monospace; }
.badge { font-size: 10px; background: rgba(var(--highlight-rgb, 108, 99, 255), 0.12); color: var(--accent-light); padding: 2px 8px; border-radius: 4px; }
.card-footer { display: flex; justify-content: space-between; align-items: center; padding-top: 8px; border-top: 1px solid rgba(var(--theme-foreground-rgb), 0.06); }
.footer-actions { display: flex; gap: 6px; align-items: center; }
.created-at { font-size: 10.5px; color: var(--theme-text-muted, #71717a); }
.delete-btn { display: flex; align-items: center; gap: 4px; background: transparent; border: 1px solid transparent; color: var(--theme-text-muted, #71717a); cursor: pointer; padding: 3px 8px; border-radius: 4px; font-size: 11px; transition: all 0.15s; }
.delete-btn:hover { color: var(--red-light); background: rgba(255, 71, 87, 0.1); }

/* Modal */
.modal-overlay { position: fixed; top: 0; left: 0; right: 0; bottom: 0; background: rgba(0, 0, 0, 0.65); backdrop-filter: blur(10px); display: flex; align-items: center; justify-content: center; z-index: 1000; }
.modal-content { background: var(--theme-bg-panel, #18181b); width: 100%; max-width: 520px; max-height: 90vh; overflow-y: auto; padding: 24px; border-radius: 12px; border: 1px solid rgba(var(--theme-foreground-rgb), 0.12); box-shadow: var(--theme-shadow, 0 20px 50px rgba(0, 0, 0, 0.5)); }
.modal-content h2 { margin: 0 0 4px 0; font-size: 16px; font-weight: 600; color: var(--theme-text-primary, #f4f4f5); }
.modal-hint { color: var(--theme-text-secondary, #8e8e93); font-size: 12px; margin: 0 0 18px 0; }
.form-group { margin-bottom: 14px; }
.form-group label { display: block; margin-bottom: 4px; font-size: 11.5px; color: var(--theme-text-secondary, #a1a1aa); font-weight: 500; }
.form-group .review-tool-option { display: flex; align-items: center; gap: 8px; padding: 4px 0; overflow-wrap: anywhere; }
.review-tool-option input { width: auto; flex: none; }
.label-with-action { display: flex; justify-content: space-between; align-items: center; gap: 10px; flex-wrap: wrap; margin-bottom: 6px; }
.label-with-action > label { margin-bottom: 0; }
.ai-gen-toolbar { display: flex; gap: 6px; align-items: center; min-width: 0; }
.compact-model-select { width: 210px; max-width: 100%; flex-shrink: 0; }
.ai-gen-btn { min-height: 32px; background: linear-gradient(135deg, var(--accent), var(--accent-dark)); color: var(--on-accent); border: none; padding: 5px 11px; border-radius: 6px; font-size: 11.5px; font-weight: 600; cursor: pointer; white-space: nowrap; transition: all 0.15s; }
.ai-gen-btn:hover:not(:disabled) { filter: brightness(1.1); transform: translateY(-1px); }
.ai-gen-btn:disabled { opacity: 0.45; cursor: not-allowed; }
.form-tip { font-size: 11px; color: var(--theme-text-muted, #71717a); margin: 4px 0 0 0; }
.http-bridge-preset { margin: 0 0 16px; padding: 12px; border: 1px solid rgba(var(--highlight-rgb, 108, 99, 255), 0.25); border-radius: 8px; background: rgba(var(--highlight-rgb, 108, 99, 255), 0.05); }
.preset-heading strong { color: var(--theme-text-primary, #f4f4f5); font-size: 12.5px; }
.preset-heading span { color: var(--theme-text-secondary, #8e8e93); font-size: 11px; line-height: 1.4; }
.preset-controls { display: grid; grid-template-columns: minmax(0, 1fr) minmax(0, 1.2fr) auto; gap: 6px; margin-top: 8px; }
select, input, textarea { width: 100%; background: var(--theme-bg-base, #121214); border: 1px solid rgba(var(--theme-foreground-rgb), 0.12); color: var(--theme-text-primary, #f4f4f5); padding: 7px 10px; border-radius: 6px; outline: none; font-size: 12.5px; box-sizing: border-box; color-scheme: var(--theme-color-scheme, dark); }
select option { background-color: var(--theme-bg-panel, #18181b) !important; color: var(--theme-text-primary, #f4f4f5) !important; }
.preset-btn { border: 1px solid var(--accent); border-radius: 6px; padding: 0 10px; color: var(--on-accent); background: var(--accent); font-size: 12px; font-weight: 500; cursor: pointer; white-space: nowrap; }
.preset-btn:hover { background: var(--accent-dark); }
.form-actions { display: flex; justify-content: flex-end; gap: 8px; margin-top: 20px; }
.cancel-btn { background: transparent; border: 1px solid rgba(var(--theme-foreground-rgb), 0.12); color: var(--theme-text-secondary, #a1a1aa); padding: 6px 14px; border-radius: 6px; font-size: 12.5px; cursor: pointer; }
.save-btn { background: var(--accent); color: var(--on-accent); border: none; padding: 6px 16px; border-radius: 6px; font-size: 12.5px; font-weight: 600; cursor: pointer; }
.save-btn:disabled { opacity: 0.4; cursor: not-allowed; }
.empty-state { text-align: center; padding: 60px 0; }
.empty-icon { font-size: 3rem; margin-bottom: 12px; }
.empty-state h3 { margin: 0 0 6px 0; font-size: 15px; color: var(--theme-text-primary, #f4f4f5); }
.modal-header-tabs {
  display: flex;
  gap: 8px;
  margin-bottom: 16px;
  border-bottom: 1px solid rgba(var(--theme-foreground-rgb), 0.08);
  padding-bottom: 8px;
}
.tab-btn {
  background: transparent;
  border: 1px solid transparent;
  color: var(--theme-text-secondary, #8e8e93);
  padding: 6px 12px;
  border-radius: 6px;
  font-size: 12.5px;
  font-weight: 500;
  cursor: pointer;
  transition: all 0.15s;
}
.tab-btn:hover {
  color: var(--theme-text-primary, #f4f4f5);
  background: rgba(var(--theme-foreground-rgb), 0.04);
}
.tab-btn.active {
  color: var(--theme-text-primary, #ffffff);
  background: rgba(var(--highlight-rgb, 108, 99, 255), 0.15);
  border-color: rgba(var(--highlight-rgb, 108, 99, 255), 0.35);
  font-weight: 600;
}

/* ── 页面级 Tabs ── */
.page-tabs {
  display: flex;
  gap: 6px;
  margin-bottom: 20px;
  border-bottom: 1px solid rgba(var(--theme-foreground-rgb), 0.08);
  padding-bottom: 10px;
}
.page-tab {
  background: transparent;
  border: 1px solid transparent;
  color: var(--theme-text-secondary, #8e8e93);
  padding: 7px 14px;
  border-radius: 8px;
  font-size: 13px;
  font-weight: 500;
  cursor: pointer;
  transition: all 0.15s;
}
.page-tab:hover { color: var(--theme-text-primary, #f4f4f5); background: rgba(var(--theme-foreground-rgb), 0.05); }
.page-tab.active {
  color: var(--theme-text-primary, #ffffff);
  background: rgba(var(--highlight-rgb, 108, 99, 255), 0.15);
  border-color: rgba(var(--highlight-rgb, 108, 99, 255), 0.35);
  font-weight: 600;
}
.tab-count {
  display: inline-block;
  margin-left: 4px;
  padding: 0 6px;
  border-radius: 8px;
  background: rgba(var(--theme-foreground-rgb), 0.1);
  font-size: 11px;
}

/* ── MCP 市场 ── */
.market-section { margin-top: 4px; }
.market-search {
  display: flex;
  gap: 10px;
  margin-bottom: 18px;
}
.market-search input {
  flex: 1;
  background: rgba(var(--theme-foreground-rgb), 0.05);
  border: 1px solid rgba(var(--theme-foreground-rgb), 0.12);
  border-radius: 8px;
  padding: 9px 14px;
  color: var(--theme-text-primary, #f4f4f5);
  font-size: 13px;
  outline: none;
}
.market-search input:focus { border-color: rgba(var(--highlight-rgb, 108, 99, 255), 0.5); }
.market-search-btn { white-space: nowrap; }
.market-error { color: var(--theme-status-warning, #fbbf24); font-size: 12.5px; margin: -8px 0 12px; }
.market-subhead {
  font-size: 13px;
  font-weight: 600;
  color: var(--theme-text-primary, #d4d4d8);
  margin: 18px 0 10px;
}
.result-count { color: var(--theme-text-secondary, #8e8e93); font-weight: 400; }
.market-grid {
  display: grid;
  grid-template-columns: repeat(auto-fill, minmax(260px, 1fr));
  gap: 12px;
}
.market-card {
  background: rgba(var(--theme-foreground-rgb), 0.03);
  border: 1px solid rgba(var(--theme-foreground-rgb), 0.09);
  border-radius: 10px;
  padding: 14px;
  display: flex;
  flex-direction: column;
  gap: 8px;
}
.market-card-head {
  display: flex;
  align-items: center;
  gap: 8px;
}
.market-icon { font-size: 18px; }
.market-card-head h4 {
  margin: 0;
  font-size: 13.5px;
  font-weight: 600;
  color: var(--theme-text-primary, #f4f4f5);
  flex: 1;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}
.kind-badge {
  font-size: 10.5px;
  padding: 2px 7px;
  border-radius: 6px;
  background: rgba(var(--highlight-rgb, 108, 99, 255), 0.18);
  color: var(--theme-status-accent, #b4aeff);
  border: 1px solid rgba(var(--highlight-rgb, 108, 99, 255), 0.3);
  text-transform: uppercase;
  letter-spacing: 0.03em;
}
.kind-badge.http { background: rgba(34, 197, 94, 0.15); color: var(--theme-status-success, #86efac); border-color: rgba(34, 197, 94, 0.3); }
.kind-badge.npx { background: rgba(251, 146, 60, 0.15); color: var(--theme-status-warning, #fdba74); border-color: rgba(251, 146, 60, 0.3); }
.market-desc {
  margin: 0;
  font-size: 12px;
  color: var(--theme-text-secondary, #a1a1aa);
  line-height: 1.5;
  display: -webkit-box;
  -webkit-line-clamp: 2;
  -webkit-box-orient: vertical;
  overflow: hidden;
  flex: 1;
}
.market-card-foot {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 8px;
}
.pkg-tag {
  font-size: 10.5px;
  color: var(--theme-text-muted, #71717a);
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
  flex: 1;
}
.install-btn {
  background: var(--theme-inverse-bg, #f4f4f5);
  color: var(--theme-on-inverse, #18181b);
  border: none;
  padding: 5px 14px;
  border-radius: 6px;
  font-size: 12px;
  font-weight: 600;
  cursor: pointer;
  flex-shrink: 0;
}
.install-btn:disabled { opacity: 0.5; cursor: not-allowed; }
.install-btn.installed {
  background: rgba(34, 197, 94, 0.15);
  color: var(--theme-status-success, #86efac);
  border: 1px solid rgba(34, 197, 94, 0.3);
  opacity: 1;
}
.market-notice { color: var(--theme-status-success, #86efac); font-size: 12.5px; margin: -8px 0 12px; }
.unsupported-tag { font-size: 11px; color: var(--theme-text-muted, #71717a); flex-shrink: 0; }
.secrets-hint { margin: 0; font-size: 11px; color: var(--theme-status-warning, #fbbf24); }
.install-modal-title { margin: 0 0 10px; font-size: 15px; color: var(--theme-text-primary, #f4f4f5); }

/* 市场详情弹窗 */
.detail-btn {
  background: transparent;
  color: var(--theme-text-secondary, #a1a1aa);
  border: 1px solid var(--theme-border, #3f3f46);
  padding: 4px 10px;
  border-radius: 6px;
  font-size: 11.5px;
  cursor: pointer;
  flex-shrink: 0;
}
.detail-btn:hover { color: var(--theme-text-primary, #e4e4e7); border-color: var(--theme-border-strong, #71717a); }
.detail-modal { max-height: 78vh; overflow-y: auto; }
.detail-meta {
  display: flex; align-items: center; gap: 8px; flex-wrap: wrap;
  margin: -4px 0 10px; font-size: 11.5px; color: var(--theme-text-muted, #71717a);
}
.detail-meta code { font-size: 11px; color: var(--theme-text-secondary, #a1a1aa); }
.detail-version { color: var(--theme-text-secondary, #a1a1aa); }
.detail-status { color: var(--theme-status-warning, #fbbf24); }
.detail-desc { font-size: 12.5px; color: var(--theme-text-primary, #d4d4d8); line-height: 1.6; margin: 0 0 14px; }
.detail-grid {
  display: grid; grid-template-columns: 76px 1fr; gap: 8px 12px;
  margin: 0; font-size: 12px;
}
.detail-grid dt { color: var(--theme-text-muted, #71717a); padding-top: 1px; }
.detail-grid dd { margin: 0; min-width: 0; color: var(--theme-text-primary, #d4d4d8); }
.detail-grid dd a { color: var(--theme-status-info, #7dd3fc); word-break: break-all; }
.detail-code {
  font-size: 11px; color: var(--theme-text-secondary, #a1a1aa); word-break: break-all;
  background: rgba(var(--theme-foreground-rgb), 0.04); padding: 1px 5px; border-radius: 4px;
}
.detail-line { margin-bottom: 6px; }
.detail-line:last-child { margin-bottom: 0; }
.detail-sub { font-size: 10.5px; color: var(--theme-text-muted, #71717a); margin-left: 6px; }
.secret-desc { font-size: 11px; color: var(--theme-text-secondary, #8e8e93); margin: 3px 0 6px; line-height: 1.5; }
.secret-location { font-size: 10px; color: var(--theme-text-muted, #71717a); margin-left: 6px; }
.market-link { margin-top: 10px; }

.form-row {
  display: flex;
  gap: 12px;
}
.form-row .half {
  flex: 1;
}

.batch-panel {
  display: flex;
  flex-direction: column;
}
.batch-results-list {
  margin-top: 14px;
  display: flex;
  flex-direction: column;
  gap: 8px;
  max-height: 200px;
  overflow-y: auto;
  padding-right: 4px;
}
.batch-results-list h4 {
  margin: 0 0 6px;
  font-size: 12px;
  color: var(--theme-text-secondary, #a1a1aa);
}
.batch-result-item {
  background: rgba(var(--theme-foreground-rgb), 0.03);
  border: 1px solid rgba(var(--theme-foreground-rgb), 0.08);
  border-radius: 6px;
  padding: 8px 10px;
}
.batch-result-item.success {
  border-color: rgba(46, 213, 115, 0.25);
  background: rgba(46, 213, 115, 0.03);
}
.batch-result-item.fail {
  border-color: rgba(255, 71, 87, 0.25);
  background: rgba(255, 71, 87, 0.03);
}
.ref-result-ok {
  background: rgba(46, 213, 115, 0.06);
  border: 1px solid rgba(46, 213, 115, 0.25);
  border-radius: 6px;
  padding: 10px 12px;
}
.ref-result-fail {
  background: rgba(255, 71, 87, 0.06);
  border: 1px solid rgba(255, 71, 87, 0.25);
  border-radius: 6px;
  padding: 10px 12px;
  white-space: pre-wrap;
  word-break: break-all;
}
.result-head {
  display: flex;
  justify-content: space-between;
  align-items: center;
  margin-bottom: 4px;
}
.result-head strong {
  font-size: 12px;
  color: var(--theme-text-primary, #f4f4f5);
}
.status-badge {
  font-size: 10.5px;
  font-weight: 600;
}
.result-card {
  margin: 0;
  font-size: 11px;
  color: var(--theme-text-secondary, #a1a1aa);
  line-height: 1.4;
}
.result-err {
  margin: 0;
  font-size: 11px;
  color: var(--red-light);
}

.instruction-modal { max-width: 580px; }
.instruction-modal textarea { min-height: 120px; }
.plugin-modal { max-width: 580px; }

.status-dot { display:inline-block; width:8px; height:8px; border-radius:50%; margin-left:6px; vertical-align:middle; }
.status-dot.ok { background:#4ade80; box-shadow:0 0 4px rgba(74,222,128,.5); }
.status-dot.idle { background:var(--theme-bg-muted, #71717a); }
.tool-count-badge { font-size:10px; color:var(--theme-status-success, #4ade80); background:rgba(74,222,128,.12); padding:1px 6px; border-radius:8px; margin-left:6px; font-weight:600; }
.refresh-error { font-size:11px; color:var(--theme-status-danger, #f87171); margin:4px 0 0; }

.status-dot { display:inline-block; width:8px; height:8px; border-radius:50%; margin-left:6px; vertical-align:middle; }
.status-dot.ok { background:#4ade80; box-shadow:0 0 4px rgba(74,222,128,.5); }
.status-dot.idle { background:var(--theme-bg-muted, #71717a); }
.tool-count-badge { font-size:10px; color:var(--theme-status-success, #4ade80); background:rgba(74,222,128,.12); padding:1px 6px; border-radius:8px; margin-left:6px; font-weight:600; }
.refresh-error { font-size:11px; color:var(--theme-status-danger, #f87171); margin:4px 0 0; }
.status-dot.err { background:#f87171; box-shadow:0 0 4px rgba(248,113,113,.6); }
.tool-count-badge.warn { color:var(--theme-status-warning, #fbbf24); background:rgba(251,191,36,.12); }
.ref-env-box { margin-top:8px; padding:10px; border:1px solid rgba(var(--theme-foreground-rgb), 0.1); border-radius:8px; background:rgba(var(--theme-foreground-rgb), 0.03); }
.ref-env-row { display:flex; align-items:center; gap:8px; margin:6px 0; }
.mcp-header-row { display:grid; grid-template-columns:minmax(0,1fr) minmax(0,1.4fr) auto; align-items:center; gap:8px; margin:8px 0; }
.mcp-remove-token { display:flex; align-items:center; gap:6px; }
.mcp-remove-token input[type="checkbox"] { width:auto; }
.ref-env-key { font-size:11px; color:var(--theme-text-secondary, #8e8e93); min-width:120px; font-family:monospace; }
.ref-env-row input { flex:1; }
.ref-env-saved { font-size:11px; color:var(--theme-status-success, #4ade80); margin:6px 0 0; }
</style>
