use super::*;
pub(crate) struct TestDb {
    pub root: std::path::PathBuf,
    pub db: DbState,
}
impl TestDb {
    pub fn new() -> Self {
        let root = std::env::temp_dir().join(format!("review-team-db-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&root).unwrap();
        let db = DbState(std::sync::Arc::new(std::sync::Mutex::new(
            crate::db::init_db(&root.join("test.db")).unwrap(),
        )));
        Self { root, db }
    }
}
impl Drop for TestDb {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}
use serde_json::json;

pub(crate) fn seed_review_model(db: &DbState, id: &str, name: &str, enabled: bool) {
    let conn = db.0.lock().unwrap();
    conn.execute("INSERT OR IGNORE INTO platforms (id,name,base_url,api_key,created_at)
        VALUES ('mock','mock','http://127.0.0.1:1/v1','','now')", []).unwrap();
    conn.execute("INSERT INTO models (id,platform_id,name,display_name,created_at,enabled)
        VALUES (?1,'mock',?2,?2,'now',?3)", rusqlite::params![id, name, enabled]).unwrap();
}

pub(crate) fn save_review_exclusions(db: &DbState, session: &str, models: &[&str]) {
    let context = SandwichContext::new("sys".into(), "goal".into());
    let mut checkpoint = crate::agent::checkpoint::load_checkpoint(db, session).unwrap()
        .unwrap_or_else(|| crate::agent::checkpoint::AgentCheckpoint::new(session.into(), &context));
    checkpoint.data.history_task_id = "fixture-task".into();
    checkpoint.excluded_review_models = models.iter().map(|model| (*model).to_owned()).collect();
    crate::agent::checkpoint::save_checkpoint(db, &mut checkpoint).unwrap();
}

#[test]
fn task_review_exclusions_filter_cross_family_and_backup_without_changing_main_routing() {
    use crate::agent::router::{AgentRouter, ModelRoutingConfig};
    let fixture = TestDb::new();
    for (id, name, enabled) in [
        ("main", "gpt-main", true), ("blocked-alt", "claude-slow", true),
        ("alternate", "claude-fast", true), ("disabled", "gemini-disabled", false),
    ] {
        seed_review_model(&fixture.db, id, name, enabled);
    }
    save_review_exclusions(&fixture.db, "stopped", &["main", "blocked-alt"]);
    let models = ReviewModels::load(&fixture.db, "stopped", &[]).unwrap();
    let mut routing = ModelRoutingConfig {
        pro: "main".into(), flash: "main".into(), auto_cross_family_reviewer: true,
        reviewer_backup_model: "blocked-alt".into(), ..Default::default()
    };
    assert_eq!(models.default_model(&fixture.db, &routing, "main").unwrap().0, "alternate");
    assert_eq!(models.backup(&routing), None);
    routing.reviewer_backup_model = "disabled".into();
    assert_eq!(models.backup(&routing), None);
    routing.reviewer_backup_model = "alternate".into();
    assert_eq!(models.backup(&routing), Some("alternate"));
    assert_eq!(AgentRouter::route(&SandwichContext::new("sys".into(), "goal".into()), &routing).model_id, "main");
    assert!(ReviewModels::load(&fixture.db, "new-task", &[]).unwrap().allows("main"));
}

pub(crate) fn seed_cards(db: &DbState, count: usize) -> Vec<RoleCard> {
    db.0.lock()
        .unwrap()
        .execute("DELETE FROM agent_role_cards", [])
        .unwrap();
    (0..count)
        .map(|i| {
            crate::agent::tools::role_manager::upsert_card(db,&json!({
        "name":format!("review_{i}"),"label":format!("独立专家{i}"),"enabled":true,
        "model_id":"mock","allowed_kinds":"reviewer","persona_prompt":format!("REVIEW_MEMBER_{i}"),
        "scope_hints":if i==1 {"frontend"}else{"backend"}
    })).unwrap()
        })
        .collect()
}

#[tokio::test]
async fn review_team_selection_caps_three_preserves_primary_and_respects_exclusions() {
    let mock = TestDb::new();
    let cards = seed_cards(&mock.db, 5);
    let context = SandwichContext::new("sys".into(), "goal".into());
    let single = review_team_where(&mock.db, &context, &[], &[], false, Some(cards[4].clone()), |_| true);
    assert_eq!(
        single.iter().map(|c| c.name.as_str()).collect::<Vec<_>>(),
        vec!["review_4"]
    );
    let selected = review_team_where(
        &mock.db,
        &context,
        &["src/a.vue".into()],
        &["review_1".into()],
        true,
        Some(cards[4].clone()),
        |_| true,
    );
    assert_eq!(selected.len(), 3);
    assert_eq!(selected[0].name, "review_4");
    assert!(!selected.iter().any(|c| c.name == "review_1"));
    seed_cards(&mock.db, 1);
    assert_eq!(
        review_team_where(&mock.db, &context, &[], &[], true, None, |_| true).len(),
        1
    );
    seed_cards(&mock.db, 0);
    assert!(review_team_where(&mock.db, &context, &[], &[], true, None, |_| true).is_empty());
}

#[tokio::test]
async fn single_final_review_fingerprint_changes_with_its_selected_role() {
    let fixture = TestDb::new();
    seed_cards(&fixture.db, 2);
    let config = crate::agent::router::ModelRoutingConfig::default();
    let roles = vec!["review_0".to_string()];
    let before = final_review_policy_fingerprint(&fixture.db, &config, &roles, &Default::default());
    crate::agent::tools::role_manager::upsert_card(&fixture.db, &json!({
        "name":"review_1", "persona_prompt":"unrelated change"
    })).unwrap();
    assert_eq!(before, final_review_policy_fingerprint(&fixture.db, &config, &roles, &Default::default()));
    crate::agent::tools::role_manager::upsert_card(&fixture.db, &json!({
        "name":"review_0", "persona_prompt":"changed review instructions"
    })).unwrap();
    assert_ne!(before, final_review_policy_fingerprint(&fixture.db, &config, &roles, &Default::default()));
}

#[test]
fn final_reviewer_selection_skips_roles_with_missing_required_inputs() {
    let fixture = TestDb::new();
    seed_cards(&fixture.db, 2);
    let schema = json!({"fields":[{"name":"scope","field_type":"string","required":true,"description":"scope"}]}).to_string();
    crate::agent::tools::role_manager::upsert_card(&fixture.db, &json!({
        "name":"review_0", "input_schema":schema
    })).unwrap();
    let card = final_review_primary(&fixture.db, &["review_0".into(), "review_1".into()], &[]).unwrap();
    assert_eq!(card.name, "review_1");
}

#[tokio::test]
async fn review_policy_fingerprint_tracks_people_and_role_changes_without_changing_defaults() {
    let mock = TestDb::new();
    seed_cards(&mock.db, 3);
    let mut config = crate::agent::router::ModelRoutingConfig::default();
    let single = final_review_policy_fingerprint(&mock.db, &config, &[], &Default::default());
    config.stage_review_committee = true;
    let before = final_review_policy_fingerprint(&mock.db, &config, &[], &Default::default());
    assert_ne!(before, single);
    assert_eq!(before, final_review_policy_fingerprint(&mock.db, &config, &[], &Default::default()));
    config.disabled_role_cards.push("review_1".into());
    assert_ne!(before, final_review_policy_fingerprint(&mock.db, &config, &[], &Default::default()));
    config.disabled_role_cards.clear();
    crate::agent::tools::role_manager::upsert_card(
        &mock.db,
        &json!({"name":"review_0","label":"changed"}),
    )
    .unwrap();
    assert_ne!(before, final_review_policy_fingerprint(&mock.db, &config, &[], &Default::default()));
}

#[test]
fn plan_review_selection_uses_the_inputs_supplied_for_the_batch() {
    let fixture = TestDb::new();
    seed_cards(&fixture.db, 4);
    for (role, field) in [("review_0", "scope"), ("review_1", "approval_note")] {
        let schema = json!({"fields":[{
            "name":field, "field_type":"string", "required":true, "description":field,
        }]}).to_string();
        crate::agent::tools::role_manager::upsert_card(&fixture.db, &json!({
            "name":role, "input_schema":schema,
        })).unwrap();
    }
    let context = SandwichContext::new("sys".into(), "goal".into());
    let inputs = json!({"scope":"api"});
    let primary = recommended_primary(&fixture.db, &["review_0".into()], &[]);
    let cards = review_team_where(&fixture.db, &context, &[], &[], true, primary, |card| {
        crate::agent::tools::role_manager::validate_dispatch_inputs(card, Some(&inputs)).is_ok()
    });
    assert_eq!(cards[0].name, "review_0");
    let mut names: Vec<_> = cards.iter().map(|card| card.name.as_str()).collect();
    names.sort_unstable();
    assert_eq!(names, ["review_0", "review_2", "review_3"]);
}

#[test]
fn final_committee_policy_tracks_the_recommended_primary() {
    let fixture = TestDb::new();
    seed_cards(&fixture.db, 4);
    let config = crate::agent::router::ModelRoutingConfig {
        stage_review_committee: true, ..Default::default()
    };
    let original = final_review_policy_fingerprint(&fixture.db, &config, &["review_0".into()], &Default::default());
    let changed = final_review_policy_fingerprint(&fixture.db, &config, &["review_3".into()], &Default::default());
    assert_ne!(original, changed);
    assert_eq!(changed, final_review_policy_fingerprint(
        &fixture.db, &config, &["missing".into(), "review_3".into(), "review_0".into()], &Default::default(),
    ));
}

#[test]
fn recommendations_skip_missing_disabled_and_wrong_kind_without_increasing_headcount() {
    let fixture = TestDb::new();
    let cards = seed_cards(&fixture.db, 5);
    crate::agent::tools::role_manager::upsert_card(
        &fixture.db,
        &json!({"name":"worker_only","label":"worker","enabled":true,"allowed_kinds":"worker"}),
    )
    .unwrap();
    let names: Vec<String> = ["missing", "review_0", "worker_only", "review_2", "review_4"]
        .into_iter()
        .map(str::to_string)
        .collect();
    let disabled = vec!["reviewer:review_0".into()];
    let primary = recommended_primary(&fixture.db, &names, &disabled).unwrap();
    assert_eq!(primary.name, "review_2");
    let context = SandwichContext::new("sys".into(), "goal".into());
    let single = review_team_where(
        &fixture.db,
        &context,
        &[],
        &disabled,
        false,
        Some(primary.clone()),
        |_| true,
    );
    assert_eq!(single.len(), 1);
    let committee = review_team_where(&fixture.db, &context, &[], &disabled, true, Some(primary), |_| true);
    assert_eq!(committee.len(), 3);
    assert_eq!(committee[0].name, "review_2");
    assert!(!committee.iter().any(|c| c.name == "review_0"));
    assert!(
        recommended_primary(&fixture.db, &["missing".into(), "worker_only".into()], &[]).is_none()
    );
    assert_eq!(cards.len(), 5);
}
