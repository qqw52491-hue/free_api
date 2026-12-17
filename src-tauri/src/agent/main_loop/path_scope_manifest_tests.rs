    use super::{build_path_scope_manifest, resolve_workspace_dir};
    use std::path::PathBuf;

    /// 自由会话（无 override 无项目）的物理工作区必须回落到会话产物目录，
    /// 绝不许落进程 cwd——cwd 会被 path_guard 双白名单整体放行，模型一探
    /// 就把宿主目录报成"已绑定工作区"。
    #[test]
    fn free_session_workspace_falls_back_to_session_tmp_not_cwd() {
        let sid = format!("ws_fallback_{}", uuid::Uuid::new_v4());
        let ws = resolve_workspace_dir(None, None, &sid);
        let expected = crate::agent::path_guard::get_session_tmp_dir(&sid);
        assert_eq!(ws, expected, "自由会话工作区应为会话产物目录");
        assert_ne!(
            ws,
            std::env::current_dir().unwrap_or_default(),
            "自由会话工作区不得为进程 cwd"
        );
        assert!(ws.is_dir(), "回落目录必须已落盘（canonicalize 依赖存在性）");
        let _ = std::fs::remove_dir_all(&ws);
    }

    /// 显式 override 与项目绑定优先于自由回落，行为不回归。
    #[test]
    fn explicit_workspace_and_override_win_over_fallback() {
        let sid = format!("ws_explicit_{}", uuid::Uuid::new_v4());
        let override_dir = std::env::temp_dir().join(format!("ovr_{}", uuid::Uuid::new_v4()));
        let project_dir = std::env::temp_dir().join(format!("prj_{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&override_dir).unwrap();
        std::fs::create_dir_all(&project_dir).unwrap();

        assert_eq!(
            resolve_workspace_dir(Some(override_dir.clone()), Some(project_dir.clone()), &sid),
            override_dir,
            "override 应优先于项目绑定"
        );
        assert_eq!(
            resolve_workspace_dir(None, Some(project_dir.clone()), &sid),
            project_dir,
            "项目绑定应优先于会话 tmp 回落"
        );
        let _ = std::fs::remove_dir_all(&override_dir);
        let _ = std::fs::remove_dir_all(&project_dir);
    }

    /// 文案-机制一致性护栏：作用域卡片必须覆盖 path_guard 的 tmp/ 路由、
    /// artifact_manager 的登记入口、finish 门禁的 tmp/ 直认+禁拷规则。
    /// 上次漂移（文案漏写 tmp/ 直认）导致模型为迎合门禁把产物拷进工作区。
    #[test]
    fn platform_shell_scope_card_covers_tmp_route_register_and_no_copy_rule() {
        let ws = PathBuf::from("/proj/ws");
        let tmp = PathBuf::from("/data/free-api-chat/tmp/sid-1");
        for has_ws in [true, false] {
            let card = build_path_scope_manifest(&ws, &tmp, has_ws);
            let shell = crate::platform_shell::current();
            assert_eq!(card.matches("【本机命令环境】").count(), 1);
            assert!(card.contains(shell.dialect.tmp()) && card.contains(shell.dialect.snapshot()));
            assert!(card.contains(shell.program.file_name().unwrap().to_str().unwrap()));
            for anchor in [
                "tmp/filename.ext",
                "register_file",
                "无需也不许",
                "tmp/",
                "session-tmp://",
            ] {
                assert!(
                    card.contains(anchor),
                    "scope card (has_ws={has_ws}) 缺失锚点: {anchor}"
                );
            }
        }
    }

    /// 显式作用域 URI 的声明归一：session-tmp://x ≡ tmp/x（对账同形态），
    /// workspace://x ≡ 项目相对路径——与 path_guard/MCP 出站归一同一约定。
    #[test]
    fn scope_uri_declared_forms_normalize_to_canonical() {
        use super::normalize_tmp_declared;
        let tmp = PathBuf::from("/data/free-api-chat/tmp/sid-3");
        assert_eq!(normalize_tmp_declared("session-tmp://a.pptx", &tmp), "tmp/a.pptx");
        assert_eq!(normalize_tmp_declared("session-tmp:///sub/b.png", &tmp), "tmp/sub/b.png");
        assert_eq!(normalize_tmp_declared("workspace://src/main.rs", &tmp), "src/main.rs");
        // 物理绝对路径与原形态不受影响
        assert_eq!(
            normalize_tmp_declared("/data/free-api-chat/tmp/sid-3/c.txt", &tmp),
            "tmp/c.txt"
        );
        assert_eq!(normalize_tmp_declared("tmp/d.md", &tmp), "tmp/d.md");
    }

    /// 自由会话卡片必须钉死"未绑定工作区 + tmp 是暂存区非工作区"的语义——
    /// 防模型 pwd 探到会话目录后将其报成"已绑定工作区/工作目录"（实测复现）。
    #[test]
    fn free_session_card_distinguishes_scratch_dir_from_workspace() {
        let tmp = PathBuf::from("/data/free-api-chat/tmp/sid-2");
        let card = build_path_scope_manifest(&tmp, &tmp, false);
        for anchor in ["项目工作区：无（未绑定）", "非工作区", "会话专属临时目录"] {
            assert!(card.contains(anchor), "自由会话卡片缺失语义锚点: {anchor}");
        }
        assert!(card.contains("默认物理执行目录") && card.contains("不表示绑定了工程项目"));
        let explicit = build_path_scope_manifest(&PathBuf::from("/scratch"), &tmp, true);
        assert!(explicit.contains("主文件操作根目录") && explicit.contains("是否绑定项目见会话模式"));
        assert!(!explicit.contains("项目物理工作区"));
    }
