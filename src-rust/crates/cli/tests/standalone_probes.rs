//! Standalone discovery only prints synchronous metadata.
use std::process::Command;

#[test]
fn standalone_probes_do_not_initialize_tokio_workers() {
    let scratch = tempfile::tempdir().unwrap();
    for flag in ["--version", "-V", "--run-budget-capabilities"] {
        let probe = |workers: &str| {
            Command::new(env!("CARGO_BIN_EXE_coven-code"))
                .env_clear()
                .current_dir(scratch.path())
                .env("HOME", scratch.path())
                .env("USERPROFILE", scratch.path())
                .env("COVEN_CODE_HOME", scratch.path().join("code"))
                // Tokio rejects zero when it initializes its multithread pool.
                .env("TOKIO_WORKER_THREADS", workers)
                .arg(flag)
                .output()
                .unwrap()
        };
        let normal = probe("1");
        assert!(normal.status.success());
        assert!(!normal.stdout.is_empty());
        let without_pool = probe("0");
        assert!(without_pool.status.success(), "{flag}: {without_pool:?}");
        assert_eq!(without_pool.stdout, normal.stdout);
        assert_eq!(without_pool.stderr, normal.stderr);
    }
}
