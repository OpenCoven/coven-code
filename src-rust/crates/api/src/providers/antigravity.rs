//! Google Antigravity CLI transport. The installed `agy` owns Google sign-in.
//! Protocol: <https://antigravity.google/docs/cli/headless/>.

use std::{path::PathBuf, pin::Pin, process::Stdio, time::Duration};

use async_trait::async_trait;
use claurst_core::{
    goal::{GoalTurn, GoalTurnPermission},
    types::{ContentBlock, MessageContent, Role, UsageInfo},
    ProviderId,
};
use futures::{Stream, StreamExt};
use serde::Deserialize;
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    process::Command,
    task::JoinSet,
};

use super::stderr::StderrDrain;
use crate::{
    provider::{LlmProvider, ModelInfo},
    provider_error::ProviderError,
    provider_types::{
        ProviderCapabilities, ProviderRequest, ProviderResponse, ProviderStatus, StopReason,
        StreamEvent, SystemPrompt, SystemPromptStyle,
    },
    StreamAccumulator,
};

mod models;
#[cfg(test)]
mod tests;
mod workspace;

type TurnStream = Pin<Box<dyn Stream<Item = Result<StreamEvent, ProviderError>> + Send>>;

// Headless mode can default to auto. Pin both the mode and its session-local
// permission policy; strict asks even when the operator has saved an allow.
// Unattended approval requests are denied by agy.
const SETTINGS: &str = r#"{"toolPermission":"strict","allowNonWorkspaceAccess":false,"title":{"enabled":false},"statusLine":{"enabled":false},"trustedWorkspaces":[],"permissions":{"deny":["read_file(*)","write_file(*)","command(*)","read_url(*)","execute_url(*)","mcp(*)"]}}"#;
const MAX_EVENT_BYTES: u64 = 8 * 1024 * 1024;

pub struct AntigravityProvider {
    id: ProviderId,
    executable: PathBuf,
    home: Option<PathBuf>,
}

impl Default for AntigravityProvider {
    fn default() -> Self {
        Self {
            id: ProviderId::ANTIGRAVITY.into(),
            executable: Self::binary(),
            home: dirs::home_dir(),
        }
    }
}

