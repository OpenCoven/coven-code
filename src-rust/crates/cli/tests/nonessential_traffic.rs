//! `COVEN_CODE_DISABLE_NONESSENTIAL_TRAFFIC` turns off the model catalog
//! refresh like `COVEN_CODE_DISABLE_MODELS_FETCH` does (follow-up to #516).

use std::io::{Read, Write};
use std::net::TcpListener;
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

/// A catalog server that answers every request with a 500 and counts them.
fn counting_catalog() -> (String, Arc<AtomicUsize>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/api.json", listener.local_addr().unwrap());
    let hits = Arc::new(AtomicUsize::new(0));
    let counted = Arc::clone(&hits);
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { continue };
            counted.fetch_add(1, Ordering::SeqCst);
            let mut request = [0_u8; 4096];
            let _ = stream.read(&mut request);
            let _ = stream.write_all(
                b"HTTP/1.1 500 Internal Server Error\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
            );
        }
    });
    (url, hits)
}

/// Refreshes a synthetic provider catalog at `url` in a scratch home,
/// with `extra` added to the environment, and returns its stderr.
fn refresh_models(url: &str, extra: &[(&str, &str)]) -> String {
    let home = tempfile::tempdir().unwrap();
    let mut command = Command::new(env!("CARGO_BIN_EXE_coven-code"));
    command
        .current_dir(home.path())
        .args(["models", "fixture", "--refresh", "--json"])
        .env_remove("COVEN_CODE_DISABLE_MODELS_FETCH")
        .env_remove("COVEN_CODE_DISABLE_NONESSENTIAL_TRAFFIC")
        .env_remove("MODELS_DEV_URL")
        // Reach the local server directly, not through a proxy.
        .env("NO_PROXY", "*")
        .env("no_proxy", "*")
        .env("COVEN_CODE_MODELS_URL", url)
        .env("HOME", home.path())
        .env("USERPROFILE", home.path())
        .env("XDG_CACHE_HOME", home.path().join("cache"))
        .env("COVEN_CODE_HOME", home.path().join("code"))
        .env("COVEN_HOME", home.path().join("coven"))
        .stdin(std::process::Stdio::null());
    for (key, value) in extra {
        command.env(key, value);
    }
    let output = command.output().unwrap();
    assert!(output.status.success(), "{output:?}");
    String::from_utf8_lossy(&output.stderr).into_owned()
}

#[test]
fn the_nonessential_traffic_variable_turns_off_the_model_catalog_refresh() {
    // Control: without an opt-out, the refresh reaches the server.
    let (url, hits) = counting_catalog();
    let stderr = refresh_models(&url, &[]);
    assert_eq!(hits.load(Ordering::SeqCst), 1, "{stderr}");

    // Presence is enough, as for the other opt-outs.
    for value in ["1", "0", ""] {
        let (url, hits) = counting_catalog();
        let stderr = refresh_models(&url, &[("COVEN_CODE_DISABLE_NONESSENTIAL_TRAFFIC", value)]);
        assert_eq!(hits.load(Ordering::SeqCst), 0, "value {value:?}: {stderr}");
    }
}

#[test]
fn forced_refresh_keeps_last_good_catalog_through_errors_and_restart() {
    let home = tempfile::tempdir().unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/api.json", listener.local_addr().unwrap());
    let old = r#"{"fixture":{"id":"fixture","name":"Fixture","models":{"first":{"id":"first","name":"First"}}}}"#;
    let new = old.replace("first", "second");
    let responses = [old, "{", "{}", old, &new].map(str::to_owned);
    let server = std::thread::spawn(move || {
        for (i, body) in responses.iter().enumerate() {
            let (mut stream, _) = listener.accept().unwrap();
            let mut request = [0u8; 4096];
            assert!(stream.read(&mut request).unwrap() > 0);
            // The fourth response closes partway through its announced body.
            let len = body.len() + if i == 3 { 8 } else { 0 };
            write!(
                stream,
                "HTTP/1.1 200 OK\r\nContent-Length: {len}\r\nConnection: close\r\n\r\n{body}"
            )
            .unwrap();
        }
    });
    let run = |refresh: bool, offline: bool| {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_coven-code"));
        cmd.current_dir(home.path())
            .args(["models", "fixture", "--json"])
            .env_remove("COVEN_CODE_DISABLE_MODELS_FETCH")
            .env_remove("COVEN_CODE_DISABLE_NONESSENTIAL_TRAFFIC")
            .env_remove("COVEN_CODE_MODELS_PATH")
            .env("HOME", home.path())
            .env("USERPROFILE", home.path())
            .env("XDG_CACHE_HOME", home.path().join("cache"))
            .env("COVEN_CODE_HOME", home.path().join("engine"))
            .env("COVEN_CODE_MODELS_URL", &url)
            .env("NO_PROXY", "*")
            .env("no_proxy", "*");
        if refresh {
            cmd.arg("--refresh");
        }
        if offline {
            cmd.env("COVEN_CODE_DISABLE_MODELS_FETCH", "");
        }
        let output = cmd.output().unwrap();
        assert!(output.status.success(), "{output:?}");
        serde_json::from_slice::<serde_json::Value>(&output.stdout).unwrap()
    };
    let first = run(true, false);
    assert_eq!(first["fixture/first"]["availability"], "unverified");
    for _ in 0..3 {
        assert_eq!(run(true, false), first);
        assert_eq!(run(false, false), first);
    }
    assert_eq!(run(true, true), first);
    let replacement = run(true, false);
    assert!(replacement.get("fixture/first").is_none());
    assert!(replacement.get("fixture/second").is_some());
    server.join().unwrap();
    assert_eq!(run(true, false), replacement);
}

#[test]
fn local_pin_and_preview_filter_survive_forced_offline_refresh() {
    let scratch = tempfile::tempdir().unwrap();
    let pin = scratch.path().join("pinned.json");
    let original = br#"{"antigravity":{"id":"antigravity","name":"Google","models":{"shared":{"id":"shared","name":"Shared"},"early":{"id":"early","name":"Early","status":"alpha"}}}}"#;
    std::fs::write(&pin, original).unwrap();
    for (experimental, expected) in [("0", false), ("1", true)] {
        let output = Command::new(env!("CARGO_BIN_EXE_coven-code"))
            .current_dir(scratch.path())
            .args(["models", "agy", "--refresh", "--json"])
            .env("COVEN_CODE_HOME", scratch.path())
            .env("COVEN_CODE_MODELS_PATH", &pin)
            .env("COVEN_CODE_DISABLE_NONESSENTIAL_TRAFFIC", "1")
            .env("COVEN_CODE_ENABLE_EXPERIMENTAL_MODELS", experimental)
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
        let rows: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(rows["antigravity/shared"]["availability"], "unverified");
        assert_eq!(rows.get("antigravity/early").is_some(), expected);
        assert_eq!(std::fs::read(&pin).unwrap(), original);
    }
}
