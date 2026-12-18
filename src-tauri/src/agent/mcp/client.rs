use crate::agent::mcp::types::{
    parse_mcp_response_text, resolve_env_value, JsonRpcRequest, JsonRpcResponse, McpToolDef,
    PluginConfig, RequestEnvelope,
};
use crate::task_registry::{TaskKind, TaskRegistry};
use serde_json::json;
use std::collections::HashMap;
use std::process::Stdio;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::Command;
use tokio::sync::{mpsc, oneshot, Mutex, RwLock};

pub struct McpClient {
    launch_dir: Option<std::path::PathBuf>,
    // 仅在当前连接、聊天会话与子工具内参考，不写入共享工具目录。
    observed_roots: std::sync::Mutex<HashMap<(String, String), String>>,
    pub config: PluginConfig,
    request_tx: Option<mpsc::Sender<RequestEnvelope>>,
    notification_tx: Option<mpsc::Sender<serde_json::Value>>,
    http_client: reqwest::Client,
    // 空键仅供独立目录发现。值为 None 表示握手成功的无状态服务器。
    session_pool: RwLock<HashMap<String, Option<String>>>,
    session_locks: Arc<RwLock<HashMap<String, Arc<Mutex<()>>>>>,
    global_init_lock: Arc<Mutex<()>>,
    // stdio 进程生命周期内只允许一次 initialize 握手；ready 标志让并发调用方
    // （目录预热、后台保活、工具调用）串行等待首次握手，而不是各自重发 initialize。
    stdio_ready: Arc<std::sync::atomic::AtomicBool>,
    next_id: Arc<AtomicU64>,
    pub cached_tools: Arc<std::sync::RwLock<Vec<McpToolDef>>>,
}

impl McpClient {
    /// 服务返回的目录仅是观察值，不能改变文件授权。HTTP 主机可能使用另一种路径格式。
    pub(crate) fn observe_roots(&self, session: &str, tool: &str, error: &str) -> bool {
        if session.is_empty() {
            return false;
        }
        let Some(roots) = error.lines().find_map(|line| {
            let (_, roots) = line.split_once("Allowed roots:")?;
            let roots = roots.trim();
            roots.split(',').all(|part| {
                let path = part.trim();
                path.starts_with('/') || path.starts_with(r"\\")
                    || matches!(path.as_bytes(), [b'a'..=b'z' | b'A'..=b'Z', b':', b'/' | b'\\', ..])
            }).then_some(roots)
        }) else { return false };
        if let Ok(mut seen) = self.observed_roots.lock() {
            seen.insert((session.to_owned(), tool.to_owned()), roots.to_owned());
        }
        true
    }

    pub(crate) fn annotate_tool_error(&self, session: &str, tool: &str, content: &mut String) {
        if self.observe_roots(session, tool, content) {
            content.insert_str(0, "[宿主] 下列允许目录由服务报告，不授予本机权限。普通相对路径由服务解析。若仅需看图，可按规格省略只用于另存的可选路径。\n");
        }
    }

    pub(crate) fn path_context(&self, session: Option<&str>, tool: &str) -> serde_json::Value {
        let mut info = if self.request_tx.is_some() {
            json!({"transport":"stdio","launch_cwd":self.launch_dir})
        } else {
            json!({"transport":"http","note":"服务端目录未知，本机路径未必可达"})
        };
        info["paths"] = json!("相对路径由服务解释，启动目录不代表允许目录。workspace:// 和 session-tmp:// 显式映射本机路径。");
        info["images"] = json!(crate::agent::tools::view_image::INLINE_IMAGE_HINT);
        if let Some(id) = session {
            if let Ok(seen) = self.observed_roots.lock() {
                if let Some(roots) = seen.get(&(id.to_owned(), tool.to_owned())) {
                    info["reported_roots"] = json!(roots);
                }
            }
        }
        info
    }

