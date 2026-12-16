use super::{dispatch, tests::test_db};
use crate::agent::{
    context::AuditLedger,
    dispatcher::{execute_command_inner, is_write_or_side_effect_tool},
    mcp::PluginRegistry,
    types::AgentInstruction,
};
use serde_json::{json, Value};

const SERVER: &str = r#"
import sys,json,os
for line in sys.stdin:
    r=json.loads(line)
    if 'id' not in r: continue
    if os.getenv('FAIL_FIXTURE'):
        print('Bearer should-never-leak',file=sys.stderr,flush=True)
        break
    result={'protocolVersion':'2024-11-05','capabilities':{},'serverInfo':{'name':'fixture','version':'1'}} if r['method']=='initialize' else {'tools':[{'name':'read_report','inputSchema':{'type':'object'}}]}
    print(json.dumps({'jsonrpc':'2.0','id':r['id'],'result':result}),flush=True)
"#;

#[test]
fn menu_examples_use_real_dispatch_and_effects() {
    let db = test_db();
    for (act, read) in [
        ("runtime_status", true),
        ("list", true),
        ("search_registry", true),
        ("test", false),
        ("add_stdio", false),
        ("install_ref", false),
        ("ensure_runtime", false),
        ("update", false),
        ("refresh", false),
    ] {
        let params = json!({"action":act,"name":"example","command":"python3","args":["-c",SERVER],"reference":"fixture","runtime":"node"});
        let inst: AgentInstruction =
            serde_json::from_value(json!({"tool":"mcp_manager","command":params})).unwrap();
        assert_eq!(inst.get_params()["action"], act);
        assert_eq!(is_write_or_side_effect_tool(&inst), !read, "{act}");
        assert_eq!(
            AuditLedger::is_mutating_side_effect("mcp_manager", &params),
            !read
        );
        if !read {
            let result = execute_command_inner(
                &db,
                "fixture",
                "mcp_manager",
                "",
                &params,
                &PluginRegistry::new(),
                None,
            );
            assert_eq!(
                result.route, "mcp_manager:permission_denied",
                "{act}: {}",
                result.stderr
            );
        }
    }
    let r = dispatch(&db, "runtime_status", &json!({}));
    let status: Value = serde_json::from_str(&r.stdout).unwrap();
    for k in ["node", "npm", "npx", "uv", "uvx", "python", "chrome"] {
        assert!(status[k]["ready"].is_boolean());
    }
    assert!(!dispatch(&db, "ensure_runtime", &json!({"runtime":"chrome"})).success);
    assert!(
        !dispatch(
            &db,
            "add_stdio",
            &json!({"name":"bad","command":"node","args":"invalid"})
        )
        .success
    );
}

#[test]
fn stdio_handshake_draft_conflicts_incremental_update_and_refresh() {
    let db = test_db();
    let mut p = json!({"name":"test-incremental","command":"python3","args":["-u","-c",SERVER],"env":{"TOKEN":"secret-fixture"},"capability_card":"retain","confirm":true});
    let draft = dispatch(&db, "test", &p);
    assert!(draft.success, "{}", draft.stderr);
    assert!(draft.stdout.contains("read_report"));
    assert_eq!(dispatch(&db, "list", &json!({})).stdout, "[]");
    p["action"] = json!("add_stdio");
    let r = execute_command_inner(
        &db,
        "fixture",
        "mcp_manager",
        "mcp_manager",
        &p,
        &PluginRegistry::new(),
        None,
    );
    assert!(r.success, "{}", r.stderr);
    assert!(!dispatch(&db, "add_stdio", &p).success);
    assert!(
        !dispatch(
            &db,
            "add_http",
            &json!({"name":"test-incremental","url":"https://example.invalid/mcp"})
        )
        .success
    );
    let name = "test-incremental";
    assert!(dispatch(&db, "toggle", &json!({"name":name,"enabled":false})).success);
    for bad in [
        json!({"TOKEN":"other"}),
        json!({"FAIL_FIXTURE":"true"}),
        json!({"SECRET":"${MCP_FIXTURE_DOES_NOT_EXIST_09124}"}),
    ] {
        let r = dispatch(&db, "update", &json!({"name":name,"env":bad}));
        assert!(!r.success);
        assert!(!r.stderr.contains("should-never-leak"));
    }
    let update = json!({"name":name,"env":{"NEW_VAR":"new"},"append_args":["--region","east"]});
    for _ in 0..2 {
        let r = dispatch(&db, "update", &update);
        assert!(r.success, "{}", r.stderr);
    }
    for act in ["list_tools", "diagnose", "refresh"] {
        let r = dispatch(&db, act, &json!({"name":name}));
        assert!(
            r.success && r.stdout.contains("read_report"),
            "{act}: {}",
            r.stderr
        );
    }
    let list = dispatch(&db, "list", &json!({}));
    assert!(!list.stdout.contains("secret-fixture"));
    let (env, args, enabled, card, count): (String, String, bool, String, i64) =
        db.0.lock()
            .unwrap()
            .query_row(
                "SELECT env,args,enabled,capability_card,tool_count FROM mcp_plugins",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
            )
            .unwrap();
    assert_eq!(
        serde_json::from_str::<Value>(&env).unwrap(),
        json!({"TOKEN":"secret-fixture","NEW_VAR":"new"})
    );
    assert_eq!(
        serde_json::from_str::<Value>(&args).unwrap(),
        json!(["-u", "-c", SERVER, "--region", "east"])
    );
    assert!(!enabled);
    assert_eq!(card, "retain");
    assert_eq!(count, 1);
}

