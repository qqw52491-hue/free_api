//! 一次性图片注入的共享内核：单步与复合分支共用路径、格式和大小检查。
//! 注入的图片只进入本次派发的内存队列，不写入对话历史。MCP 原始回执仍按原有规则归档。
use crate::agent::types::DispatchResult;
use serde_json::Value;
use std::path::Path;
use std::sync::{Arc, Mutex};

pub(crate) type PendingImageQueue = Arc<Mutex<Vec<(String, String)>>>;

/// 单张图片文件大小上限（base64 后约 ×1.34，留足提供商侧余量）。
const MAX_IMAGE_BYTES: u64 = 8 * 1024 * 1024;

/// 视觉 API 只认位图；svg/ico/其他扩展一律拒收。
fn image_mime_for(path: &Path) -> Option<&'static str> {
    match path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_lowercase()
        .as_str()
    {
        "png" => Some("image/png"),
        "jpg" | "jpeg" => Some("image/jpeg"),
        "webp" => Some("image/webp"),
        "gif" => Some("image/gif"),
        "bmp" => Some("image/bmp"),
        _ => None,
    }
}

/// 纯逻辑核：路径白名单解析 → 位图格式/大小校验 → base64 编码。
/// 成功返回 (display_path, data_url, size_bytes)；失败返回 (stderr, route)。
/// 与 local_file 读取同一权限：workspace ∪ session tmp ∪ 显式附加目录 ∪ skills。
pub(crate) fn resolve_and_encode_image(
    raw_path: &str,
    workspace_dir: &Path,
    session_id: &str,
) -> Result<(String, String, u64), (String, &'static str)> {
    let resolved = crate::agent::path_guard::ensure_readable_path(
        raw_path,
        workspace_dir,
        Some(session_id),
        false,
    )
    .map_err(|e| (format!("{e}\n本次未读取图片。若是 MCP 截图或其他图片，可按该工具规格请求内嵌图片，或选择双方均可读取的目录。"), "view_image:path_denied"))?;

    if !resolved.canonical_path.is_file() {
        return Err((
            format!("❌ 文件不存在: {}", resolved.display_path),
            "view_image:not_found",
        ));
    }

    let mime = image_mime_for(&resolved.canonical_path).ok_or_else(|| {
        (
            format!(
                "❌ 不是可注入的位图格式: {}（支持 png/jpg/jpeg/webp/gif/bmp；视频请 ffmpeg 抽帧后再看）",
                resolved.display_path
            ),
            "view_image:not_image",
        )
    })?;

    let size = std::fs::metadata(&resolved.canonical_path)
        .map_err(|e| (format!("❌ 无法读取文件元数据: {}", e), "view_image:io"))?
        .len();
    if size > MAX_IMAGE_BYTES {
        return Err((
            format!(
                "❌ 图片过大（{} 字节 > 8MB 上限）。请压缩/缩放后再看（如 ffmpeg -i in.png -vf scale=960:-1 out.jpg）。",
                size
            ),
            "view_image:too_large",
        ));
    }

    let bytes = std::fs::read(&resolved.canonical_path)
        .map_err(|e| (format!("❌ 读取文件失败: {}", e), "view_image:io"))?;

    use base64::Engine;
    let b64 = base64::engine::general_purpose::STANDARD.encode(&bytes);
    let data_url = format!("data:{};base64,{}", mime, b64);
    Ok((resolved.display_path, data_url, size))
}

pub(crate) fn dispatch(
    params: &Value,
    workspace: Option<&Path>,
    session_id: &str,
    pending: &PendingImageQueue,
) -> DispatchResult {
    let fail = |stderr: String, route: &str| DispatchResult {
        view: None,
        stdout: String::new(),
        stderr,
        success: false,
        route: route.to_string(),
    };
    let raw_path = params
        .get("path")
        .or_else(|| params.get("file"))
        .or_else(|| params.get("file_path"))
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim();
    if raw_path.is_empty() {
        return fail(
            "❌ 缺少必填参数 path（图片文件路径）".to_string(),
            "view_image:missing",
        );
    }
    let Some(workspace) = workspace else {
        return fail(
            "❌ view_image 未提供工作区，尚未读取图片。".to_string(),
            "view_image:no_workspace",
        );
    };
    let (display_path, data_url, size) =
        match resolve_and_encode_image(raw_path, workspace, session_id) {
            Ok(image) => image,
            Err((stderr, route)) => return fail(stderr, route),
        };
    let mut images = match pending.lock() {
        Ok(images) => images,
        Err(_) => {
            return fail(
                "❌ 图片暂存队列不可用，尚未注入图片。".to_string(),
                "view_image:queue_error",
            )
        }
    };
    images.push((
        format!(
            "【view_image】你请求查看的图片: {}（{} 字节）",
            display_path, size
        ),
        data_url,
    ));
    DispatchResult {
        view: None,
        stdout: format!("✅ 图片已注入下一次调用：{}（{} 字节，执行方仅当轮可见，最近一批图片可随阶段审查或终审首轮发送；关键信息请写进步骤文本，需再看请重新调用）。", display_path, size),
        stderr: String::new(), success: true, route: "view_image".to_string(),
    }
}