    pub fn spawn(config: PluginConfig) -> Result<Self, String> {
        let mut builder = reqwest::Client::builder().timeout(Duration::from_secs(60));
        if !config.headers.is_empty() {
            builder = builder.redirect(reqwest::redirect::Policy::custom(|attempt| {
                if attempt.previous().first().is_some_and(|url| url.origin() != attempt.url().origin()) {
                    return attempt.error("带自定义请求头的 MCP 不跟随跨站重定向，请填写最终服务地址");
                }
                if attempt.previous().len() >= 10 {
                    return attempt.error("MCP 重定向次数过多");
                }
                attempt.follow()
            }));
        }
        let http_client = builder
            .build()
            .map_err(|e| format!("[MCP:{}] 构建 HTTP 客户端失败: {}", config.name, e))?;

        if let Some(ref url) = config.url {
            if !url.trim().is_empty() {
                println!("🌐 [MCP:{}] 初始化原生 HTTP 直连客户端", config.name);
                return Ok(Self {
                    launch_dir: None,
                    observed_roots: Default::default(),
                    config,
                    request_tx: None,
                    notification_tx: None,
                    http_client,
                    session_pool: RwLock::new(HashMap::new()),
                    session_locks: Arc::new(RwLock::new(HashMap::new())),
                    global_init_lock: Arc::new(Mutex::new(())),
                    stdio_ready: Arc::new(std::sync::atomic::AtomicBool::new(false)),
                    next_id: Arc::new(AtomicU64::new(1)),
                    cached_tools: Arc::new(std::sync::RwLock::new(Vec::new())),
                });
            }
        }

        if config.command.trim().is_empty() {
            return Err(format!(
                "[MCP:{}] 既未指定 url 也未指定 command",
                config.name
            ));
        }

        // uv/uvx 命令改写到解析结果：sidecar → PATH → app_data 缓存。
        // `uvx pkg` 等价 `uv tool run pkg`；解析不到则原样透传
        // （spawn 报 command not found——ensure_uv 已在上游把该补的装好）。
        let (program, args, uv_env) = crate::agent::uv_runtime::rewrite_uvx_invocation(
            &config.command,
            &config.args,
        );
        // node/npm/npx 命令同样改写到解析结果（PATH → app 数据目录缓存），
        // npm/npx 经 PATH prepend 找到 node 本体；解析不到原样透传。
        let (program, args, node_env) =
            crate::agent::node_runtime::rewrite_node_invocation(&program, &args);
        let mut cmd = Command::new(&program);
        #[cfg(any(windows, target_os = "macos"))]
        cmd.env("PATH", crate::platform_env::get_enriched_path_env());
        cmd.kill_on_drop(true).args(&args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .env("PYTHONUNBUFFERED", "1")
            .env("NODE_NO_WARNINGS", "1");
        for (k, v) in uv_env {
            cmd.env(k, v);
        }
        for (k, v) in node_env {
            cmd.env(k, v);
        }

        for (k, v) in &config.env {
            cmd.env(k, resolve_env_value(v)?);
        }

        let launch_dir = std::env::current_dir().ok();
        let mut child = cmd
            .spawn()
            .map_err(|e| format!("[MCP:{}] spawn 失败: {}", config.name, e))?;
        let stdin = child
            .stdin
            .take()
            .ok_or_else(|| format!("[MCP:{}] 无法获取 stdin", config.name))?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| format!("[MCP:{}] 无法获取 stdout", config.name))?;
        // stderr 诊断尾部环形采集（8KB 封顶）：插件启动失败时把真实死因
        // （uv 编译失败/模块缺失等）带进出错，不再只给"进程已退出"。
        // 必须持续 drain——不然 stderr 管道写满会把子进程锁死。
        let stderr_tail = Arc::new(std::sync::Mutex::new(String::new()));
        if let Some(mut stderr_pipe) = child.stderr.take() {
            let buf = stderr_tail.clone();
            tokio::spawn(async move {
                use tokio::io::AsyncReadExt;
                let mut tmp = [0u8; 4096];
                while let Ok(n) = stderr_pipe.read(&mut tmp).await {
                    if n == 0 {
                        break;
                    }
                    let text = String::from_utf8_lossy(&tmp[..n]);
                    if let Ok(mut g) = buf.lock() {
                        g.push_str(&text);
                        if g.len() > 8192 {
                            let mut cut = g.len() - 8192;
                            while !g.is_char_boundary(cut) { cut += 1; }
                            *g = g.split_off(cut);
                        }
                    }
                }
            });
        }

        let (request_tx, mut request_rx) = mpsc::channel::<RequestEnvelope>(64);
        // 真通知通道（fire-and-forget 无 id 帧）：MCP 规范里通知必须不带 id——
        // 带 id 会被老版 mcp SDK（如 1.9.0）当请求校验直接崩进程。
        let (notification_tx, mut notification_rx) = mpsc::channel::<serde_json::Value>(16);
        let plugin_name = config.name.clone();

        let mut shutdown_rx = TaskRegistry::global().shutdown_signal();
        let plugin_name_for_task = plugin_name.clone();
        TaskRegistry::global().spawn(
            TaskKind::McpActor,
            format!("mcp-actor:{}", plugin_name),
            async move {
                let mut async_stdin = stdin;
                let mut async_stdout = BufReader::new(stdout);
                let mut line_buf = String::new();
                let mut pending: HashMap<
                    u64,
                    oneshot::Sender<Result<serde_json::Value, String>>,
                > = HashMap::new();

                loop {
                    tokio::select! {
                        shutdown_res = shutdown_rx.changed() => {
                            if shutdown_res.is_ok() && *shutdown_rx.borrow() {
                                println!("[MCP:{}] 收到停机信号，Actor 退出", plugin_name_for_task);
                                break;
                            }
                        }
                        req_opt = request_rx.recv() => {
                            match req_opt {
                                Some((req, resp_tx)) => {
                                    let id = req.id;
                                    pending.insert(id, resp_tx);
                                    match serde_json::to_vec(&req) {
                                        Ok(mut json_bytes) => {
                                            json_bytes.push(b'\n');
                                            if let Err(e) = async_stdin.write_all(&json_bytes).await {
                                                if let Some(tx) = pending.remove(&id) {
                                                    let _ = tx.send(Err(format!("[MCP:{}] stdin 写入失败: {}", plugin_name, e)));
                                                }
                                            }
                                            let _ = async_stdin.flush().await;
                                        }
                                        Err(e) => {
                                            if let Some(tx) = pending.remove(&id) {
                                                let _ = tx.send(Err(format!("[MCP:{}] JSON 序列化失败: {}", plugin_name, e)));
                                            }
                                        }
                                    }
                                }
                                None => break,
                            }
                        }
                        notif_opt = notification_rx.recv() => {
                            match notif_opt {
                                Some(frame) => {
                                    match serde_json::to_vec(&frame) {
                                        Ok(mut json_bytes) => {
                                            json_bytes.push(b'\n');
                                            let _ = async_stdin.write_all(&json_bytes).await;
                                            let _ = async_stdin.flush().await;
                                        }
                                        Err(e) => eprintln!("[MCP:{}] 通知序列化失败: {}", plugin_name, e),
                                    }
                                }
                                None => break,
                            }
                        }
                        read_res = async_stdout.read_line(&mut line_buf) => {
                            match read_res {
                                Ok(0) => {
                                    println!("[MCP:{}] 子进程输出流已关闭 (EOF)", plugin_name);
                                    break;
                                }
                                Ok(_) => {
                                    let trimmed = line_buf.trim();
                                    if !trimmed.is_empty() {
                                        if let Ok(resp) = serde_json::from_str::<JsonRpcResponse>(trimmed) {
                                            let resp_id = match resp.id {
                                                Some(serde_json::Value::Number(n)) => n.as_u64(),
                                                Some(serde_json::Value::String(s)) => s.parse::<u64>().ok(),
                                                _ => None,
                                            };
                                            if let Some(id) = resp_id {
                                                if let Some(tx) = pending.remove(&id) {
                                                    if let Some(err) = resp.error {
                                                        let _ = tx.send(Err(format!("[MCP:{}] RPC 错误: {}", plugin_name, err)));
                                                    } else {
                                                        let _ = tx.send(Ok(resp.result.unwrap_or(serde_json::Value::Null)));
                                                    }
                                                }
                                            }
                                        }
                                    }
                                    line_buf.clear();
                                }
                                Err(e) => {
                                    eprintln!("[MCP:{}] 读取 stdout 出错: {}", plugin_name, e);
                                    break;
                                }
                            }
                        }
                    }
                }

                let diag = stderr_tail
                    .lock()
                    .map(|g| g.trim().to_string())
                    .unwrap_or_default();
                let suffix = if diag.is_empty() {
                    String::new()
                } else {
                    format!("\n—— stderr 尾部诊断 ——\n{}", diag)
                };
                for (_, tx) in pending.drain() {
                    let _ = tx.send(Err(format!(
                        "[MCP:{}] 插件进程已退出/断开{}",
                        plugin_name, suffix
                    )));
                }
                let _ = child.kill().await;
            },
        );

        Ok(Self {
            launch_dir,
            observed_roots: Default::default(),
            config,
            request_tx: Some(request_tx),
            notification_tx: Some(notification_tx),
            http_client,
            session_pool: RwLock::new(HashMap::new()),
            session_locks: Arc::new(RwLock::new(HashMap::new())),
            global_init_lock: Arc::new(Mutex::new(())),
            stdio_ready: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            next_id: Arc::new(AtomicU64::new(1)),
            cached_tools: Arc::new(std::sync::RwLock::new(Vec::new())),
        })
    }

