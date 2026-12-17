    use super::*;

    #[test]
    pub(crate) fn test_noise_path_filter() {
        assert!(is_noise_path("package-lock.json"));
        assert!(is_noise_path("src/dist/bundle.js"));
        assert!(is_noise_path("target/debug/app"));
        assert!(is_noise_path("node_modules/vue/index.js"));
        assert!(!is_noise_path("assets/report.xlsx"));
        assert!(!is_noise_path("exports/data.pdf"));
        assert!(!is_noise_path("src/agent/main_loop.rs"));
        assert!(!is_noise_path("src/components/ModelSelect.vue"));
    }

    #[test]
    pub(crate) fn test_binary_artifact_detection() {
        assert!(is_binary_file("assets/report.xlsx"));
        assert!(is_binary_file("exports/data.pdf"));
        assert!(is_binary_file("assets/logo.png"));
        assert!(is_binary_file("backup.zip"));
        assert!(!is_binary_file("src/main.rs"));
        assert!(!is_binary_file("README.md"));
    }

    /// 数据类二进制（xlsx）必须向终审透出列内容预览——
    /// 否则"整列空/字段映射丢失"这类语义缺陷对审查者天然不可见（实测踩坑）。
    #[test]
    pub(crate) fn test_extract_office_preview_surfaces_xlsx_columns() {
        use std::io::Write;
        // 手工构造最小合法 xlsx：表头 + 一行数据（其中一列留空）
        let mut buf = Vec::new();
        {
            let mut z = zip::ZipWriter::new(std::io::Cursor::new(&mut buf));
            let opt = zip::write::SimpleFileOptions::default();
            z.start_file("[Content_Types].xml", opt).unwrap();
            z.write_all(r#"<?xml version="1.0"?><Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Default Extension="xml" ContentType="application/xml"/><Override PartName="/xl/workbook.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.sheet.main+xml"/><Override PartName="/xl/worksheets/sheet1.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.worksheet+xml"/></Types>"#.as_bytes()).unwrap();
            z.start_file("_rels/.rels", opt).unwrap();
            z.write_all(r#"<?xml version="1.0"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="xl/workbook.xml"/></Relationships>"#.as_bytes()).unwrap();
            z.start_file("xl/workbook.xml", opt).unwrap();
            z.write_all(r#"<?xml version="1.0"?><workbook xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships"><sheets><sheet name="Sheet1" sheetId="1" r:id="rId1"/></sheets></workbook>"#.as_bytes()).unwrap();
            z.start_file("xl/_rels/workbook.xml.rels", opt).unwrap();
            z.write_all(r#"<?xml version="1.0"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="worksheets/sheet1.xml"/></Relationships>"#.as_bytes()).unwrap();
            z.start_file("xl/worksheets/sheet1.xml", opt).unwrap();
            z.write_all(r#"<?xml version="1.0"?><worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><sheetData><row r="1"><c r="A1" t="inlineStr"><is><t>车牌</t></is></c><c r="B1" t="inlineStr"><is><t>开票状态</t></is></c></row><row r="2"><c r="A2" t="inlineStr"><is><t>晋A12345</t></is></c></row></sheetData></worksheet>"#.as_bytes()).unwrap();
            z.finish().unwrap();
        }
        let dir = std::env::temp_dir().join(format!("rgk_xlsx_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("orders.xlsx");
        std::fs::write(&path, &buf).unwrap();
        let preview = extract_office_preview(&path).expect("xlsx 应产出内容预览");
        assert!(preview.contains("车牌"), "预览应含表头列名: {}", preview);
        assert!(preview.contains("晋A12345"), "预览应含数据行: {}", preview);
        // 图片等无可读文本类型仍返回 None，由调用方退回元数据行
        let png = dir.join("a.png");
        std::fs::write(&png, b"\x89PNG\r\n\x1a\n").unwrap();
        assert!(extract_office_preview(&png).is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    pub(crate) fn test_diff_filter() {
        let diff = r#"diff --git a/package-lock.json b/package-lock.json
index 123..456 100644
--- a/package-lock.json
+++ b/package-lock.json
@@ -1,3 +1,3 @@
-1
+2
diff --git a/src/main.rs b/src/main.rs
index 789..abc 100644
--- a/src/main.rs
+++ b/src/main.rs
@@ -1,2 +1,2 @@
-let a = 1;
+let a = 2;
"#;
        let filtered = filter_diff_noise(diff);
        assert!(!filtered.contains("package-lock.json"));
        assert!(filtered.contains("src/main.rs"));
    }

    #[test]
    pub(crate) fn test_json_parse_and_verdict() {
        let json_input = r#"{
            "verdict": "rejected",
            "score": 75,
            "blocking_issues": [
                {
                    "file": "src/main.rs",
                    "issue": "缺少空指针防御",
                    "requirement": "添加 Option::unwrap_or 默认值"
                }
            ],
            "nit_issues": [
                {
                    "file": "src/main.rs",
                    "suggestion": "变量命名建议更具体"
                }
            ],
            "summary": "存在一处潜在 panic 隐患"
        }"#;

        let res = parse_reviewer_json(json_input, "test-model", "hash123", 500).unwrap();
        assert_eq!(res.verdict, "rejected");
        assert_eq!(res.blocking_issues.len(), 1);
        assert_eq!(res.nit_issues.len(), 1);
        assert!(!res.is_passed());

        let clean_json = r#"{
            "verdict": "passed",
            "score": 95,
            "blocking_issues": [],
            "nit_issues": [],
            "summary": "代码修改完善"
        }"#;
        let res2 = parse_reviewer_json(clean_json, "test-model", "hash123", 300).unwrap();
        assert_eq!(res2.verdict, "passed");
        assert!(res2.is_passed());
    }

    #[test]
    pub(crate) fn test_human_waivers_bypass_anti_perfunctory() {
        let last_hash = "same_diff_hash";
        let diff_hash = "same_diff_hash";
        let last_res = ReviewResult {
            verdict: "rejected".to_string(),
            score: 50,
            blocking_issues: vec![BlockingIssue {
                correction: false,
                file: "LicenseInterceptor.java".to_string(),
                issue: "后门".to_string(),
                requirement: "还原".to_string(),
            }],
            nit_issues: vec![],
            summary: "存在未修复缺陷".to_string(),
            duration_ms: 100,
            model_id: "test-model".to_string(),
            diff_hash: diff_hash.to_string(),
            missing_evidence: vec![],
            role_outputs: vec![],
        };

        // 无豁免时：命中防敷衍拦截 (Diff 未变)
        let human_waivers_none: Option<&str> = None;
        let has_active_waiver = human_waivers_none.map_or(false, |w| !w.trim().is_empty());
        assert!(!has_active_waiver);
        assert!(!last_res.is_passed());
        assert_eq!(last_hash, diff_hash);

        // 有人类特赦豁免时：判定存在特赦，解除防敷衍拦截，允许调用审查员
        let human_waivers_some = Some("【选择项】: 保留本地 if(true) 调试放行，直接交付");
        let has_active_waiver_with_waiver = human_waivers_some.map_or(false, |w| !w.trim().is_empty());
        assert!(has_active_waiver_with_waiver);
    }

    /// 复用指纹回归：diff 不变但交付摘要改进 → 指纹必须不同（重审）；
    /// 否则文本型交付（分析/解答）一旦被打回将永久锁死——实弹事故。
    #[test]
    pub(crate) fn review_fingerprint_tracks_summary_changes() {
        let base = super::finish_diff::compose_review_fingerprint("diff-abc", Some("摘要 v1"), "contract", 0);
        let same = super::finish_diff::compose_review_fingerprint("diff-abc", Some("摘要 v1"), "contract", 0);
        let revised = super::finish_diff::compose_review_fingerprint("diff-abc", Some("摘要 v2 补充了根因证据"), "contract", 0);
        let diff_changed = super::finish_diff::compose_review_fingerprint("diff-def", Some("摘要 v1"), "contract", 0);
        assert_eq!(base, same);
        assert_ne!(base, revised, "摘要改进必须产生新指纹以触发重审");
        assert_ne!(base, diff_changed);
    }

    /// mechanical_only 产物机械嗅探：0 字节、魔数不符、文本扩展名含 NUL
    /// 被抓出；合法形态（真 zip 头、UTF-16 BOM 文本）不误伤。
    #[test]
    pub(crate) fn sniff_tmp_anomalies_flags_physical_defects_only() {
        let sid = format!("sniff-test-{}", uuid::Uuid::new_v4());
        let tmp = crate::agent::path_guard::get_session_tmp_dir(&sid);
        std::fs::create_dir_all(&tmp).unwrap();

        // 0 字节空文件 → 异常
        std::fs::write(tmp.join("empty.csv"), b"").unwrap();
        // 文本冒充 xlsx → 魔数不符异常
        std::fs::write(tmp.join("fake.xlsx"), b"just plain text\n").unwrap();
        // 合法 xlsx（PK 头）→ 不异常
        std::fs::write(tmp.join("real.xlsx"), b"PK\x03\x04rest-of-zip").unwrap();
        // 文本扩展名含 NUL → 异常
        std::fs::write(tmp.join("bad.json"), b"{\"a\":\x00\x01}").unwrap();
        // UTF-16LE BOM 的文本含 NUL → 豁免不误伤
        std::fs::write(tmp.join("utf16.txt"), b"\xff\xfeh\x00i\x00").unwrap();
        // 无扩展名 → 跳过
        std::fs::write(tmp.join("noext"), b"whatever").unwrap();
        // 未知扩展名 → 跳过
        std::fs::write(tmp.join("data.weird"), b"\x00\x01\x02").unwrap();

        let files: Vec<_> = std::fs::read_dir(&tmp).unwrap().flatten().map(|e| e.path()).collect();
        let anomalies = sniff_task_file_anomalies(&files);
        let joined = anomalies.join("\n");
        assert!(joined.contains("empty.csv"), "0 字节应被抓: {}", joined);
        assert!(joined.contains("fake.xlsx"), "文本冒充 xlsx 应被抓: {}", joined);
        assert!(joined.contains("bad.json"), "文本含 NUL 应被抓: {}", joined);
        assert!(!joined.contains("real.xlsx"), "真 zip 头不应误伤: {}", joined);
        assert!(!joined.contains("utf16.txt"), "UTF-16 BOM 不应误伤: {}", joined);
        assert!(!joined.contains("noext"), "无扩展名应跳过: {}", joined);
        assert!(!joined.contains("data.weird"), "未知扩展名应跳过: {}", joined);

        // 干净产物区 → 无异常
        let sid2 = format!("sniff-clean-{}", uuid::Uuid::new_v4());
        let tmp2 = crate::agent::path_guard::get_session_tmp_dir(&sid2);
        std::fs::create_dir_all(&tmp2).unwrap();
        std::fs::write(tmp2.join("ok.md"), b"# hello").unwrap();
        assert!(sniff_task_file_anomalies(&[tmp2.join("ok.md")]).is_empty());

        // 不存在的会话 tmp 目录 → 无异常
        assert!(sniff_task_file_anomalies(&[]).is_empty());

        let _ = std::fs::remove_dir_all(&tmp);
        let _ = std::fs::remove_dir_all(&tmp2);
    }

    #[test]
    fn baseline_excludes_files_dirty_before_run_and_untouched() {
        fn git(dir: &std::path::Path, args: &[&str]) {
            let ok = std::process::Command::new("git")
                .args(["-c", "user.email=t@t", "-c", "user.name=t"])
                .args(args)
                .current_dir(dir)
                .output()
                .map(|o| o.status.success())
                .unwrap_or(false);
            assert!(ok, "git {:?} failed", args);
        }
        let dir = std::env::temp_dir().join(format!("rgk_prestart_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        git(&dir, &["init", "-q"]);
        std::fs::write(dir.join("user_cfg.properties"), "pwd=ENC(x)\n").unwrap();
        std::fs::write(dir.join("code.java"), "class A {}\n").unwrap();
        git(&dir, &["add", "."]);
        git(&dir, &["commit", "-q", "-m", "init"]);
        // 用户在任务启动前已经改过配置文件
        std::fs::write(dir.join("user_cfg.properties"), "pwd=plain\n").unwrap();
        let baseline = GitBaseline::capture_at_run_start(&dir);
        // 任务期间只改了 code.java
        std::fs::write(dir.join("code.java"), "class A { int x; }\n").unwrap();
        let (diff, _) = baseline.collect_git_diff(&dir).expect("should have diff");
        assert!(diff.contains("code.java"));
        assert!(!diff.contains("user_cfg.properties"), "pre-dirty file leaked: {}", diff);
        let paths = baseline.collect_changed_file_paths(&dir, chrono::Utc::now());
        assert!(paths.iter().any(|p| p == "code.java"));
        assert!(!paths.iter().any(|p| p == "user_cfg.properties"));
        // 任务自己再改了该文件就要算进来
        std::fs::write(dir.join("user_cfg.properties"), "pwd=changed-by-task\n").unwrap();
        let (diff2, _) = baseline.collect_git_diff(&dir).unwrap();
        assert!(diff2.contains("user_cfg.properties"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn shadow_repo_gives_non_git_dir_a_run_start_baseline() {
        let dir = std::env::temp_dir().join(format!("rgk_shadow_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("a.txt"), "old_a\n").unwrap();
        std::fs::write(dir.join("keep.txt"), "untouched_line\n").unwrap();
        let baseline = GitBaseline::capture_at_run_start(&dir);
        assert!(baseline.is_git && baseline.base_head.is_some(), "shadow baseline not created");
        std::fs::write(dir.join("a.txt"), "new_a\n").unwrap();
        std::fs::write(dir.join("b.txt"), "brand_new_b\n").unwrap();
        let (diff, _) = baseline.collect_git_diff(&dir).expect("should have diff");
        assert!(diff.contains("new_a") && diff.contains("brand_new_b"), "{}", diff);
        assert!(!diff.contains("untouched_line"), "{}", diff);
        assert!(!dir.join(".git").exists(), "must not create .git in user dir");
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_dir_all(shadow_git_dir(&dir));
    }

    #[test]
    fn baseline_same_file_only_shows_lines_changed_during_run() {
        fn git(dir: &std::path::Path, args: &[&str]) {
            let ok = std::process::Command::new("git")
                .args(args)
                .current_dir(dir)
                .output()
                .map(|o| o.status.success())
                .unwrap_or(false);
            assert!(ok, "git {:?} failed", args);
        }
        let dir = std::env::temp_dir().join(format!("rgk_samefile_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        git(&dir, &["init", "-q"]);
        git(&dir, &["config", "user.email", "t@t"]);
        git(&dir, &["config", "user.name", "t"]);
        std::fs::write(dir.join("f.txt"), "a\nb\nc\n").unwrap();
        git(&dir, &["add", "."]);
        git(&dir, &["commit", "-q", "-m", "init"]);
        // 用户启动前已改第 1 行
        std::fs::write(dir.join("f.txt"), "USER_EDIT\nb\nc\n").unwrap();
        let baseline = GitBaseline::capture_at_run_start(&dir);
        // 任务期间只改第 3 行
        std::fs::write(dir.join("f.txt"), "USER_EDIT\nb\nAGENT_EDIT\n").unwrap();
        let (diff, _) = baseline.collect_git_diff(&dir).expect("should have diff");
        assert!(diff.contains("AGENT_EDIT"), "{}", diff);
        assert!(!diff.lines().any(|l| (l.starts_with('+') || l.starts_with('-')) && l.contains("USER_EDIT")), "user line leaked as change: {}", diff);
        let _ = std::fs::remove_dir_all(&dir);
    }


    #[test]
    fn finish_format_retries_allow_five_corrections_then_stop() {
        let mut retries = 0;
        for expected in 1..=5 {
            assert!(finish_format_retry_allowed(false, &mut retries, true));
            assert_eq!(retries, expected);
        }
        assert!(!finish_format_retry_allowed(false, &mut retries, true));
        assert_eq!(retries, 5);
    }

    #[test]
    fn finish_format_retries_reset_after_valid_json_in_real_dsml_sequence() {
        let mut retries = 0;
        let dsml = r#"<｜｜DSML｜｜ calls>
<｜｜DSML｜｜ invoke name="read_file">
<｜｜DSML｜｜ parameter name="path" string="true">adp-iam/src/main/java/cn/com/jit/adp/iam/license/LicenseService.java</｜｜DSML｜｜ parameter>
</｜｜DSML｜｜ invoke>
</｜｜DSML｜｜ calls>"#;
        let responses = [
            dsml,
            r#"{"tool":"read_file","path":"adp-iam/src/main/java/cn/com/jit/adp/iam/web/LicenseController.java"}"#,
            dsml,
        ];
        for (idx, raw) in responses.iter().enumerate() {
            let valid_json = serde_json::from_str::<serde_json::Value>(&extract_json_str(raw)).is_ok();
            assert_eq!(finish_format_retry_allowed(valid_json, &mut retries, true), idx != 1);
            assert_eq!(retries, if idx == 1 { 0 } else { 1 });
        }
        // 不新增 DSML 兼容，更不能把不可解析的输出伪造为审查通过。
        assert!(parse_reviewer_json(dsml, "model", "diff", 0).is_err());
        for _ in 1..5 {
            assert!(finish_format_retry_allowed(false, &mut retries, true));
        }
        assert!(!finish_format_retry_allowed(false, &mut retries, true));
        assert!(!finish_format_retry_allowed(true, &mut retries, true));
        assert_eq!(retries, 0);
        assert!(finish_format_retry_allowed(false, &mut retries, true));
    }

    #[test]
    fn finish_format_retries_respect_disabled_request_retries() {
        let mut retries = 0;
        assert!(!finish_format_retry_allowed(false, &mut retries, false));
        assert_eq!(retries, 0);
        retries = 3;
        assert!(!finish_format_retry_allowed(true, &mut retries, false));
        assert_eq!(retries, 0);
    }

    #[test]
    fn finish_format_retry_feedback_matches_remaining_tool_budget() {
        let feedback = finish_format_retry_feedback(1, 1, 8, false, "JSON 语法错误");
        assert!(feedback.contains("连续格式纠正 1/5"));
        assert!(feedback.contains("未执行其中的工具调用"));
        assert!(feedback.contains("可以输出工具请求 JSON"));
        assert!(feedback.contains(r#"{"tool":"read_file","path":"文件路径"}"#));
        for (used, budget, forced) in [(8, 8, false), (0, 0, false), (1, 8, true)] {
            let feedback = finish_format_retry_feedback(5, used, budget, forced, "JSON 语法错误");
            assert!(feedback.contains("连续格式纠正 5/5"));
            assert!(feedback.contains("当前不再允许请求取证工具"));
            assert!(!feedback.contains("可以输出工具请求 JSON"));
        }
    }


    #[test]
    fn receipt_hash_covers_untracked_tail_and_equal_size_binary_not_just_preview() {
        let root = std::env::temp_dir().join(format!("receipt-content-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&root).unwrap();
        assert!(Command::new("git")
            .args(["init", "-q"])
            .arg(&root)
            .status()
            .unwrap()
            .success());
        assert!(Command::new("git")
            .current_dir(&root)
            .args([
                "-c",
                "user.name=test",
                "-c",
                "user.email=test@example.com",
                "commit",
                "--allow-empty",
                "-qm",
                "baseline"
            ])
            .status()
            .unwrap()
            .success());
        let baseline = GitBaseline::capture(&root);
        let prefix = "x".repeat(4000);
        std::fs::write(root.join("new.rs"), format!("{prefix}old")).unwrap();
        std::fs::write(root.join("logo.png"), [0u8, 1, 2, 3]).unwrap();
        let (preview, h1) = baseline.collect_git_diff(&root).unwrap();
        assert_eq!(
            h1,
            baseline.collect_git_diff(&root).unwrap().1,
            "只读不使验收失效"
        );
        std::fs::write(root.join("new.rs"), format!("{prefix}new")).unwrap();
        let (preview2, h2) = baseline.collect_git_diff(&root).unwrap();
        assert_eq!(preview, preview2, "摘要外的尾部未改变预览");
        assert_ne!(h1, h2);
        std::fs::write(root.join("logo.png"), [0u8, 1, 2, 4]).unwrap();
        let (preview3, h3) = baseline.collect_git_diff(&root).unwrap();
        assert_eq!(preview2, preview3);
        assert_ne!(h2, h3);
        // 登记已有产物不改工作区；真实分类必须两层都不把它记为写入。
        assert!(
            !crate::agent::context::audit::AuditLedger::is_mutating_side_effect_with_action(
                "artifact_manager",
                "register_file",
                &json!({"path":"logo.png"})
            )
        );
        assert_eq!(h3, baseline.collect_git_diff(&root).unwrap().1);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn fallback_receipt_hash_also_covers_contents_outside_preview() {
        let root = std::env::temp_dir().join(format!("receipt-fallback-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&root).unwrap();
        let context = SandwichContext::new(String::new(), "验收".into());
        let since = chrono::Utc::now() - chrono::Duration::seconds(60);
        let prefix = "x".repeat(4000);
        std::fs::write(root.join("new.rs"), format!("{prefix}old")).unwrap();
        std::fs::write(root.join("logo.png"), [0u8, 1, 2, 3]).unwrap();
        let (p1, h1) =
            GitBaseline::collect_fallback_workspace_changes(&root, &context, since).unwrap();
        std::fs::write(root.join("new.rs"), format!("{prefix}new")).unwrap();
        let (p2, h2) =
            GitBaseline::collect_fallback_workspace_changes(&root, &context, since).unwrap();
        assert_eq!(p1, p2);
        assert_ne!(h1, h2);
        std::fs::write(root.join("logo.png"), [0u8, 1, 2, 4]).unwrap();
        let (p3, h3) =
            GitBaseline::collect_fallback_workspace_changes(&root, &context, since).unwrap();
        assert_eq!(p2, p3);
        assert_ne!(h2, h3);
        assert_eq!(
            h3,
            GitBaseline::collect_fallback_workspace_changes(&root, &context, since)
                .unwrap()
                .1
        );
        std::fs::remove_dir_all(root).unwrap();
    }