pub(crate) const INLINE_IMAGE_HINT: &str =
    "需要看图时按工具规格优先请求内嵌位图（image 或图片资源 blob）。仅返回路径或链接不会注入图片。若文件名或路径仅用于另存且可选，可省略。保留明确的保存要求。";

// A file reference can guide the next call. It never authorizes a file read.
pub(crate) fn image_reference(block: &Value) -> bool {
    match block["type"].as_str() {
        Some("resource_link") => block["mimeType"].as_str().is_some_and(|s| s.starts_with("image/")),
        Some("text") => block["text"].as_str().is_some_and(|text| {
            text.lines().any(|line| {
                let line = line.trim();
                let target = line.rsplit_once("](").and_then(|(_, tail)| tail.strip_suffix(')'))
                    .unwrap_or(line);
                target.len() < 2048 && image_mime_for(Path::new(target)).is_some()
            })
        }),
        _ => false,
    }
}

// Only process inline MCP content. Never open paths, resource links or URLs from a server.
pub(crate) fn enqueue_mcp_images(
    result: &Value,
    service: &str,
    tool: &str,
    pending: &PendingImageQueue,
    text: &mut String,
) {
    let mut notice = String::new();
    let mut count = 0;
    for (index, block) in result["content"]
        .as_array()
        .into_iter()
        .flatten()
        .enumerate()
    {
        let (media, key) = match block["type"].as_str() {
            Some("image") => (block, "data"),
            Some("resource_link")
                if block["mimeType"]
                    .as_str()
                    .is_some_and(|s| s.starts_with("image/")) =>
            {
                notice.push_str(&format!(
                    "第 {} 个内容块仅含图片链接，未读取链接。",
                    index + 1
                ));
                continue;
            }
            Some("resource")
                if block["resource"]["mimeType"]
                    .as_str()
                    .is_some_and(|s| s.starts_with("image/")) =>
            {
                (&block["resource"], "blob")
            }
            _ => continue,
        };
        let n = index + 1;
        let outcome = inline_bitmap(media, key).and_then(|url| {
            pending.lock().map_err(|_| "图片暂存队列不可用")?.push((
                format!("【MCP 图片】{service}/{tool} 返回的第 {n} 个内容块"),
                url,
            ));
            Ok(())
        });
        match outcome {
            Ok(()) => count += 1,
            Err(reason) => notice.push_str(&format!("第 {n} 个内容块未注入图片（{reason}）。")),
        }
    }
    if count > 0 {
        notice.push_str(&format!(
            "{count} 张 MCP 图片已排入下一次模型调用，仅当轮可见。最近一批图片可随阶段审查或终审首轮发送。"
        ));
    }
    if count == 0 && result["content"].as_array().is_some_and(|blocks| blocks.iter().any(image_reference)) {
        notice.push_str("本次未注入图片，路径或链接不会自动读取。");
        notice.push_str(INLINE_IMAGE_HINT);
    }
    if !notice.is_empty() {
        text.insert_str(0, &format!("[宿主] {notice}\n"));
    }
}

fn inline_bitmap(media: &Value, key: &str) -> Result<String, &'static str> {
    use base64::Engine;
    let data = media[key].as_str().ok_or("缺少图片数据")?;
    let limit = MAX_IMAGE_BYTES as usize;
    if data.len() > limit.div_ceil(3) * 4 {
        return Err("超过 8 MB");
    }
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(data)
        .map_err(|_| "base64 无效")?;
    if bytes.len() > limit {
        return Err("超过 8 MB");
    }
    let mime = match media["mimeType"].as_str() {
        Some("image/png") if bytes.starts_with(b"\x89PNG\r\n\x1a\n") => "image/png",
        Some("image/jpeg" | "image/jpg") if bytes.starts_with(b"\xff\xd8\xff") => "image/jpeg",
        Some("image/webp") if bytes.starts_with(b"RIFF") && bytes.get(8..12) == Some(b"WEBP") => {
            "image/webp"
        }
        Some("image/gif") if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") => {
            "image/gif"
        }
        Some("image/bmp") if bytes.starts_with(b"BM") => "image/bmp",
        _ => return Err("图片格式不支持或与文件头不符"),
    };
    Ok(format!("data:{mime};base64,{data}"))
}