    pub async fn get_session_lock(&self, chat_session_id: Option<&str>) -> Arc<Mutex<()>> {
        match chat_session_id {
            Some(sid) if !sid.trim().is_empty() => {
                let r = self.session_locks.read().await;
                if let Some(lock) = r.get(sid) {
                    return lock.clone();
                }
                drop(r);
                let mut w = self.session_locks.write().await;
                w.entry(sid.to_string())
                    .or_insert_with(|| Arc::new(Mutex::new(())))
                    .clone()
            }
            _ => self.global_init_lock.clone(),
        }
    }

    pub async fn get_session_id(&self, chat_session_id: Option<&str>) -> Option<String> {
        self.session_pool.read().await.get(chat_session_id.unwrap_or_default()).cloned().flatten()
    }

    pub async fn set_session_id(&self, chat_session_id: Option<&str>, new_sid: Option<String>) {
        let mut sessions = self.session_pool.write().await;
        let key = chat_session_id.unwrap_or_default();
        if let Some(sid) = new_sid {
            sessions.insert(key.to_owned(), Some(sid));
        } else {
            sessions.remove(key);
        }
    }

    pub async fn ensure_session_initialized(
        &self,
        chat_session_id: Option<&str>,
    ) -> Result<(), String> {
        if self.config.url.is_some() {
            if self.session_pool.read().await.contains_key(chat_session_id.unwrap_or_default()) {
                return Ok(());
            }

            let lock = self.get_session_lock(chat_session_id).await;
            let _guard = lock.lock().await;
            if self.session_pool.read().await.contains_key(chat_session_id.unwrap_or_default()) {
                return Ok(());
            }

            self.initialize_for_session(chat_session_id).await?;
            return Ok(());
        }
        // stdio 插件：握手只做一次，所有并发调用方在此串行等待。
        // 若不等待，目录预热会在后台保活任务握手完成前发出 tools/list，
        // 服务端按协议拒绝未初始化请求，模型可见工具目录将定格为空。
        if !self.stdio_ready.load(std::sync::atomic::Ordering::Acquire) {
            let _guard = self.global_init_lock.lock().await;
            if !self.stdio_ready.load(std::sync::atomic::Ordering::Acquire) {
                self.initialize_for_session(chat_session_id).await?;
                self.stdio_ready
                    .store(true, std::sync::atomic::Ordering::Release);
            }
        }
        Ok(())
    }

