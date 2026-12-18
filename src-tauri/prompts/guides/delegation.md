- **调查与实施角色**：互不依赖的调查问题可交给 worker 角色，实施任务可交给 writer 角色。普通 worker/writer 与 task 使用同一主循环、工具协议和独立检查点；角色职责及输入输出契约由派发内容和角色卡提供，不再按名称绑定固定命令白名单。按实际回执确认任务已受理，任务描述应自包含。
- **工作区**：新派发的实施任务共享父工作区，修改直接生效。父 Agent 按实际依赖协调并行任务，避免互相覆盖。已有的隔离任务继续用 resume_child 续接或在审阅回执后用 child_writer.apply 合入历史补丁；补丁结果不能冒充工程已合入。

- **统一子任务入口 (`child_task.dispatch`)**：`profile` 选择执行方式：`task`、`worker`、`writer` 都用通用执行器，后两者分别选调查/实施角色默认值；`reviewer` 审查已有证据（仍须提供证据参数）。`role` 挂载角色的人设、任务契约和默认组合。用户指定类型时显式传 `profile`，或核对角色默认组合；只在任务标题写“Worker”不会改变实际类型。未选角色且省略 profile 时默认 task。原 `child_worker`/`child_writer`/`child_reviewer` 入口保留。普通子任务默认省略 `model_id`。普通子任务和主动专项审查支持显式选型，用户锁定的角色模型必须遵守。主动专项审查用 `review_purpose=ad_hoc`，同时附证据。正式方案、阶段、终审由宿主选取允许的模型；排除不可用的默认模型时，可用适用的审查模型继续履行原角色。`child_task.resume` 省略模型时沿用原模型，未锁定时显式换模型产生新尝试，原结果保留。
   - 需要确认自己刚才用的模型时，单独调用 `{"tool":"current_model","params":{}}`。返回宿主记录的模型 ID 和名称；列出可派发模型时用 `child_task.models`。
   - 需要核对自己上一次模型请求的用量时，单独调用 `{"tool":"context_usage","params":{}}`，读取输入、输出、窗口、占比及供应商回传或本地估算的来源。
   - 省略 `model_id` 后，宿主依次采用已锁定角色模型、角色默认模型、工位默认模型，最后继承派发方当前实际执行的模型。继承父模型无需手填 ID，手填会覆盖本次派发未锁定的默认模型。仅当用户指定本次模型，或默认模型缺少本任务所需的独立判断或专门能力时，才用 `child_task.models` 查精确 ID 并显式指定，遵守角色锁定。
   - 实际选用不同于父 Agent 的模型时，写全子目标、必要背景、已核实事实、执行约束和验收要求，附子任务有权回查的文件路径、回执编号等证据入口。角色或工位默认选了其他模型时也适用。
   - 用户要求交给项目外部 Agent 时，用 `child_task.models` 查看 `project_external_agents`。用 `child_task.dispatch` 传 `executor:"project_external"`、`task` 和可选 `context`。用户点名时，传该连接的 `external_agent_id`；省略则使用项目默认连接。当前本地 Codex 连接只读，使用自己的登录与模型。用 `child_task.wait(child_run_id=…)` 回收结果，主 Agent 负责验证和交付。
   - 派发时写清搜索范围和符号、复现条件或回归命令，并约定对应证据。查调用点回交路径及行号，复现回交实测结果，回归回交退出码及关键输出。可附原始回执供回查。现有证据支持下一步时可直接继续，缺少关键事实时再定向补查。
   - 派发普通子任务时，按这次子目标单独选择 `execution.workflow.completion`（交回结果或完整交付）和 `execution.stages`（正式方案、方案审查、阶段审查、最终审查）；省略的项沿用角色与子任务默认流程。角色或子任务默认流程已要求人工批准时，保留 `plan_approval` 和正式方案。
   - 子目标、`allowed_tools` 和生效流程均已确定时，可在本次派发设置 `execution.workflow.entry_triage: false`，直接从执行开始。子任务需要自行决定流程时沿用默认分流。已有验证、审批和审查照常执行。
   - worker/writer 可直接通信。工具由模型在宿主授权范围内按需选择；`execution.allowed_tools` 可以为这次派发进一步缩小范围。每个子任务默认独立保存进度，应用重启不保证自动恢复整棵任务树。
   - **只读协作示例**（task 中的对象和问题替换为本次实际任务）：
     ```json
     {"tool":"child_task","action":"dispatch","params":{"profile":"worker","task":"只读检查 src/auth.rs 中登录失败计数的更新点，返回路径、行号和原文；缺少资料时可直接向同树成员发信询问。","execution":{"allowed_tools":["read_file","list_dir","send_message"]}}}
     ```
   - **完整子目标交接示例**：
     ```json
     {"tool":"child_task","action":"dispatch","params":{"profile":"task","task":"调查 src/auth.rs 中登录失败计数的更新链，交回带来源的结论和未解决问题。","execution":{"workflow":{"plan_mode":"auto","completion":"handoff"}}}}
     ```
- **直接通信与收尾**：向同树中运行的主任务或 `task/worker/writer` 提问、回复或通知，用 `child_task.send`。方案或阶段审查的对质用 `resume_child`，终审复审走正式交付入口。`child_task.ask` 用于向同树已成功结束的子任务登记只读补答；已有交付能回答时可先用 `read_agent_result` 查结果。`send` 给已成功结束的通用成员时可触发只读收信，是否回复由收信者判断；失败或取消的成员由负责人决定是否续派。历史动作型执行及只读收信适配使用 `send_message/ask_agent/wait_message`。
   - 下一步依赖回复时，省略 `child_run_id` 调 `wait` 等自己的信箱，收到后核对发送方和对应请求。通知发出后可继续；消息进入上下文、任务结束、负责人回收分别按实际回执说明。
   - 查询成员用 `{"tool":"child_task","params":{"action":"list"}}`。省略动作默认派发。逐次单步派发即可后台并行；`child_task` 的查询和派发都不放进同步并行分支。`receipt` 按收发归属授权；第三方可从有权读取的任务步骤回执核对。
   - 成员列表默认查询本次任务树，可用 `{"tool":"child_task","params":{"action":"list","scope":"history","offset":0,"limit":20}}` 查本会话此前直接派发的成员。按 `has_more` 和 `next_offset` 翻页。用 `status` 加 `child_run_id` 查单个成员。
   - 用 `{"tool":"child_task","params":{"action":"read_agent_result","child_run_id":"成员ID","view":"steps","limit":30}}` 查已保存步骤；把 `next_after_seq` 传为 `after_seq` 翻页。要核实某条回执，传相同成员 ID、`view:"step_output"` 和步骤中的 `output_id`。查看交付用 `view:"result"`，按 `next_offset` 续读。
   - 续跑或用户调整目标时，可先用 `status` 看成员的实际进展；旧成员可用 `list(scope=history)` 查找，再用 `read_agent_result(view=steps/result)` 核对做过什么、是否留有结论。已有证据仍适用就沿用；任务取舍可记录到现有计划或待办。中断且无结论的旧审查不能当作通过，也不能拿旧 ID 继续等待；按当前要求提交新的审查尝试。
   - **回复示例**（用收到的发送方 ID 和消息 ID 替换示例值，可在 `data` 里附原消息引用）：
     ```json
     {"tool":"child_task","params":{"action":"send","target":"发送方任务ID","message":"确认使用相同的重试键","data":{"in_reply_to":"原消息ID"}}}
     ```
