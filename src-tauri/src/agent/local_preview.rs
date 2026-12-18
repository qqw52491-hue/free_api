//! Run-owned static previews. No child process or external browser integration.
use super::{path_guard, types::DispatchResult};
use axum::{
    extract::{Path as WebPath, State},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    routing::get,
    Router,
};
use serde_json::{json, Value};
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::{Arc, LazyLock, Mutex},
};
type Owner = (String, String);
struct Preview {
    info: Value,
    _stop: tokio::sync::oneshot::Sender<()>,
}
type Services = HashMap<String, Preview>;
static ACTIVE: LazyLock<Mutex<HashMap<Owner, Services>>> = LazyLock::new(Default::default);
pub(crate) struct Scope(Owner);
impl Scope {
    pub fn new(session: &str, run: &str) -> Self {
        let key = (session.to_owned(), run.to_owned());
        ACTIVE
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(key.clone(), Services::new());
        Self(key)
    }
}
impl Drop for Scope {
    fn drop(&mut self) {
        ACTIVE
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&self.0);
    }
}

struct Site {
    root: PathBuf,
    mounts: HashMap<String, PathBuf>,
    session: String,
    workspace: PathBuf,
    host: String,
}
fn relative(path: &str) -> bool {
    !path.contains(['\\', ':', '\0']) && path.split('/').all(|s| !s.starts_with('.'))
}
impl Site {
    fn resolve(&self, name: &str) -> Option<PathBuf> {
        if !relative(name) {
            return None;
        }
        let (root, rest) = name
            .split_once('/')
            .and_then(|(k, v)| self.mounts.get(k).map(|p| (p, v)))
            .unwrap_or((&self.root, name));
        let mut file = root.join(rest);
        if file.is_dir() {
            file.push("index.html");
        }
        let file = file.canonicalize().ok()?;
        let suffix = file.strip_prefix(root).ok()?;
        if suffix
            .components()
            .any(|s| s.as_os_str().to_string_lossy().starts_with('.'))
            || !file.is_file()
        {
            return None;
        }
        let approved = path_guard::ensure_readable_path(
            file.to_str()?,
            &self.workspace,
            Some(&self.session),
            false,
        )
        .ok()?;
        (approved.canonical_path == file).then_some(file)
    }
}
async fn serve(
    State(site): State<Arc<Site>>,
    WebPath(name): WebPath<String>,
    headers: HeaderMap,
) -> Result<Response, StatusCode> {
    if headers.get("host").and_then(|v| v.to_str().ok()) != Some(&site.host) {
        return Err(StatusCode::FORBIDDEN);
    }
    let (path, bytes) = tokio::task::spawn_blocking(move || {
        let path = site.resolve(&name)?;
        let bytes = std::fs::read(&path).ok()?;
        Some((path, bytes))
    })
    .await
    .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?
    .ok_or(StatusCode::NOT_FOUND)?;
    let mime = mime_guess::from_path(path).first_or_octet_stream();
    Ok((
        [
            ("content-type", mime.as_ref()),
            ("cache-control", "no-store"),
            ("referrer-policy", "no-referrer"),
            ("x-content-type-options", "nosniff"),
        ],
        bytes,
    )
        .into_response())
}
fn start(session: &str, workspace: &Path, p: &Value) -> Result<(String, Preview), String> {
    let directory = |raw: &str| -> Result<PathBuf, String> {
        if raw.trim().is_empty() {
            return Err("需要指定静态目录 root".into());
        }
        let path =
            path_guard::ensure_readable_path(raw, workspace, Some(session), false)?.canonical_path;
        if !path.is_dir() {
            return Err(format!("目录不存在：{}", path.display()));
        }
        Ok(path)
    };
    let root = directory(p["root"].as_str().ok_or("start 需要 root 目录")?)?;
    let mut mounts = HashMap::new();
    if let Some(value) = p.get("mounts") {
        for (k, v) in value
            .as_object()
            .ok_or("mounts 应为 URL 首段到目录的映射")?
        {
            if k.is_empty() || k.contains('/') || !relative(k) {
                return Err("资源挂载名请使用单个普通路径段".into());
            }
            mounts.insert(
                k.clone(),
                directory(v.as_str().ok_or("挂载目录需要字符串")?)?,
            );
        }
    }
    let entry = p
        .get("entry")
        .map(|v| v.as_str().ok_or("entry 需要相对路径"))
        .transpose()?
        .unwrap_or("index.html");
    let listener = std::net::TcpListener::bind("127.0.0.1:0").map_err(|e| e.to_string())?;
    listener.set_nonblocking(true).map_err(|e| e.to_string())?;
    let host = listener
        .local_addr()
        .map_err(|e| e.to_string())?
        .to_string();
    let site = Site {
        root,
        mounts,
        session: session.into(),
        workspace: workspace.into(),
        host: host.clone(),
    };
    if entry.is_empty() || entry.split('/').any(str::is_empty) || site.resolve(entry).is_none() {
        return Err("未启动：entry 必须是预览目录内可读的相对文件路径".into());
    }
    let id = uuid::Uuid::new_v4().to_string();
    let mut url =
        reqwest::Url::parse(&format!("http://{host}/{id}/")).map_err(|e| e.to_string())?;
    let base = url.to_string();
    url.path_segments_mut()
        .unwrap()
        .pop_if_empty()
        .extend(entry.split('/'));
    let router = Router::new()
        .route(&format!("/{id}/{{*file}}"), get(serve))
        .with_state(Arc::new(site));
    let (stop, rx) = tokio::sync::oneshot::channel();
    tauri::async_runtime::spawn(async move {
        if let Ok(socket) = tokio::net::TcpListener::from_std(listener) {
            let _ = axum::serve(socket, router)
                .with_graceful_shutdown(async {
                    let _ = rx.await;
                })
                .await;
        }
    });
    let info = json!({"preview_id":id,"url":url.as_str(),"base_url":base,"mode":"static","notice":"本机静态文件；未启动模板引擎或业务接口。请检查页面、依赖请求及渲染结果。"});
    Ok((id, Preview { info, _stop: stop }))
}
fn execute(owner: Owner, workspace: &Path, action: &str, p: &Value) -> Result<Value, String> {
    let mut active = ACTIVE.lock().unwrap_or_else(|e| e.into_inner());
    let services = active.get_mut(&owner).ok_or("当前执行已结束，未启动预览")?;
    match action {
        "list" => Ok(json!(services
            .values()
            .map(|s| &s.info)
            .collect::<Vec<_>>())),
        "stop" => {
            let id = p["preview_id"].as_str().ok_or("stop 需要 preview_id")?;
            Ok(json!({"preview_id":id,"stopped":services.remove(id).is_some()}))
        }
        "start" => {
            let (id, preview) = start(&owner.0, workspace, p)?;
            let info = preview.info.clone();
            services.insert(id, preview);
            Ok(info)
        }
        _ => Err("local_preview 需要 action=start/list/stop".into()),
    }
}
pub fn dispatch(
    session: &str,
    run: Option<&str>,
    workspace: Option<&Path>,
    action: &str,
    p: &Value,
) -> DispatchResult {
    let action = if action.is_empty() {
        p["action"].as_str().unwrap_or("")
    } else {
        action
    };
    let result = match (run, workspace) {
        (Some(run), Some(ws)) => execute((session.into(), run.into()), ws, action, p),
        _ => Err("预览需要当前任务与工作区".into()),
    };
    let (success, stdout, stderr) = match result {
        Ok(v) => (true, v.to_string(), String::new()),
        Err(e) => (false, String::new(), e),
    };
    DispatchResult {
        success,
        stdout,
        stderr,
        view: None,
        route: format!("local_preview:{action}"),
    }
}

