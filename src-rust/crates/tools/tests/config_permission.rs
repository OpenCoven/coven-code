//! The model-facing Config tool checks permission before changing any global setting.
//! Each case runs in a child process with its own engine home, because the
//! settings file is found through process-wide environment.
use claurst_core::config::{Config, PermissionMode, Settings};
use claurst_core::permissions::{
    AutoPermissionHandler, PermissionDecision, PermissionHandler, PermissionManager,
    PermissionRequest,
};
use claurst_tools::{find_tool, ToolContext};
use serde_json::{json, Value};
use std::sync::{atomic::AtomicUsize, Arc};
use std::time::{Duration, Instant};

fn run_case(case: &str) {
    let home = tempfile::tempdir().unwrap();
    let mut child = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "config_permission_child",
            "--ignored",
            "--nocapture",
        ])
        .env("COVEN_CODE_HOME", home.path())
        .env_remove("COVEN_CODE_TEST_HOME")
        .env("COVEN_CONFIG_PERMISSION_CASE", case)
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(15);
    while child.try_wait().unwrap().is_none() {
        if Instant::now() >= deadline {
            child.kill().unwrap();
            let output = child.wait_with_output().unwrap();
            panic!(
                "fixture timed out: {}",
                String::from_utf8_lossy(&output.stderr)
            );
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    let output = child.wait_with_output().unwrap();
    assert!(
        output.status.success(),
        "{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(String::from_utf8_lossy(&output.stdout).contains("config-permission-fixture-complete"));
}

/// The context a headless run builds: a manager-backed auto handler in `mode`,
/// which refuses whatever an interactive session would ask about.
fn headless_context(mode: PermissionMode, home: &std::path::Path) -> ToolContext {
    let manager = Arc::new(std::sync::Mutex::new(PermissionManager::new(
        mode.clone(),
        &Settings::default(),
    )));
    ToolContext {
        working_dir: home.to_path_buf(),
        permission_mode: mode,
        permission_handler: Arc::new(AutoPermissionHandler::with_manager(manager.clone())),
        cost_tracker: claurst_core::cost::CostTracker::new(),
        session_id: "config-permission-fixture".into(),
        goal_turn: Default::default(),
        file_history: Arc::new(parking_lot::Mutex::new(
            claurst_core::file_history::FileHistory::new(),
        )),
        current_turn: Arc::new(AtomicUsize::new(0)),
        non_interactive: true,
        mcp_manager: None,
        config: Config::default(),
        managed_agent_config: None,
        completion_notifier: None,
        pending_permissions: None,
        permission_manager: Some(manager),
        user_question_tx: None,
    }
}

/// Approves, and changes the settings file while the tool waits for the
/// answer, as "always allow" does when it saves its rule.
struct SavesWhileAsked {
    path: std::path::PathBuf,
    assignment: String,
}

impl PermissionHandler for SavesWhileAsked {
    fn check_permission(&self, request: &PermissionRequest) -> PermissionDecision {
        self.request_permission(request)
    }

    fn request_permission(&self, request: &PermissionRequest) -> PermissionDecision {
        assert_eq!(request.tool_name, "Config");
        assert!(!request.is_read_only);
        assert!(request.description.contains(&self.assignment));
        let mut document: Value =
            serde_json::from_slice(&std::fs::read(&self.path).unwrap()).unwrap();
        assert!(
            document["duringApproval"].is_null(),
            "one decision per write"
        );
        document["duringApproval"] = json!(["external writer", 579]);
        std::fs::write(&self.path, serde_json::to_vec(&document).unwrap()).unwrap();
        PermissionDecision::Allow
    }
}

struct EnterPlanWhileAsked(Arc<std::sync::Mutex<PermissionManager>>);

impl PermissionHandler for EnterPlanWhileAsked {
    fn check_permission(&self, request: &PermissionRequest) -> PermissionDecision {
        self.request_permission(request)
    }

    fn request_permission(&self, _: &PermissionRequest) -> PermissionDecision {
        self.0.lock().unwrap().mode = PermissionMode::Plan;
        PermissionDecision::Allow
    }
}

fn assignments() -> [(&'static str, Value); 5] {
    [
        ("model", json!("codex/fixture")),
        ("max_tokens", json!(579)),
        ("auto_compact", json!(true)),
        ("verbose", json!(true)),
        ("permission_mode", json!("accept_edits")),
    ]
}

#[tokio::test]
#[ignore = "run by isolated parent with temporary engine home"]
async fn config_permission_child() {
    let case = std::env::var("COVEN_CONFIG_PERMISSION_CASE").unwrap();
    let home = std::path::PathBuf::from(std::env::var_os("COVEN_CODE_HOME").unwrap());
    let saved_mode = || Settings::load_sync().unwrap().config.permission_mode;
    let tool = find_tool("Config").unwrap();
    let path = home.join("settings.json");
    let initial = br#"{ "config": { "futureKey": 7, "auto_compact": false }, "unknown": true }"#;
    match case.as_str() {
        "unapproved" => {
            for mode in [
                PermissionMode::Default,
                PermissionMode::AcceptEdits,
                PermissionMode::Plan,
            ] {
                let ctx = headless_context(mode.clone(), &home);
                for (key, value) in assignments() {
                    std::fs::write(&path, initial).unwrap();
                    let result = tool
                        .execute(json!({"setting":key,"value":value}), &ctx)
                        .await;
                    assert!(
                        result.is_error && result.content.contains("Permission denied"),
                        "{key} in {mode:?}: {}",
                        result.content
                    );
                    assert_eq!(std::fs::read(&path).unwrap(), initial, "{key} in {mode:?}");
                    let read = tool.execute(json!({"setting":key}), &ctx).await;
                    assert!(
                        !read.is_error && read.content.starts_with(key),
                        "{}",
                        read.content
                    );
                }
            }
            std::fs::remove_file(&path).unwrap();
            let ctx = headless_context(PermissionMode::Default, &home);
            for value in ["accept_edits", "bypass_permissions", "plan", "default"] {
                let result = tool
                    .execute(json!({"setting":"permission_mode","value":value}), &ctx)
                    .await;
                assert!(result.is_error && result.content.contains("Permission denied"));
            }
            assert!(!path.exists());
            let unknown = tool
                .execute(json!({"setting":"permission_mode","value":"yolo"}), &ctx)
                .await;
            assert!(
                unknown.content.contains("Unknown permission_mode"),
                "{}",
                unknown.content
            );
            let overflow = tool
                .execute(json!({"setting":"max_tokens","value":4294967296_u64}), &ctx)
                .await;
            assert!(
                overflow.content.contains("unsigned 32-bit integer"),
                "{}",
                overflow.content
            );
        }
        "plan" => {
            // Simulate a saved allow rule in a CLI that switched to Plan after startup.
            let mut ctx = headless_context(PermissionMode::Default, &home);
            let rules = br#"{ "permissionRules": [{ "tool_name": "Config", "action": "Allow" }] }"#;
            std::fs::write(&path, rules).unwrap();
            let manager = ctx.permission_manager.as_ref().unwrap().clone();
            *manager.lock().unwrap() =
                PermissionManager::new(PermissionMode::Plan, &Settings::load_sync().unwrap());
            for (key, value) in assignments() {
                let result = tool
                    .execute(json!({"setting":key, "value":value}), &ctx)
                    .await;
                assert!(
                    result.is_error && result.content.contains("Plan mode"),
                    "{key}: {}",
                    result.content
                );
                assert_eq!(std::fs::read(&path).unwrap(), rules);
            }
            manager.lock().unwrap().mode = PermissionMode::Default;
            ctx.permission_handler = Arc::new(EnterPlanWhileAsked(manager));
            let result = tool
                .execute(json!({"setting":"verbose","value":true}), &ctx)
                .await;
            assert!(
                result.is_error && result.content.contains("Plan mode"),
                "{}",
                result.content
            );
            assert_eq!(std::fs::read(&path).unwrap(), rules);
        }
        "approved" => {
            let ctx = headless_context(PermissionMode::BypassPermissions, &home);
            let result = tool
                .execute(
                    json!({"setting":"permission_mode","value":"accept_edits"}),
                    &ctx,
                )
                .await;
            assert!(!result.is_error, "{}", result.content);
            assert_eq!(saved_mode(), PermissionMode::AcceptEdits);
        }
        "saved-during-approval" => {
            for (key, value) in assignments() {
                std::fs::write(&path, initial).unwrap();
                let mut ctx = headless_context(PermissionMode::Default, &home);
                ctx.permission_handler = Arc::new(SavesWhileAsked {
                    path: path.clone(),
                    assignment: format!("{key} = {value}"),
                });
                let result = tool
                    .execute(json!({"setting":key,"value":value}), &ctx)
                    .await;
                assert!(!result.is_error, "{}", result.content);
                let mut expected: Value = serde_json::from_slice(initial).unwrap();
                expected["duringApproval"] = json!(["external writer", 579]);
                expected["config"][key] = if key == "permission_mode" {
                    json!("acceptEdits")
                } else {
                    value
                };
                let saved: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
                assert_eq!(saved, expected, "{key}");
            }
        }
        _ => panic!("unknown fixture case"),
    }
    println!("config-permission-fixture-complete");
}

#[test]
fn unapproved_global_settings_writes_preserve_the_file() {
    run_case("unapproved");
}

#[test]
fn an_approved_change_to_the_saved_permission_mode_is_saved() {
    run_case("approved");
}

#[test]
fn an_approved_change_keeps_what_was_saved_while_it_waited_for_approval() {
    run_case("saved-during-approval");
}

#[test]
fn plan_refuses_saved_and_pending_config_approvals() {
    run_case("plan");
}
