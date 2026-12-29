# SandwichAgent 架构与源码导读

[返回 README](../README.md)

本文说明现有实现中的职责边界。具体参数以源码为准；历史设计和评测记录保留在 `docs/` 与 `OVERNIGHT_LOOP.md` 中，不将一次运行结果视为所有模型的保证。

## 按问题找入口

| 想排查什么 | 从哪里开始 | 下一站 |
| --- | --- | --- |
| 项目、会话页签和工作目录 | [`AgentView.vue`](../src/views/AgentView.vue)、[`ProjectWorkspace.vue`](../src/components/ProjectWorkspace.vue) | [`commands/projects/`](../src-tauri/src/commands/projects/) 保存项目与目录配置，[`workspace_access.rs`](../src-tauri/src/agent/workspace_access.rs) 和 [`workspace_lock.rs`](../src-tauri/src/agent/workspace_lock.rs) 处理执行期目录和占用 |
| 提交、回答、停止或恢复了哪次运行 | [`AgentPanel.vue`](../src/components/AgentPanel.vue)、[`useAgentSession.ts`](../src/composables/useAgentSession.ts) | [`main_loop/entry.rs`](../src-tauri/src/agent/main_loop/entry.rs)、[`control.rs`](../src-tauri/src/agent/control.rs)、[`checkpoint/`](../src-tauri/src/agent/checkpoint/) |
| Zed 或手机接进来后任务去了哪里 | [`main.rs`](../src-tauri/src/main.rs)、[`acp/`](../src-tauri/src/acp/)、[`channel/http/`](../src-tauri/src/agent/channel/http/) | [`run_spawn.rs`](../src-tauri/src/agent/channel/http/run_spawn.rs) 受理后连接同一工作区执行入口。微信桥独立在 [`wechat-bridge/`](../wechat-bridge/) |
| 子任务为什么没有出现在图里、现在等谁、结果收到了吗 | [`child_task/team_view.rs`](../src-tauri/src/agent/child_task/team_view.rs)、[`AgentTeamTopology.vue`](../src/components/agent/AgentTeamTopology.vue) | [`agent_mailbox.rs`](../src-tauri/src/agent/agent_mailbox.rs)、[`job_engine.rs`](../src-tauri/src/agent/job_engine.rs)、[`child_receipt.rs`](../src-tauri/src/agent/child_receipt.rs) |
| 模型选了谁、文件工具能做什么、为什么交付被打回 | [`router.rs`](../src-tauri/src/agent/router.rs)、[`child_task/models.rs`](../src-tauri/src/agent/child_task/models.rs)、[`dispatcher/`](../src-tauri/src/agent/dispatcher/)、[`main_loop/finalize.rs`](../src-tauri/src/agent/main_loop/finalize.rs) | 先定位发生在哪一层，再核对模型实际收到的材料、工具返回原文和审查记录 |
| 要验证发布、恢复或模型表现 | [开发与验证](../README.md#开发与验证)、[`test/e2e/`](../test/e2e/)、[`test/eval_cases/`](../test/eval_cases/) | [ACP 本机验证](ACP_INTEGRATION_PLAN.md#本机验证)、[实测记录](agent-reliability-records.md)、[发布指南](releasing.md) |

## 一次任务如何推进

```text
用户任务、工作区与会话历史
    ↓
入口分流 / 恢复已有检查点
    ↓
规划与工具执行 ← 用户干预、子代理结果、按需方案修订
    ↓
执行输出、文件变更、验证与审查
    ↓
准备交付 → 终态事务提交
```

入口分流、方案与调查问题都是可以被后续证据修正的先验。宿主检查参数、路径、执行状态与引用来源；模型和 Reviewer 判断方案与实现是否满足任务。两类职责的设计依据见 [AGENTS.md](../AGENTS.md)。

## 上下文：稳定信息、历史记录、当前状态

“三明治上下文”将信息按变化方式组织：

| 层 | 内容 | 目的 |
| --- | --- | --- |
| 前部 | 系统规则、任务目标等相对稳定的信息 | 尽量保持相邻请求前缀稳定 |
| 中部 | 工具说明事件、执行摘要、输出引用与目标变更 | 保留任务推进过程 |
| 尾部 | 活动计划、待办、最新观察和相关状态 | 让当前需要处理的信息靠近模型输出位置 |

Agent 统一使用长程历史预算。宿主为模型输出、静态前缀和尾部状态留出空间，并预留窗口的 10% 作为安全余量。历史预算最多为 300K tokens。历史用量超过预算的 85% 时，宿主先节选较早的回执，必要时再归档。满额预算下，整理后的目标约为 35K tokens，其中优先保留最近约 20K 的原文。小窗口按实际预算缩放。

桌面和手机的旧压缩偏好自动按长程处理，无需迁移会话。输入栏的「状态卡」独立控制请求尾部携带的任务信息，默认使用精简卡。

刚收取的协作消息和子任务回执会随检查点保存。若首个执行请求前发生归档，宿主会按剩余预算补入交接节选和回查入口。同一任务续跑时，信箱和审查目录根据会话及任务标识接续旧执行。详见[长程上下文和协作交接回归](agent-long-context-handoffs-2026-12-29.md)。

长输出保留原文与回查句柄。模型请求组装还会处理供应商的消息格式差异。前缀稳定是工程目标，真实缓存收益需要结合供应商回传的用量与计时观察。

相关入口：[`context/`](../src-tauri/src/agent/context/)、[`checkpoint/`](../src-tauri/src/agent/checkpoint/)、[`utils/llm_client.rs`](../src-tauri/src/agent/utils/llm_client.rs)。

### 图片观察的生命周期

新附件交给视觉槽做一次窄范围观察，结果与原图副本引用进入检查点。成功后，后续发送投影用文字观察替代对应原图块；原始历史不会因成功观察被改写，需要细节时可用 `view_image` 回看。失败保留原图及视觉路径，中断不记为观察完成。

这解决的是“历史图片持续占用视觉路由”的宿主问题，不证明观察资料完整或模型不会再次走偏。详见 [修复记录](agent-attachment-vision-lifecycle-2026-10-23.md)。

## 检索与来源：索引负责找，原文负责核对

当前工作区代码可以实时检索；任务历史和索引存入 SQLite，长输出还可能落盘。`output_id` 用来回查具体观察，步骤号不能替代跨运行的唯一身份。

- 常驻状态帮助模型定位当前任务。
- 搜索返回候选与范围信息，不把截断的命中冒充完整结果。
- `get_step_output` / `search_step_output` 按需读取、搜索已保存的原文。
- 来源与时间归属不明确时披露未知，不根据文本外观猜测。

相关入口：[`retrieval/`](../src-tauri/src/agent/retrieval/)、[`task_store.rs`](../src-tauri/src/agent/task_store.rs)、[`run_trace.rs`](../src-tauri/src/agent/run_trace.rs)、[`evidence_store.rs`](../src-tauri/src/agent/evidence_store.rs)。

### 跨会话查看与引用

从左栏把已保存的对话拖到另一个输入框，或点击输入框旁的「引用对话」按钮，可以在提问中引用多个对话。点击引用可在右侧只读预览，发送后仍能点开。引用随消息保存的是会话 ID 和标题。预览不会触发模型调用，原对话删除后也没有随引用保存的全文副本。

Agent 可以自行调用 `task_store` 的 `sessions` 动作，无需先拖入引用。检索范围覆盖本机其他项目和独立对话，排除评测和已登记的内部子会话。Agent 实际读取的节选或原文会作为工具结果进入当前任务，后续模型请求可以看到这些内容。原会话的工作区、附件读取权限、审查和任务控制权不随引用转移。

| 目的 | `sessions` 参数 | 续读方式 |
|---|---|---|
| 找对话 | 省略参数看最近列表，或用 `query` 查标题、项目名、会话 ID 和消息正文 | `next_offset` 传给 `offset` |
| 看进度和消息 | `session_id`，可加 `query` 筛选原话 | 保持条件，`next_before_id` 传给 `before_id` 看更早消息 |
| 展开单条原文 | 同一对话的 `session_id` 和 `message_id` | `next_offset` 传给 `offset`，按字符分页 |

桌面命令 `browse_agent_sessions` 与 Agent 共用[查询实现](../src-tauri/src/agent/task_store/sessions.rs)。首屏优先定位当前运行，再回退到最近的记录。`recorded_status` 是保存的状态，`active_in_process` 标明进程是否还持有该次执行。进度只展示最近四步的简述。原会话内的 `history` 和工具回执仍按原归属读取。

### 运行中继续发消息

普通 Agent 和独立 Work 共用[会话收件入口](../src-tauri/src/agent/inbox.rs)。桌面在执行时默认「补充消息」，文字、粘贴的代码和对话引用直接送到当前执行。文件和图片在任务入口挂载，带文件时默认显示「排队执行」。手机网页的发送键也默认补充文字，另有「换目标」和停止按钮。微信桥沿用显式的「补充」指令。

| 用户意图 | 桌面操作 | 执行效果 |
|---|---|---|
| 给正在做的事加要求 | 补充消息，运行中默认按 Enter 发送，Shift + Enter 换行 | 当前工具继续，下一次规划按入库顺序读取 |
| 做完这件再做下一件 | 排队执行，或 Alt + Enter | 保留独立目标，在本轮结束后启动 |
| 现在换一件事做 | 立即打断，或 Ctrl / Cmd + Enter | 请求停止旧任务，切换到新目标 |

消息绑定会话、执行编号和消息编号。同一编号重试只保存一次，用户重复发送同一句话会保留两条。手机网页未收到回执时，在当前标签页保留原提交，刷新后重试仍发给原执行，不会变成新任务或人工回答。人工回答按执行和原问题的编号单独提交。

启动阶段和交付核验阶段先存入 `agent_inbox_pending`，转到聊天记录时保留编号。规划按检查点游标导入，初始目标保持原样，新增要求进入本任务的当前目标。核验期间若收到新消息，终态事务暂缓成功提交，下一轮先处理补充。停止或异常退出时保留尚未消费的消息，重启只恢复记录。桌面「排队执行」的后续目标由当前标签页托管，关闭页面后不会自动启动。

### 独立后台 Work

普通主对话可以调用 [`work`](../src-tauri/src/agent/work/mod.rs) 新建一个左栏可见的普通会话。每个 Work 有自己的任务、上下文、工作目录、检查点和审查流程。发起方收到受理凭据后就能继续聊天或结束当前轮次。需要在本轮等待、集成和验收的协作仍用 `child_task`。由 Agent 根据任务自行选择，宿主不按聊天关键词启动后台任务。

| `params.action` | 其他参数 | 效果 |
|---|---|---|
| `projects` | 可选 `query`、`offset`、`limit` | 按名称片段或精确 ID 查本机已登记项目，返回项目编号、名称和根目录，按 `next_offset` 续查 |
| `start` | `goal`，可选 `title`、`workspace`、`project_id`、`request_id` | 返回稳定的 `work_id`、普通会话 `session_id` 和本次执行 `run_id`。受理时状态为 `queued` |
| `list` | 可选 `offset`、`limit`（默认 10，最多 30） | 列出本对话直接发起的 Work，按 `next_offset` 翻页 |
| `status` | `work_id`，可选 `offset` | 查看最新执行、等待状态和进度。结果或失败原因按字符分页，每页最多 4000 字符 |
| `supplement` | `work_id`、`run_id`、`message` | 给已受理的 Work 转达带来源标记的要求。排队和核验时可暂存，等待人工时需用户直接回答原问题 |
| `cancel` | `work_id`、`run_id` | 仅向指定执行请求停止。是否已停止可用 `status` 核对，不会连带取消其他 Work |
| `resume` | `work_id`、`run_id` | 从停止或失败的最新执行恢复原任务，换新 `run_id`。已交付、已换任务或需要人工回答时不能这样恢复 |

例如，让后台处理独立工作时，Agent 可以发出以下调用。

```json
{"tool":"work","params":{"action":"start","goal":"汇总本周讨论过的需求，按项目列出仍待确认的事项。","title":"本周需求汇总","request_id":"weekly-summary"}}
```

跨项目时先调用 `{"tool":"work","params":{"action":"projects","query":"移动端"}}`，通过根目录区分同名项目，再把返回的编号用于派发。

```json
{"tool":"work","params":{"action":"start","workspace":"project","project_id":"<查询返回的项目编号>","goal":"检查移动端近期改动并列出回归结果"}}
```

- **范围与并发**　默认 `private` 使用独立会话的临时目录。`current_project` 使用当前项目。`project` 必须带登记的项目 ID，使用目标项目自己的工作区和共享目录，名称和路径不能直接作为派发目标。同项目继承发起方对共享目录的只读、排除设置。个人附加授权和附件不会复制。可写目录重叠时等现有持有者释放，排队期间可以停止。发起方占用同一目录时应先结束本轮。进入工作区及恢复时再次核对项目和物理根目录。这里沿用既有目录权限和运行锁，不提供操作系统级沙箱。
- **信息与控制**　新会话只收到本次目标、发起会话编号及正常运行配置，按需用 `task_store.sessions` 回查历史。Work 也能发起和控制自己的 Work。跨会话查看不授予控制权。子任务、内部审查和评测运行不能启动或管理 Work。为限制无人值守递归，同一来源任务和它派生的所有 Work 共用 6 个登记名额，完成后保留记录，另起新任务另计。
- **通知与人工处理**　完成、失败、停止和人工问题显示在桌面通知条。用户在原问题上回答。发起方的普通聊天不会自动转发给 Work，若需转达可用 `supplement`。手机网页的时间线展示本会话最近 64 条补充和汇报，每条最多 2048 字符，完整正文留在聊天记录。
- **事件唤醒**　[汇报逻辑](../src-tauri/src/agent/work/wake.rs) 在执行结束时触发。发起对话空闲后合并接近同时结束的任务，每批最多 6 项。发起方执行中或等人工回答时延后。汇报可用已配置的执行模型做一次只读摘要，每项只传任务标题、目标预览、状态和最多 1200 字符的结果节选，未开放工具。全部停止、模型不同或不可用、生成失败、重启补报时直接展示记录。不会唤起新一轮工具执行，也不会修改原任务或审查状态。
- **防止重复**　汇报作为独立助手消息写入发起会话，与该批次 `reported_run_id` 在同一事务提交。已删除或换执行的任务不发旧汇报，旧版已结束任务升级时不补发。通知条收起状态独立保存。发起方先进入下一轮时仍可收到尚未汇报的状态编号，用 `work.status` 按需回查。
- **恢复与删除**　[受理事务](../src-tauri/src/agent/work/admission.rs) 一次写入会话、开场消息、任务、执行记录和去重凭据。相同逻辑任务的同一步重放复用凭据，`start` 可用相同 `request_id` 跨步骤重试。退出应用会中断执行，重启后显式恢复，已保存的人工问题由用户处理。删除发起会话保留独立 Work，删除目标后旧凭据不能重建它。

### 桌面常驻对话 Dot

左侧的 [Dot](../src/components/dot/DotChat.vue) 对应一个固定的本机会话。首次发送才建档，普通会话列表不重复展示。聊天模型默认跟随执行模型，可点头像单独选择。左下角「＋」能指定已登记项目或独立临时目录，右上角「后台」能打开工作、查看进度或补充要求。

- **前台聊天**　[对话入口](../src-tauri/src/agent/dot/mod.rs) 先按消息编号保存，随即返回。相同编号和内容重试不会重复派发。连续聊天使用相同模型和设置时，新输入可以替换尚未结束的生成，当前原话按入库顺序一起交给模型。已提交的 Work 不会因此重开。明确点选的派发和补充可以在聊天模型响应前受理。
- **按需回忆**　[聊天请求](../src-tauri/src/agent/dot/turn.rs) 带入完整的本轮输入、最近 24 条历史消息（双方合计，每条最多 1,200 个字符）和最多 8 项近期工作。更早的原文可由模型按需搜索，也能查本机其他普通对话。每轮最多查询三次，前台生成和补试合计限时 30 秒。文件、命令、审查等在后台执行。
- **回复格式**　聊天模型用 `{"reply":"正文"}` 回答，兼容纯文本。只解析最外层，正文里的工具示例不会执行。空对象或空回复最多补试一次，沿用本轮输入和查询结果，补试只能返回正文。再次为空会显示失败提示。旧版模型回复只在显示和组装近期历史时解包，保留数据库原文，旧空回复不会作为聊天内容发回模型。
- **后台工作**　Dot 使用与普通 Agent 相同的 Work 受理、权限和工作区锁，沿用 Agent 的模型路由和审查设置。任务卡只关联宿主登记的工作与执行编号。点「补充」发送用户原话，等待人工决定时点「去回答」回原问题处理。完成汇报通过已有唤醒通道写回。应用退出后不会自动重放未完成的聊天请求或重新派发任务。
- **展示与动效**　[会话快照](../src-tauri/src/agent/dot/store.rs) 按入库顺序每页 60 条。跟随新消息时按页释放屏幕外的旧气泡，原文仍可翻回。上翻时保留阅读位置。新消息用[弹簧动画](../src/components/dot/motion.ts)入场，重新载入时不重播。点头像可关闭消息回弹，系统减少动态效果设置优先。

页面回归用 `node scripts/test-dot-chat.mjs`。在有显示环境的 Linux 上，分别在 `src-tauri` 运行 `cargo test --locked --lib desktop_dot_chat -- --ignored` 和 `cargo test --locked --lib desktop_dot_explicit -- --ignored`，用临时数据库与本地模拟模型验证慢回复、项目排队、独立审批、消息补充与汇报。

## 工具执行与界面展示

工具分发结果区分观察文本、成功状态、执行路由和可选结构化视图。模型接收适合上下文的观察，界面展示文件、命令或协作卡片，原始输出单独保留。缺少结构化视图时仍有文本回退。

`commands` 处理串行操作，`parallel` / `plan_tree` 处理显式执行结构。普通工具单组并行上限统一为 **5**，超过时在执行前拒绝；数量校验不判断语义上的独立性，依赖关系仍需由任务规划处理。异步子代理使用专门的派发与回收契约，不能当成同步执行树叶子混用。

相关入口：[`dispatcher/`](../src-tauri/src/agent/dispatcher/)、[`plan_tree/`](../src-tauri/src/agent/plan_tree/)、[`plan_tree_dispatch.rs`](../src-tauri/src/agent/plan_tree_dispatch.rs)、[`AgentChatStream.vue`](../src/components/agent/AgentChatStream.vue)。

## 子代理协作

| 角色 | 执行方式 | 回收与核对 |
| --- | --- | --- |
| 普通任务、Worker、Writer | 通用子任务可以复用主循环和工作区，拥有各自的上下文、运行身份与检查点。工具权限取父任务和子任务的实际授权，调查角色可显式设为只读 | 按派发配置交接给父任务或正式交付。旧专用 Worker、隔离 Writer 路径按各自的配置和历史记录处理 |
| Reviewer | 审查组合按实际阶段配置派发。正式审查使用审查材料和相应的取证权限 | 保留成员意见、修订要求与裁决，按当前批次收取 |

角色卡提供模型、职责、范围及可选结构化契约。`job_engine`、信箱和等待工具处理后台回执，常用收取路径共享 `child_receipt.rs` 的交付处理。父任务通过检查点事务保存收取结果。子任务的执行状态、结果是否落盘、父任务是否已收取是三个独立事实。协作图以宿主记录的等待对象和回执为准。续跑时按同会话的逻辑任务关联旧尝试，保留原子任务和实际派发者的身份。

普通派发见 [`loop_runner/dispatch_child_task.rs`](../src-tauri/src/agent/loop_runner/dispatch_child_task.rs) 和 [`child_task/runtime.rs`](../src-tauri/src/agent/child_task/runtime.rs)。专用实现见 [`child_worker.rs`](../src-tauri/src/agent/child_worker.rs)、[`child_writer/`](../src-tauri/src/agent/child_writer/)、[`child_reviewer/`](../src-tauri/src/agent/child_reviewer/) 和 [`tools/role_manager/`](../src-tauri/src/agent/tools/role_manager/)。

## 验证、审查与交付

命令成功、证据适用与实现正确是不同的判断。证据存储保留目的、来源、输出关联及文件观察；Reviewer 可以检查它们是否覆盖当前产物。此前真实成功的验证在满足既有复用条件时可以保留，失败结果和具体阻塞不能靠一句新的批准抹掉。

`prepare_finish` 与 `finish` 共用完成度评估路径；准备阶段可能实际执行检查。完成状态、运行轨迹与交付消息在终态提交路径中一起处理。入口分流问题和普通审查建议不自动变成额外验收义务。

相关入口：[`plan_gate/`](../src-tauri/src/agent/plan_gate/)、[`stage_review/`](../src-tauri/src/agent/stage_review/)、[`reviewer_gatekeeper/`](../src-tauri/src/agent/reviewer_gatekeeper/)、[`finalization.rs`](../src-tauri/src/agent/finalization.rs)、[`main_loop/finalize.rs`](../src-tauri/src/agent/main_loop/finalize.rs)。

## 恢复与错误处理

检查点保存任务身份、历史消费位置、计划和协作状态，减少重启后重复导入旧消息或丢失任务进度。外部进程、网络请求和供应商执行状态仍有各自边界，不能仅凭本地检查点宣称外部工作已经完成。

指令生成补正、网络传输重试和工具失败恢复分别处理。指令生成补正耗尽会把耗尽事实传给外层，避免多层重试重新开启同一生成预算；用户中断保持独立处理。详见 [调查与恢复审计](agent-investigation-rule-and-recovery-audit-2026-10-23.md)。

相关入口：[`main_loop/`](../src-tauri/src/agent/main_loop/)、[`call_llm_phase.rs`](../src-tauri/src/agent/call_llm_phase.rs)、[`run_state.rs`](../src-tauri/src/agent/run_state.rs)、[`control.rs`](../src-tauri/src/agent/control.rs)。

[`run_trace.rs`](../src-tauri/src/agent/run_trace.rs) 提供续跑使用的运行归属查询。旧运行须属于同一会话且具有相同的非空任务标识，才能参与后台任务回收、信箱接续和协作图聚合。任务标识缺失或为空的历史只按原运行号处理。

项目页和会话面板通过 [`useModelRoutingPreferences.ts`](../src/composables/useModelRoutingPreferences.ts) 共用桌面模型偏好。打开的面板随设置更新，提交时读取最新值。单个会话休眠的角色卡保存在该会话面板的状态中，任务续跑仍由宿主读取检查点中的流程配置。

## 验证过的范围

| 使用场景 | 当前证据 |
| --- | --- |
| 本机单仓任务、按需派发、人工审批和停止 | README 有实际配置和操作入口，生产执行器有单元与集成回归。交付质量随任务、所选模型和审查配置变化 |
| 模型设置同步 | 本机浏览器用模拟接口打开真实项目与会话页面。项目页换模型后，同一个已打开的会话下次提交带上新模型；还验证了旧推理设置、重新加载、显式清空和会话到项目页的更新 |
| 跨入口续跑 | 2026-11-28 在临时数据库中用本机模拟模型联调。经 ACP 派发，子任务落盘后中断桌面进程，经手机入口恢复。核对同一个子任务只执行一次、父任务只收取一次，其他任务的结果保留原归属。空任务标识的历史通过真实 `wait_jobs` 验证按原运行隔离 |
| 外部客户端 | [ACP 接入说明](ACP_INTEGRATION_PLAN.md) 记录可用流程和限制。Zed 已验证派发、进度、审批和正文，Quick 与 JetBrains 的界面交互待实测。当前实现是入站桥接，依赖桌面引擎；出站调用其他 Agent 尚无生产入口 |
| 使用同一模型时，多 Agent 是否更快或更准 | [`scripts/eval_runner.mjs`](../scripts/eval_runner.mjs) 和 [`test/eval_cases/`](../test/eval_cases/) 已有生产执行器评测入口和夹具。当前证据适合逐案例判断。跨模型、跨工作负载的稳定收益仍需配对比较，记录验收结果、耗时、用量和父任务等待时间 |

## 继续维护时优先看这三处

1. **运行状态。** [`useAgentSession.ts`](../src/composables/useAgentSession.ts) 汇总实时事件、历史读取、人工交互和停止回执。可以先抽出明确的状态更新规则，让聊天、协作图和其他入口共享。
2. **长会话。** 先测首屏、切换和内存，再决定历史分页、增量事件和空闲面板回收的顺序。
3. **角色默认与评测。** 单文件修复、跨模块调查、独立复核适合分成三类实测。已有评测配置和验收用于比较同模型的单 Agent 与按需协作。用真实结果决定哪些角色出现在默认界面、哪些适合留在高级设置。

## 源码导航

| 目录或模块 | 职责 |
| --- | --- |
| [`src/`](../src/) | Vue 界面、执行时间线、会话与模型配置 |
| [`src-tauri/src/agent/`](../src-tauri/src/agent/) | Agent 运行、工具、上下文、协作与审查 |
| [`src-tauri/src/llm/`](../src-tauri/src/llm/) | 模型请求、流式响应、Key 选择和重试 |
| [`src-tauri/src/db/`](../src-tauri/src/db/) | SQLite schema、迁移与数据维护 |
| [`src-tauri/src/commands/`](../src-tauri/src/commands/) | 桌面前端调用的宿主接口 |
| [`src-tauri/src/agent/channel/`](../src-tauri/src/agent/channel/) | HTTP、移动端和桥接通道 |
| [`src-tauri/src/acp/`](../src-tauri/src/acp/) | 本机 ACP 子进程入口，复用桌面任务执行与数据库。参见 [ACP 接入](ACP_INTEGRATION_PLAN.md) |
| [`src-tauri/src/agent/mcp/`](../src-tauri/src/agent/mcp/) | MCP 连接、工具目录与会话引导 |
| [`src-tauri/prompts/`](../src-tauri/prompts/) | 核心提示词、工具手册与内置技能 |
| [`plugins/`](../plugins/) | MCP 配置目录 |
| [`scripts/`](../scripts/) / [`test/`](../test/) | 回归脚本、真实模型评测与测试夹具 |

增加或修改工具时，需要同时核对工具手册、实际参数解析、权限与副作用记录，以及模型观察/原文保存/界面投影。对支持的单步、串行、并行和计划树入口，应保持相同契约。
