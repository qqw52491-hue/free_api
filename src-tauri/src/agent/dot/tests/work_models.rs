use super::{chat, TestDb};
use crate::agent::{
    dot::{
        handoff::{Attempt, Brief, Start},
        models::{dot_set_work_model, dot_work_models, Menu, Mode, Pending},
        Action,
    },
    review_team::tests::seed_review_model,
};
use serde_json::{json, Value};
use tauri::Manager;

fn fixture() -> TestDb {
    let f = TestDb::new();
    seed_review_model(&f.db, "one", "shared", true);
    seed_review_model(&f.db, "off", "disabled", false);
    seed_review_model(&f.db, "other", "unlisted", true);
    f.db.writer().unwrap().execute_batch(r#"
        UPDATE models SET provider_capabilities='{"tiers":{"精细":{"reasoning_effort":"max","private_field":"NO_LEAK"},"extra":{"temperature":0.2}}}' WHERE id='one';
        INSERT INTO platforms(id,name,base_url,api_key,created_at)
        VALUES('another','second','http://127.0.0.1:54321','KEY_SECRET','now');
        INSERT INTO models(id,platform_id,name,display_name,created_at)
        VALUES('two','another','shared','同名','now');
    "#).unwrap();
    f
}

#[tokio::test]
async fn only_selected_current_tiers_are_exposed_and_only_under_their_own_platform() {
    let f = fixture();
    let db = &f.db;
    let app = tauri::test::mock_app();
    app.manage(db.clone());
    let mut input = chat("测试");
    input.work_mode = Mode::Auto;
    let mut context = json!({});
    assert!(!Menu::prepare(db, &input, &mut context).unwrap().enabled());
    assert_eq!(context, json!({}));
    let all = dot_work_models(app.state()).await.unwrap();
    assert_eq!(all.len(), 3);
    assert!(all.iter().all(|m| m["selected"] == json!([])));
    for (id, tiers) in [
        ("off", vec!["auto"]),
        ("missing", vec!["auto"]),
        ("one", vec!["auto", "auto"]),
        ("two", vec!["精细"]),
        ("one", vec!["auto", "typo"]),
    ] {
        assert!(dot_set_work_model(
            app.state(),
            id.into(),
            tiers.into_iter().map(String::from).collect()
        )
        .await
        .is_err());
    }
    dot_set_work_model(app.state(), "one".into(), vec!["精细".into()])
        .await
        .unwrap();
    let single = Menu::prepare(db, &input, &mut context).unwrap();
    assert_eq!(
        context["available_models"][0]["choices"],
        json!({"m1":"精细"})
    );
    assert!(single.resolve(&Value::Null).is_ok());
    assert!(single.resolve(&json!("one")).is_err());
    dot_set_work_model(app.state(), "two".into(), vec!["auto".into()])
        .await
        .unwrap();
    let both = Menu::prepare(db, &input, &mut context).unwrap();
    assert_eq!(context["available_models"].as_array().unwrap().len(), 2);
    assert_eq!(
        context["available_models"][1]["choices"],
        json!({"m2":"auto"})
    );
    assert_eq!(context["available_models"][1]["label"], "同名");
    for token in [
        "KEY_SECRET",
        "NO_LEAK",
        "private_field",
        "127.0.0.1",
        "54321",
        "provider_capabilities",
        "reasoning_effort",
    ] {
        assert!(
            !context.to_string().contains(token) && !json!(all).to_string().contains(token),
            "{token}"
        );
    }
    for token in ["disabled", "unlisted", "another", "extra"] {
        assert!(!context.to_string().contains(token), "{token}");
    }
    for bad in [
        Value::Null,
        json!("m3"),
        json!("other"),
        json!({"id":"one"}),
        json!("max"),
    ] {
        assert!(both.resolve(&bad).is_err());
    }
    let pick = both.resolve(&json!("m2")).unwrap();
    // Removing an earlier option must not shift a short code onto a different model.
    dot_set_work_model(app.state(), "one".into(), vec![])
        .await
        .unwrap();
    let mut routing = input.routing.clone();
    let receipt = pick
        .bind(&db.reader().unwrap(), &mut routing)
        .unwrap()
        .unwrap();
    assert_eq!(routing.pro, "two");
    assert_eq!(routing.flash, "two");
    assert_eq!(routing.vision, "v");
    assert_eq!(routing.stages.final_review, Some(true));
    assert_eq!(
        json!(receipt),
        json!({"source":"dot","name":"shared","platform":"second","effort":"auto"})
    );
    assert!(single
        .resolve(&json!("m1"))
        .unwrap()
        .bind(&db.reader().unwrap(), &mut routing)
        .is_err());
    assert_eq!(routing.pro, "two");
}

#[tokio::test]
async fn removing_a_tier_or_disabling_a_model_while_dot_thinks_cannot_change_the_target() {
    let f = fixture();
    let db = &f.db;
    let app = tauri::test::mock_app();
    app.manage(db.clone());
    dot_set_work_model(app.state(), "one".into(), vec!["精细".into()])
        .await
        .unwrap();
    let mut input = chat("把这个交给后台");
    input.work_mode = Mode::Auto;
    let prepare = || Menu::prepare(db, &input, &mut json!({})).unwrap();
    let pick = prepare().resolve(&json!("m1")).unwrap();
    let mut routing = input.routing.clone();
    for sql in [
        "UPDATE models SET enabled=0 WHERE id='one'",
        "UPDATE models SET enabled=1,provider_capabilities='{\"tiers\":{\"new\":{}}}' WHERE id='one'",
    ] {
        db.writer().unwrap().execute_batch(sql).unwrap();
        assert!(!prepare().enabled());
        assert!(pick.bind(&db.reader().unwrap(), &mut routing).is_err());
        assert_eq!(routing.pro, "p");
        assert_eq!(routing.flash, "f");
    }
    dot_set_work_model(app.state(), "one".into(), vec!["new".into()])
        .await
        .unwrap();
    db.writer()
        .unwrap()
        .execute(
            "UPDATE models SET provider_capabilities=?1 WHERE id='one'",
            [r#"{"tiers":{"new":{},"faster":{},"精细":{}}}"#],
        )
        .unwrap();
    let current = dot_work_models(app.state()).await.unwrap();
    assert_eq!(
        current.iter().find(|row| row["id"] == "one").unwrap()["selected"],
        json!(["new"])
    );
    assert!(pick.bind(&db.reader().unwrap(), &mut routing).is_err());
    let latest = prepare().resolve(&json!("m1")).unwrap();
    db.writer()
        .unwrap()
        .execute_batch("UPDATE models SET name='replaced' WHERE id='one'")
        .unwrap();
    assert!(latest.bind(&db.reader().unwrap(), &mut routing).is_err());
    db.writer()
        .unwrap()
        .execute_batch("DELETE FROM models WHERE id='one'")
        .unwrap();
    assert!(!prepare().enabled());
    let left: i64 = db
        .reader()
        .unwrap()
        .query_row("SELECT count(*) FROM agent_dot_models", [], |r| r.get(0))
        .unwrap();
    assert_eq!(left, 0);
}

#[tokio::test]
async fn explicit_overrides_and_direct_actions_do_not_offer_an_automatic_menu() {
    let f = fixture();
    let app = tauri::test::mock_app();
    app.manage(f.db.clone());
    dot_set_work_model(app.state(), "two".into(), vec!["auto".into()])
        .await
        .unwrap();
    let mut input = chat("测试");
    let mut context = json!({});
    let empty = Menu::prepare(&f.db, &input, &mut context).unwrap();
    assert!(matches!(
        empty.resolve(&json!("m1")).unwrap(),
        Pending::Agent
    ));
    let mut other = chat("第二条");
    other.work_mode = Mode::Auto;
    assert!(!other.joins(&input));
    let selection = Menu::prepare(&f.db, &other, &mut json!({}))
        .unwrap()
        .resolve(&json!("m1"))
        .unwrap();
    input.work_mode = Mode::Manual;
    input.routing.pro = "one".into();
    input.routing.pro_reasoning_effort = "精细".into();
    assert!(!Menu::prepare(&f.db, &input, &mut context)
        .unwrap()
        .enabled());
    let mut brief = Brief::from_input(
        &input,
        Start {
            selection,
            ..Default::default()
        },
    );
    brief
        .bind_model(&f.db.reader().unwrap(), &mut input.routing)
        .unwrap();
    assert_eq!(json!(brief)["work_model"]["source"], "manual");
    assert_eq!(input.routing.flash, "one");
    assert_eq!(input.routing.flash_reasoning_effort, "精细");
    assert_eq!(input.routing.vision, "v");
    assert_eq!(input.routing.triage_effort("work-session"), "auto");
    input.routing.triage_effort_session = Some("work-session".into());
    assert_eq!(input.routing.triage_effort("work-session"), "精细");
    assert_eq!(input.routing.triage_effort("child-session"), "auto");
    assert!(json!(input.routing).get("triage_effort_session").is_none());
    input.work_mode = Mode::Auto;
    for action in [Action::Work { project_id: None }, Action::Subtask] {
        input.action = action;
        assert!(!Menu::prepare(&f.db, &input, &mut context)
            .unwrap()
            .enabled());
    }
    other.options.compare = vec![
        Attempt {
            work_id: "a".into(),
            run_id: "r".into(),
        },
        Attempt {
            work_id: "b".into(),
            run_id: "s".into(),
        },
    ];
    assert!(!Menu::prepare(&f.db, &other, &mut context)
        .unwrap()
        .enabled());
    assert_eq!(context, json!({}));
}
