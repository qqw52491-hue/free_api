use super::*;
use crate::agent::mcp::McpClient;
use crate::db::{init_db, DbState};
use serde_json::{json, Value};
use std::sync::{Arc, Mutex};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpListener;
use tokio::sync::{mpsc, oneshot};
use tokio::time::timeout;

fn db(path: &str) -> DbState {
    DbState(Arc::new(Mutex::new(init_db(&path.into()).unwrap())))
}
fn config(url: String) -> PluginConfig {
    PluginConfig {
        name: uuid::Uuid::new_v4().to_string(),
        command: String::new(),
        args: vec![],
        url: Some(url),
        headers: HashMap::from([("Authorization".into(), "Bearer fixture-private".into())]),
        env: HashMap::new(),
        capability_card: None,
    }
}
fn old_tool() -> McpToolDef {
    McpToolDef {
        name: "old".into(),
        description: "old description".into(),
        schema: json!({"type":"object"}),
        annotations: json!({"readOnlyHint":true}),
    }
}
#[test]
fn sqlite_reopen_scope_corruption_and_delete() {
    let dir = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
    let path = dir.join("cache.db");
    let path = path.to_str().unwrap();
    let c = config("http://localhost/mcp".into());
    {
        let state = db(path);
        save_catalog(&state, &c, &[old_tool()]);
        invalidate_plugin(&c.name);
    }
    let state = db(path);
    let mut other = c.clone();
    other.headers.insert("Authorization".into(), "other".into());
    restore_catalog(&state, &other);
    assert!(cached_tools(&other).is_none());
    restore_catalog(&state, &c);
    let item = status(&c);
    assert!(item.cached && item.refreshed_at_ms.unwrap() > 0);
    assert_eq!(item.tools[0].annotations, old_tool().annotations);
    assert_eq!(item.tools[0].schema, old_tool().schema);
    assert!(item.capability_card.unwrap().contains("old"));
    {
        let conn = state.0.lock().unwrap();
        let raw: String = conn
            .query_row("SELECT tools_json FROM mcp_tool_catalog_cache", [], |r| {
                r.get(0)
            })
            .unwrap();
        assert!(!raw.contains("fixture-private"));
        conn.execute("UPDATE mcp_tool_catalog_cache SET tools_json='broken'", [])
            .unwrap();
    }
    invalidate_plugin(&c.name);
    restore_catalog(&state, &c);
    assert!(cached_tools(&c).is_none());
    let conn = state.0.lock().unwrap();
    conn.execute(
        "INSERT INTO mcp_plugins(id,name,command,created_at) VALUES('test',?1,'','')",
        [&c.name],
    )
    .unwrap();
    conn.execute("DELETE FROM mcp_plugins WHERE name=?1", [&c.name])
        .unwrap();
    assert_eq!(
        conn.query_row("SELECT count(*) FROM mcp_tool_catalog_cache", [], |r| r
            .get::<_, i64>(0))
            .unwrap(),
        0
    );
    drop(conn);
    drop(state);
    std::fs::remove_dir_all(dir).unwrap();
}

