
### 常用参数示例
各例独立，尖括号换成实际回执值，文件与证据仅示范格式。

**专项咨询与正式审查**
- 专项咨询用 `ad_hoc`。省略 `review_purpose` 走正式方案审查，不要填 `plan_review`。背景、摘要和问题不能代替证据。
- 已读文件用 `evidence_refs`，代码或日志片段用 `evidence_excerpt`，项目受管资源用 `resource_ids`（最多两个 ID，禁填路径）。批量用 `params.dispatches`，每项各带问题和证据，全批用途一致。
`{"tool":"child_reviewer","params":{"action":"investigate","review_purpose":"ad_hoc","question":"空列表时导出按钮仍可点击吗？","evidence_refs":["src/List.vue"]}}`
`{"tool":"child_reviewer","params":{"action":"investigate","review_purpose":"ad_hoc","question":"这个判断会把数值 0 当成缺失吗？","evidence_excerpt":"if (!value) return '未填写';"}}`

**会话数据**
- 创建必填 `kind`，`label` 默认同 kind。用回执的 `resource.resource_id` 或从 `list_resources` 查 ID，禁用名称或路径替代。
`{"tool":"task_store","params":{"action":"create_resource","kind":"checks","label":"页面检查结果"}}`
- `records` 是非空数组，每批最多 1000 条。需要后续更新时给每条记录稳定的 `record_key`，也可用 `id` 或 `key`。同键写入替换整条记录，保留需要的旧字段。
`{"tool":"task_store","params":{"action":"upsert_records","resource_id":"<资源ID>","records":[{"record_key":"empty","result":"已隐藏导出按钮"}]}}`
`{"tool":"task_store","params":{"action":"list_records","resource_id":"<资源ID>","offset":0,"limit":20}}`

**人工提问**
- 普通提问用 `params.message`。`params.form.kind` 单选用 `single_select`，多选用 `multi_select`，选项 ID 用唯一字符串。提问会暂停当前执行，普通选择不授予方案审批或终审豁免。
`{"tool":"ask_human","params":{"message":"希望按哪个口径汇总？","form":{"kind":"single_select","title":"汇总口径","options":[{"id":"order","label":"按订单"},{"id":"user","label":"按用户去重"}]}}}`
- 确认、文本、文件分别用 `confirm`、`text`、`file_picker`。标题用 `title`，输入提示用 `placeholder`。自定义表单见 ask_human 手册。

**协作与回收**
- `child_task` 省略动作会派发，列成员显式用 `list`。逐次单独派发，每次传清楚的 `task`。不放进 parallel，也不用 dispatches。确认回执已受理再使用返回的子任务 ID。
`{"tool":"child_task","params":{"action":"dispatch","profile":"worker","task":"只读核对 src/List.vue 空列表分支，返回实际条件和行号。"}}`
- 消息收件人写在 `target`。`send` 给同树成员发消息，子任务可用 `parent` 回复上级。`ask` 只向同树已成功结束的子任务发起只读追问。两者至少提供非空消息 `message`、结构化 `data` 或非空字符串数组 `refs` 中的一项。
`{"tool":"child_task","params":{"action":"send","target":"<子任务ID>","message":"请区分空列表与请求失败，附对应代码位置。"}}`
`{"tool":"child_task","params":{"action":"ask","target":"<已成功结束的子任务ID>","message":"之前的结论覆盖加载中状态吗？"}}`
- 消息回执用 `receipt(message_id)`。等自己的信箱用不带 ID 的 `wait`，查看来信可用 `inbox`。等待指定成员或回收结果时改传 `child_run_id`。查询步骤只供查看，不能代替回收。
`{"tool":"child_task","params":{"action":"wait"}}`
`{"tool":"child_task","params":{"action":"read_agent_result","child_run_id":"<子任务ID>","view":"steps","limit":3}}`
`{"tool":"child_task","params":{"action":"result","child_run_id":"<子任务ID>"}}`

**并行回查**
- 用本批 output_id 和回执中的原始分支 ID 展开一项，翻页时保留二者。
`{"tool":"get_step_output","params":{"output_id":"<本批回执ID>","branch_id":"user_service"}}`