impl AntigravityProvider {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn binary() -> PathBuf {
        std::env::var_os("COVEN_CODE_AGY_BIN")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("agy"))
    }

    pub fn is_installed() -> bool {
        which::which(Self::binary()).is_ok()
    }

    fn command(&self) -> Result<Command, ProviderError> {
        let binary = &self.executable;
        // Resolve before changing the child's cwd.
        let path = which::which(binary).map_err(|_| error(format!(
            "Cannot find executable {}. Install Google Antigravity CLI, then run agy in a terminal to sign in.",
            binary.display()
        )))?;
        check_auth_environment(
            std::env::var_os("ANTIGRAVITY_CONFIG_REL_DIR").as_deref(),
            std::env::var_os("AGY_ADC_AUTH").as_deref(),
        )?;
        let mut command = Command::new(path);
        let home = self
            .home
            .as_deref()
            .ok_or_else(|| error("Cannot determine the agy profile home"))?;
        workspace::check_global_customizations(home)?;
        command
            .kill_on_drop(true)
            .env("HOME", home)
            .env_remove("GEMINI_API_KEY");
        #[cfg(windows)]
        command.env("USERPROFILE", home);
        Ok(command)
    }

    fn start(
        &self,
        request: ProviderRequest,
        goal: Option<(&GoalTurn, GoalTurnPermission)>,
    ) -> Result<TurnStream, ProviderError> {
        let payload = prompt(&request)?;
        let mut command = self.command()?;
        let workspace = workspace::empty_workspace()?;
        command.current_dir(workspace.path());
        command.args([
            "--mode",
            "plan",
            "--settings",
            SETTINGS,
            "--disable-slash-commands",
            "--input-format",
            "stream-json",
            "--output-format",
            "stream-json",
        ]);
        if !request.model.is_empty() && request.model != "default" {
            command.arg("--model").arg(&request.model);
        }
        command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        if let Some((turn, permission)) = goal {
            let actual = turn
                .validate()
                .map_err(|e| error(format!("Goal authority revoked: {e}")))?;
            if actual != permission || actual == GoalTurnPermission::FinalResponse {
                return Err(error("Antigravity CLI cannot run delegated tools during a final-response-only goal turn"));
            }
        }
        let mut child = command
            .spawn()
            .map_err(|e| error(format!("Could not start agy: {e}")))?;
        if let Some((turn, _)) = goal {
            turn.mark_request_attempted();
        }
        crate::model_dispatch::mark_attempted();
        let mut stdin = child
            .stdin
            .take()
            .ok_or_else(|| error("agy stdin unavailable"))?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| error("agy stdout unavailable"))?;
        let mut diagnostics = StderrDrain::new(child.stderr.take());
        let mut writer = JoinSet::new();
        writer.spawn(async move { stdin.write_all(&payload).await });
        Ok(Box::pin(async_stream::try_stream! {
            let _workspace = workspace;
            let mut reader = BufReader::new(stdout);
            let mut bytes = Vec::new();
            let mut started = false;
            let mut emitted_text = false;
            let mut result = None;
            loop {
                bytes.clear();
                let count = (&mut reader)
                    .take(MAX_EVENT_BYTES + 1)
                    .read_until(b'\n', &mut bytes)
                    .await
                    .map_err(|e| error(format!("Reading agy output: {e}")))?;
                if count == 0 {
                    break;
                }
                if count as u64 > MAX_EVENT_BYTES {
                    Err(error("agy stream event exceeded the size limit"))?;
                }
                let event: Event = serde_json::from_slice(&bytes)
                    .map_err(|e| error(format!("Invalid agy stream event: {e}")))?;
                if result.is_some() {
                    Err(error("agy sent another event after its result"))?;
                }
                match event {
                    Event::Init { conversation_id, init } if !started => {
                        started = true;
                        yield StreamEvent::MessageStart {
                            id: conversation_id,
                            // Some CLI versions report a display label here. A pinned
                            // slug is the selector that belongs on subsequent turns.
                            model: if request.model.is_empty() || request.model == "default" {
                                init.model.unwrap_or_else(|| request.model.clone())
                            } else {
                                request.model.clone()
                            },
                            usage: UsageInfo::default(),
                        };
                        yield StreamEvent::ContentBlockStart {
                            index: 0,
                            content_block: ContentBlock::Text { text: String::new() },
                        };
                    }
                    Event::StepUpdate { step_update } if started => {
                        if step_update.step_type == "agent_response" && !step_update.text_delta.is_empty() {
                            emitted_text = true;
                            yield StreamEvent::TextDelta { index: 0, text: step_update.text_delta };
                        } else {
                            yield StreamEvent::Ping;
                        }
                    }
                    Event::Result { result: terminal } => result = Some(terminal),
                    _ => Err(error("Out-of-order agy stream event"))?,
                }
            }
            let status = child.wait().await.map_err(|e| error(format!("Waiting for agy: {e}")))?;
            let stderr = diagnostics.finish().await;
            if !status.success() || result.as_ref().is_some_and(|r| r.status != "SUCCESS") {
                let detail = result.as_ref()
                    .map(|r| r.error.as_deref().unwrap_or(&r.status))
                    .unwrap_or("");
                Err(cli_failure(&format!("agy exited {status}: {detail} {stderr}"), Some(&request.model)))?;
            }
            match writer.join_next().await {
                Some(Ok(Ok(()))) => {}
                _ => Err(error("Writing the prompt to agy failed"))?,
            }
            let result = result.ok_or_else(|| error("agy exited without a terminal result"))?;
            if !started {
                Err(error("agy returned success without a stream initialization"))?;
            }
            if !emitted_text && !result.response.is_empty() {
                yield StreamEvent::TextDelta { index: 0, text: result.response };
            }
            yield StreamEvent::ContentBlockStop { index: 0 };
            yield StreamEvent::MessageDelta {
                stop_reason: Some(StopReason::EndTurn),
                usage: Some(result.usage.into()),
            };
            yield StreamEvent::MessageStop;
        }))
    }
}