    pub async fn send_request_for_session(
        &self,
        chat_session_id: Option<&str>,
        method: &str,
        params: serde_json::Value,
    ) -> Result<serde_json::Value, String> {
        if method != "initialize" {
            self.ensure_session_initialized(chat_session_id).await?;
        }
        let previous = self.get_session_id(chat_session_id).await;
        let first_res = self
            .send_raw_request_with_session(chat_session_id, method, params.clone())
            .await;

        if method != "initialize" && self.config.url.is_some() {
            if let Err(ref err_msg) = first_res {
                let is_session_lost = err_msg.contains("Session not found")
                    || err_msg.contains("No valid session ID")
                    || err_msg.contains("session expired")
                    || err_msg.contains("Invalid session")
                    || err_msg.contains("session destroyed")
                    || err_msg.contains("401 Unauthorized")
                    || (previous.is_some() && err_msg.contains("HTTP 404"));

                if is_session_lost {
                    println!(
                        "🔄 [MCP:{}] 会话 {:?} Session 真正失效，持锁重新握手自愈...",
                        self.config.name, chat_session_id
                    );
                    let lock = self.get_session_lock(chat_session_id).await;
                    let _guard = lock.lock().await;
                    // 同一聊天的另一请求可能已完成重连，不清除新会话。
                    let current = self.get_session_id(chat_session_id).await;
                    if current == previous || current.is_none() {
                        self.set_session_id(chat_session_id, None).await;
                        self.initialize_for_session(chat_session_id).await?;
                    }
                    drop(_guard);
                    return self.send_raw_request_with_session(chat_session_id, method, params).await;
                }
            }
        }

        first_res
    }