#[tokio::test]
async fn isolated_preview_live_assets_and_teardown() {
    use std::fs;
    let dir = tempfile::tempdir().unwrap();
    let ws = dir.path();
    fs::create_dir(ws.join("site")).unwrap();
    fs::create_dir(ws.join("static")).unwrap();
    fs::write(
        ws.join("site/网页 1.html"),
        "<script src='assets/test.js'></script>",
    )
    .unwrap();
    fs::write(ws.join("static/test.js"), "ok").unwrap();
    fs::write(ws.join("site/.env"), "private").unwrap();
    fs::write(ws.join("outside"), "private").unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(ws.join("outside"), ws.join("site/link")).unwrap();
    let owner = ("s".to_owned(), "preview-run".to_owned());
    let scope = Scope::new(&owner.0, &owner.1);
    let args = json!({"root":"site","entry":"网页 1.html","mounts":{"assets":"static"}});
    let info = execute(owner.clone(), ws, "start", &args).unwrap();
    let url = info["url"].as_str().unwrap();
    let base = info["base_url"].as_str().unwrap();
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    assert!(client.get(url).send().await.unwrap().status().is_success());
    let asset = format!("{base}assets/test.js");
    assert_eq!(
        client
            .get(&asset)
            .send()
            .await
            .unwrap()
            .text()
            .await
            .unwrap(),
        "ok"
    );
    fs::write(ws.join("static/test.js"), "changed").unwrap();
    assert_eq!(
        client
            .get(&asset)
            .send()
            .await
            .unwrap()
            .text()
            .await
            .unwrap(),
        "changed"
    );
    for bad in [".env", "link", "missing", "assets/%2E%2E%2Foutside"] {
        assert_eq!(
            client
                .get(format!("{base}{bad}"))
                .send()
                .await
                .unwrap()
                .status(),
            404
        );
    }
    assert_eq!(
        client
            .get(url)
            .header("host", "example.com")
            .send()
            .await
            .unwrap()
            .status(),
        403
    );
    assert!(execute(("other".into(), owner.1.clone()), ws, "stop", &info).is_err());
    assert_eq!(
        execute(owner.clone(), ws, "list", &json!({})).unwrap()[0],
        info
    );
    assert_eq!(
        execute(owner.clone(), ws, "stop", &info).unwrap()["stopped"],
        true
    );
    let second = execute(owner.clone(), ws, "start", &args).unwrap();
    drop(scope);
    assert!(execute(owner, ws, "list", &json!({})).is_err());
    for item in [info, second] {
        let u = item["url"].as_str().unwrap();
        tokio::time::timeout(std::time::Duration::from_secs(3), async {
            while client.get(u).send().await.is_ok() {
                tokio::time::sleep(std::time::Duration::from_millis(15)).await;
            }
        })
        .await
        .unwrap();
    }
}
