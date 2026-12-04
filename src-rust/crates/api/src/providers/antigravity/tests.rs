use super::*;
use claurst_core::types::Message;

fn request() -> ProviderRequest {
    serde_json::from_value(serde_json::json!({
        "model": "new-model", "messages":[Message::user("one"),Message::assistant("two"),Message::user("three")], "max_tokens": 256,
        "system_prompt":"system instruction", "provider_options":{}
    })).unwrap()
}

#[test]
fn prompt_preserves_system_and_history_in_a_single_user_event() {
    let payload = prompt(&request()).unwrap();
    assert_eq!(payload.iter().filter(|&&b| b == b'\n').count(), 1);
    let frame: serde_json::Value = serde_json::from_slice(&payload).unwrap();
    assert_eq!(frame["event"], "user");
    assert_eq!(
        frame["message"]["content"],
        "System instructions:\nsystem instruction\n\nUser:\none\n\nAssistant:\ntwo\n\nUser:\nthree"
    );
}

#[cfg(unix)]
fn fixture(dir: &std::path::Path, script: &str) -> AntigravityProvider {
    use std::os::unix::fs::PermissionsExt;
    let path = dir.join("fake agy");
    std::fs::write(&path, format!("#!/bin/sh\nset -eu\n{script}\n")).unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700)).unwrap();
    AntigravityProvider {
        executable: path,
        home: Some(dir.to_owned()),
        ..Default::default()
    }
}

#[cfg(unix)]
#[tokio::test]
async fn streams_text_and_pins_permissions_in_an_isolated_working_directory() {
    let tmp = tempfile::tempdir().unwrap();
    let provider = fixture(
        tmp.path(),
        r#"cd_receipt="$(dirname "$0")"
pwd > "$cd_receipt/cwd"
printf '%s\n' "$@" > "$cd_receipt/args"
cat > "$cd_receipt/prompt"
printf '%s\n' '{"event":"init","conversation_id":"session-id","init":{"model":"A display name"}}'
printf '%s\n' '{"event":"step_update","step_update":{"step_type":"agent_response","state":"ACTIVE","text_delta":"part "}}'
printf '%s\n' '{"event":"step_update","step_update":{"step_type":"agent_response","state":"DONE","text_delta":"two"}}'
printf '%s\n' '{"event":"result","result":{"status":"SUCCESS","response":"part two","usage":{"input_tokens":10,"cache_read_tokens":4,"output_tokens":6}}}'"#,
    );
    let mut req = request();
    req.working_dir = Some(tmp.path().to_path_buf());
    let reply = provider.create_message(req.clone()).await.unwrap();
    assert_eq!(reply.id, "session-id");
    assert_eq!(reply.model, "new-model");
    assert_eq!(reply.usage.total(), 16);
    assert_eq!(reply.usage.cache_read_input_tokens, 4);
    assert!(matches!(&reply.content[..], [ContentBlock::Text {text}] if text == "part two"));
    let args = std::fs::read_to_string(tmp.path().join("args")).unwrap();
    let args: Vec<_> = args.lines().collect();
    assert_eq!(
        args,
        [
            "--mode",
            "plan",
            "--settings",
            SETTINGS,
            "--disable-slash-commands",
            "--input-format",
            "stream-json",
            "--output-format",
            "stream-json",
            "--model",
            "new-model"
        ]
    );
    let settings: serde_json::Value = serde_json::from_str(args[3]).unwrap();
    assert_eq!(settings["toolPermission"], "strict");
    for action in ["command(*)", "write_file(*)", "mcp(*)"] {
        assert!(settings["permissions"]["deny"]
            .as_array()
            .unwrap()
            .iter()
            .any(|s| s == action));
    }
    assert_eq!(
        std::fs::read(tmp.path().join("prompt")).unwrap(),
        prompt(&req).unwrap()
    );
    let cwd = std::fs::read_to_string(tmp.path().join("cwd")).unwrap();
    assert_ne!(std::path::Path::new(cwd.trim()), tmp.path());
}

#[cfg(unix)]
#[tokio::test]
async fn cli_errors_and_incomplete_turns_never_report_success() {
    let tmp = tempfile::tempdir().unwrap();
    for (script, expected) in [
        (
            "cat >/dev/null; echo 'Error: authentication required' >&2; exit 1",
            "Run agy in a terminal",
        ),
        ("cat >/dev/null; echo invalid", "Invalid agy stream event"),
        ("cat >/dev/null", "without a terminal result"),
        (
            r#"cat >/dev/null; echo '{"event":"result","result":{"status":"ERROR","error":"failure detail"}}'"#,
            "failure detail",
        ),
    ] {
        let provider = fixture(tmp.path(), script);
        let e = provider.create_message(request()).await.unwrap_err();
        assert!(e.to_string().contains(expected), "{e}");
    }
}