/// 派发结束后交给当前 agent；即使其它分支失败，成功读取的图片仍可用于下一轮。
pub(crate) fn transfer_pending_images(
    pending: &PendingImageQueue,
    target: &mut Vec<(String, String)>,
) -> Result<(), String> {
    let mut images = pending
        .lock()
        .map_err(|_| "图片暂存队列不可用".to_string())?;
    target.extend(images.drain(..));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::resolve_and_encode_image;

    /// 真实图片文件全链路：工作区内 png → 解析 → data_url 编码正确。
    #[test]
    fn resolve_and_encode_real_png() {
        let dir = std::env::temp_dir().join(format!("fac-vi-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        // 1x1 红色 PNG（真实编码字节，非伪文件）
        let png: &[u8] = &[
            0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x48,
            0x44, 0x52, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00,
            0x00, 0x1F, 0x15, 0xC4, 0x89, 0x00, 0x00, 0x00, 0x0A, 0x49, 0x44, 0x41, 0x54, 0x78,
            0x9C, 0x63, 0xF8, 0xCF, 0xC0, 0x00, 0x00, 0x03, 0x01, 0x01, 0x00, 0xC9, 0xFE, 0x92,
            0xEF, 0x00, 0x00, 0x00, 0x00, 0x49, 0x45, 0x4E, 0x44, 0xAE, 0x42, 0x60, 0x82,
        ];
        std::fs::write(dir.join("pixel.png"), png).unwrap();

        let (display, data_url, size) =
            resolve_and_encode_image("pixel.png", &dir, "no-such-session").unwrap();
        assert_eq!(display, "pixel.png");
        assert_eq!(size, png.len() as u64);
        assert!(data_url.starts_with("data:image/png;base64,"));

        // 非位图扩展拒收
        std::fs::write(dir.join("vector.svg"), b"<svg/>").unwrap();
        let err = resolve_and_encode_image("vector.svg", &dir, "no-such-session").unwrap_err();
        assert_eq!(err.1, "view_image:not_image");

        // 越界路径拒收（白名单外）
        let err = resolve_and_encode_image("/etc/hosts", &dir, "no-such-session").unwrap_err();
        assert_eq!(err.1, "view_image:path_denied");

        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[cfg(test)]
mod integration_tests {
    use super::*;
    use crate::agent::context::SandwichContext;
    use crate::agent::dispatcher::run_agent_step_with_images;
    use crate::agent::mcp::PluginRegistry;
    use crate::agent::types::AgentInstruction;
    use crate::db::{init_db, DbState};
    use base64::Engine;
    use serde_json::json;
    use std::path::PathBuf;

    fn fixture() -> (PathBuf, DbState, String) {
        let root =
            std::env::temp_dir().join(format!("fac-image-dispatch-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&root).unwrap();
        let b64 = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+aX1sAAAAASUVORK5CYII=";
        let png = base64::engine::general_purpose::STANDARD
            .decode(b64)
            .unwrap();
        std::fs::write(root.join("a.png"), &png).unwrap();
        std::fs::write(root.join("b.png"), &png).unwrap();
        std::fs::write(root.join("probe.txt"), "image-adjacent-read-ok").unwrap();
        let db = DbState(Arc::new(Mutex::new(
            init_db(&PathBuf::from(":memory:")).unwrap(),
        )));
        (root, db, format!("data:image/png;base64,{b64}"))
    }

    fn run(root: &Path, db: &DbState, value: Value, queue: &PendingImageQueue) -> DispatchResult {
        let instruction: AgentInstruction = serde_json::from_value(value).unwrap();
        run_agent_step_with_images(
            db,
            "image-dispatch",
            &instruction,
            &PluginRegistry::new(),
            Some(root),
            queue,
            None,
            None,
        )
    }

    fn assert_handoff(queue: &PendingImageQueue, expected: usize, data_url: &str) {
        let mut ctx = SandwichContext::new("SYS".into(), "Goal".into());
        transfer_pending_images(queue, &mut ctx.pending_view_images).unwrap();
        assert!(queue.lock().unwrap().is_empty());
        assert_eq!(ctx.pending_view_images.len(), expected);
        ctx.remember_review_images(7);
        let messages = ctx.assemble_messages();
        let image_count = messages
            .iter()
            .filter_map(|m| m.content.as_array())
            .flat_map(|a| a.iter())
            .filter(|item| item["type"] == "image_url" && item["image_url"]["url"] == data_url)
            .count();
        assert_eq!(image_count, expected);
        assert!(ctx.turns_history.is_empty());
        assert!(!serde_json::to_string(&ctx).unwrap().contains(data_url));
        // call_llm_phase performs this clear once the request returns.
        ctx.pending_view_images.clear();
        let route = crate::agent::router::ModelRoutingConfig { vision:"review".into(), ..Default::default() };
        let mut review = SandwichContext::new("review".into(),"check".into());
        if let Some(images) = ctx.review_delivery(&route, "review") {
            images.inject(&mut review);
        }
        assert_eq!(review.pending_view_images.len(), usize::from(expected > 0));
        assert_eq!(serde_json::to_string(&review.assemble_messages()).unwrap().contains(data_url), expected > 0);
        assert!(!serde_json::to_string(&review).unwrap().contains(data_url));
        assert!(!serde_json::to_string(&ctx.assemble_messages())
            .unwrap()
            .contains(data_url));
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn mcp_stdio_images_reach_request_but_not_text_or_history() {
        use crate::agent::mcp::{McpClient, PluginConfig};
        let (root, db, url) = fixture();
        let b64 = url.split_once(',').unwrap().1.to_string();
        let script = r#"
import sys,json
for line in sys.stdin:
    req=json.loads(line)
    if 'id' not in req: continue
    result={"protocolVersion":"2024-11-05","capabilities":{"tools":{}},"serverInfo":{"name":"mock","version":"1"}}
    if req["method"] == "tools/call":
        result={"isError":req['params']['arguments'].get("fail",False),"content":[
            {"type":"text","text":"chart result"},
            {"type":"image","mimeType":"image/png","data":sys.argv[1]},
            {"type":"resource","resource":{"mimeType":"image/png","blob":sys.argv[1],"uri":"mock://img"}},
            {"type":"image","mimeType":"image/png","data":"broken"}]}
    print(json.dumps({"jsonrpc":"2.0","id":req["id"],"result":result}),flush=True)
"#;
        let cfg: PluginConfig = serde_json::from_value(
            json!({"name":"mock","command":"python3","args":["-u","-c",script,b64]}),
        )
        .unwrap();
        let mut registry = PluginRegistry::new();
        registry
            .clients
            .insert("mock".into(), Arc::new(McpClient::spawn(cfg).unwrap()));
        tokio::task::spawn_blocking(move || {
            for (input, expected) in [
                (json!({"tool":"mock/render_chart","params":{}}),2),
                (json!({"parallel":[{"tool":"mock/render_chart","params":{}},{"tool":"local_file","params":{"path":"probe.txt"}}]}),2),
                (json!({"commands":[{"tool":"mock/render_chart","params":{}},{"tool":"local_file","params":{"action":"read","path":"probe.txt"}}]}),2),
                (json!({"tool":"mock/render_chart","params":{"fail":true}}),0),
            ] {
                let queue = PendingImageQueue::default();
                let instruction = serde_json::from_value(input).unwrap();
                let result = run_agent_step_with_images(&db,"image-dispatch",&instruction,&registry,Some(&root),&queue,None,None);
                assert_eq!(result.success, expected > 0,"{}",result.stderr);
                assert!(!result.stdout.contains(&b64) && !result.stderr.contains(&b64));
                if expected > 0 {
                    assert!(result.stdout.contains("chart result") && result.stdout.contains("base64 无效"),"{}",result.stdout);
                }
                assert_handoff(&queue,expected,&url);
            }
            std::fs::remove_dir_all(root).unwrap();
        }).await.unwrap();
    }

    #[test]
    fn mcp_link_and_text_do_not_read_server_paths() {
        let (root, _, _) = fixture();
        let queue = PendingImageQueue::default();
        let mut text = root.join("a.png").display().to_string();
        let result = json!({"content":[{"type":"text","text":text},
            {"type":"resource_link","mimeType":"image/png","uri":format!("file://{text}")}]});
        enqueue_mcp_images(&result, "custom", "any_tool", &queue, &mut text);
        assert!(queue.lock().unwrap().is_empty());
        assert!(text.contains("仅含图片链接"));
        let result = json!({"content":[{"type":"text","text":"Result\n[download](../charts/a.png)"}]});
        let mut text = String::from("server response");
        enqueue_mcp_images(&result, "other", "plot", &queue, &mut text);
        assert!(text.contains("本次未注入图片") && text.contains("可省略"));
        assert!(text.ends_with("server response") && queue.lock().unwrap().is_empty());
        assert!(!image_reference(&json!({"type":"text","text":"[report](notes.md)"})));
        std::fs::remove_dir_all(root).unwrap();
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn parallel_images_reach_next_request_without_binary_in_tool_output() {
        let (root, db, url) = fixture();
        let queue = PendingImageQueue::default();
        let result = run(
            &root,
            &db,
            json!({"parallel":[
                {"tool":"view_image","command":{"path":"a.png"}},
                {"tool":"view_image","args":{"file":"b.png"}},
                {"tool":"local_shell","params":{"command":"printf image-adjacent-read-ok"}},
                {"tool":"local_file","command":{"path":"probe.txt"}},
                {"tool":"local_file","params":{"action":"read","path":"probe.txt"}}
            ]}),
            &queue,
        );
        assert!(result.success, "{}", result.stderr);
        assert!(result.stdout.contains("image-adjacent-read-ok"));
        assert!(!result.stdout.contains("data:image") && !result.stderr.contains("data:image"));
        assert!(!serde_json::to_string(&result.view)
            .unwrap()
            .contains("data:image"));
        assert_handoff(&queue, 2, &url);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn parallel_failure_keeps_successful_image_for_next_request() {
        let (root, db, url) = fixture();
        let queue = PendingImageQueue::default();
        let result = run(
            &root,
            &db,
            json!({"parallel":[
                {"tool":"view_image","command":{"path":"a.png"}},
                {"tool":"view_image","command":{"path":"missing.png"}}
            ]}),
            &queue,
        );
        assert!(!result.success);
        assert!(result.stderr.contains("文件不存在"));
        assert_handoff(&queue, 1, &url);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn single_pipeline_and_nested_plan_tree_share_image_channel() {
        let (root, db, url) = fixture();
        for value in [
            json!({"tool":"view_image","command":{"file_path":"a.png"}}),
            json!({"commands":[{"tool":"view_image","command":{"path":"a.png"}}, {"tool":"local_file","command":{"path":"probe.txt"}}]}),
            json!({"plan_tree":[{"parallel":[
                {"tool":"view_image","params":{"path":"a.png"}},
                {"tool":"local_file","params":{"path":"probe.txt"}}
            ]}]}),
        ] {
            let queue = PendingImageQueue::default();
            let result = run(&root, &db, value, &queue);
            assert!(result.success, "{}", result.stderr);
            assert_handoff(&queue, 1, &url);
        }
        std::fs::remove_dir_all(root).unwrap();
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn five_parallel_images_are_consumed_and_six_enqueue_nothing() {
        let (root, db, url) = fixture();
        let queue = PendingImageQueue::default();
        for count in [5, 6] {
            let images: Vec<_> = (0..count)
                .map(|_| json!({"tool":"view_image","command":{"path":"a.png"}}))
                .collect();
            let result = run(&root, &db, json!({"parallel":images}), &queue);
            if count == 5 {
                assert!(result.success, "{}", result.stderr);
                assert_handoff(&queue, 5, &url);
            } else {
                assert!(!result.success);
                assert_eq!(result.route, "parallel_contract_rejected");
                assert!(result.stderr.contains("最多允许 5"));
                assert!(queue.lock().unwrap().is_empty());
            }
        }
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn image_path_format_size_failures_and_queues_stay_isolated() {
        let (root, _, url) = fixture();
        let queue = PendingImageQueue::default();
        let other_queue = PendingImageQueue::default();
        std::fs::write(root.join("vector.svg"), "<svg/>").unwrap();
        std::fs::File::create(root.join("big.png"))
            .unwrap()
            .set_len(MAX_IMAGE_BYTES + 1)
            .unwrap();
        for (params, route) in [
            (json!({}), "view_image:missing"),
            (json!({"path":"missing.png"}), "view_image:not_found"),
            (json!({"path":"vector.svg"}), "view_image:not_image"),
            (json!({"path":"big.png"}), "view_image:too_large"),
            (json!({"path":"/etc/hosts"}), "view_image:path_denied"),
        ] {
            let result = dispatch(&params, Some(&root), "image-dispatch", &queue);
            assert_eq!(result.route, route);
            if route == "view_image:path_denied" {
                assert!(
                    result.stderr.contains("MCP 截图") && result.stderr.contains("本次未读取图片")
                );
            }
            assert!(!result.success);
            assert!(queue.lock().unwrap().is_empty());
        }
        assert!(
            dispatch(
                &json!({"path":"a.png"}),
                Some(&root),
                "image-dispatch",
                &queue
            )
            .success
        );
        assert!(other_queue.lock().unwrap().is_empty());
        assert_handoff(&queue, 1, &url);
        std::fs::remove_dir_all(root).unwrap();
    }
}