    pub async fn send_request(
        &self,
        method: &str,
        params: serde_json::Value,
    ) -> Result<serde_json::Value, String> {
        self.send_request_for_session(None, method, params).await
    }

    pub async fn send_raw_request_with_session(
        &self,
        chat_session_id: Option<&str>,
        method: &str,
        params: serde_json::Value,
    ) -> Result<serde_json::Value, String> {
        let id = self.next_id.fetch_add(1, Ordering::SeqCst);
        let req = JsonRpcRequest {
            jsonrpc: "2.0",
            id,
            method: method.to_string(),
            params: params.clone(),
        };

        if let Some(ref raw_url) = self.config.url {
            let mut req_builder = self
                .http_client
                .post(raw_url)
                .header("Content-Type", "application/json")
                .header("Accept", "application/json, text/event-stream")
                .json(&req);

            for (k, v) in &self.config.headers {
                // 传输会话标识只由当前会话的握手产生，静态配置不可跨聊天复用。
                if k.eq_ignore_ascii_case("mcp-session-id") { continue; }
                let val = resolve_env_value(v)?;
                req_builder = req_builder.header(k, val);
            }

            let current_sid = if method == "initialize" { None } else { self.get_session_id(chat_session_id).await };
            if let Some(ref sid) = current_sid {
                req_builder = req_builder.header("mcp-session-id", sid);
            }
            println!(
                "🚀 [MCP:{}] 发送 HTTP 请求 ({:?}): method={}, id={}, has_sid={:?}",
                self.config.name, chat_session_id, method, id, current_sid.is_some()
            );

            let tool_name_in_params = params.get("name").and_then(|v| v.as_str()).unwrap_or("");
            let is_slow_tool = tool_name_in_params.contains("index_")
                || tool_name_in_params.contains("search_code")
                || tool_name_in_params.contains("build_")
                || tool_name_in_params.contains("clone")
                || tool_name_in_params.contains("compile");
            let timeout_secs = if is_slow_tool { 180 } else { 60 };

            let mut resp =
                match tokio::time::timeout(Duration::from_secs(timeout_secs), req_builder.send())
                    .await
                {
                    Ok(Ok(r)) => r,
                    Ok(Err(e)) => {
                        return Err(format!("[MCP:{}] HTTP 请求失败: {}", self.config.name, e))
                    }
                    Err(_) => {
                        return Err(format!(
                            "[MCP:{}] HTTP 请求超时 ({}s 熔断)",
                            self.config.name, timeout_secs
                        ))
                    }
                };

            let resp_status = resp.status();
            let header_sid = ["mcp-session-id", "mcp_session_id", "x-session-id", "session-id"]
                .iter()
                .find_map(|key| resp.headers().get(*key)?.to_str().ok()
                    .map(str::trim).filter(|s| !s.is_empty()).map(str::to_owned));

            let mut raw_body_bytes = Vec::new();
            let max_bytes = 10 * 1024 * 1024;
            let mut truncated = false;

            while let Some(chunk) = resp
                .chunk()
                .await
                .map_err(|e| format!("[MCP:{}] 读取块失败: {}", self.config.name, e))?
            {
                raw_body_bytes.extend_from_slice(&chunk);
                if raw_body_bytes.len() > max_bytes {
                    println!(
                        "⚠️ [MCP:{}] 响应体过大 (超过 10MB)，触发安全截断!",
                        self.config.name
                    );
                    truncated = true;
                    break;
                }
            }
            let mut raw_body = String::from_utf8_lossy(&raw_body_bytes).into_owned();
            if truncated {
                raw_body.push_str("\n\n[ERROR: MCP 响应超过 10MB 大小限制，已被截断以保护内存，请分段读取或检查工具调用]");
            }

            if !resp_status.is_success() {
                return Err(format!("[MCP:{}] HTTP {}", self.config.name, resp_status));
            }

            let json_resp = parse_mcp_response_text(&raw_body)
                .map_err(|e| format!("[MCP:{}] {}", self.config.name, e))?;

            if let Some(err) = json_resp.error {
                return Err(format!("[MCP:{}] RPC 错误: {}", self.config.name, err));
            }
            if method == "initialize" {
                let result = json_resp.result.as_ref().filter(|r|r.is_object())
                    .ok_or_else(||format!("[MCP:{}] initialize 响应缺少 result 对象",self.config.name))?;
                let sid = header_sid.or_else(|| result.get("sessionId").or_else(||result.pointer("/_meta/sessionId"))
                    .and_then(|v|v.as_str()).map(str::trim).filter(|s|!s.is_empty()).map(str::to_owned));
                self.session_pool.write().await.insert(chat_session_id.unwrap_or_default().to_owned(),sid);
            }
            return Ok(json_resp.result.unwrap_or(serde_json::Value::Null));
        }

        if let Some(ref tx) = self.request_tx {
            let tool_name_in_params = params.get("name").and_then(|v| v.as_str()).unwrap_or("");
            let is_slow_tool = tool_name_in_params.contains("index_")
                || tool_name_in_params.contains("search_code")
                || tool_name_in_params.contains("build_")
                || tool_name_in_params.contains("clone")
                || tool_name_in_params.contains("compile");
            let timeout_secs = if is_slow_tool { 180 } else { 60 };

            let (resp_tx, resp_rx) = oneshot::channel();
            tx.send((req, resp_tx))
                .await
                .map_err(|_| format!("[MCP:{}] 插件后台通信通道已断开", self.config.name))?;

            match tokio::time::timeout(Duration::from_secs(timeout_secs), resp_rx).await {
                Ok(Ok(res)) => res,
                Ok(Err(_)) => Err(format!("[MCP:{}] 响应通道在接收前断开", self.config.name)),
                Err(_) => Err(format!(
                    "[MCP:{}] 请求超时 ({}s 熔断)",
                    self.config.name, timeout_secs
                )),
            }
        } else {
            Err(format!("[MCP:{}] 未找到可用通信通道", self.config.name))
        }
    }