#[test]
fn local_reference_install_no_nested_lock_or_replacement() {
    let db = test_db();
    let dir = std::env::temp_dir().join(format!("mcp-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    let config = json!({"server":{"mcp_config":{"command":"python3","args":["-u","-c",SERVER]}}});
    std::fs::write(dir.join("manifest.json"), config.to_string()).unwrap();
    let params = json!({"reference":dir,"env":{"MCP_SAMPLE":"fixture-private"},"append_args":["--mode","demo"]});
    let r = dispatch(&db, "install_ref", &params);
    assert!(r.success, "{}", r.stderr);
    let list = dispatch(&db, "list", &json!({})).stdout;
    assert!(
        list.contains("MCP_SAMPLE") && !list.contains("fixture-private") && list.contains("--mode")
    );
    let r = dispatch(&db, "install_ref", &params);
    assert!(!r.success && r.stderr.contains("未覆盖"), "{}", r.stderr);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn node_and_uv_existing_runtimes_and_node_handshake() {
    let db = test_db();
    let status: Value =
        serde_json::from_str(&dispatch(&db, "runtime_status", &json!({})).stdout).unwrap();
    for tool in ["node", "npm", "npx", "uv", "uvx"] {
        if status[tool]["ready"] == true {
            let r = dispatch(&db, "ensure_runtime", &json!({"runtime":tool}));
            assert!(r.success, "{tool}: {}", r.stderr);
            assert!(serde_json::from_str::<Value>(&r.stdout).unwrap()[tool]["version"].is_string());
        }
    }
    if status["node"]["ready"] != true {
        return;
    }
    let js = r#"
        let seen = false;
        require('readline').createInterface({input: process.stdin}).on('line',line=>{
          const {id,method}=JSON.parse(line);
          if (!id) return;
          if (method==='initialize' && seen) process.exit(2);
          seen=true;
          const result=method==='initialize'?{protocolVersion:'2024-11-05',capabilities:{},serverInfo:{name:'fixture',version:'1'}}:
            {tools:[{name:process.env.FIXTURE_TOOL,inputSchema:{type:'object'}}]};
          console.log(JSON.stringify({jsonrpc:'2.0',id,result}));
        });
    "#;
    let params = json!({"command":"node","args":["-e",js],"env":{"FIXTURE_TOOL":"node_ok"}});
    let r = dispatch(&db, "test", &params);
    assert!(
        r.success && r.stdout.contains("node_ok"),
        "{} {}",
        r.stderr,
        r.stdout
    );
}

#[test]
fn remote_handshake_header_merge_and_draft_cache_isolation() {
    use std::io::{BufRead, BufReader, Read, Write};
    use std::net::TcpListener;
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let worker = std::thread::spawn(move || {
        for round in 0..6 {
            let (mut sock, _) = listener.accept().unwrap();
            let mut reader = BufReader::new(&mut sock);
            let mut headers = String::new();
            loop {
                let mut line = String::new();
                assert!(reader.read_line(&mut line).unwrap() > 0);
                if line == "\r\n" {
                    break;
                }
                headers.push_str(&line.to_ascii_lowercase());
            }
            let n: usize = headers
                .lines()
                .find_map(|l| l.strip_prefix("content-length: "))
                .unwrap()
                .parse()
                .unwrap();
            let mut body = vec![0; n];
            reader.read_exact(&mut body).unwrap();
            let request: Value = serde_json::from_slice(&body).unwrap();
            assert_eq!(headers.contains("x-secret: fixture-secret"), round < 4);
            assert_eq!(headers.contains("x-tenant: team"), (2..4).contains(&round));
            let result = if round % 2 == 0 {
                assert_eq!(request["method"], "initialize");
                json!({"protocolVersion":"2024-11-05","capabilities":{},"serverInfo":{"name":"local","version":"1"}})
            } else {
                assert_eq!(request["method"], "tools/list");
                json!({"tools":[{"name":if round<4{"real_tool"}else{"draft_tool"},"inputSchema":{}}]})
            };
            let response = json!({"jsonrpc":"2.0","id":request["id"],"result":result}).to_string();
            write!(sock,"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",response.len(),response).unwrap();
        }
    });
    let db = test_db();
    let name = "http-draft-isolation";
    let url = format!("http://{addr}/mcp");
    let r = dispatch(
        &db,
        "add_http",
        &json!({"name":name,"url":url,"headers":{"X-Secret":"fixture-secret"}}),
    );
    assert!(r.success, "{}", r.stderr);
    assert!(
        !dispatch(
            &db,
            "update",
            &json!({"name":name,"headers":{"x-secret":"changed"}})
        )
        .success
    );
    let r = dispatch(
        &db,
        "update",
        &json!({"name":name,"headers":{"X-Tenant":"team"}}),
    );
    assert!(r.success, "{}", r.stderr);
    let r = dispatch(&db, "test", &json!({"name":name,"url":url}));
    assert!(r.success && r.stdout.contains("draft_tool"), "{}", r.stderr);
    worker.join().unwrap();
    let c = crate::commands::load_managed_mcp_plugins(&db)
        .unwrap()
        .into_iter()
        .find(|x| x.config.name == name)
        .unwrap()
        .config;
    assert_eq!(
        crate::agent::mcp_catalog::cached_tools(&c).unwrap()[0].name,
        "real_tool"
    );
    let list = dispatch(&db, "list", &json!({}));
    assert!(list.stdout.contains("X-Secret") && !list.stdout.contains("fixture-secret"));
}