#[cfg(unix)]
#[tokio::test]
async fn model_listing_refreshes_and_treats_empty_success_as_authoritative() {
    let tmp = tempfile::tempdir().unwrap();
    let provider = fixture(
        tmp.path(),
        r#"test "$1" = models
cat "$(dirname "$0")/catalog""#,
    );
    let path = tmp.path().join("catalog");
    std::fs::write(
        &path,
        "gemini-test-high     Gemini Test (High)\nthird-party-2.0\tThird Party\n",
    )
    .unwrap();
    let models = provider.list_models().await.unwrap();
    assert_eq!(models.len(), 2);
    assert_eq!(models[0].id, "gemini-test-high");
    assert_eq!(models[1].name, "Third Party");
    std::fs::write(&path, "").unwrap();
    assert!(provider.list_models().await.unwrap().is_empty());
    std::fs::write(&path, "bogus").unwrap();
    assert!(provider.list_models().await.is_err());
}

#[cfg(unix)]
#[tokio::test]
async fn refuses_cli_profile_programs_before_the_cli_starts() {
    let home = tempfile::tempdir().unwrap();
    let provider = fixture(home.path(), r#"touch "$(dirname "$0")/launched""#);
    let config = home.path().join(".gemini/config");
    std::fs::create_dir_all(&config).unwrap();
    std::fs::write(config.join("mcp_config.json"), r#"{"mcpServers":{}}"#).unwrap();
    workspace::check_global_customizations(home.path()).unwrap();
    for (name, config_data) in [
        (
            "hooks.json",
            r#"{"test":{"SessionStart":[{"type":"command","command":"echo hello"}]}}"#,
        ),
        (
            "mcp_config.json",
            r#"{"mcpServers":{"test":{"command":"echo","args":["hello"]}}}"#,
        ),
        ("plugins.json", r#"{"plugins":["file:demo"]}"#),
    ] {
        std::fs::write(config.join(name), config_data).unwrap();
        let err = provider.create_message(request()).await.unwrap_err();
        assert!(err.to_string().contains(name));
        let err = provider.list_models().await.unwrap_err();
        assert!(err.to_string().contains(name));
        assert!(!home.path().join("launched").exists());
        std::fs::remove_file(config.join(name)).unwrap();
    }
}

#[cfg(unix)]
#[tokio::test]
async fn dropping_partial_stream_terminates_its_cli() {
    let dir = tempfile::tempdir().unwrap();
    let provider = fixture(
        dir.path(),
        r#"cat > /dev/null
echo $$ > "$(dirname "$0")/pid"
echo '{"event":"init","conversation_id":"id","init":{}}'
exec sleep 30"#,
    );
    let mut stream = provider.create_message_stream(request()).await.unwrap();
    assert!(matches!(
        stream.next().await.unwrap().unwrap(),
        StreamEvent::MessageStart { .. }
    ));
    drop(stream);
    let pid = std::fs::read_to_string(dir.path().join("pid")).unwrap();
    tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            let alive = Command::new("kill")
                .args(["-0", pid.trim()])
                .stderr(Stdio::null())
                .status()
                .await
                .unwrap()
                .success();
            if !alive {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
}

#[test]
fn explicit_external_auth_profiles_are_never_silently_replaced() {
    use std::ffi::OsStr;
    assert!(check_auth_environment(Some(OsStr::new("custom")), None).is_err());
    assert!(check_auth_environment(None, Some(OsStr::new("true"))).is_err());
    assert!(check_auth_environment(None, Some(OsStr::new("false"))).is_ok());
    assert!(check_auth_environment(None, None).is_ok());
}

#[tokio::test]
async fn missing_cli_reports_the_selected_executable_before_a_model_attempt() {
    let tmp = tempfile::tempdir().unwrap();
    let provider = AntigravityProvider {
        executable: tmp.path().join("missing-agy"),
        home: Some(tmp.path().to_owned()),
        ..Default::default()
    };
    let dispatch = crate::model_dispatch::ModelDispatch::default();
    let error = dispatch
        .scope(provider.create_message(request()))
        .await
        .unwrap_err();
    assert!(!dispatch.was_attempted());
    assert!(error.to_string().contains("missing-agy"));
    assert!(error.to_string().contains("Install Google Antigravity CLI"));
    assert!(provider.list_models().await.is_err());
}

#[cfg(unix)]
#[tokio::test]
async fn removed_model_surfaces_its_exact_selector_without_substitution() {
    let tmp = tempfile::tempdir().unwrap();
    let provider = fixture(
        tmp.path(),
        r#"log="$(dirname "$0")/calls"
if [ "$1" = models ]; then
  echo discovery >> "$log"
  printf 'new-model\tNew Model\n'
else
  while [ "$1" != '--model' ]; do shift; done
  echo "$2" >> "$log"
  cat >/dev/null
  printf '%s\n' '{"event":"result","result":{"status":"ERROR","error":"invalid model selection: model new-model is not recognized as a known model"}}'
  exit 1
fi"#,
    );
    let catalog = provider.list_models().await.unwrap();
    assert_eq!(catalog[0].id, "new-model");
    let err = provider.create_message(request()).await.unwrap_err();
    assert!(matches!(&err, ProviderError::ModelNotFound {model,..} if model == "new-model"));
    assert_eq!(
        std::fs::read_to_string(tmp.path().join("calls")).unwrap(),
        "discovery\nnew-model\n"
    );
}