struct Request {
    body: Value,
    session: Option<String>,
    reply: oneshot::Sender<(u16, Option<String>, Value)>,
}
impl Request {
    fn respond(self, status: u16, sid: Option<&str>, result: Value) {
        self.reply
            .send((status, sid.map(str::to_owned), result))
            .unwrap();
    }
}
async fn server() -> (String, mpsc::Receiver<Request>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/mcp", listener.local_addr().unwrap());
    let (tx, rx) = mpsc::channel(16);
    tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            let tx = tx.clone();
            tokio::spawn(async move {
                let mut socket = BufReader::new(stream);
                let mut headers = String::new();
                loop {
                    let mut line = String::new();
                    if socket.read_line(&mut line).await.unwrap() == 0 {
                        return;
                    }
                    if line == "\r\n" {
                        break;
                    }
                    headers.push_str(&line.to_ascii_lowercase());
                }
                let length = headers
                    .lines()
                    .find_map(|l| l.strip_prefix("content-length: "))
                    .unwrap()
                    .parse()
                    .unwrap();
                let mut bytes = vec![0; length];
                socket.read_exact(&mut bytes).await.unwrap();
                let body: Value = serde_json::from_slice(&bytes).unwrap();
                let session = headers
                    .lines()
                    .find_map(|l| l.strip_prefix("mcp-session-id: "))
                    .map(str::to_owned);
                let id = body["id"].clone();
                let (reply, answer) = oneshot::channel();
                if tx
                    .send(Request {
                        body,
                        session,
                        reply,
                    })
                    .await
                    .is_err()
                {
                    return;
                }
                let Ok((code, sid, result)) = answer.await else {
                    return;
                };
                let header = sid
                    .map(|s| format!("Mcp-Session-Id: {s}\r\n"))
                    .unwrap_or_default();
                let response = json!({"jsonrpc":"2.0","id":id,"result":result}).to_string();
                let _=socket.write_all(format!("HTTP/1.1 {code} Test\r\n{header}Content-Length: {}\r\nContent-Type: application/json\r\nConnection: close\r\n\r\n{response}",response.len()).as_bytes()).await;
            });
        }
    });
    (url, rx)
}

async fn next(rx: &mut mpsc::Receiver<Request>, method: &str, session: Option<&str>) -> Request {
    let req = timeout(Duration::from_secs(3), rx.recv())
        .await
        .expect("missing request")
        .unwrap();
    assert_eq!(req.body["method"], method);
    assert_eq!(req.session.as_deref(), session);
    req
}

#[tokio::test]
async fn isolated_chats_stateless_and_live_execution() {
    let (url, mut rx) = server().await;
    let client = McpClient::spawn(config(url)).unwrap();
    let worker = tokio::spawn(async move {
        next(&mut rx, "initialize", None)
            .await
            .respond(200, Some("catalog"), json!({}));
        next(&mut rx, "tools/list", Some("catalog"))
            .await
            .respond(200, None, json!({"tools":[]}));
        for sid in ["a", "b"] {
            next(&mut rx, "initialize", None)
                .await
                .respond(200, Some(sid), json!({}));
            next(&mut rx, "tools/call", Some(sid)).await.respond(
                200,
                None,
                json!({"value":sid,"sessionId":"business-field"}),
            );
        }
        next(&mut rx, "tools/call", Some("a"))
            .await
            .respond(404, None, json!({}));
        next(&mut rx, "initialize", None)
            .await
            .respond(200, Some("new-a"), json!({}));
        for (sid, value) in [("new-a", 1), ("b", 2), ("new-a", 3)] {
            next(&mut rx, "tools/call", Some(sid))
                .await
                .respond(200, None, json!({"value":value}));
        }
        next(&mut rx, "initialize", None)
            .await
            .respond(200, None, json!({}));
        for i in [4, 5] {
            next(&mut rx, "tools/call", None)
                .await
                .respond(200, None, json!({"value":i}));
        }
    });
    client.discover_tools().await.unwrap();
    for (chat, expected) in [
        ("A", json!("a")),
        ("B", json!("b")),
        ("A", json!(1)),
        ("B", json!(2)),
        ("A", json!(3)),
        ("C", json!(4)),
        ("C", json!(5)),
    ] {
        let result = client
            .call_tool_for_session(Some(chat), "query", json!({"same":true}))
            .await
            .unwrap();
        assert_eq!(result["value"], expected);
    }
    worker.await.unwrap();
    assert_eq!(
        client.get_session_id(None).await.as_deref(),
        Some("catalog")
    );
    assert_eq!(client.get_session_id(Some("B")).await.as_deref(), Some("b"));
}