fn check_auth_environment(
    config_dir: Option<&std::ffi::OsStr>,
    adc: Option<&std::ffi::OsStr>,
) -> Result<(), ProviderError> {
    if config_dir.is_some_and(|dir| !dir.is_empty()) {
        return Err(error("Antigravity CLI custom profiles (ANTIGRAVITY_CONFIG_REL_DIR) are unsupported because their executable customizations cannot be verified"));
    }
    if adc.is_some_and(|v| !v.is_empty() && v != "0" && !v.eq_ignore_ascii_case("false")) {
        return Err(error("Antigravity CLI is configured for Application Default Credentials (AGY_ADC_AUTH). Select a Google sign-in profile to use this provider."));
    }
    Ok(())
}

fn error(message: impl Into<String>) -> ProviderError {
    ProviderError::Other {
        provider: ProviderId::ANTIGRAVITY.into(),
        message: message.into(),
        status: None,
        body: None,
    }
}

fn cli_failure(detail: &str, selected_model: Option<&str>) -> ProviderError {
    let normalized = detail.to_ascii_lowercase();
    if normalized.contains("invalid model selection") {
        if let Some(model) = selected_model.filter(|model| !model.is_empty() && *model != "default")
        {
            return ProviderError::ModelNotFound {
                provider: ProviderId::ANTIGRAVITY.into(),
                model: model.to_owned(),
                suggestions: Vec::new(),
            };
        }
    }
    if normalized.contains("gemini_api_key") {
        return error("Antigravity CLI is configured for Gemini API key mode. Select a Google sign-in profile to use this provider.");
    }
    if normalized.contains("sign in")
        || normalized.contains("authentication required")
        || normalized.contains("authentication failed")
    {
        ProviderError::AuthFailed {
            provider: ProviderId::ANTIGRAVITY.into(),
            message: "Run agy in a terminal to sign in with Google, then retry.".into(),
        }
    } else {
        error(
            detail
                .trim()
                .chars()
                .filter(|c| !c.is_control() || *c == '\n')
                .take(2048)
                .collect::<String>(),
        )
    }
}

/// The CLI accepts user text, not separate system or assistant frames. Include
/// prior roles in one prompt rather than replaying history as new model turns.
fn prompt(request: &ProviderRequest) -> Result<Vec<u8>, ProviderError> {
    let mut parts = Vec::new();
    if let Some(system) = &request.system_prompt {
        let text = match system {
            SystemPrompt::Text(text) => text.clone(),
            SystemPrompt::Blocks(blocks) => blocks
                .iter()
                .map(|b| b.text.as_str())
                .collect::<Vec<_>>()
                .join("\n"),
        };
        if !text.is_empty() {
            parts.push(format!("System instructions:\n{text}"));
        }
    }
    if let Some(dir) = &request.working_dir {
        parts.push(format!("Conversation working directory: {}", dir.display()));
    }
    let bare = parts.is_empty() && request.messages.len() == 1;
    for message in &request.messages {
        if let MessageContent::Blocks(blocks) = &message.content {
            if blocks.iter().any(|b| {
                !matches!(
                    b,
                    ContentBlock::Text { .. }
                        | ContentBlock::Thinking { .. }
                        | ContentBlock::RedactedThinking { .. }
                )
            }) {
                return Err(error(
                    "Antigravity CLI accepts text conversation content only",
                ));
            }
        }
        let text = message.get_all_text();
        if text.is_empty() {
            continue;
        }
        if bare {
            parts.push(text);
        } else {
            let role = match message.role {
                Role::User => "User",
                Role::Assistant => "Assistant",
            };
            parts.push(format!("{role}:\n{text}"));
        }
    }
    let mut line = serde_json::to_vec(
        &serde_json::json!({"event":"user","message":{"content":parts.join("\n\n")}}),
    )
    .map_err(|e| error(format!("Encoding agy prompt: {e}")))?;
    line.push(b'\n');
    Ok(line)
}

