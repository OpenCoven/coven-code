//! Query the CLI's own model selectors using the Agent SDK initialize handshake.

use super::*;
use claurst_core::provider_id::ModelId;
use serde::Deserialize;
use tokio::io::AsyncReadExt;

const REQUEST_ID: &str = "coven-model-catalog";

#[derive(Deserialize)]
struct Envelope {
    #[serde(rename = "type")]
    kind: String,
    response: Option<ControlResponse>,
}

#[derive(Deserialize)]
struct ControlResponse {
    request_id: String,
    subtype: String,
    response: Option<Initialize>,
}

#[derive(Deserialize)]
struct Initialize {
    models: Vec<CliModel>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct CliModel {
    value: String,
    display_name: String,
}

impl ClaudeCliProvider {
    pub(super) async fn cli_model_catalog(&self) -> Result<Vec<ModelInfo>, ProviderError> {
        tokio::time::timeout(
            std::time::Duration::from_secs(12),
            self.read_model_catalog(),
        )
        .await
        .map_err(|_| self.catalog_error("claude CLI model discovery timed out"))?
    }

    fn catalog_error(&self, message: &str) -> ProviderError {
        ProviderError::Other {
            provider: self.id.clone(),
            message: message.into(),
            status: None,
            body: None,
        }
    }

    async fn read_model_catalog(&self) -> Result<Vec<ModelInfo>, ProviderError> {
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct AuthStatus {
            logged_in: bool,
        }
        let bytes = self
            .catalog_command(&["auth", "status", "--json"], None)
            .await?;
        let signed_in =
            serde_json::from_slice::<AuthStatus>(&bytes).is_ok_and(|status| status.logged_in);
        if !signed_in {
            return Err(self.catalog_error("claude CLI has no authenticated account"));
        }

        // An unsigned profile can advertise generic model aliases. Query the
        // selected signed-in profile without starting a user turn or persisting a session.
        let request = json!({"type":"control_request", "request_id":REQUEST_ID, "request":{"subtype":"initialize"}});
        let bytes = self
            .catalog_command(
                &[
                    "-p",
                    "--input-format",
                    "stream-json",
                    "--output-format",
                    "stream-json",
                    "--verbose",
                    "--no-session-persistence",
                    "--safe-mode",
                    "--tools",
                    "",
                ],
                Some(format!("{request}\n")),
            )
            .await?;
        for line in bytes.split(|b| *b == b'\n').filter(|line| !line.is_empty()) {
            let envelope = serde_json::from_slice::<Envelope>(line)
                .map_err(|_| self.catalog_error("invalid claude CLI initialization output"))?;
            if envelope.kind != "control_response" {
                continue;
            }
            let Some(response) = envelope.response.filter(|r| r.request_id == REQUEST_ID) else {
                continue;
            };
            let init = response
                .response
                .filter(|_| response.subtype == "success")
                .ok_or_else(|| {
                    self.catalog_error("claude CLI did not advertise supported models")
                })?;
            return Ok(init
                .models
                .into_iter()
                .map(|m| ModelInfo {
                    id: ModelId::new(m.value),
                    provider_id: self.id.clone(),
                    name: m.display_name,
                    provider_status: None,
                    context_window: 0,
                    max_output_tokens: 0,
                })
                .collect());
        }
        Err(self.catalog_error("missing claude CLI initialization response"))
    }

    async fn catalog_command(
        &self,
        args: &[&str],
        input: Option<String>,
    ) -> Result<Vec<u8>, ProviderError> {
        const MAX_BYTES: u64 = 4 * 1024 * 1024;
        let mut command = Command::new(self.binary_or_default());
        if let Some(dir) = &self.config_dir {
            claurst_core::accounts::claude_cli::configure(&mut command, dir);
        }
        let mut child = command
            .args(args)
            .stdin(if input.is_some() {
                Stdio::piped()
            } else {
                Stdio::null()
            })
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn()
            .map_err(|e| self.spawn_error(e))?;
        if let Some(request) = input {
            let mut stdin = child
                .stdin
                .take()
                .ok_or_else(|| self.catalog_error("claude CLI stdin unavailable"))?;
            stdin
                .write_all(request.as_bytes())
                .await
                .map_err(|_| self.catalog_error("could not initialize claude CLI"))?;
        }
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| self.catalog_error("claude CLI stdout unavailable"))?;
        let mut bytes = Vec::new();
        stdout
            .take(MAX_BYTES + 1)
            .read_to_end(&mut bytes)
            .await
            .map_err(|_| self.catalog_error("could not read claude CLI model catalog"))?;
        if bytes.len() as u64 > MAX_BYTES {
            return Err(self.catalog_error("claude CLI model catalog is too large"));
        }
        let status = child
            .wait()
            .await
            .map_err(|_| self.catalog_error("could not wait for claude CLI model discovery"))?;
        if !status.success() {
            return Err(
                self.catalog_error("claude CLI model discovery unavailable for this account")
            );
        }
        Ok(bytes)
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use crate::providers::claude_cli::tests::fixture_binary;

    #[tokio::test]
    async fn selects_the_named_profile_and_accepts_only_its_control_response() {
        let dir = tempfile::tempdir().unwrap();
        let script = r#"#!/bin/sh
set -eu
test "$CLAUDE_CONFIG_DIR" = "${0%/*}"
test -z "${ANTHROPIC_API_KEY+x}"
if [ "$1" = auth ]; then
    test "$*" = 'auth status --json'
    echo '{"loggedIn":true}'
else
    IFS= read -r request
    case "$request" in *initialize*) ;; *) exit 1 ;; esac
    if IFS= read -r second; then exit 2; fi
    echo '{"type":"system","subtype":"init"}'
    echo '{"type":"control_response","response":{"request_id":"other","subtype":"success","response":{"models":[]}}}'
    echo '{"type":"control_response","response":{"request_id":"coven-model-catalog","subtype":"success","response":{"models":[{"value":"new-selector","displayName":"New model"},{"value":"sonnet","displayName":"Sonnet"}]}}}'
fi
"#;
        let mut provider = ClaudeCliProvider::new();
        provider.binary = Some(fixture_binary(dir.path(), script));
        provider.config_dir = Some(dir.path().to_owned());
        let models = provider.list_models().await.unwrap();
        assert_eq!(
            models.iter().map(|m| &*m.id).collect::<Vec<_>>(),
            ["new-selector", "sonnet"]
        );
        assert_eq!(models[0].name, "New model");
    }

    #[tokio::test]
    async fn anonymous_cli_aliases_are_unavailable() {
        let dir = tempfile::tempdir().unwrap();
        let script = r#"#!/bin/sh
set -eu
if [ "$1" = auth ]; then
    echo '{"loggedIn":false}'
else
    touch "${0%/*}/initialized"
fi
"#;
        let mut provider = ClaudeCliProvider::new();
        provider.binary = Some(fixture_binary(dir.path(), script));
        assert!(provider.list_models().await.is_err());
        assert!(!dir.path().join("initialized").exists());
    }
}