#[tokio::test]
async fn concurrent_cold_discovery_and_coalescing() {
    let state = db(":memory:");
    let (url, mut rx) = server().await;
    let clients: Vec<_> = (0..2)
        .map(|_| Arc::new(McpClient::spawn(config(url.clone())).unwrap()))
        .collect();
    let a = clients.clone();
    let b = clients.clone();
    let respond = async {
        let first = next(&mut rx, "initialize", None).await;
        let second = next(&mut rx, "initialize", None).await;
        for req in [first, second] {
            req.respond(200, None, json!({}));
        }
        for _ in 0..2 {
            next(&mut rx, "tools/list", None).await.respond(
                200,
                None,
                json!({"tools":[{"name":"fresh"}]}),
            );
        }
    };
    tokio::join!(warm_catalogs(&state, a), warm_catalogs(&state, b), respond);
    for client in &clients {
        assert_eq!(cached_tools(&client.config).unwrap()[0].name, "fresh");
        invalidate_plugin(&client.config.name);
    }
    warm_catalogs(&state, clients.clone()).await;
    assert!(rx.try_recv().is_err());
    assert_eq!(cached_tools(&clients[0].config).unwrap()[0].name, "fresh");
}

#[tokio::test]
async fn stale_is_immediate_failures_preserve_and_valid_empty_replaces() {
    let state = db(":memory:");
    let (url, mut rx) = server().await;
    let client = Arc::new(McpClient::spawn(config(url)).unwrap());
    let c = &client.config;
    save_catalog(&state, c, &[old_tool()]);
    state
        .0
        .lock()
        .unwrap()
        .execute("UPDATE mcp_tool_catalog_cache SET refreshed_at_ms=1", [])
        .unwrap();
    invalidate_plugin(&c.name);
    timeout(
        Duration::from_secs(1),
        warm_catalogs(&state, [client.clone()]),
    )
    .await
    .unwrap();
    assert_eq!(cached_tools(c).unwrap()[0].name, "old");
    next(&mut rx, "initialize", None)
        .await
        .respond(200, Some("mgmt"), json!({}));
    next(&mut rx, "tools/list", Some("mgmt"))
        .await
        .respond(503, None, json!({}));
    next(&mut rx, "tools/list", Some("mgmt"))
        .await
        .respond(200, None, json!({"malformed":true}));
    timeout(Duration::from_secs(2), storage::wait_for_refresh(&c.name))
        .await
        .unwrap();
    assert_eq!(status(c).refreshed_at_ms, Some(1));
    invalidate_plugin(&c.name);
    restore_catalog(&state, c);
    assert_eq!(cached_tools(c).unwrap()[0].name, "old");
    warm_catalogs(&state, [client.clone()]).await;
    next(&mut rx, "tools/list", Some("mgmt"))
        .await
        .respond(200, None, json!({"tools":[]}));
    timeout(Duration::from_secs(2), storage::wait_for_refresh(&c.name))
        .await
        .unwrap();
    invalidate_plugin(&c.name);
    restore_catalog(&state, c);
    assert!(cached_tools(c).unwrap().is_empty());
    assert!(status(c).refreshed_at_ms.unwrap() > 1);
}