#[derive(Deserialize)]
#[serde(tag = "event", rename_all = "snake_case")]
enum Event {
    Init { conversation_id: String, init: Init },
    StepUpdate { step_update: Step },
    Result { result: Terminal },
}

#[derive(Deserialize)]
struct Init {
    model: Option<String>,
}
#[derive(Deserialize)]
struct Step {
    step_type: String,
    #[serde(default)]
    text_delta: String,
}
#[derive(Deserialize)]
struct Terminal {
    status: String,
    #[serde(default)]
    response: String,
    error: Option<String>,
    #[serde(default)]
    usage: Usage,
}
#[derive(Deserialize, Default)]
#[serde(default)]
struct Usage {
    input_tokens: u64,
    output_tokens: u64,
    cache_read_tokens: u64,
}
impl From<Usage> for UsageInfo {
    fn from(u: Usage) -> Self {
        Self {
            input_tokens: u.input_tokens.saturating_sub(u.cache_read_tokens),
            output_tokens: u.output_tokens,
            cache_read_input_tokens: u.cache_read_tokens,
            cache_creation_input_tokens: 0,
        }
    }
}

#[async_trait]
impl LlmProvider for AntigravityProvider {
    fn id(&self) -> &ProviderId {
        &self.id
    }
    fn name(&self) -> &str {
        "Google Antigravity CLI"
    }
    async fn create_message(
        &self,
        request: ProviderRequest,
    ) -> Result<ProviderResponse, ProviderError> {
        let mut stream = self.create_message_stream(request).await?;
        let mut accumulator = StreamAccumulator::new();
        while let Some(event) = stream.next().await {
            accumulator.on_provider_event(&event?);
        }
        let id = accumulator.message_id().unwrap_or_default().to_owned();
        let model = accumulator.model().unwrap_or_default().to_owned();
        let (message, usage, _) = accumulator.finish();
        Ok(ProviderResponse {
            id,
            model,
            usage,
            stop_reason: StopReason::EndTurn,
            content: message.content_blocks(),
        })
    }
    async fn create_message_stream(
        &self,
        request: ProviderRequest,
    ) -> Result<TurnStream, ProviderError> {
        self.start(request, None)
    }
    async fn create_message_stream_for_goal(
        &self,
        request: ProviderRequest,
        turn: Option<&GoalTurn>,
        permission: GoalTurnPermission,
    ) -> Result<TurnStream, ProviderError> {
        self.start(request, turn.map(|t| (t, permission)))
    }
    async fn list_models(&self) -> Result<Vec<ModelInfo>, ProviderError> {
        tokio::time::timeout(Duration::from_secs(15), self.discover_models())
            .await
            .map_err(|_| error("agy models timed out"))?
    }
    async fn health_check(&self) -> Result<ProviderStatus, ProviderError> {
        Ok(match self.list_models().await {
            Ok(_) => ProviderStatus::Healthy,
            Err(e) => ProviderStatus::Unavailable {
                reason: e.to_string(),
            },
        })
    }
    fn capabilities(&self) -> ProviderCapabilities {
        ProviderCapabilities {
            streaming: true,
            tool_calling: false,
            thinking: false,
            image_input: false,
            pdf_input: false,
            audio_input: false,
            video_input: false,
            caching: false,
            structured_output: false,
            system_prompt_style: SystemPromptStyle::SystemMessage,
        }
    }
}