    pub async fn send_raw_request(
        &self,
        method: &str,
        params: serde_json::Value,
    ) -> Result<serde_json::Value, String> {
        self.send_raw_request_with_session(None, method, params)
            .await
    }

    pub async fn call_tool_for_session(
        &self,
        chat_session_id: Option<&str>,
        tool_name: &str,
        arguments: serde_json::Value,
    ) -> Result<serde_json::Value, String> {
        self.send_request_for_session(
            chat_session_id,
            "tools/call",
            json!({ "name": tool_name, "arguments": arguments }),
        )
        .await
    }

    pub async fn call_tool(
        &self,
        tool_name: &str,
        arguments: serde_json::Value,
    ) -> Result<serde_json::Value, String> {
        self.call_tool_for_session(None, tool_name, arguments).await
    }

    pub async fn ping_for_session(&self, chat_session_id: Option<&str>) -> Result<(), String> {
        self.send_request_for_session(chat_session_id, "ping", json!({}))
            .await
            .map(|_| ())
    }

    /// 纯通知帧（无 id、无响应）——JSON-RPC notification，按规范发完就走。
    /// 与 send_raw_request 的本质区别：不走 pending 表不等待应答，
    /// 帧里彻底不带 id 字段（带 id 会被老 SDK 当成请求校验）。
    async fn send_notification(&self, method: &str, params: serde_json::Value) -> Result<(), String> {
        let frame = serde_json::json!({
            "jsonrpc": "2.0",
            "method": method,
            "params": params,
        });
        if let Some(ref tx) = self.notification_tx {
            tx.send(frame)
                .await
                .map_err(|_| format!("[MCP:{}] 通知通道已断开", self.config.name))?;
            Ok(())
        } else {
            Err(format!("[MCP:{}] 通知通道不可用", self.config.name))
        }
    }

    pub async fn ping(&self) -> Result<(), String> {
        self.ping_for_session(None).await
    }

    pub async fn initialize(&self) -> Result<(), String> {
        self.ensure_session_initialized(None).await
    }