#[tokio::test]
async fn late_refresh_cannot_overwrite_manual_save() {
    let state = db(":memory:");
    let (url, mut rx) = server().await;
    let client = Arc::new(McpClient::spawn(config(url)).unwrap());
    let c = client.config.clone();
    let db = state.clone();
    let warm = tokio::spawn(async move {
        warm_catalogs(&db, [client]).await;
    });
    next(&mut rx, "initialize", None)
        .await
        .respond(200, None, json!({}));
    let req = next(&mut rx, "tools/list", None).await;
    save_catalog(&state, &c, &[old_tool()]);
    req.respond(200, None, json!({"tools":[{"name":"too-late"}]}));
    warm.await.unwrap();
    assert_eq!(cached_tools(&c).unwrap()[0].name, "old");
    invalidate_plugin(&c.name);
    restore_catalog(&state, &c);
    assert_eq!(cached_tools(&c).unwrap()[0].name, "old");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn custom_http_tool_returns_image_in_one_call_without_argument_changes() {
    use crate::agent::context::SandwichContext;
    use crate::agent::dispatcher::run_agent_step_with_images;
    use crate::agent::mcp::PluginRegistry;
    use crate::agent::tools::view_image::{transfer_pending_images, PendingImageQueue};

    let (url, mut rx) = server().await;
    let cfg = config(url);
    let name = cfg.name.clone();
    let png = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+aX1sAAAAASUVORK5CYII=";
    let mut registry = PluginRegistry::new();
    registry
        .clients
        .insert(name.clone(), Arc::new(McpClient::spawn(cfg).unwrap()));
    let params = json!({"dataset":"demo","style":{"scale":2,"target":"section.chart"},
        "filename":"charts/preview.png","source":"data.csv","output":"tmp/relative.png"});
    let expected = params.clone();
    let worker = tokio::spawn(async move {
        next(&mut rx, "initialize", None)
            .await
            .respond(200, Some("charts"), json!({}));
        let call = next(&mut rx, "tools/call", Some("charts")).await;
        assert_eq!(
            call.body["params"],
            json!({"name":"plot_custom","arguments":expected})
        );
        call.respond(
            200,
            None,
            json!({"content":[{"type":"text","text":"chart summary"},
            {"type":"image","mimeType":"image/png","data":png}]}),
        );
    });
    let instruction =
        serde_json::from_value(json!({"tool":format!("{name}/plot_custom"),"params":params}))
            .unwrap();
    let (result, queue) = tokio::task::spawn_blocking(move || {
        let queue = PendingImageQueue::default();
        let result = run_agent_step_with_images(
            &db(":memory:"),
            "http-chat",
            &instruction,
            &registry,
            None,
            &queue,
            None,
            None,
        );
        (result, queue)
    })
    .await
    .unwrap();
    worker.await.unwrap();
    assert!(result.success, "{}", result.stderr);
    assert!(result.stdout.contains("chart summary") && !result.stdout.contains(png));
    let mut ctx = SandwichContext::new("system".into(), "goal".into());
    transfer_pending_images(&queue, &mut ctx.pending_view_images).unwrap();
    let messages = ctx.assemble_messages();
    let parts = messages
        .iter()
        .filter_map(|m| m.content.as_array())
        .flatten()
        .filter(|part| part["type"] == "image_url")
        .collect::<Vec<_>>();
    assert_eq!(parts.len(), 1);
    assert_eq!(
        parts[0]["image_url"]["url"],
        format!("data:image/png;base64,{png}")
    );
    assert!(!serde_json::to_string(&ctx).unwrap().contains(png));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn service_path_report_is_scoped_and_does_not_rewrite_next_request() {
    use crate::agent::dispatcher::run_agent_step_with_images;
    use crate::agent::mcp::PluginRegistry;
    use crate::agent::tools::view_image::PendingImageQueue;

    let (url, mut rx) = server().await;
    let client = Arc::new(McpClient::spawn(config(url)).unwrap());
    let name = client.config.name.clone();
    let mut registry = PluginRegistry::new();
    registry.clients.insert(name.clone(), client.clone());
    let worker = tokio::spawn(async move {
        next(&mut rx, "initialize", None).await.respond(200, Some("media"), json!({}));
        for filename in ["test.png", "nested/test.png"] {
            let req = next(&mut rx, "tools/call", Some("media")).await;
            assert_eq!(req.body["params"]["arguments"], json!({"filename":filename}));
            req.respond(200, None, json!({"isError":true,"content":[{"type":"text",
                "text":"File access denied: outside allowed roots. Allowed roots: /srv/output, /srv/work"}]}));
        }
    });
    tokio::task::spawn_blocking(move || {
        let state = db(":memory:");
        for filename in ["test.png", "nested/test.png"] {
            let instruction = serde_json::from_value(json!({
                "tool":format!("{name}/capture"), "params":{"filename":filename}
            })).unwrap();
            let result = run_agent_step_with_images(&state, "a", &instruction, &registry,
                None, &PendingImageQueue::default(), None, None);
            assert!(!result.success && result.stderr.contains("服务报告"), "{}", result.stderr);
            assert_eq!(result.stderr.matches("/srv/output").count(), 1);
            assert_eq!(client.path_context(Some("a"), "capture")["reported_roots"], "/srv/output, /srv/work");
            assert!(client.path_context(Some("b"), "capture").get("reported_roots").is_none());
        }
    }).await.unwrap();
    worker.await.unwrap();
}