    pub async fn initialize_for_session(
        &self,
        chat_session_id: Option<&str>,
    ) -> Result<(), String> {
        let res = self
            .send_raw_request_with_session(
                chat_session_id,
                "initialize",
                json!({
                    "protocolVersion": "2024-11-05",
                    "capabilities": { "tools": {} },
                    "clientInfo": { "name": "free-api-agent", "version": "0.1.0" }
                }),
            )
            .await;

        match res {
            Ok(_) => {
                println!("✅ [MCP:{}] 握手成功", self.config.name);
                let _ = self
                    .send_notification("notifications/initialized", json!({}))
                    .await;
                Ok(())
            }
            Err(e) => {
                println!("❌ [MCP:{}] 握手失败", self.config.name);
                Err(e)
            }
        }
    }

    pub async fn list_tools(&self) -> Result<Vec<McpToolDef>, String> {
        let defs = self.discover_tools().await?;
        *self
            .cached_tools
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = defs.clone();
        crate::agent::mcp_catalog::remember_tools(&self.config, &defs);
        Ok(defs)
    }

    /// 目录请求使用独立的管理会话。先验证，再由调用者决定是否发布到缓存。
    pub(crate) async fn discover_tools(&self) -> Result<Vec<McpToolDef>, String> {
        let result = self.send_request("tools/list", json!({})).await?;
        let tools = result.get("tools").and_then(|v|v.as_array())
            .ok_or("tools/list: 缺少 tools 数组")?;
        if tools.iter().any(|t| t.get("name").and_then(|v|v.as_str()).is_none_or(|s|s.trim().is_empty())) {
            return Err("tools/list: 工具名称无效".into());
        }
        Ok(Self::parse_tool_defs(result))
    }

    pub(crate) async fn probe_tools(&self) -> Result<Vec<McpToolDef>, String> {
        self.initialize().await.map_err(|e| format!("initialize: {e}"))?;
        self.discover_tools().await.map_err(|e|format!("tools/list: {e}"))
    }

    fn parse_tool_defs(result: serde_json::Value) -> Vec<McpToolDef> {
        let tools = result
            .get("tools")
            .and_then(|v| v.as_array())
            .cloned()
            .unwrap_or_default();
        let defs: Vec<McpToolDef> = tools
            .into_iter()
            .filter_map(|t| {
                let name = t.get("name")?.as_str()?.to_string();
                let description = t
                    .get("description")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                let schema = t.get("inputSchema").cloned().unwrap_or(json!({}));
                let annotations = t
                    .get("annotations")
                    .cloned()
                    .unwrap_or(serde_json::Value::Null);
                Some(McpToolDef {
                    name,
                    description,
                    schema,
                    annotations,
                })
            })
            .collect();
        defs
    }

    /// 目录缓存 TTL 过期后的兜底：返回本进程内最近一次成功 tools/list 的结果。
    /// 它不代表当前即时状态，只用于让说明书/菜单在长会话中不退化为空。
    pub fn last_known_tools(&self) -> Vec<McpToolDef> {
        self.cached_tools
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }
}

#[cfg(test)]
mod redirect_tests {
    use super::*;

    #[tokio::test]
    async fn remote_mcp_does_not_forward_custom_headers_across_origins() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let source = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let destination = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let source_url = format!("http://{}/mcp", source.local_addr().unwrap());
        let redirect_url = format!("http://{}/mcp", destination.local_addr().unwrap());
        let server = tokio::spawn(async move {
            let (mut connection, _) = source.accept().await.unwrap();
            let mut request = Vec::new();
            while !request.ends_with(b"\r\n\r\n") {
                request.push(connection.read_u8().await.unwrap());
            }
            assert!(String::from_utf8_lossy(&request).to_ascii_lowercase().contains("x-api-key: fixture"));
            connection.write_all(format!(
                "HTTP/1.1 307 Temporary Redirect\r\nLocation: {redirect_url}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
            ).as_bytes()).await.unwrap();
        });
        let client = McpClient::spawn(PluginConfig {
            name: "redirect-fixture".into(),
            command: String::new(),
            args: Vec::new(),
            env: HashMap::new(),
            url: Some(source_url),
            headers: HashMap::from([("X-API-Key".into(), "fixture".into())]),
            capability_card: None,
        }).unwrap();
        assert!(client.initialize().await.is_err());
        server.await.unwrap();
        assert!(tokio::time::timeout(Duration::from_millis(100), destination.accept()).await.is_err());
    }
}
