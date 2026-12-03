// claurst-commands: Slash command system for Coven Code.
//
// This crate implements the /command framework that allows users to type
// commands like /help, /compact, /clear, /model, /config, /cost, etc.
// Each command is a struct implementing the `SlashCommand` trait.

use async_trait::async_trait;
use claurst_core::config::{Config, Settings, Theme};
use claurst_core::cost::CostTracker;
use claurst_core::types::{ContentBlock, Message};
use coven_runtime_registry::RegistryIndex;
use coven_runtime_spec::{validate_adapter, AdapterManifest};
use once_cell::sync::Lazy;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

// ---------------------------------------------------------------------------
// Core trait
// ---------------------------------------------------------------------------

/// Context available to every slash command.
pub struct CommandContext {
    pub config: Config,
    pub cost_tracker: Arc<CostTracker>,
    pub messages: Vec<Message>,
    pub working_dir: std::path::PathBuf,
    pub session_id: String,
    pub session_title: Option<String>,
    /// Remote session URL set when a bridge connection is active.
    pub remote_session_url: Option<String>,
    // Note: config already contains hooks, mcp_servers, etc.
    /// Live MCP manager — present when servers are connected.
    pub mcp_manager: Option<Arc<claurst_mcp::McpManager>>,
    /// Optional callback for starting an MCP OAuth flow in the background.
    pub mcp_auth_runner: Option<Arc<dyn Fn(claurst_mcp::oauth::McpAuthSession) + Send + Sync>>,
}

const COVEN_CODE_REPO: &str = "OpenCoven/coven-code";

/// Result of running a slash command.
#[derive(Debug)]
pub enum CommandResult {
    /// Display a message to the user (does NOT go to the model).
    Message(String),
    /// Inject a message into the conversation as though the user typed it.
    UserMessage(String),
    /// Synthetic goal work bound to the exact goal and database of its payload.
    GoalUserMessage {
        message: String,
        turn: claurst_core::goal::GoalTurn,
    },
    /// Modify the configuration.
    ConfigChange(Config),
    /// Modify the configuration and show a specific status message.
    ConfigChangeMessage(Config, String),
    /// Trigger a background MCP OAuth flow and request runtime reconnect on success.
    McpAuthFlow {
        /// The configured MCP server name.
        server_name: String,
        /// The browser URL shown to the user while the background flow runs.
        auth_url: String,
        /// The local callback URL waiting for the OAuth redirect.
        redirect_uri: String,
    },
    /// Clear the conversation.
    ClearConversation,
    /// Replace the conversation with a specific message list (used by /rewind).
    SetMessages(Vec<Message>),
    /// Load a previously saved session into the live REPL.
    ResumeSession(claurst_core::history::ConversationSession),
    /// Update the current session title.
    RenameSession(String),
    /// Trigger the OAuth login flow (handled by the REPL in main.rs).
    /// The bool indicates whether to use Claude.ai auth (true) or Console auth (false).
    StartOAuthFlow(bool),
    InstallUpdate(String),
    /// Trigger the OAuth login flow for a specific provider with optional
    /// human-friendly label for the new account profile.
    ///
    /// `provider` is one of `claurst_core::accounts::PROVIDER_ANTHROPIC` or
    /// `PROVIDER_CODEX`. `login_with_claude_ai` is only meaningful for
    /// Anthropic.
    StartLoginForProvider {
        provider: String,
        login_with_claude_ai: bool,
        label: Option<String>,
    },
    SwitchAccount {
        provider: String,
        id: String,
    },
    /// Exit the REPL.
    Exit,
    /// No visible output.
    Silent,
    /// An error.
    Error(String),
    /// Open the rewind/message-selector overlay in the TUI.
    /// The TUI will call SetMessages when the user confirms.
    OpenRewindOverlay,
    /// Open the hooks configuration browser overlay in the TUI.
    /// Falls back to a text listing in non-TUI contexts.
    OpenHooksOverlay,
    /// Open the import-config overlay in the TUI.
    OpenImportConfigOverlay,
    /// Clear saved provider auth, model selection, and model caches, then
    /// rebuild the live runtime state.
    RefreshProviderState,
    /// Activate a speech mode (caveman/rocky) with level, or deactivate (normal).
    /// (mode, level) — mode=None means deactivate.
    SpeechMode {
        mode: Option<String>,
        level: String,
    },
    /// A Coven daemon listing to run off the interactive loop's thread
    /// (#580); see [`DaemonListing`].
    DaemonListing(DaemonListing),
}

/// A Coven daemon listing a command hands back instead of waiting for the
/// daemon on the caller's thread (#580). The interactive loop runs
/// [`DaemonListing::run`] on a thread of its own, one listing at a time,
/// and shows the outcome when it lands.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DaemonListing {
    Doctor {
        report: Vec<String>,
    },
    Status,
    Actions {
        action: String,
        args: Option<serde_json::Value>,
    },
    Events {
        id: String,
        after: Option<i64>,
        limit: Option<u32>,
    },
    Capabilities,
    Send {
        id: String,
        input: String,
    },
    Kill {
        id: String,
    },
    Info {
        id: String,
    },
    Log {
        id: String,
    },
    /// `/coven sessions [--all]`.
    Sessions {
        include_archived: bool,
    },
    /// `/coven familiars`.
    Familiars,
    /// `/familiar list`: workspace agents and familiars, with the daemon's
    /// live familiar statuses.
    Agents {
        working_dir: PathBuf,
    },
}

impl DaemonListing {
    /// The command as typed, for what the loop shows while it waits.
    pub fn command(&self) -> &'static str {
        match self {
            DaemonListing::Sessions { .. } => "/coven sessions",
            Self::Log { .. } => "/coven log",
            Self::Info { .. } => "/coven info",
            Self::Kill { .. } => "/coven kill",
            Self::Send { .. } => "/coven send",
            Self::Capabilities => "/coven capabilities",
            Self::Events { .. } => "/coven events",
            Self::Actions { .. } => "/coven actions",
            Self::Status => "/coven status",
            Self::Doctor { .. } => "/status doctor",
            DaemonListing::Familiars => "/coven familiars",
            DaemonListing::Agents { .. } => "/familiar list",
        }
    }

    /// Ask the daemon and format its answer: `Ok` is the command's message,
    /// `Err` its error. Blocks for up to the daemon client's request
    /// timeout, so never call it on the interactive loop's thread.
    pub fn run(&self) -> Result<String, String> {
        use claurst_core::coven_shared::DaemonClient;

        const OFFLINE: &str = "Coven daemon offline. Try `/coven daemon start`.";
        match self {
            DaemonListing::Sessions { include_archived } => {
                let Some(client) = DaemonClient::new() else {
                    return Ok(OFFLINE.to_string());
                };
                let sessions = if *include_archived {
                    client.all_sessions()
                } else {
                    client.active_sessions()
                };
                sessions
                    .map(|sessions| coven_format_sessions(&sessions, *include_archived))
                    .map_err(|e| coven_render_error(&e))
            }
            DaemonListing::Familiars => {
                let Some(client) = DaemonClient::new() else {
                    return Ok(OFFLINE.to_string());
                };
                let statuses = client
                    .familiar_statuses()
                    .map_err(|e| coven_render_error(&e))?;
                if statuses.is_empty() {
                    return Ok("No familiars reported by the daemon.".to_string());
                }
                let mut out = String::new();
                out.push_str(&format!(
                    "{:<12}  {:<14}  {:<8}  active  freshness\n",
                    "id", "display", "status"
                ));
                out.push_str(&format!("{}\n", "-".repeat(64)));
                for f in &statuses {
                    out.push_str(&format!(
                        "{:<12}  {:<14}  {:<8}  {:>6}  {}\n",
                        f.id, f.display_name, f.status, f.active_sessions, f.memory_freshness,
                    ));
                }
                Ok(out)
            }
            Self::Log { id } => {
                let Some(client) = DaemonClient::new() else {
                    return Ok(OFFLINE.to_owned());
                };
                match client.session_log(id) {
                    Ok(log) if !log.is_empty() => Ok(log),
                    Ok(_) => Ok("(session log is empty)".to_string()),
                    Err(e) => Err(coven_render_error(&e)),
                }
            }
            Self::Info { id } => {
                let Some(client) = DaemonClient::new() else {
                    return Ok(OFFLINE.to_owned());
                };
                match client.get_session(id) {
                    Ok(s) => {
                        let archived = s
                            .archived_at
                            .as_deref()
                            .map(|t| format!("\n  archived: {t}"))
                            .unwrap_or_default();
                        let title = if s.title.is_empty() {
                            "(untitled)"
                        } else {
                            s.title.as_str()
                        };
                        Ok(format!(
                            "Session {id}\n  harness: {h}\n  status: {st}\n  project: {root}\n  title: {t}{a}",
                            id = s.id,
                            h = s.harness,
                            st = s.status,
                            root = s.project_root,
                            t = title,
                            a = archived,
                        ))
                    }
                    Err(e) => Err(coven_render_error(&e)),
                }
            }
            Self::Kill { id } => {
                let Some(client) = DaemonClient::new() else {
                    return Ok(OFFLINE.to_owned());
                };
                match client.kill_session(id) {
                    Ok(()) => Ok(format!("Killed session {id}.")),
                    Err(e) => Err(coven_render_error(&e)),
                }
            }
            Self::Send { id, input } => {
                let Some(client) = DaemonClient::new() else {
                    return Ok(OFFLINE.to_owned());
                };
                match client.send_input(id, input) {
                    Ok(()) => Ok(format!("Sent input to {id}.")),
                    Err(e) => Err(coven_render_error(&e)),
                }
            }
            Self::Capabilities => {
                let Some(client) = DaemonClient::new() else {
                    return Ok(OFFLINE.to_owned());
                };
                match client.capabilities() {
                    Ok(body) => {
                        let pretty = serde_json::from_str::<serde_json::Value>(&body)
                            .ok()
                            .and_then(|v| serde_json::to_string_pretty(&v).ok())
                            .unwrap_or(body);
                        Ok(pretty)
                    }
                    Err(e) => Err(coven_render_error(&e)),
                }
            }
            Self::Events { id, after, limit } => {
                let Some(client) = DaemonClient::new() else {
                    return Ok(OFFLINE.to_owned());
                };
                match client.session_events(id, *after, *limit) {
                    Ok(page) => {
                        if page.events.is_empty() {
                            return Ok("End of events stream.".to_string());
                        }
                        let mut out = String::new();
                        out.push_str(&format!(
                            "{:<5}  {:<16}  {:<20}  {}\n",
                            "seq", "kind", "createdAt", "payload (truncated)"
                        ));
                        out.push_str(&format!("{}\n", "-".repeat(78)));
                        for ev in &page.events {
                            let seq = ev
                                .seq
                                .map(|n| n.to_string())
                                .unwrap_or_else(|| "?".to_string());
                            let payload = if ev.payload_json.chars().count() > 36 {
                                let s: String = ev.payload_json.chars().take(36).collect();
                                format!("{s}…")
                            } else {
                                ev.payload_json.clone()
                            };
                            out.push_str(&format!(
                                "{:<5}  {:<16}  {:<20}  {}\n",
                                seq, ev.kind, ev.created_at, payload
                            ));
                        }
                        if page.has_more {
                            if let Some(next) = page.next_after_seq {
                                out.push_str(&format!(
                                    "\nMore events available — `/coven events {id} --after {next}`."
                                ));
                            } else {
                                out.push_str("\nMore events available.");
                            }
                        } else {
                            out.push_str("\nEnd of events stream.");
                        }
                        Ok(out)
                    }
                    Err(e) => Err(coven_render_error(&e)),
                }
            }
            Self::Actions { action, args } => {
                let Some(client) = DaemonClient::new() else {
                    return Ok(OFFLINE.to_owned());
                };
                match client.control_action(action, args.clone()) {
                    Ok(res) => {
                        let mut out = format!(
                            "action: {a}\nstatus: {st}\naccepted: {acc}\nok: {ok}",
                            a = res.action,
                            st = res.status,
                            acc = res.accepted,
                            ok = res.ok,
                        );
                        if let Some(r) = res.reason {
                            out.push_str(&format!("\nreason: {r}"));
                        }
                        Ok(out)
                    }
                    Err(e) => Err(coven_render_error(&e)),
                }
            }
            Self::Doctor { report } => {
                Ok(finish_doctor_report(report.clone(), DaemonClient::new()))
            }
            Self::Status => Ok(DaemonClient::new()
                .map(|client| coven_format_health(&client))
                .unwrap_or_else(|| OFFLINE.to_owned())),
            DaemonListing::Agents { working_dir } => {
                Ok(named_commands::agents_listing(working_dir))
            }
        }
    }
}

/// Every slash command implements this trait.
#[async_trait]
pub trait SlashCommand: Send + Sync {
    /// The primary name (without the leading `/`).
    fn name(&self) -> &str;
    /// Alias names (e.g. `["h"]` for `/help`).
    fn aliases(&self) -> Vec<&str> {
        vec![]
    }
    /// One-line description for /help.
    fn description(&self) -> &str;
    /// Detailed help text (shown by `/help <command>`).
    fn help(&self) -> &str {
        self.description()
    }
    /// Whether this command is visible in /help output.
    fn hidden(&self) -> bool {
        false
    }
    /// Execute the command with the given arguments string.
    async fn execute(&self, args: &str, ctx: &mut CommandContext) -> CommandResult;
}

fn stripped_model_for_provider<'a>(provider_id: &str, model_id: &'a str) -> &'a str {
    model_id
        .split_once('/')
        .filter(|(prefix, _)| claurst_core::ProviderId::canonical(prefix) == provider_id)
        .map_or(model_id, |(_, id)| id)
}

fn canonical_model_for_provider(provider_id: &str, model_id: &str) -> String {
    if provider_id == "anthropic" || model_id.contains('/') {
        model_id.to_string()
    } else {
        format!("{provider_id}/{model_id}")
    }
}

fn provider_lookup_ids(provider_id: &str) -> Vec<&str> {
    match provider_id {
        "togetherai" | "together-ai" => vec!["togetherai", "together-ai"],
        "lmstudio" | "lm-studio" => vec!["lmstudio", "lm-studio"],
        "llamacpp" | "llama-cpp" | "llama-server" => {
            vec!["llamacpp", "llama-cpp", "llama-server"]
        }
        "moonshot" | "moonshotai" => vec!["moonshot", "moonshotai"],
        "zhipu" | "zhipuai" => vec!["zhipu", "zhipuai"],
        "vultr" | "vultr-ai" => vec!["vultr", "vultr-ai"],
        "google" | "google-vertex" => vec!["google", "google-vertex"],
        _ => vec![provider_id],
    }
}

fn resolve_fast_model_id(config: &Config) -> String {
    let provider_id = config.selected_provider_id();
    let registry = claurst_api::ModelRegistry::cached();

    provider_lookup_ids(provider_id)
        .into_iter()
        .find_map(|lookup_id| registry.best_small_model_for_provider(lookup_id))
        .unwrap_or_else(|| {
            stripped_model_for_provider(provider_id, config.effective_model()).to_string()
        })
}

async fn provider_for_config(
    config: &Config,
    model_id: &str,
) -> Option<std::sync::Arc<dyn claurst_api::LlmProvider>> {
    let provider = config.selected_provider_id();
    if !config.allows_provider_model(provider, Some(model_id)) {
        return None;
    }
    let allow_delegation =
        !config.hosted_review_enabled() && !claurst_tools::workspace_scope::active();
    if provider == claurst_core::ProviderId::ANTHROPIC {
        return claurst_api::registry::anthropic_provider_for_config(config, allow_delegation)
            .await;
    }
    claurst_api::registry::runtime_provider_for_with_delegation(provider, allow_delegation)
}

fn utf8_byte_prefix(text: &str, max_bytes: usize) -> &str {
    let mut end = text.len().min(max_bytes);
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    &text[..end]
}

fn text_from_content_blocks(blocks: &[ContentBlock]) -> String {
    blocks
        .iter()
        .filter_map(|block| match block {
            ContentBlock::Text { text } => Some(text.as_str()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("")
}

// ---------------------------------------------------------------------------
// Built-in commands
// ---------------------------------------------------------------------------

pub struct HelpCommand;
pub struct ClearCommand;
pub struct CompactCommand;
pub struct CostCommand;
pub struct ExitCommand;
pub struct ModelCommand;
pub struct ConfigCommand;
pub struct ColorCommand;
pub struct VersionCommand;
pub struct ReleaseNotesCommand;
pub struct ResumeCommand;
pub struct StatusCommand;
pub struct DiffCommand;
pub struct GoalCommand;
pub struct MemoryCommand;
pub struct BugCommand;
pub struct LearnCommand;
pub struct UsageCommand;
pub struct DoctorCommand;
pub struct LoginCommand;
pub struct LogoutCommand;
pub struct RefreshCommand;
pub struct InitCommand;
pub struct ReviewCommand;
pub struct HooksCommand;
pub struct ImportConfigCommand;
pub struct McpCommand;
pub struct PermissionsCommand;
pub struct PlanCommand;
pub struct TasksCommand;
pub struct SessionCommand;
pub struct ThinkingCommand;
// New commands
pub struct ExportCommand;
pub struct ShareCommand;
pub struct SkillsCommand;
pub struct RewindCommand;
pub struct StatsCommand;
pub struct RenameCommand;
pub struct EffortCommand;
pub struct CommitCommand;
pub struct PluginCommand;
pub struct ReloadPluginsCommand;
pub struct ThemeCommand;
pub struct OutputStyleCommand;
pub struct KeybindingsCommand;
pub struct SplashCommand;
// Batch-1 new commands
pub struct ContextCommand;
pub struct CopyCommand;
pub struct ChromeCommand;
pub struct VimCommand;
pub struct VoiceCommand;
pub struct UpgradeCommand;
pub struct StatuslineCommand;
pub struct SecurityReviewCommand;
pub struct TerminalSetupCommand;
pub struct FastCommand;
pub struct ThinkBackCommand;
pub struct ThinkBackPlayCommand;
// New commands: teleport, btw, ctx-viz, sandbox-toggle
pub struct BtwCommand;
pub struct IncantCommand;
pub struct SandboxToggleCommand;
pub struct UltrareviewCommand;
pub struct AdvisorCommand;
pub struct RevertCommand;
pub struct CheckpointsCommand;
pub struct SnapshotDiffCommand;
pub struct ProvidersCommand;
pub struct ConnectCommand;
pub struct FamiliarCommand;
pub struct HandoffCommand;
#[cfg(feature = "steer")]
pub struct SteerCommand;
pub struct SearchCommand;
pub struct ForkCommand;
pub struct LinkCommand;
pub struct AttachCommand;
pub struct ManagedAgentsCommand;
pub struct CovenCommand;
pub struct NamedCommandAdapter {
    pub slash_name: &'static str,
    pub target_name: &'static str,
    pub slash_aliases: &'static [&'static str],
    pub slash_description: &'static str,
    pub slash_help: &'static str,
    /// One-release compatibility aliases for folded commands (issue #73).
    pub slash_hidden: bool,
}

#[derive(serde::Serialize)]
struct KeybindingTemplateFile {
    #[serde(rename = "$schema")]
    schema: &'static str,
    #[serde(rename = "$docs")]
    docs: &'static str,
    bindings: Vec<KeybindingTemplateBlock>,
}

#[derive(serde::Serialize)]
struct KeybindingTemplateBlock {
    context: String,
    bindings: BTreeMap<String, Option<String>>,
}

fn save_settings_mutation<F>(mutate: F) -> anyhow::Result<()>
where
    F: FnOnce(&mut Settings),
{
    let mut settings = Settings::load_sync()?;
    mutate(&mut settings);
    settings.save_sync()
}

fn open_with_system(target: &str) -> std::io::Result<()> {
    #[cfg(target_os = "windows")]
    {
        let ps_cmd = format!("Start-Process '{}'", target.replace('\'', "''"));
        std::process::Command::new("powershell")
            .args(["-NoProfile", "-NonInteractive", "-Command", &ps_cmd])
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()?;
        Ok(())
    }

    #[cfg(target_os = "macos")]
    {
        std::process::Command::new("open")
            .arg(target)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()?;
        Ok(())
    }

    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    {
        std::process::Command::new("xdg-open")
            .arg(target)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()?;
        Ok(())
    }
}

fn format_keystroke(keystroke: &claurst_core::keybindings::ParsedKeystroke) -> String {
    let mut parts = Vec::new();
    if keystroke.ctrl {
        parts.push("ctrl".to_string());
    }
    if keystroke.alt {
        parts.push("alt".to_string());
    }
    if keystroke.shift {
        parts.push("shift".to_string());
    }
    if keystroke.meta {
        parts.push("meta".to_string());
    }
    parts.push(match keystroke.key.as_str() {
        "space" => "space".to_string(),
        other => other.to_string(),
    });
    parts.join("+")
}

fn format_chord(chord: &[claurst_core::keybindings::ParsedKeystroke]) -> String {
    chord
        .iter()
        .map(format_keystroke)
        .collect::<Vec<_>>()
        .join(" ")
}

fn generate_keybindings_template() -> anyhow::Result<String> {
    let mut grouped: BTreeMap<String, BTreeMap<String, Option<String>>> = BTreeMap::new();
    for binding in claurst_core::keybindings::default_bindings() {
        let chord = format_chord(&binding.chord);
        if claurst_core::keybindings::NON_REBINDABLE.contains(&chord.as_str()) {
            continue;
        }
        grouped
            .entry(format!("{:?}", binding.context))
            .or_default()
            .insert(chord, binding.action.clone());
    }

    let template = KeybindingTemplateFile {
        schema: "https://www.schemastore.org/claude-code-keybindings.json",
        docs: "https://code.claude.com/docs/en/keybindings",
        bindings: grouped
            .into_iter()
            .map(|(context, bindings)| KeybindingTemplateBlock { context, bindings })
            .collect(),
    };

    Ok(format!("{}\n", serde_json::to_string_pretty(&template)?))
}

fn parse_theme(name: &str) -> Option<Theme> {
    match name.trim().to_lowercase().as_str() {
        "default" | "system" => Some(Theme::Default),
        "dark" => Some(Theme::Dark),
        "light" => Some(Theme::Light),
        custom if !custom.is_empty() => Some(Theme::Custom(custom.to_string())),
        _ => None,
    }
}

fn current_output_style_name(config: &Config) -> &str {
    config.output_style.as_deref().unwrap_or("default")
}

fn available_output_style_names() -> Vec<String> {
    claurst_core::output_styles::all_styles(&Settings::config_dir())
        .into_iter()
        .map(|style| style.name)
        .collect()
}

fn split_command_args(args: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut current = String::new();
    let mut quote: Option<char> = None;
    let mut escape = false;

    for ch in args.chars() {
        if escape {
            current.push(ch);
            escape = false;
            continue;
        }

        match ch {
            '\\' => escape = true,
            '\'' | '"' if quote == Some(ch) => quote = None,
            '\'' | '"' if quote.is_none() => quote = Some(ch),
            ch if ch.is_whitespace() && quote.is_none() => {
                if !current.is_empty() {
                    out.push(std::mem::take(&mut current));
                }
            }
            _ => current.push(ch),
        }
    }

    if !current.is_empty() {
        out.push(current);
    }

    out
}

fn execute_named_command_from_slash(
    target_name: &str,
    args: &str,
    ctx: &CommandContext,
) -> CommandResult {
    let Some(cmd) = named_commands::find_named_command(target_name) else {
        return CommandResult::Error(format!(
            "Named command '{}' is not available in this build.",
            target_name
        ));
    };

    let parsed_args = split_command_args(args);
    let parsed_refs = parsed_args.iter().map(String::as_str).collect::<Vec<_>>();
    cmd.execute_named(&parsed_refs, ctx)
}

// ---- /help ---------------------------------------------------------------

#[async_trait]
impl SlashCommand for HelpCommand {
    fn name(&self) -> &str {
        "help"
    }
    fn aliases(&self) -> Vec<&str> {
        vec!["h", "?"]
    }
    fn description(&self) -> &str {
        "Show available commands and usage information"
    }

    async fn execute(&self, args: &str, ctx: &mut CommandContext) -> CommandResult {
        let args = args.trim().trim_start_matches('/');
        if let Some(report) = args
            .strip_prefix("feedback")
            .filter(|rest| rest.is_empty() || rest.starts_with(char::is_whitespace))
        {
            return BugCommand.execute(report.trim(), ctx).await;
        }
        let builtin = builtin_catalog();
        if let Some(spec) = catalog::find_catalog_spec(&builtin, args) {
            if let catalog::CommandLifecycle::Removed { replacement } = &spec.lifecycle {
                return CommandResult::Message(format!(
                    "/{} was removed; use /{}",
                    args, replacement
                ));
            }
        }
        let plugin_commands = claurst_plugins::global_plugin_registry()
            .map(|registry| registry.all_command_defs())
            .unwrap_or_default();
        let catalog = composed_catalog(&ctx.config, &ctx.working_dir, &plugin_commands);
        if !args.is_empty() {
            let entry = claurst_tui::flatten_command_catalog(&catalog)
                .into_iter()
                .find(|entry| {
                    entry.path == args || entry.aliases.iter().any(|alias| alias == args)
                });
            // The catalog owns discovery. Retain handler details for argument-rich
            // commands whose complete grammar is not a palette navigation tree.
            let root = args.split_whitespace().next().unwrap_or(args);
            let details = find_command(root).map(|command| command.help());
            return match (entry, details) {
                (Some(entry), details) => {
                    let mut help = format!(
                        "/{}\n{}\n\nUsage: {}",
                        entry.path, entry.summary, entry.usage
                    );
                    if let Some(details) = details.filter(|details| !details.is_empty()) {
                        help.push_str("\n\n");
                        help.push_str(details);
                    }
                    CommandResult::Message(help)
                }
                (None, Some(details)) => CommandResult::Message(details.to_string()),
                (None, None) => CommandResult::Error(format!("Unknown command: /{args}")),
            };
        }
        let mut output = String::from("Coven — Slash Commands\n");
        let mut category = "";
        for entry in &catalog {
            if entry.category != category {
                category = &entry.category;
                output.push_str(&format!("\n{category}\n"));
            }
            output.push_str(&format!("  /{:<20} {}\n", entry.path, entry.summary));
        }
        output.push_str("\nType /help <command> for usage, including grouped paths such as /help account login.");
        CommandResult::Message(output)
    }
}

// ---- /clear --------------------------------------------------------------

#[async_trait]
impl SlashCommand for ClearCommand {
    fn name(&self) -> &str {
        "clear"
    }
    fn aliases(&self) -> Vec<&str> {
        vec!["c", "reset", "new"]
    }
    fn description(&self) -> &str {
        "Clear the conversation history"
    }

    async fn execute(&self, _args: &str, _ctx: &mut CommandContext) -> CommandResult {
        CommandResult::ClearConversation
    }
}

// ---- /compact ------------------------------------------------------------

#[async_trait]
impl SlashCommand for CompactCommand {
    fn name(&self) -> &str {
        "compact"
    }
    fn description(&self) -> &str {
        "Compact the conversation to reduce token usage"
    }

    async fn execute(&self, args: &str, ctx: &mut CommandContext) -> CommandResult {
        let msg_count = ctx.messages.len();
        let instruction = if args.is_empty() {
            "Provide a detailed summary of our conversation so far, preserving all \
             key technical details, decisions made, file paths mentioned, and current \
             task status."
                .to_string()
        } else {
            args.to_string()
        };

        CommandResult::UserMessage(format!(
            "[Compact requested ({} messages). Instruction: {}]",
            msg_count, instruction
        ))
    }
}

// ---- /cost ---------------------------------------------------------------

#[async_trait]
impl SlashCommand for CostCommand {
    fn name(&self) -> &str {
        "cost"
    }
    fn hidden(&self) -> bool {
        true
    }
    fn description(&self) -> &str {
        "Show token usage and cost for this session"
    }
    fn help(&self) -> &str {
        "Usage: /cost\n\n\
         Shows per-category token counts and the estimated cost for this session.\n\
         Cache write tokens are priced slightly higher than input; cache read tokens\n\
         are ~10x cheaper — caching reduces cost significantly in long sessions.\n\
         For account quotas use /usage."
    }

    async fn execute(&self, _args: &str, ctx: &mut CommandContext) -> CommandResult {
        let tracker = &ctx.cost_tracker;
        let model = ctx.config.effective_model();
        let pricing = claurst_core::cost::ModelPricing::for_model(model);

        let input = tracker.input_tokens();
        let output = tracker.output_tokens();
        let cache_create = tracker.cache_creation_tokens();
        let cache_read = tracker.cache_read_tokens();
        let total = tracker.total_tokens();
        let cost = tracker.total_cost_usd();

        // Per-category cost breakdown.
        let input_cost = (input as f64 * pricing.input_per_mtk) / 1_000_000.0;
        let output_cost = (output as f64 * pricing.output_per_mtk) / 1_000_000.0;
        let cc_cost = (cache_create as f64 * pricing.cache_creation_per_mtk) / 1_000_000.0;
        let cr_cost = (cache_read as f64 * pricing.cache_read_per_mtk) / 1_000_000.0;

        // Pricing info line.
        let pricing_line = format!(
            "  Rates ($/MTok): input ${:.2} | output ${:.2} | cache-write ${:.3} | cache-read ${:.3}",
            pricing.input_per_mtk,
            pricing.output_per_mtk,
            pricing.cache_creation_per_mtk,
            pricing.cache_read_per_mtk,
        );

        // Cache savings note: how much input cost was avoided by using cache-read
        // instead of re-sending those tokens as normal input.
        let savings = if cache_read > 0 {
            let saved = (cache_read as f64 * (pricing.input_per_mtk - pricing.cache_read_per_mtk))
                / 1_000_000.0;
            format!(
                "\n  Cache savings:  ${:.4}  ({} tokens served from cache)",
                saved, cache_read
            )
        } else {
            String::new()
        };

        CommandResult::Message(format!(
            "Session Cost — {model}\n\
             ──────────────────────────────\n\
             {pricing_line}\n\n\
               Input tokens:   {input:>10}   ${input_cost:.4}\n\
               Output tokens:  {output:>10}   ${output_cost:.4}\n\
               Cache write:    {cache_create:>10}   ${cc_cost:.4}\n\
               Cache read:     {cache_read:>10}   ${cr_cost:.4}\n\
             ─────────────────────────────\n\
               Total tokens:   {total:>10}\n\
               Total cost:              ${cost:.4}{savings}\n\n\
             Use /usage for quota info",
            model = model,
            pricing_line = pricing_line,
            input = input,
            input_cost = input_cost,
            output = output,
            output_cost = output_cost,
            cache_create = cache_create,
            cc_cost = cc_cost,
            cache_read = cache_read,
            cr_cost = cr_cost,
            total = total,
            cost = cost,
            savings = savings,
        ))
    }
}

// ---- /exit ---------------------------------------------------------------

#[async_trait]
impl SlashCommand for ExitCommand {
    fn name(&self) -> &str {
        "exit"
    }
    fn aliases(&self) -> Vec<&str> {
        vec!["quit", "q"]
    }
    fn description(&self) -> &str {
        "Exit Coven"
    }

    async fn execute(&self, _args: &str, _ctx: &mut CommandContext) -> CommandResult {
        CommandResult::Exit
    }
}

// ---- /model --------------------------------------------------------------

#[async_trait]
impl SlashCommand for ModelCommand {
    fn name(&self) -> &str {
        "model"
    }
    fn description(&self) -> &str {
        "Show or change the current model"
    }
    fn help(&self) -> &str {
        "Usage: /model [<model-id>]\n\n\
         Without arguments, opens the model picker for the active provider.\n\n\
         An explicit model ID does not need to appear in the catalog. Use the active provider or\n\
         select a runtime with anthropic/<model>, codex/<model>, or antigravity/<model>.\n\n\
         Examples:\n\
           /model                       — open the model picker\n\
           /model claude-sonnet-4-6     — switch to Claude Sonnet 4.6\n\
           /model claude-haiku-4-5      — switch to Claude Haiku 4.5\n\
           /model codex/gpt-5.6-sol     — switch to Codex (requires codex login)\n\
           /model agy/<model-id>        — use the local Antigravity CLI"
    }

    async fn execute(&self, args: &str, ctx: &mut CommandContext) -> CommandResult {
        let args = args.trim();
        if args.is_empty() {
            CommandResult::Message(format!("Current model: {}", ctx.config.effective_model()))
        } else {
            // Accept both "provider/model" and bare model names.
            // The config stores the full string (including provider prefix when present)
            // so that downstream dispatch can route to the correct provider.
            let model_str = args.to_string();
            let confirmation = if let Some((provider, model)) = model_str.split_once('/') {
                if provider == "anthropic" {
                    format!("Switched to {}", model)
                } else {
                    format!("Switched to {}/{}", provider, model)
                }
            } else {
                format!("Switched to {}", model_str)
            };
            let mut new_config = ctx.config.clone();
            new_config.model = Some(model_str.clone());
            let (provider, id) = claurst_core::ProviderId::split_model(&model_str)
                .unwrap_or_else(|| (ctx.config.selected_provider_id(), &model_str));
            if !ctx.config.allows_provider_model(provider, Some(id)) {
                return CommandResult::Error(format!(
                    "Model {provider}/{id} is disabled by the provider configuration."
                ));
            }
            new_config.provider = Some(provider.to_owned());
            CommandResult::ConfigChangeMessage(new_config, confirmation)
        }
    }
}

// ---- /config -------------------------------------------------------------

#[async_trait]
impl SlashCommand for ConfigCommand {
    fn name(&self) -> &str {
        "config"
    }
    fn aliases(&self) -> Vec<&str> {
        vec!["settings"]
    }
    fn description(&self) -> &str {
        "Show or modify configuration settings"
    }
    fn help(&self) -> &str {
        "Usage: /config [show|get|set|unset|<area>] ...\n\n\
         Shows or modifies configuration settings.\n\n\
         Core settings:\n\
           /config\n\
           /config set theme <default|dark|light>\n\
           /config set output-style <default|concise|explanatory|learning|formal|casual>\n\
           /config set model <model>\n\
           /config set permission-mode <default|accept-edits|bypass-permissions|plan>\n\
           /config unset <model|output-style>\n\n\
         Areas:\n\
           /config color [<name|#RRGGBB|default>]\n\
           /config vim [on|off]\n\
           /config voice [on|off|status]\n\
           /config statusline [show|hide] [cost|tokens|model|time|all]\n\
           /config terminal-setup\n\
           /config theme [name]      — theme picker / set theme\n\
           /config splash [show|hide|toggle] — configure the welcome screen\n\
           /config keybindings       — open keybindings.json\n\
           /config output-style [s]  — show or set the output style\n\
           /config import            — import settings from ~/.claude\n\
           /config advisor [model]   — set the advisor model"
    }

    async fn execute(&self, args: &str, ctx: &mut CommandContext) -> CommandResult {
        let args = args.trim();
        if args.is_empty() || matches!(args, "show" | "get") {
            let json = serde_json::to_string_pretty(&ctx.config).unwrap_or_default();
            return CommandResult::Message(format!(
                "Current configuration:\n{}\n\n{}",
                json,
                self.help()
            ));
        }

        let (subcommand, subcommand_args) = grouped_commands::split_subcommand(args);
        match subcommand {
            "color" | "prompt-color" | "prompt_color" => {
                return ColorCommand.execute(subcommand_args, ctx).await;
            }
            "vim" | "vi" | "editor" | "editor-mode" | "editor_mode" => {
                return VimCommand.execute(subcommand_args, ctx).await;
            }
            "voice" => {
                return VoiceCommand.execute(subcommand_args, ctx).await;
            }
            "statusline" | "status-line" | "status_line" => {
                return StatuslineCommand.execute(subcommand_args, ctx).await;
            }
            "terminal-setup" | "terminal_setup" | "terminal" => {
                if !subcommand_args.is_empty() {
                    return CommandResult::Error("Usage: /config terminal-setup".to_string());
                }
                return TerminalSetupCommand.execute("", ctx).await;
            }
            // Canonical config areas delegate to their retained implementations.
            "keybindings" | "keybinding" => {
                return KeybindingsCommand.execute(subcommand_args, ctx).await;
            }
            "splash" => {
                return SplashCommand.execute(subcommand_args, ctx).await;
            }
            "theme" => {
                return ThemeCommand.execute(subcommand_args, ctx).await;
            }
            "output-style" | "output_style" => {
                return OutputStyleCommand.execute(subcommand_args, ctx).await;
            }
            "import" | "import-config" | "import_config" => {
                return ImportConfigCommand.execute(subcommand_args, ctx).await;
            }
            "advisor" => {
                return AdvisorCommand.execute(subcommand_args, ctx).await;
            }
            _ => {}
        }

        if let Some(key) = args.strip_prefix("get ").map(str::trim) {
            return match key {
                "theme" => CommandResult::Message(format!("theme = {:?}", ctx.config.theme)),
                "output-style" | "output_style" => CommandResult::Message(format!(
                    "output-style = {}",
                    current_output_style_name(&ctx.config)
                )),
                "model" => {
                    CommandResult::Message(format!("model = {}", ctx.config.effective_model()))
                }
                "permission-mode" | "permission_mode" => CommandResult::Message(format!(
                    "permission-mode = {:?}",
                    ctx.config.permission_mode
                )),
                other => CommandResult::Error(format!("Unknown config key '{}'", other)),
            };
        }

        if let Some(key) = args.strip_prefix("unset ").map(str::trim) {
            return match key {
                "model" => {
                    let mut new_config = ctx.config.clone();
                    new_config.model = None;
                    if let Err(err) =
                        save_settings_mutation(|settings| settings.config.model = None)
                    {
                        return CommandResult::Error(format!(
                            "Failed to save configuration: {}",
                            err
                        ));
                    }
                    CommandResult::ConfigChangeMessage(
                        new_config,
                        "Model reset to the default for new sessions.".to_string(),
                    )
                }
                "output-style" | "output_style" => {
                    let mut new_config = ctx.config.clone();
                    new_config.output_style = None;
                    if let Err(err) =
                        save_settings_mutation(|settings| settings.config.output_style = None)
                    {
                        return CommandResult::Error(format!(
                            "Failed to save configuration: {}",
                            err
                        ));
                    }
                    CommandResult::ConfigChangeMessage(
                        new_config,
                        "Output style reset to default.".to_string(),
                    )
                }
                other => CommandResult::Error(format!("Unknown config key '{}'", other)),
            };
        }

        let mut parts = args.splitn(3, ' ');
        let command = parts.next().unwrap_or_default();
        let key = parts.next().unwrap_or_default().trim();
        let value = parts.next().unwrap_or_default().trim();
        if command != "set" || key.is_empty() || value.is_empty() {
            return CommandResult::Error("Usage: /config set <key> <value>".to_string());
        }

        match key {
            "theme" => {
                let Some(theme) = parse_theme(value) else {
                    return CommandResult::Error(
                        "Theme must be one of: default, dark, light".to_string(),
                    );
                };
                let mut new_config = ctx.config.clone();
                new_config.theme = theme.clone();
                if let Err(err) =
                    save_settings_mutation(|settings| settings.config.theme = theme.clone())
                {
                    return CommandResult::Error(format!("Failed to save configuration: {}", err));
                }
                CommandResult::ConfigChangeMessage(
                    new_config,
                    format!("Theme set to {}.", value.trim().to_lowercase()),
                )
            }
            "output-style" | "output_style" => {
                let normalized = value.trim().to_lowercase();
                let valid = available_output_style_names();
                if !valid.iter().any(|name| name == &normalized) {
                    return CommandResult::Error(format!(
                        "Unsupported output style '{}'. Use one of: {}",
                        value,
                        valid.join(", ")
                    ));
                }

                let mut new_config = ctx.config.clone();
                new_config.output_style = (normalized != "default").then(|| normalized.clone());
                if let Err(err) = save_settings_mutation(|settings| {
                    settings.config.output_style =
                        (normalized != "default").then(|| normalized.clone());
                }) {
                    return CommandResult::Error(format!("Failed to save configuration: {}", err));
                }
                CommandResult::ConfigChangeMessage(
                    new_config,
                    format!(
                        "Output style set to {}. Changes take effect on the next request.",
                        normalized
                    ),
                )
            }
            "model" => {
                let mut new_config = ctx.config.clone();
                new_config.model = Some(value.to_string());
                let inferred_provider = value
                    .split_once('/')
                    .map(|(provider, _)| provider.to_string());
                if let Some(ref provider) = inferred_provider {
                    new_config.provider = Some(provider.clone());
                }
                if let Err(err) = save_settings_mutation(|settings| {
                    settings.config.model = Some(value.to_string());
                    if let Some(ref provider) = inferred_provider {
                        settings.provider = Some(provider.clone());
                        settings.config.provider = Some(provider.clone());
                    }
                }) {
                    return CommandResult::Error(format!("Failed to save configuration: {}", err));
                }
                CommandResult::ConfigChangeMessage(new_config, format!("Model set to {}.", value))
            }
            "permission-mode" | "permission_mode" => {
                let mode = match value.trim().to_lowercase().as_str() {
                    "default" => claurst_core::config::PermissionMode::Default,
                    "accept-edits" | "accept_edits" => {
                        claurst_core::config::PermissionMode::AcceptEdits
                    }
                    "bypass-permissions" | "bypass_permissions" => {
                        claurst_core::config::PermissionMode::BypassPermissions
                    }
                    "plan" => claurst_core::config::PermissionMode::Plan,
                    _ => {
                        return CommandResult::Error(
                            "Permission mode must be one of: default, accept-edits, bypass-permissions, plan"
                                .to_string(),
                        )
                    }
                };

                let mut new_config = ctx.config.clone();
                new_config.permission_mode = mode.clone();
                if let Err(err) = save_settings_mutation(|settings| {
                    settings.config.permission_mode = mode.clone();
                }) {
                    return CommandResult::Error(format!("Failed to save configuration: {}", err));
                }
                CommandResult::ConfigChangeMessage(
                    new_config,
                    format!("Permission mode set to {}.", value.trim().to_lowercase()),
                )
            }
            other => CommandResult::Error(format!("Unknown config key '{}'", other)),
        }
    }
}

// ---- /color --------------------------------------------------------------

#[async_trait]
impl SlashCommand for ColorCommand {
    fn name(&self) -> &str {
        "color"
    }
    fn hidden(&self) -> bool {
        true
    }
    fn description(&self) -> &str {
        "Set or show the prompt bar color for this session"
    }
    fn help(&self) -> &str {
        "Usage: /color [<name|#RRGGBB|default>]\n\n\
         Sets the accent color for the prompt bar in this session.\n\
         Named colors: red, green, blue, yellow, cyan, magenta, white, orange, purple\n\
         Hex codes:    #RGB or #RRGGBB\n\
         Reset:        /color default\n\n\
         The color is persisted to ~/.coven-code/ui-settings.json and\n\
         applied on the next REPL startup."
    }

    async fn execute(&self, args: &str, _ctx: &mut CommandContext) -> CommandResult {
        let color = args.trim();
        if color.is_empty() {
            let current = load_ui_settings();
            return CommandResult::Message(format!(
                "Current prompt color: {}\n\
                 Use /color <name|#RRGGBB|default> to change it.\n\n\
                 Named colors: red, green, blue, yellow, cyan, magenta, white, orange, purple",
                current.prompt_color.as_deref().unwrap_or("default"),
            ));
        }

        let normalized = if color == "default" {
            None
        } else {
            let known_colors = [
                "red", "green", "blue", "yellow", "cyan", "magenta", "white", "orange", "purple",
                "pink", "gray", "grey",
            ];
            let is_hex = color.starts_with('#')
                && (color.len() == 4 || color.len() == 7)
                && color[1..].chars().all(|c| c.is_ascii_hexdigit());
            if !is_hex && !known_colors.contains(&color.to_lowercase().as_str()) {
                return CommandResult::Error(format!(
                    "Unknown color '{}'. Use a color name (red, green, …) or a hex code (#RGB or #RRGGBB).",
                    color
                ));
            }
            Some(color.to_string())
        };

        match mutate_ui_settings(|s| s.prompt_color = normalized.clone()) {
            Ok(_) => CommandResult::Message(format!(
                "Prompt color set to {}.\n\
                 Restart the REPL for the change to take effect.",
                normalized.as_deref().unwrap_or("default")
            )),
            Err(e) => CommandResult::Error(format!("Failed to save color: {}", e)),
        }
    }
}

// ---- /splash -------------------------------------------------------------

#[async_trait]
impl SlashCommand for SplashCommand {
    fn name(&self) -> &str {
        "splash"
    }
    fn hidden(&self) -> bool {
        true
    }

    fn aliases(&self) -> Vec<&str> {
        vec!["welcome-screen"]
    }

    fn description(&self) -> &str {
        "Show, hide, or toggle the empty-session splash screen"
    }

    fn help(&self) -> &str {
        "Usage: /splash [show|hide|toggle|status]\n\n\
         Controls the empty-session welcome/splash panel. With no argument,\n\
         toggles the current setting. The setting is persisted to\n\
         ~/.coven-code/settings.json."
    }

    async fn execute(&self, args: &str, ctx: &mut CommandContext) -> CommandResult {
        let arg = args.trim().to_lowercase();
        let current = ctx.config.show_splash_enabled();

        if arg == "status" {
            return CommandResult::Message(format!(
                "Splash screen is {}.\nUse /splash show, /splash hide, or /splash toggle.",
                if current { "shown" } else { "hidden" }
            ));
        }

        let new_state = match arg.as_str() {
            "" | "toggle" => !current,
            "show" | "on" | "true" | "enable" | "enabled" => true,
            "hide" | "off" | "false" | "disable" | "disabled" => false,
            _ => {
                return CommandResult::Error("Usage: /splash [show|hide|toggle|status]".to_string())
            }
        };

        let mut new_config = ctx.config.clone();
        new_config.show_splash = Some(new_state);
        if let Err(err) = save_settings_mutation(|settings| {
            settings.config.show_splash = Some(new_state);
        }) {
            return CommandResult::Error(format!("Failed to save splash setting: {}", err));
        }

        CommandResult::ConfigChangeMessage(
            new_config,
            if new_state {
                "Splash screen shown.".to_string()
            } else {
                "Splash screen hidden. Run /splash show to restore it.".to_string()
            },
        )
    }
}

// ---- /theme --------------------------------------------------------------

#[async_trait]
impl SlashCommand for ThemeCommand {
    fn name(&self) -> &str {
        "theme"
    }
    fn hidden(&self) -> bool {
        true
    }
    fn description(&self) -> &str {
        "Show or change the current theme"
    }
    fn help(&self) -> &str {
        "Usage: /theme [default|dark|light]\n\
         Without arguments, shows the active theme. With an argument, updates the theme for this and future sessions."
    }

    async fn execute(&self, args: &str, ctx: &mut CommandContext) -> CommandResult {
        let args = args.trim();
        if args.is_empty() {
            return CommandResult::Message(format!(
                "Current theme: {:?}\nUse /theme <default|dark|light> to change it.",
                ctx.config.theme
            ));
        }

        let Some(theme) = parse_theme(args) else {
            return CommandResult::Error("Theme must be one of: default, dark, light".to_string());
        };

        let mut new_config = ctx.config.clone();
        new_config.theme = theme.clone();
        if let Err(err) = save_settings_mutation(|settings| settings.config.theme = theme.clone()) {
            return CommandResult::Error(format!("Failed to save theme: {}", err));
        }

        CommandResult::ConfigChangeMessage(
            new_config,
            format!("Theme set to {}.", args.to_lowercase()),
        )
    }
}

// ---- /output-style -------------------------------------------------------

#[async_trait]
impl SlashCommand for OutputStyleCommand {
    fn name(&self) -> &str {
        "output-style"
    }
    fn hidden(&self) -> bool {
        true
    }
    fn description(&self) -> &str {
        "Show or switch the current output style"
    }
    fn help(&self) -> &str {
        "Usage: /output-style [style-name]\n\n\
         With no argument: list available styles and show the current one.\n\
         With a style name: switch to that style (persisted to settings).\n\n\
         Built-in styles: default, verbose, concise\n\
         Plugin-defined styles are listed automatically.\n\n\
         Changes take effect on the next request."
    }

    async fn execute(&self, args: &str, ctx: &mut CommandContext) -> CommandResult {
        let arg = args.trim();
        let valid_styles = available_output_style_names();
        let current = current_output_style_name(&ctx.config);

        if arg.is_empty() {
            // List available styles
            let mut lines = format!("Current output style: {}\n\nAvailable styles:\n", current);
            for style in &valid_styles {
                let marker = if style == current { " *" } else { "" };
                lines.push_str(&format!("  {}{}\n", style, marker));
            }
            lines.push_str("\nUse /output-style <name> to switch.");
            return CommandResult::Message(lines);
        }

        let normalized = arg.to_lowercase();
        if !valid_styles.iter().any(|name| name == &normalized) {
            return CommandResult::Error(format!(
                "Unknown output style '{}'. Available styles: {}",
                arg,
                valid_styles.join(", ")
            ));
        }

        let mut new_config = ctx.config.clone();
        new_config.output_style = (normalized != "default").then(|| normalized.clone());
        if let Err(err) = save_settings_mutation(|settings| {
            settings.config.output_style = (normalized != "default").then(|| normalized.clone());
        }) {
            return CommandResult::Error(format!("Failed to save configuration: {}", err));
        }

        CommandResult::ConfigChangeMessage(
            new_config,
            format!(
                "Output style set to '{}'. Changes take effect on the next request.",
                normalized
            ),
        )
    }
}

// ---- /keybindings --------------------------------------------------------

#[async_trait]
impl SlashCommand for KeybindingsCommand {
    fn name(&self) -> &str {
        "keybindings"
    }
    fn hidden(&self) -> bool {
        true
    }
    fn description(&self) -> &str {
        "Create or open ~/.coven-code/keybindings.json"
    }

    async fn execute(&self, _args: &str, _ctx: &mut CommandContext) -> CommandResult {
        let config_dir = Settings::config_dir();
        let path = config_dir.join("keybindings.json");
        let existed = path.exists();

        if !existed {
            if let Err(err) = std::fs::create_dir_all(&config_dir) {
                return CommandResult::Error(format!(
                    "Failed to create {}: {}",
                    config_dir.display(),
                    err
                ));
            }

            let template = match generate_keybindings_template() {
                Ok(template) => template,
                Err(err) => {
                    return CommandResult::Error(format!(
                        "Failed to generate keybindings template: {}",
                        err
                    ))
                }
            };

            if let Err(err) = std::fs::write(&path, template) {
                return CommandResult::Error(format!(
                    "Failed to write {}: {}",
                    path.display(),
                    err
                ));
            }
        }

        match open_with_system(&path.display().to_string()) {
            Ok(_) => CommandResult::Message(if existed {
                format!("Opened {} in your editor.", path.display())
            } else {
                format!(
                    "Created {} with a template and opened it in your editor.",
                    path.display()
                )
            }),
            Err(err) => CommandResult::Message(if existed {
                format!(
                    "Opened {}. Could not launch an editor automatically: {}",
                    path.display(),
                    err
                )
            } else {
                format!(
                    "Created {} with a template. Could not launch an editor automatically: {}",
                    path.display(),
                    err
                )
            }),
        }
    }
}

// ---- /version ------------------------------------------------------------

#[async_trait]
impl SlashCommand for VersionCommand {
    fn name(&self) -> &str {
        "version"
    }
    fn hidden(&self) -> bool {
        true
    }
    fn aliases(&self) -> Vec<&str> {
        vec!["v"]
    }
    fn description(&self) -> &str {
        "Show version information"
    }

    async fn execute(&self, _args: &str, _ctx: &mut CommandContext) -> CommandResult {
        CommandResult::Message(format!("Coven v{}", claurst_core::constants::APP_VERSION))
    }
}

// ---- /release-notes ------------------------------------------------------

#[async_trait]
impl SlashCommand for ReleaseNotesCommand {
    fn name(&self) -> &str {
        "release-notes"
    }
    fn hidden(&self) -> bool {
        true
    }
    fn aliases(&self) -> Vec<&str> {
        vec!["whats-new", "changelog"]
    }
    fn description(&self) -> &str {
        "Show recent Coven highlights"
    }

    async fn execute(&self, _args: &str, _ctx: &mut CommandContext) -> CommandResult {
        let body = claurst_core::constants::WHATS_NEW
            .iter()
            .map(|item| format!("  • {item}"))
            .collect::<Vec<_>>()
            .join("\n");
        CommandResult::Message(format!(
            "What's new in Coven v{}\n{}\n{}",
            claurst_core::constants::APP_VERSION,
            "─".repeat(40),
            body
        ))
    }
}

// ---- /resume -------------------------------------------------------------

#[async_trait]
impl SlashCommand for ResumeCommand {
    fn name(&self) -> &str {
        "resume"
    }
    fn hidden(&self) -> bool {
        true
    }
    fn aliases(&self) -> Vec<&str> {
        vec!["r", "continue"]
    }
    fn description(&self) -> &str {
        "Resume a previous conversation"
    }

    async fn execute(&self, args: &str, _ctx: &mut CommandContext) -> CommandResult {
        if args.is_empty() {
            let sessions = claurst_core::history::list_sessions().await;
            if sessions.is_empty() {
                return CommandResult::Message("No previous sessions found.".to_string());
            }
            let last = &sessions[0];
            match claurst_core::history::load_session(&last.id).await {
                Ok(session) => CommandResult::ResumeSession(session),
                Err(e) => {
                    CommandResult::Error(format!("Failed to load session {}: {}", last.id, e))
                }
            }
        } else {
            match claurst_core::history::load_session(args.trim()).await {
                Ok(session) => CommandResult::ResumeSession(session),
                Err(e) => {
                    CommandResult::Error(format!("Failed to load session {}: {}", args.trim(), e))
                }
            }
        }
    }
}

// ---- /status -------------------------------------------------------------

#[async_trait]
impl SlashCommand for StatusCommand {
    fn name(&self) -> &str {
        "status"
    }
    fn description(&self) -> &str {
        "Show comprehensive system and session status"
    }
    fn help(&self) -> &str {
        "Usage: /status [doctor|logs]\n\n\
         Shows authentication, MCP, hook, and session status.\n\
         /status doctor runs the full diagnostic suite (absorbing the\n\
         former /doctor command)."
    }

    async fn execute(&self, args: &str, ctx: &mut CommandContext) -> CommandResult {
        // Interactive diagnostics are held by the TUI, outside command context.
        if args.trim() == "logs" {
            return CommandResult::Error(
                "/status logs requires an interactive terminal session.".into(),
            );
        }
        // /status doctor owns the retained diagnostic implementation.
        let trimmed = args.trim();
        if let Some(rest) = trimmed.strip_prefix("doctor") {
            return DoctorCommand.execute(rest.trim(), ctx).await;
        }
        // Auth status
        let auth_status = match claurst_core::oauth::OAuthTokens::load().await {
            Some(tokens) => {
                let sub = tokens.subscription_type.as_deref().unwrap_or("oauth");
                format!("Authenticated ({})", sub)
            }
            None => {
                if ctx.config.resolve_api_key().is_some() {
                    "Authenticated (API key)".to_string()
                } else {
                    "Not authenticated".to_string()
                }
            }
        };

        // MCP status
        let mcp_count = ctx.config.effective_mcp_servers().count();
        let mcp_status = if mcp_count == 0 {
            "none configured".to_string()
        } else {
            format!("{} server(s) configured", mcp_count)
        };

        // Hook status
        let hook_count: usize = ctx.config.hooks.values().map(|v| v.len()).sum();

        // UI settings
        let ui = load_ui_settings();
        let editor_mode = ui.editor_mode.as_deref().unwrap_or("normal");
        let fast_mode = ui.fast_mode.unwrap_or(false);

        // Git status
        let git_branch = tokio::process::Command::new("git")
            .args(["rev-parse", "--abbrev-ref", "HEAD"])
            .current_dir(&ctx.working_dir)
            .output()
            .await
            .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
            .unwrap_or_else(|_| "n/a".to_string());

        CommandResult::Message(format!(
            "Coven Status\n\
             ══════════════════\n\
             Auth:           {auth_status}\n\
             Model:          {model}\n\
             Permission mode: {perm:?}\n\
             Fast mode:      {fast}\n\
             Editor mode:    {editor}\n\n\
             Session\n\
             ───────\n\
             Session ID:     {sid}\n\
             Title:          {title}\n\
             Messages:       {msgs}\n\
             Working dir:    {wd}\n\
             Git branch:     {branch}\n\n\
             Integrations\n\
             ────────────\n\
             MCP servers:    {mcp}\n\
             Hooks:          {hooks} configured\n\n\
             Usage\n\
             ─────\n\
             {summary}",
            auth_status = auth_status,
            model = ctx.config.effective_model(),
            perm = ctx.config.permission_mode,
            fast = if fast_mode { "on" } else { "off" },
            editor = editor_mode,
            sid = ctx.session_id,
            title = ctx.session_title.as_deref().unwrap_or("(untitled)"),
            msgs = ctx.messages.len(),
            wd = ctx.working_dir.display(),
            branch = git_branch,
            mcp = mcp_status,
            hooks = hook_count,
            summary = ctx.cost_tracker.summary(),
        ))
    }
}

// ---- /diff ---------------------------------------------------------------

#[async_trait]
impl SlashCommand for DiffCommand {
    fn name(&self) -> &str {
        "diff"
    }
    fn description(&self) -> &str {
        "Show git diff of changes in the working directory"
    }
    fn help(&self) -> &str {
        "Usage: /diff [--stat|--staged|<ref>]\n\n\
         Shows git diff output for the current working directory.\n\n\
         Options:\n\
           /diff           — diff of all unstaged changes (git diff)\n\
           /diff --stat    — summary of changed files\n\
           /diff --staged  — diff of staged changes (git diff --cached)\n\
           /diff <ref>     — diff against a branch, tag, or commit"
    }

    async fn execute(&self, args: &str, ctx: &mut CommandContext) -> CommandResult {
        let args = args.trim();

        let git_args: Vec<&str> = if args == "--stat" {
            vec!["diff", "--stat"]
        } else if args == "--staged" || args == "--cached" {
            vec!["diff", "--cached"]
        } else if args.is_empty() {
            vec!["diff"]
        } else {
            // Treat as a ref
            vec!["diff", args]
        };

        let output = tokio::process::Command::new("git")
            .args(&git_args)
            .current_dir(&ctx.working_dir)
            .output()
            .await;

        match output {
            Ok(out) if out.status.success() || out.status.code() == Some(1) => {
                let stdout = String::from_utf8_lossy(&out.stdout);
                if stdout.trim().is_empty() {
                    CommandResult::Message(
                        "No changes found. Working tree is clean (or not a git repository)."
                            .to_string(),
                    )
                } else {
                    // Truncate very long diffs
                    let text = stdout.as_ref();
                    let display = if text.len() > 8000 {
                        let mut end = 8000;
                        while !text.is_char_boundary(end) {
                            end -= 1;
                        }
                        format!(
                            "{}\n… (truncated — {} total bytes; use `git diff` for full output)",
                            &text[..end],
                            text.len()
                        )
                    } else {
                        text.to_string()
                    };
                    CommandResult::Message(format!("Changes:\n{}", display))
                }
            }
            Ok(out) => {
                let stderr = String::from_utf8_lossy(&out.stderr);
                CommandResult::Error(format!(
                    "git diff failed (exit {}): {}",
                    out.status.code().unwrap_or(-1),
                    stderr.trim()
                ))
            }
            Err(e) => CommandResult::Error(format!("Failed to run git diff: {}", e)),
        }
    }
}

// ---- /goal ---------------------------------------------------------------

/// Parse a soft token budget from strings like "250K", "1M", "500000".
fn parse_token_budget(s: &str) -> Option<u64> {
    let s = s.trim();
    if s.is_empty() {
        return None;
    }
    let (num_str, multiplier) = if let Some(n) = s.strip_suffix('K').or_else(|| s.strip_suffix('k'))
    {
        (n, 1_000u64)
    } else if let Some(n) = s.strip_suffix('M').or_else(|| s.strip_suffix('m')) {
        (n, 1_000_000u64)
    } else {
        (s, 1u64)
    };
    num_str.trim().parse::<u64>().ok()?.checked_mul(multiplier)
}

#[async_trait]
impl SlashCommand for GoalCommand {
    fn name(&self) -> &str {
        "goal"
    }
    fn hidden(&self) -> bool {
        true // folded into /coven goal (issue #73); one-release alias
    }
    fn description(&self) -> &str {
        "Set or manage a durable long-running goal for autonomous work"
    }
    fn help(&self) -> &str {
        "Usage:\n\
         /coven goal <objective>              — set a new goal and begin working autonomously\n\
         /coven goal --tokens 250K <text>     — set a goal with a soft token budget\n\
         /coven goal                          — show current goal status\n\
         /coven goal status                   — show current goal status\n\
         /coven goal pause                    — pause the active goal\n\
         /coven goal resume                   — resume a paused goal\n\
         /coven goal clear                    — delete the current goal\n\
         /coven goal complete                 — request a completion audit\n\n\
         Goals let Coven work autonomously across turns toward a single\n\
         verifiable objective. Coven will keep iterating until the goal is\n\
         complete, you pause it, or the 200-turn runaway guard fires.\n\n\
         Examples:\n\
         /coven goal Migrate the project from Express to Fastify, keeping all routes passing\n\
         /coven goal --tokens 500K Fix all TypeScript errors in src/ without breaking tests"
    }

    async fn execute(&self, args: &str, ctx: &mut CommandContext) -> CommandResult {
        if !claurst_core::goals_enabled() {
            return CommandResult::Message(
                "Goals are disabled. Unset COVEN_CODE_GOALS=0 (or remove it) to re-enable."
                    .to_string(),
            );
        }

        let args = args.trim();
        let session_id = &ctx.session_id;

        // Parse subcommands with no objective
        match args {
            "" | "status" => return goal_status(session_id),
            "pause" => {
                let store = match open_goal_store() {
                    Some(s) => s,
                    None => return CommandResult::Error("Could not open goal store.".to_string()),
                };
                match store.try_get_goal(session_id) {
                    Ok(None) => return CommandResult::Message("No active goal.".to_string()),
                    Ok(Some(g)) if g.status == claurst_core::GoalStatus::Complete => {
                        return CommandResult::Message("Goal is already complete.".to_string());
                    }
                    Ok(Some(g)) if g.status == claurst_core::GoalStatus::Paused => {
                        return CommandResult::Message(
                            "Goal is already paused. Use /coven goal resume to continue."
                                .to_string(),
                        );
                    }
                    Err(e) => {
                        return CommandResult::Error(format!("Failed to read goal: {e}"));
                    }
                    _ => {}
                }
                if let Err(e) = store.set_status(session_id, claurst_core::GoalStatus::Paused) {
                    return CommandResult::Error(format!("Failed to pause goal: {}", e));
                }
                return CommandResult::Message(
                    "Goal paused. Use /coven goal resume to continue.".to_string(),
                );
            }
            "resume" => {
                let store = match open_goal_store() {
                    Some(s) => s,
                    None => return CommandResult::Error("Could not open goal store.".to_string()),
                };
                match store.try_get_goal(session_id) {
                    Ok(None) => return CommandResult::Message("No goal to resume.".to_string()),
                    Ok(Some(g)) if g.status == claurst_core::GoalStatus::Active => {
                        return CommandResult::Message("Goal is already active.".to_string());
                    }
                    Ok(Some(g)) if g.status == claurst_core::GoalStatus::Complete => {
                        return CommandResult::Message(
                            "Goal is complete. Use /coven goal <objective> to set a new one."
                                .to_string(),
                        );
                    }
                    Err(e) => {
                        return CommandResult::Error(format!("Failed to read goal: {e}"));
                    }
                    _ => {}
                }
                if let Err(e) = store.set_status(session_id, claurst_core::GoalStatus::Active) {
                    return CommandResult::Error(format!("Failed to resume goal: {}", e));
                }
                return CommandResult::Message(
                    "Goal resumed. Coven will continue on the next message.".to_string(),
                );
            }
            "clear" => {
                let store = match open_goal_store() {
                    Some(s) => s,
                    None => return CommandResult::Error("Could not open goal store.".to_string()),
                };
                if let Err(e) = store.clear_goal(session_id) {
                    return CommandResult::Error(format!("Failed to clear goal: {}", e));
                }
                return CommandResult::Message("Goal cleared.".to_string());
            }
            "complete" => {
                // Inject a completion-audit user message.
                let store = match open_goal_store() {
                    Some(s) => s,
                    None => return CommandResult::Error("Could not open goal store.".to_string()),
                };
                match store.capture_active_goal(session_id) {
                    Err(error) => {
                        return CommandResult::Error(format!("Could not capture goal: {error}"))
                    }
                    Ok(None) => {
                        return CommandResult::Message(
                            "No active goal. Set one with /coven goal <objective>.".to_string(),
                        );
                    }
                    Ok(Some(turn)) => {
                        let audit_msg = format!(
                            "[User requested goal completion audit]\n\
                             Please review your active goal:\n\
                             <objective>\n{}\n</objective>\n\n\
                             Run through the completion audit:\n\
                             1. Restate the objective as concrete deliverables.\n\
                             2. Check that all deliverables have been achieved.\n\
                             3. Run any tests or validation commands.\n\
                             4. If fully complete, call GoalComplete with audit_summary and evidence.\n\
                             5. If not complete, describe what remains.",
                            turn.goal().objective
                        );
                        return CommandResult::GoalUserMessage {
                            message: audit_msg,
                            turn,
                        };
                    }
                }
            }
            _ => {} // fall through to parse as objective (possibly with --tokens)
        }

        // Parse optional --tokens flag
        let (token_budget, objective) = if args.starts_with("--tokens") {
            // Expected: --tokens <budget> <objective>
            let rest = args.trim_start_matches("--tokens").trim();
            let mut parts = rest.splitn(2, char::is_whitespace);
            let budget_str = parts.next().unwrap_or("");
            let obj = parts.next().unwrap_or("").trim();
            let Some(budget) = parse_token_budget(budget_str) else {
                return CommandResult::Error(format!(
                    "Invalid token budget '{budget_str}'. Use a non-negative integer, optionally followed by K or M (for example, 250K)."
                ));
            };
            (Some(budget), obj)
        } else {
            (None, args)
        };

        if objective.is_empty() {
            return CommandResult::Message(
                "Usage: /coven goal <objective> [--tokens 250K]\n\
                 Or: /coven goal status|pause|resume|clear|complete"
                    .to_string(),
            );
        }

        let store = match open_goal_store() {
            Some(s) => s,
            None => return CommandResult::Error("Could not open goal store.".to_string()),
        };

        match store.set_goal(session_id, objective, token_budget) {
            Err(claurst_core::GoalError::ObjectiveTooLong { len, max }) => CommandResult::Error(
                format!("Objective too long ({} chars). Max {} chars.", len, max),
            ),
            Err(e) => CommandResult::Error(format!("Failed to set goal: {}", e)),
            Ok(goal) => match store.capture_goal_turn(session_id, &goal.id) {
                Ok(turn) => CommandResult::GoalUserMessage {
                    message: claurst_core::goal_kickoff_message(turn.goal()),
                    turn,
                },
                Err(error) => CommandResult::Error(format!("Could not capture goal: {error}")),
            },
        }
    }
}

fn open_goal_store() -> Option<claurst_core::GoalStore> {
    claurst_core::GoalStore::open_default()
}

fn goal_status(session_id: &str) -> CommandResult {
    let store = match open_goal_store() {
        Some(s) => s,
        None => return CommandResult::Error("Could not open goal store.".to_string()),
    };
    match store.try_get_goal(session_id) {
        Err(e) => CommandResult::Error(format!("Failed to read goal: {e}")),
        Ok(None) => CommandResult::Message(
            "No active goal. Set one with:\n  /coven goal <objective>".to_string(),
        ),
        Ok(Some(g)) => {
            let budget_line = g
                .budget_display()
                .map(|b| format!("\nBudget:  {}", b))
                .unwrap_or_default();
            CommandResult::Message(format!(
                "Goal status\n\
                 ───────────\n\
                 Status:  {}\n\
                 Turns:   {}\n\
                 Elapsed: {}{}\n\
                 Objective:\n  {}",
                g.status.as_str(),
                g.turns_used,
                g.elapsed_display(),
                budget_line,
                g.objective,
            ))
        }
    }
}

// ---- /memory -------------------------------------------------------------

#[async_trait]
impl SlashCommand for MemoryCommand {
    fn name(&self) -> &str {
        "memory"
    }
    fn description(&self) -> &str {
        "View, edit, or clear AGENTS.md memory files"
    }
    fn help(&self) -> &str {
        "Usage: /memory [edit|clear] [global]\n\n\
         Shows the content of AGENTS.md files that provide project context to Coven.\n\
         Coven reads these files automatically at session start.\n\n\
         Subcommands:\n\
           /memory              — show all AGENTS.md files\n\
           /memory edit         — open project AGENTS.md in your editor\n\
           /memory edit global  — open global ~/.coven-code/AGENTS.md in your editor\n\
           /memory clear        — clear the project AGENTS.md\n\
           /memory clear global — clear the global ~/.coven-code/AGENTS.md\n\n\
         Locations checked (in priority order):\n\
           1. <project>/.coven-code/AGENTS.md\n\
           2. <project>/AGENTS.md\n\
           3. ~/.coven-code/AGENTS.md  (global)\n\n\
         Use /init to create a new AGENTS.md from a template."
    }

    async fn execute(&self, args: &str, ctx: &mut CommandContext) -> CommandResult {
        let project_claude_dir = ctx.working_dir.join(".coven-code").join("AGENTS.md");
        let project_root = ctx.working_dir.join("AGENTS.md");
        let global_path = dirs::home_dir()
            .unwrap_or_default()
            .join(".coven-code")
            .join("AGENTS.md");

        let locations = [
            (
                "project (.coven-code/AGENTS.md)",
                project_claude_dir.clone(),
            ),
            ("project (AGENTS.md)", project_root.clone()),
            ("global (~/.coven-code/AGENTS.md)", global_path.clone()),
        ];

        let cmd = args.trim();

        // ---- /memory edit [global|project] ------------------------------------
        if cmd == "edit" || cmd.starts_with("edit ") {
            let target_hint = cmd
                .strip_prefix("edit")
                .map(|s| s.trim())
                .unwrap_or("project");
            let target = match target_hint {
                "global" => {
                    // Ensure global dir exists
                    if let Some(parent) = global_path.parent() {
                        let _ = std::fs::create_dir_all(parent);
                    }
                    global_path.clone()
                }
                _ => {
                    // Best project AGENTS.md
                    if project_root.exists() {
                        project_root.clone()
                    } else if project_claude_dir.exists() {
                        project_claude_dir.clone()
                    } else {
                        project_root.clone() // will be created by editor
                    }
                }
            };
            // Create file if it doesn't exist yet
            if !target.exists() {
                if let Some(parent) = target.parent() {
                    let _ = std::fs::create_dir_all(parent);
                }
                let _ = std::fs::write(&target, "");
            }
            let editor = std::env::var("VISUAL")
                .or_else(|_| std::env::var("EDITOR"))
                .unwrap_or_else(|_| {
                    if cfg!(target_os = "windows") {
                        "notepad".to_string()
                    } else {
                        "vi".to_string()
                    }
                });
            let editor_hint = if let Ok(visual) = std::env::var("VISUAL") {
                format!("Using $VISUAL=\"{}\".", visual)
            } else if let Ok(ed) = std::env::var("EDITOR") {
                format!("Using $EDITOR=\"{}\".", ed)
            } else {
                "To use a different editor, set the $EDITOR or $VISUAL environment variable."
                    .to_string()
            };
            let spawn_result = std::process::Command::new(&editor).arg(&target).status();
            return match spawn_result {
                Ok(_) => CommandResult::Message(format!(
                    "Opened {} in your editor.\n{}",
                    target.display(),
                    editor_hint
                )),
                Err(e) => CommandResult::Message(format!(
                    "Could not launch '{}': {}. Edit {} manually.\n{}",
                    editor,
                    e,
                    target.display(),
                    editor_hint
                )),
            };
        }

        // ---- /memory clear [global|project] -----------------------------------
        if cmd == "clear" || cmd.starts_with("clear ") {
            let target_hint = cmd
                .strip_prefix("clear")
                .map(|s| s.trim())
                .unwrap_or("project");
            let (label, target) = match target_hint {
                "global" => ("global (~/.coven-code/AGENTS.md)", global_path.clone()),
                _ => {
                    if project_claude_dir.exists() {
                        (
                            "project (.coven-code/AGENTS.md)",
                            project_claude_dir.clone(),
                        )
                    } else {
                        ("project (AGENTS.md)", project_root.clone())
                    }
                }
            };
            if !target.exists() {
                return CommandResult::Message(format!(
                    "No {} memory file found (nothing to clear).",
                    label
                ));
            }
            return match tokio::fs::write(&target, "").await {
                Ok(_) => CommandResult::Message(format!(
                    "Cleared {} memory file at {}.\n\
                     Coven will no longer see this content at session start.",
                    label,
                    target.display()
                )),
                Err(e) => {
                    CommandResult::Error(format!("Failed to clear {}: {}", target.display(), e))
                }
            };
        }

        // ---- /memory (show all) -----------------------------------------------
        let mut output = String::from("AGENTS.md Memory Files\n══════════════════════\n");
        let mut found_any = false;

        for (label, path) in &locations {
            if path.exists() {
                found_any = true;
                match tokio::fs::read_to_string(path).await {
                    Ok(content) => {
                        let lines: usize = content.lines().count();
                        let chars = content.len();
                        output.push_str(&format!(
                            "\n[{label}]\nPath: {path}\nSize: {lines} lines, {chars} chars\n\
                             ─────────────────────────────────\n\
                             {content}\n",
                            label = label,
                            path = path.display(),
                            lines = lines,
                            chars = chars,
                            content = if content.len() > 2000 {
                                let mut end = 2000;
                                while !content.is_char_boundary(end) {
                                    end -= 1;
                                }
                                format!(
                                    "{}…\n(truncated — file is {} chars)",
                                    &content[..end],
                                    chars
                                )
                            } else {
                                content.clone()
                            }
                        ));
                    }
                    Err(e) => output.push_str(&format!(
                        "\n[{label}] — Error reading {}: {}\n",
                        path.display(),
                        e,
                        label = label
                    )),
                }
            }
        }

        if !found_any {
            output.push_str(
                "\nNo AGENTS.md files found.\n\
                 Use /init to create one in the current project.\n\
                 Use /memory edit to create and open a memory file.",
            );
        } else {
            output.push_str(
                "\nSubcommands:\n\
                 /memory edit          — edit project AGENTS.md\n\
                 /memory edit global   — edit global ~/.coven-code/AGENTS.md\n\
                 /memory clear         — clear project AGENTS.md\n\
                 /memory clear global  — clear global AGENTS.md",
            );
        }

        CommandResult::Message(output)
    }
}

// ---- /bug ----------------------------------------------------------------

#[async_trait]
impl SlashCommand for BugCommand {
    fn name(&self) -> &str {
        "feedback"
    }
    fn hidden(&self) -> bool {
        true
    }
    fn aliases(&self) -> Vec<&str> {
        vec!["bug", "survey"]
    }
    fn description(&self) -> &str {
        "Submit feedback about Coven"
    }
    fn help(&self) -> &str {
        "Usage: /feedback [report]"
    }

    async fn execute(&self, args: &str, _ctx: &mut CommandContext) -> CommandResult {
        let report = args.trim();
        if report.is_empty() {
            CommandResult::Message(
                "To submit feedback or report a bug, visit: https://github.com/OpenCoven/coven-code/issues"
                    .to_string(),
            )
        } else {
            CommandResult::Message(format!(
                "To submit feedback or report a bug, visit: https://github.com/OpenCoven/coven-code/issues\nSuggested report summary: {}",
                report
            ))
        }
    }
}

// ---- /usage --------------------------------------------------------------

#[async_trait]
impl SlashCommand for UsageCommand {
    fn name(&self) -> &str {
        "usage"
    }
    fn description(&self) -> &str {
        "Show API usage, quotas, and rate limit status"
    }
    fn help(&self) -> &str {
        "Usage: /usage [cost|context|stats]\n\n\
         Shows current session API usage and account quota information.\n\
         Use /usage cost for the session cost breakdown, /usage context for\n\
         context-window details, or /usage stats for the detailed statistics\n\
         view (opens the stats dialog in the TUI).\n\
         The legacy /cost, /context, and /stats commands remain hidden\n\
         compatibility aliases."
    }

    async fn execute(&self, args: &str, ctx: &mut CommandContext) -> CommandResult {
        let mut parts = args.trim().splitn(2, char::is_whitespace);
        let subcommand = parts.next().unwrap_or_default();
        let rest = parts.next().unwrap_or_default().trim();
        match subcommand {
            "" | "summary" | "quota" | "status" => {}
            "cost" | "costs" => return CostCommand.execute(rest, ctx).await,
            "context" | "window" => return ContextCommand.execute(rest, ctx).await,
            "stats" => return StatsCommand.execute(rest, ctx).await,
            other => {
                return CommandResult::Error(format!(
                    "Unknown usage view '{}'. Use: /usage [cost|context|stats]",
                    other
                ))
            }
        }

        let input = ctx.cost_tracker.input_tokens();
        let output = ctx.cost_tracker.output_tokens();
        let cache_creation = ctx.cost_tracker.cache_creation_tokens();
        let cache_read = ctx.cost_tracker.cache_read_tokens();
        let total = ctx.cost_tracker.total_tokens();
        let cost = ctx.cost_tracker.total_cost_usd();

        // Try to get account tier from OAuth tokens
        let account_info = match claurst_core::oauth::OAuthTokens::load().await {
            Some(tokens) => {
                let sub = tokens.subscription_type.as_deref().unwrap_or("unknown");
                format!("Plan: {}", sub)
            }
            None => {
                if ctx.config.resolve_api_key().is_some() {
                    "Plan: API key (Console billing)".to_string()
                } else {
                    "Plan: not authenticated — run /login".to_string()
                }
            }
        };

        CommandResult::Message(format!(
            "API Usage — Current Session\n\
             ────────────────────────────\n\
             {account_info}\n\
             Model:          {model}\n\n\
             Tokens used this session:\n\
               Input:        {input:>10}\n\
               Output:       {output:>10}\n\
               Cache write:  {cache_creation:>10}\n\
               Cache read:   {cache_read:>10}\n\
               Total:        {total:>10}\n\n\
             Estimated cost: ${cost:.4}\n\n\
             Use /cost for session cost details.",
            account_info = account_info,
            model = ctx.config.effective_model(),
            input = input,
            output = output,
            cache_creation = cache_creation,
            cache_read = cache_read,
            total = total,
            cost = cost,
        ))
    }
}

// ---- /plugin -------------------------------------------------------------

async fn loaded_plugin_registry(project_dir: &std::path::Path) -> claurst_plugins::PluginRegistry {
    if let Some(global) = claurst_plugins::global_plugin_registry() {
        if global.matches_project(project_dir) {
            return (*global).clone();
        }
    }
    let registry = claurst_plugins::load_plugins(project_dir, &[]).await;
    publish_plugin_registry(&registry);
    registry
}

fn publish_plugin_registry(registry: &claurst_plugins::PluginRegistry) {
    claurst_plugins::set_global_hooks(registry.build_hook_registry());
    claurst_plugins::set_global_registry(registry.clone());
}

#[async_trait]
impl SlashCommand for PluginCommand {
    fn name(&self) -> &str {
        "plugin"
    }
    fn aliases(&self) -> Vec<&str> {
        vec!["plugins"]
    }
    fn description(&self) -> &str {
        "Manage plugins"
    }
    fn help(&self) -> &str {
        "Usage: /plugin [list|info <name>|enable <name>|disable <name>|install <path>|reload]\n\
         Manage Coven plugins. Project plugins start disabled. Enabling one trusts\n\
         its folder for this project, including future changes; consent is stored\n\
         in user settings. See docs/plugin-trust.md.\n\n\
         Subcommands:\n\
           /plugin              — list all installed plugins\n\
           /plugin list         — list all installed plugins\n\
           /plugin info <name>  — show detailed info about a plugin\n\
           /plugin enable <name>   — enable a plugin (persisted to settings)\n\
           /plugin disable <name>  — disable a plugin (persisted to settings)\n\
           /plugin install <path>  — install a plugin from a local directory\n\
           /plugin reload       — reload plugins from disk"
    }

    async fn execute(&self, args: &str, ctx: &mut CommandContext) -> CommandResult {
        let project_dir = ctx.working_dir.clone();

        let parsed = claurst_plugins::parse_plugin_args(args);
        match parsed {
            claurst_plugins::PluginSubCommand::List => {
                let registry = loaded_plugin_registry(&project_dir).await;
                CommandResult::Message(claurst_plugins::format_plugin_list(&registry))
            }
            claurst_plugins::PluginSubCommand::Enable(ref name) if name.is_empty() => {
                CommandResult::Error(
                    "Usage: /plugin enable <name>\nRun /plugin list to see installed plugins."
                        .to_string(),
                )
            }
            claurst_plugins::PluginSubCommand::Enable(name) => {
                let mut registry = loaded_plugin_registry(&project_dir).await;
                let Some(plugin) = registry.get(&name) else {
                    return CommandResult::Error(format!(
                        "Plugin '{}' not found. Use `/plugin list` to see installed plugins.",
                        name
                    ));
                };
                if let Err(error) = claurst_plugins::save_plugin_enabled(&project_dir, plugin, true)
                {
                    return CommandResult::Error(format!(
                        "Failed to enable plugin '{}': {error:#}",
                        name
                    ));
                }
                registry.enable(&name);
                publish_plugin_registry(&registry);
                if let Err(error) = ctx.config.set_mcp_project(&project_dir).await {
                    return CommandResult::Error(format!("Plugin MCP retirement failed: {error}"));
                }
                if let Err(error) = ctx
                    .config
                    .reconcile_plugin_mcp_servers(registry.all_mcp_servers())
                    .await
                {
                    return CommandResult::Error(format!("Plugin MCP retirement failed: {error}"));
                }
                CommandResult::Message(format!(
                    "Plugin '{}' enabled. Run `/plugin reload` to refresh contributed resources.",
                    name
                ))
            }
            claurst_plugins::PluginSubCommand::Disable(ref name) if name.is_empty() => {
                CommandResult::Error(
                    "Usage: /plugin disable <name>\nRun /plugin list to see installed plugins."
                        .to_string(),
                )
            }
            claurst_plugins::PluginSubCommand::Disable(name) => {
                let mut registry = loaded_plugin_registry(&project_dir).await;
                let Some(plugin) = registry.get(&name) else {
                    return CommandResult::Error(format!(
                        "Plugin '{}' not found. Use `/plugin list` to see installed plugins.",
                        name
                    ));
                };
                if let Err(error) =
                    claurst_plugins::save_plugin_enabled(&project_dir, plugin, false)
                {
                    return CommandResult::Error(format!(
                        "Failed to disable plugin '{}': {error:#}",
                        name
                    ));
                }
                registry.disable(&name);
                publish_plugin_registry(&registry);
                if let Err(error) = ctx.config.set_mcp_project(&project_dir).await {
                    return CommandResult::Error(format!("Plugin MCP retirement failed: {error}"));
                }
                if let Err(error) = ctx
                    .config
                    .reconcile_plugin_mcp_servers(registry.all_mcp_servers())
                    .await
                {
                    return CommandResult::Error(format!("Plugin MCP retirement failed: {error}"));
                }
                CommandResult::Message(format!(
                    "Plugin '{}' disabled. Its commands and hooks are disabled in this session.",
                    name
                ))
            }
            claurst_plugins::PluginSubCommand::Info(ref name) if name.is_empty() => {
                CommandResult::Error(
                    "Usage: /plugin info <name>\nRun /plugin list to see installed plugins."
                        .to_string(),
                )
            }
            claurst_plugins::PluginSubCommand::Info(name) => {
                let registry = loaded_plugin_registry(&project_dir).await;
                CommandResult::Message(claurst_plugins::format_plugin_info(&registry, &name))
            }
            claurst_plugins::PluginSubCommand::Install(ref path) if path.is_empty() => {
                CommandResult::Error(
                    "Usage: /plugin install <path>\nProvide the path to a local plugin directory."
                        .to_string(),
                )
            }
            claurst_plugins::PluginSubCommand::Install(path) => {
                let result = claurst_plugins::install_plugin_from_path(std::path::Path::new(&path));
                match result {
                    Ok(name) => CommandResult::Message(format!(
                        "Plugin '{}' installed successfully. Run `/plugin reload` to activate it.",
                        name
                    )),
                    Err(e) => CommandResult::Error(format!("Install failed: {}", e)),
                }
            }
            claurst_plugins::PluginSubCommand::Reload => {
                let old_registry = loaded_plugin_registry(&project_dir).await;
                let (new_registry, diff) =
                    claurst_plugins::reload_plugins(&old_registry, &project_dir, &[]).await;
                publish_plugin_registry(&new_registry);
                if let Err(error) = ctx.config.set_mcp_project(&project_dir).await {
                    return CommandResult::Error(format!("Plugin MCP retirement failed: {error}"));
                }
                if let Err(error) = ctx
                    .config
                    .reconcile_plugin_mcp_servers(new_registry.all_mcp_servers())
                    .await
                {
                    return CommandResult::Error(format!("Plugin MCP retirement failed: {error}"));
                }
                let summary = claurst_plugins::format_reload_summary(&new_registry, &diff);
                CommandResult::Message(summary)
            }
            claurst_plugins::PluginSubCommand::Help => {
                CommandResult::Message(self.help().to_string())
            }
        }
    }
}

// ---- /reload-plugins -----------------------------------------------------

#[async_trait]
impl SlashCommand for ReloadPluginsCommand {
    fn name(&self) -> &str {
        "reload-plugins"
    }
    fn hidden(&self) -> bool {
        true
    }
    fn description(&self) -> &str {
        "Reload all plugins without restarting"
    }
    fn help(&self) -> &str {
        "Usage: /reload-plugins\n\
         Reloads all plugins and shows what changed."
    }

    async fn execute(&self, _args: &str, ctx: &mut CommandContext) -> CommandResult {
        let project_dir = ctx.working_dir.clone();

        let old_registry = loaded_plugin_registry(&project_dir).await;
        let (new_registry, diff) =
            claurst_plugins::reload_plugins(&old_registry, &project_dir, &[]).await;
        publish_plugin_registry(&new_registry);
        if let Err(error) = ctx.config.set_mcp_project(&project_dir).await {
            return CommandResult::Error(format!("Plugin MCP retirement failed: {error}"));
        }
        if let Err(error) = ctx
            .config
            .reconcile_plugin_mcp_servers(new_registry.all_mcp_servers())
            .await
        {
            return CommandResult::Error(format!("Plugin MCP retirement failed: {error}"));
        }
        let summary = claurst_plugins::format_reload_summary(&new_registry, &diff);

        CommandResult::Message(summary)
    }
}

// ---- Plugin slash command adapter ----------------------------------------

/// Wraps a plugin-defined `PluginCommandDef` so it can be executed like a
/// built-in slash command.  The adapter is created on-the-fly inside
/// `execute_command` when no built-in matches the input.
pub struct PluginSlashCommandAdapter {
    pub def: claurst_plugins::PluginCommandDef,
}

#[async_trait]
impl SlashCommand for PluginSlashCommandAdapter {
    fn name(&self) -> &str {
        &self.def.name
    }

    fn description(&self) -> &str {
        &self.def.description
    }

    async fn execute(&self, args: &str, _ctx: &mut CommandContext) -> CommandResult {
        // Enforce capability grants before the action runs.
        if let Err(reason) = claurst_plugins::check_plugin_capability(&self.def) {
            return CommandResult::Error(reason);
        }

        match &self.def.run_action {
            claurst_plugins::CommandRunAction::StaticResponse(msg) => {
                CommandResult::Message(msg.clone())
            }
            claurst_plugins::CommandRunAction::MarkdownPrompt {
                file_path,
                plugin_root: _,
            } => {
                // Read the markdown file and inject it into the conversation
                match std::fs::read_to_string(file_path) {
                    Ok(content) => {
                        let full_prompt = if args.is_empty() {
                            content
                        } else {
                            format!("{}\n\nArguments: {}", content, args)
                        };
                        CommandResult::UserMessage(full_prompt)
                    }
                    Err(e) => CommandResult::Error(format!(
                        "Could not read plugin command file '{}': {}",
                        file_path, e
                    )),
                }
            }
            claurst_plugins::CommandRunAction::ShellCommand {
                command,
                plugin_root,
            } => {
                let full_cmd = if args.is_empty() {
                    command.clone()
                } else {
                    format!("{} {}", command, args)
                };
                let cmd_result = claurst_core::shell::command(&full_cmd)
                    .env("CLAUDE_PLUGIN_ROOT", plugin_root)
                    .output();
                match cmd_result {
                    Ok(out) => {
                        let stdout = String::from_utf8_lossy(&out.stdout);
                        let stderr = String::from_utf8_lossy(&out.stderr);
                        if out.status.success() {
                            CommandResult::Message(stdout.to_string())
                        } else {
                            CommandResult::Error(format!("Command failed:\n{}", stderr))
                        }
                    }
                    Err(e) => CommandResult::Error(format!("Failed to run command: {}", e)),
                }
            }
        }
    }
}

// ---- /doctor -------------------------------------------------------------

#[async_trait]
impl SlashCommand for DoctorCommand {
    fn name(&self) -> &str {
        "doctor"
    }
    fn hidden(&self) -> bool {
        true
    }
    fn description(&self) -> &str {
        "Check system health and diagnose issues"
    }
    fn help(&self) -> &str {
        "Usage: /doctor\n\
         Runs a comprehensive system diagnostics check:\n\
         - API key validation (live GET /v1/models call)\n\
         - Git availability\n\
         - MCP server connection status\n\
         - Disk space\n\
         - Config file integrity\n\
         - Tool permission summary\n\
         - Session lock state\n\
         - Coven Substrate (daemon health, api version, sessions, familiars)\n\
         - Coven version"
    }

    async fn execute(&self, _args: &str, ctx: &mut CommandContext) -> CommandResult {
        let mut lines: Vec<String> = Vec::new();

        // ── Header ─────────────────────────────────────────────────────────
        lines.push(format!(
            "Coven v{}  |  {}",
            env!("CARGO_PKG_VERSION"),
            std::env::consts::OS,
        ));
        lines.push(String::new());

        // ── API / Auth ──────────────────────────────────────────────────────
        lines.push("Authentication".to_string());
        let anthropic_auth = ctx
            .config
            .resolve_anthropic_auth_async()
            .await
            .unwrap_or((String::new(), false));
        let client_config = claurst_api::client::ClientConfig {
            api_key: anthropic_auth.0,
            api_base: ctx.config.resolve_anthropic_api_base(),
            use_bearer_auth: anthropic_auth.1,
            ..Default::default()
        };
        let provider_registry =
            claurst_api::ProviderRegistry::from_config(&ctx.config, client_config);
        let provider_id = claurst_core::ProviderId::new(ctx.config.selected_provider_id());
        match provider_registry.get(&provider_id) {
            Some(provider) => match provider.health_check().await {
                Ok(claurst_api::provider_types::ProviderStatus::Healthy) => {
                    lines.push(format!("  ✓ {} is healthy", provider.name()));
                }
                Ok(claurst_api::provider_types::ProviderStatus::Degraded { reason }) => {
                    lines.push(format!("  ⚠ {} is degraded: {}", provider.name(), reason));
                }
                Ok(claurst_api::provider_types::ProviderStatus::Unavailable { reason }) => {
                    lines.push(format!(
                        "  ✗ {} is unavailable: {}",
                        provider.name(),
                        reason
                    ));
                }
                Err(err) => {
                    lines.push(format!(
                        "  ✗ {} health check failed: {}",
                        provider.name(),
                        err
                    ));
                }
            },
            None => {
                let hint = claurst_core::config::primary_api_key_env_var_for_provider(
                    ctx.config.selected_provider_id(),
                )
                .map(|env| format!("set {env}"))
                .unwrap_or_else(|| "configure credentials".to_string());
                lines.push(format!(
                    "  ✗ No active provider runtime found — {} or use /connect",
                    hint
                ));
            }
        }
        // Show which model is active
        lines.push(format!(
            "  • Active model: {}",
            ctx.config.effective_model()
        ));
        lines.push(String::new());

        // ── Git ─────────────────────────────────────────────────────────────
        lines.push("Tools".to_string());
        let git_out = tokio::process::Command::new("git")
            .arg("--version")
            .output()
            .await;
        match git_out {
            Ok(o) if o.status.success() => {
                let ver = String::from_utf8_lossy(&o.stdout).trim().to_string();
                lines.push(format!("  ✓ {ver}"));
            }
            _ => lines.push("  ✗ git not found — many features require git".to_string()),
        }

        // Ripgrep
        let rg_out = tokio::process::Command::new("rg")
            .arg("--version")
            .output()
            .await;
        match rg_out {
            Ok(o) if o.status.success() => {
                let first = String::from_utf8_lossy(&o.stdout)
                    .lines()
                    .next()
                    .unwrap_or("")
                    .trim()
                    .to_string();
                lines.push(format!("  ✓ ripgrep: {first}"));
            }
            _ => lines.push(
                "  ⚠ ripgrep (rg) not found — Grep tool will fall back to built-in".to_string(),
            ),
        }
        lines.push(String::new());

        // ── Disk space ──────────────────────────────────────────────────────
        lines.push("Disk Space".to_string());
        #[cfg(windows)]
        {
            // On Windows use PowerShell to get free space for the current drive
            let ps_out = tokio::process::Command::new("powershell")
                .args(["-NoProfile", "-Command",
                    "Get-PSDrive -Name (Split-Path -Qualifier (Get-Location)) | \
                     Select-Object Name,@{N='Used(GB)';E={[math]::Round($_.Used/1GB,1)}},\
                     @{N='Free(GB)';E={[math]::Round($_.Free/1GB,1)}} | Format-Table -HideTableHeaders"])
                .output()
                .await;
            match ps_out {
                Ok(o) if o.status.success() => {
                    let out = String::from_utf8_lossy(&o.stdout).trim().to_string();
                    if out.is_empty() {
                        lines.push("  • Disk info unavailable".to_string());
                    } else {
                        for l in out.lines().take(3) {
                            lines.push(format!("  • {}", l.trim()));
                        }
                    }
                }
                _ => lines.push("  ⚠ Could not query disk space".to_string()),
            }
        }
        #[cfg(not(windows))]
        {
            let df_out = tokio::process::Command::new("df")
                .args(["-h", "."])
                .output()
                .await;
            match df_out {
                Ok(o) if o.status.success() => {
                    let out = String::from_utf8_lossy(&o.stdout);
                    // Print the header + the first data line (current filesystem)
                    for (i, l) in out.lines().enumerate().take(2) {
                        if i == 0 {
                            lines.push(format!("  • {}", l));
                        } else {
                            lines.push(format!("  ✓ {}", l));
                        }
                    }
                }
                _ => lines.push("  ⚠ Could not query disk space (`df -h .` failed)".to_string()),
            }
        }
        lines.push(String::new());

        // ── Config directory ────────────────────────────────────────────────
        lines.push("Configuration".to_string());
        let config_dir = claurst_core::config::Settings::config_dir();
        if config_dir.exists() {
            lines.push(format!("  ✓ Config dir: {}", config_dir.display()));
        } else {
            lines.push(format!("  ✗ Config dir missing: {}", config_dir.display()));
        }

        // Settings validation — try loading ~/.coven-code/settings.json
        let settings_path = config_dir.join("settings.json");
        if settings_path.exists() {
            match std::fs::read_to_string(&settings_path)
                .ok()
                .and_then(|s| serde_json::from_str::<claurst_core::config::Settings>(&s).ok())
            {
                Some(_) => lines.push("  ✓ settings.json valid".to_string()),
                None => {
                    // Try as raw JSON to distinguish missing vs invalid
                    match std::fs::read_to_string(&settings_path)
                        .ok()
                        .and_then(|s| serde_json::from_str::<serde_json::Value>(&s).ok())
                    {
                        Some(_) => lines.push(
                            "  ⚠ settings.json is JSON but has unexpected structure".to_string(),
                        ),
                        None => lines.push(
                            "  ✗ settings.json is invalid JSON — run /config to repair".to_string(),
                        ),
                    }
                }
            }
        } else {
            lines.push("  • settings.json not found (defaults will be used)".to_string());
        }

        // AGENTS.md
        let claude_md = ctx.working_dir.join("AGENTS.md");
        if claude_md.exists() {
            lines.push("  ✓ AGENTS.md present in working directory".to_string());
        } else {
            lines.push(
                "  • No AGENTS.md in working directory (run /init to create one)".to_string(),
            );
        }
        lines.push(String::new());

        // ── MCP servers ─────────────────────────────────────────────────────
        lines.push("MCP Servers".to_string());
        let mcp_count = ctx.config.effective_mcp_servers().count();
        if mcp_count == 0 {
            lines.push("  • No MCP servers configured".to_string());
        } else if let Some(mgr) = ctx.mcp_manager.as_ref() {
            // Report live connection status from the manager
            let statuses = mgr.all_statuses();
            for srv in ctx.config.effective_mcp_servers().take(12) {
                let status_str = match statuses.get(&srv.name) {
                    Some(claurst_mcp::McpServerStatus::Connected { tool_count }) => {
                        format!(
                            "  ✓ {} — connected ({} tool{})",
                            srv.name,
                            tool_count,
                            if *tool_count == 1 { "" } else { "s" }
                        )
                    }
                    Some(claurst_mcp::McpServerStatus::Connecting) => {
                        format!("  ⚠ {} — connecting…", srv.name)
                    }
                    Some(claurst_mcp::McpServerStatus::Disconnected {
                        last_error: Some(e),
                    }) => {
                        format!("  ✗ {} — failed: {}", srv.name, e)
                    }
                    Some(claurst_mcp::McpServerStatus::Disconnected { last_error: None }) => {
                        format!("  ✗ {} — disconnected", srv.name)
                    }
                    Some(claurst_mcp::McpServerStatus::Failed { error, .. }) => {
                        format!("  ✗ {} — failed: {}", srv.name, error)
                    }
                    None => format!("  ⚠ {} — not started", srv.name),
                };
                lines.push(status_str);
            }
            if mcp_count > 12 {
                lines.push(format!("    … and {} more", mcp_count - 12));
            }
        } else {
            // No live manager — just show configured names
            lines.push(format!(
                "  ✓ {mcp_count} MCP server(s) configured (not yet connected):"
            ));
            for srv in ctx.config.effective_mcp_servers().take(8) {
                lines.push(format!("    - {}", srv.name));
            }
            if mcp_count > 8 {
                lines.push(format!("    … and {} more", mcp_count - 8));
            }
        }
        lines.push(String::new());

        // ── Hooks ───────────────────────────────────────────────────────────
        lines.push("Hooks".to_string());
        let hook_count: usize = ctx.config.hooks.values().map(|v| v.len()).sum();
        if hook_count == 0 {
            lines.push("  • No hooks configured".to_string());
        } else {
            lines.push(format!(
                "  ✓ {hook_count} hook(s) configured across {} event(s)",
                ctx.config.hooks.len()
            ));
        }
        lines.push(String::new());

        // ── Tool permissions ─────────────────────────────────────────────────
        lines.push("Tool Permissions".to_string());
        let all_tool_names = claurst_tools::all_tool_names();
        let total_tools = all_tool_names.len();
        let allowed_count = ctx.config.allowed_tools.len();
        let denied_count = ctx.config.disallowed_tools.len();
        // Tools not in allowed or denied lists require user confirmation
        let explicit_tools: std::collections::HashSet<&str> = ctx
            .config
            .allowed_tools
            .iter()
            .chain(ctx.config.disallowed_tools.iter())
            .map(|s| s.as_str())
            .collect();
        let confirm_count = all_tool_names
            .iter()
            .filter(|n| !explicit_tools.contains(**n))
            .count();
        let mode_label = match ctx.config.permission_mode {
            claurst_core::PermissionMode::BypassPermissions => {
                "bypass-permissions (no confirmation required)"
            }
            claurst_core::PermissionMode::AcceptEdits => "accept-edits (file edits auto-approved)",
            claurst_core::PermissionMode::Plan => "plan (read-only, no writes)",
            claurst_core::PermissionMode::Default => "default (confirm destructive actions)",
        };
        lines.push(format!("  • Mode: {mode_label}"));
        lines.push(format!("  • Total built-in tools: {total_tools}"));
        if allowed_count > 0 {
            lines.push(format!(
                "  ✓ Always allowed: {} tool(s) — {}",
                allowed_count,
                ctx.config.allowed_tools.join(", ")
            ));
        }
        if denied_count > 0 {
            lines.push(format!(
                "  ✗ Always denied: {} tool(s) — {}",
                denied_count,
                ctx.config.disallowed_tools.join(", ")
            ));
        }
        if ctx.config.permission_mode == claurst_core::PermissionMode::Default {
            lines.push(format!(
                "  ⚠ Require confirmation: {} tool(s)",
                confirm_count
            ));
        }
        lines.push(String::new());

        // ── Session / lock ──────────────────────────────────────────────────
        lines.push("Session".to_string());
        let lock_path = config_dir.join("claude.lock");
        if lock_path.exists() {
            lines.push("  ⚠ Lock file exists — another instance may be running".to_string());
        } else {
            lines.push("  ✓ No stale lock file".to_string());
        }
        lines.push(format!("  • Session ID: {}", ctx.session_id));
        lines.push(format!("  • Working dir: {}", ctx.working_dir.display()));
        lines.push(String::new());

        // ── Coven Substrate ────────────────────────────────────────────────
        // The Coven daemon is optional — coven-code works standalone. This
        // section reports whether the substrate is reachable and surfaces
        // the api version + structured-error capability so users can tell
        // at a glance whether `/coven` integration is fully wired up.
        lines.push("Coven Substrate".to_string());
        if claurst_core::coven_shared::DaemonClient::new().is_some() {
            CommandResult::DaemonListing(DaemonListing::Doctor { report: lines })
        } else {
            CommandResult::Message(finish_doctor_report(lines, None))
        }
    }
}

fn finish_doctor_report(
    mut lines: Vec<String>,
    client: Option<claurst_core::coven_shared::DaemonClient>,
) -> String {
    match client {
        #[cfg(not(unix))]
        None => {
            lines.push("  • The Coven daemon client is unsupported on this platform.".to_string())
        }
        #[cfg(unix)]
        None => {
            // Name the socket path the client uses, which follows
            // COVEN_HOME. On Unix that is the file `DaemonClient::new`
            // just looked for.
            lines.push(match claurst_core::coven_shared::daemon_socket_path() {
                Some(sock) => format!("  • Daemon not installed (no {})", sock.display()),
                None => "  • Daemon not installed (no socket path: COVEN_HOME is unset or \
                             empty and no home directory was found)"
                    .to_string(),
            });
            lines.push(
                "    Install: npm install -g @opencoven/coven  →  coven daemon start".to_string(),
            );
        }
        Some(client) => {
            if !client.is_online() {
                lines.push("  ✗ Daemon socket present but not responding".to_string());
                lines.push("    Try: coven daemon restart".to_string());
            } else {
                match client.health() {
                    Ok(h) => {
                        let api_ok = h.api_version == COVEN_DAEMON_EXPECTED_API;
                        let marker = if api_ok { "✓" } else { "⚠" };
                        lines.push(format!(
                            "  {} Daemon online ({}, coven {})",
                            marker,
                            if h.api_version.is_empty() {
                                "unknown api"
                            } else {
                                h.api_version.as_str()
                            },
                            if h.coven_version.is_empty() {
                                "?"
                            } else {
                                h.coven_version.as_str()
                            },
                        ));
                        if !api_ok && !h.api_version.is_empty() {
                            lines.push(format!(
                                "    Expected {COVEN_DAEMON_EXPECTED_API}; \
                                     `/coven` features may not work."
                            ));
                        }
                        match client.active_sessions() {
                            Ok(sessions) => {
                                lines.push(format!(
                                    "  • Active daemon sessions: {}",
                                    sessions.iter().filter(|s| s.is_live()).count()
                                ));
                            }
                            Err(e) => {
                                lines.push(format!("  ⚠ Could not list sessions: {e}"));
                            }
                        }
                        match client.familiar_statuses() {
                            Ok(fams) => {
                                lines.push(format!("  • Familiars registered: {}", fams.len()));
                            }
                            Err(_) => {
                                // Familiar listing is best-effort.
                            }
                        }
                    }
                    Err(e) => {
                        lines.push(format!("  ⚠ Health check failed: {e}"));
                    }
                }
            }
        }
    }

    lines.join("\n")
}

// ---- /login --------------------------------------------------------------

#[async_trait]
impl SlashCommand for LoginCommand {
    fn name(&self) -> &str {
        "login"
    }
    fn hidden(&self) -> bool {
        true
    }
    fn description(&self) -> &str {
        "Authenticate with Anthropic or Codex (multi-account)"
    }
    fn help(&self) -> &str {
        "Usage: /account login [anthropic|codex] [--console] [--label <name>]\n\n\
         Sign into a Claude subscription through the installed Claude CLI, or use `codex` for ChatGPT login. `--console` uses the separate Console flow. `--label work` names the saved profile. Use /account list --viable to see its ID and /familiar account <familiar> <provider>/<id> to select it.\n\n\
         Subcommands (absorbing the former /switch and /refresh):\n\
           /login switch [name]  — switch the active account for a provider\n\
           /login refresh        — clear saved provider auth and model caches"
    }

    async fn execute(&self, args: &str, ctx: &mut CommandContext) -> CommandResult {
        // Retain the historical nested forms while canonical account routing
        // owns the former standalone /switch and /refresh commands.
        let trimmed = args.trim();
        let (head, rest) = grouped_commands::split_subcommand(trimmed);
        match head {
            "switch" => return SwitchCommand.execute(rest, ctx).await,
            "refresh" => return RefreshCommand.execute(rest, ctx).await,
            _ => {}
        }
        use claurst_core::accounts::{PROVIDER_ANTHROPIC, PROVIDER_CODEX};
        let mut provider = None;
        let mut login_with_claude_ai = true;
        let mut label = None;
        let mut tokens = args.split_whitespace();
        while let Some(token) = tokens.next() {
            match token {
                "codex" | "--codex" if provider.is_none() => provider = Some(PROVIDER_CODEX),
                "anthropic" if provider.is_none() => provider = Some(PROVIDER_ANTHROPIC),
                "--console" => login_with_claude_ai = false,
                "--label" | "-l" if label.is_none() => {
                    let Some(name) = tokens.next().filter(|name| !name.starts_with('-')) else {
                        return CommandResult::Error("Provide a name after --label.".to_string());
                    };
                    label = Some(name.to_string());
                }
                token if label.is_none() && token.starts_with("--label=") && token.len() > 8 => {
                    label = Some(token[8..].to_string());
                }
                _ => return CommandResult::Error(self.help().to_string()),
            }
        }
        let provider = provider.unwrap_or(PROVIDER_ANTHROPIC);
        if provider == PROVIDER_CODEX && !login_with_claude_ai {
            return CommandResult::Error("--console applies only to Anthropic login.".to_string());
        }

        CommandResult::StartLoginForProvider {
            provider: provider.to_string(),
            login_with_claude_ai,
            label,
        }
    }
}

// ---- /logout -------------------------------------------------------------

#[async_trait]
impl SlashCommand for LogoutCommand {
    fn name(&self) -> &str {
        "logout"
    }
    fn hidden(&self) -> bool {
        true
    }
    fn description(&self) -> &str {
        "Clear credentials for the active account"
    }
    fn help(&self) -> &str {
        "Usage: /logout [--codex] [--all]\n\n\
         By default removes the active Anthropic account. `--codex` targets\n\
         Codex instead. `--all` purges every stored credential for the chosen\n\
         provider and clears any API key in settings."
    }

    async fn execute(&self, args: &str, ctx: &mut CommandContext) -> CommandResult {
        let tokens: Vec<&str> = args.split_whitespace().collect();
        let use_codex = tokens.contains(&"--codex");
        let purge_all = tokens.contains(&"--all");

        if use_codex {
            if purge_all {
                let mut registry = claurst_core::accounts::AccountRegistry::load();
                let ids: Vec<String> = registry
                    .list(claurst_core::accounts::PROVIDER_CODEX)
                    .into_iter()
                    .map(|p| p.id)
                    .collect();
                for id in &ids {
                    let _ = registry.remove(claurst_core::accounts::PROVIDER_CODEX, id);
                }
                return CommandResult::Message(format!(
                    "Removed {} stored Codex account(s).",
                    ids.len()
                ));
            }
            if let Err(e) = claurst_core::oauth_config::clear_codex_tokens() {
                return CommandResult::Error(format!("Failed to clear Codex tokens: {}", e));
            }
            return CommandResult::Message("Logged out of the active Codex account.".to_string());
        }

        // Anthropic logout.
        if purge_all {
            let mut registry = claurst_core::accounts::AccountRegistry::load();
            let ids: Vec<String> = registry
                .list(claurst_core::accounts::PROVIDER_ANTHROPIC)
                .into_iter()
                .map(|p| p.id)
                .collect();
            for id in &ids {
                let _ = registry.remove(claurst_core::accounts::PROVIDER_ANTHROPIC, id);
            }
            let mut settings = claurst_core::config::Settings::load()
                .await
                .unwrap_or_default();
            settings.config.api_key = None;
            let _ = settings.save().await;
            ctx.config.api_key = None;
            return CommandResult::Message(format!(
                "Removed {} stored Anthropic account(s) and cleared API key.",
                ids.len()
            ));
        }

        if let Err(e) = claurst_core::oauth::OAuthTokens::clear().await {
            return CommandResult::Error(format!("Failed to clear OAuth tokens: {}", e));
        }
        let mut settings = claurst_core::config::Settings::load()
            .await
            .unwrap_or_default();
        settings.config.api_key = None;
        if let Err(e) = settings.save().await {
            return CommandResult::Error(format!("Failed to update settings: {}", e));
        }
        ctx.config.api_key = None;
        CommandResult::Message("Logged out of the active Anthropic account.".to_string())
    }
}

// ---- /accounts ------------------------------------------------------------

pub struct AccountsCommand;

#[async_trait]
impl SlashCommand for AccountsCommand {
    fn name(&self) -> &str {
        "accounts"
    }
    fn hidden(&self) -> bool {
        true
    }
    fn description(&self) -> &str {
        "List stored Anthropic and Codex accounts"
    }
    fn help(&self) -> &str {
        "Usage: /accounts [dedupe]\n\n\
         Lists every stored Anthropic and Codex account along with the\n\
         currently active one (marked with `*`). Use /switch to change\n\
         accounts, /login to add a new one, /logout to remove one.\n\n\
         `/accounts dedupe` collapses duplicate Anthropic profiles that\n\
         point at the same underlying account (re-imports of the same\n\
         Claude Code credential), keeping the active/freshest one."
    }

    async fn execute(&self, args: &str, _ctx: &mut CommandContext) -> CommandResult {
        if args.trim() == "dedupe" {
            let mut registry = claurst_core::accounts::AccountRegistry::load();
            return match claurst_core::accounts::dedupe_anthropic_profiles(&mut registry) {
                Ok(summary) if summary.removed.is_empty() => CommandResult::Message(
                    "No duplicate Anthropic profiles found — every stored profile is a distinct account.".to_string(),
                ),
                Ok(summary) => CommandResult::Message(format!(
                    "Removed {} duplicate profile{}: {}\nKept: {}",
                    summary.removed.len(),
                    if summary.removed.len() == 1 { "" } else { "s" },
                    summary.removed.join(", "),
                    summary.kept.join(", ")
                )),
                Err(err) => CommandResult::Error(format!("Dedupe failed: {err}")),
            };
        }
        let viable_only = match args.trim() {
            "" => false,
            "--viable" => true,
            _ => return CommandResult::Error("Usage: /account list [--viable]".to_string()),
        };
        let registry = claurst_core::accounts::AccountRegistry::load();
        let mut out = String::new();
        for (provider, label) in [
            (claurst_core::accounts::PROVIDER_ANTHROPIC, "Anthropic"),
            (claurst_core::accounts::PROVIDER_CODEX, "Codex"),
        ] {
            let profiles = registry.list(provider);
            let active = registry.active(provider);
            if !viable_only {
                if profiles.is_empty() {
                    out.push_str(&format!("{}: (no accounts stored)\n", label));
                    continue;
                }
                out.push_str(&format!("{}:\n", label));
            }
            for p in profiles {
                let marker = if active == Some(&p.id) { "*" } else { " " };
                if viable_only {
                    let account = claurst_core::accounts::FamiliarAccount {
                        provider: provider.to_owned(),
                        id: p.id.clone(),
                    };
                    if account.eligible().await {
                        let label = p.label.as_deref().unwrap_or(&p.id);
                        let transport = if p.claude_cli { "Claude CLI · " } else { "" };
                        let access = match account.last_success() {
                            Some(time) => {
                                format!("last successful familiar request {}", time.to_rfc3339())
                            }
                            None => "locally eligible, provider request unverified".to_owned(),
                        };
                        out.push_str(&format!(
                            "  {marker} {provider}/{} ({label}) — {transport}{access}\n",
                            p.id
                        ));
                    }
                    continue;
                }
                let email = p.email.as_deref().unwrap_or("");
                let tier = p
                    .subscription_tier
                    .as_deref()
                    .map(|t| format!(" [{}]", t))
                    .unwrap_or_default();
                out.push_str(&format!(
                    "  {marker} {provider}/{} ({}){tier}  {email}\n",
                    p.id,
                    p.label.as_deref().unwrap_or(&p.id)
                ));
            }
        }
        if viable_only {
            return CommandResult::Message(if out.is_empty() {
                "No profiles with readable credentials. Run /account login to add one.".to_string()
            } else {
                format!("Familiar account candidates:\n{}", out.trim_end())
            });
        }
        out.push_str("\nSelect with /account switch <provider>/<profile-id>. Add another with /account login --codex --label <name> or /account login --label <name>.");
        let duplicates = claurst_core::accounts::count_duplicate_anthropic_profiles(&registry);
        if duplicates > 0 {
            out.push_str(&format!(
                "\n⚠ {} Anthropic profile{} duplicate{} of another (same underlying account). Run `/accounts dedupe` to clean up.\n",
                duplicates,
                if duplicates == 1 { " is a" } else { "s are" },
                if duplicates == 1 { "" } else { "s" },
            ));
        }
        if out.is_empty() {
            out.push_str("No accounts stored. Use /login to add one.");
        }
        CommandResult::Message(out.trim_end().to_string())
    }
}

// ---- /switch --------------------------------------------------------------

pub struct SwitchCommand;

#[async_trait]
impl SlashCommand for SwitchCommand {
    fn name(&self) -> &str {
        "switch"
    }
    fn hidden(&self) -> bool {
        true
    }
    fn description(&self) -> &str {
        "Switch the active account for a provider"
    }
    fn help(&self) -> &str {
        "Usage: /account switch <provider>/<profile-id> or /account switch <profile-id>\n\n\
         Select a stored account. An unqualified profile ID must be unique across providers.\n\
         Run /account list to see available profile IDs."
    }

    async fn execute(&self, args: &str, ctx: &mut CommandContext) -> CommandResult {
        // /switch with no arguments lists accounts (absorbs the former /accounts).
        if args.trim().is_empty() {
            return AccountsCommand.execute("", ctx).await;
        }
        use claurst_core::accounts::{AccountRegistry, PROVIDER_ANTHROPIC, PROVIDER_CODEX};
        let registry = AccountRegistry::load();
        let tokens: Vec<_> = args.split_whitespace().collect();
        let (provider, id) = match tokens.as_slice() {
            ["--codex", id] | [id, "--codex"] if !id.starts_with('-') => (PROVIDER_CODEX, *id),
            [selection] => match selection.split_once('/') {
                Some((provider @ (PROVIDER_ANTHROPIC | PROVIDER_CODEX), id)) if !id.is_empty() => {
                    (provider, id)
                }
                None if !selection.starts_with('-') => {
                    match (registry.get(PROVIDER_ANTHROPIC, selection), registry.get(PROVIDER_CODEX, selection)) {
                        (Some(_), None) => (PROVIDER_ANTHROPIC, *selection),
                        (None, Some(_)) => (PROVIDER_CODEX, *selection),
                        (Some(_), Some(_)) => return CommandResult::Error(format!("Profile '{selection}' exists under both providers. Use /account switch <provider>/{selection}.")),
                        (None, None) => return CommandResult::Error(format!("Profile '{selection}' was not found. Run /account list.")),
                    }
                }
                _ => return CommandResult::Error(self.help().to_string()),
            },
            _ => return CommandResult::Error(self.help().to_string()),
        };

        if registry.get(provider, id).is_none() {
            return CommandResult::Error(format!(
                "Profile '{provider}/{id}' was not found. Run /account list."
            ));
        }
        if registry
            .get(provider, id)
            .is_some_and(|profile| profile.claude_cli)
        {
            return CommandResult::Error(format!(
                "Select this Claude CLI profile with /familiar account <familiar> anthropic/{id}."
            ));
        }
        CommandResult::SwitchAccount {
            provider: provider.to_string(),
            id: id.to_string(),
        }
    }
}

// ---- /refresh ------------------------------------------------------------

#[async_trait]
impl SlashCommand for RefreshCommand {
    fn name(&self) -> &str {
        "refresh"
    }
    fn hidden(&self) -> bool {
        true
    }
    fn description(&self) -> &str {
        "Clear saved provider auth and model caches"
    }
    fn help(&self) -> &str {
        "Usage: /refresh\n\n\
         Clears saved provider credentials, provider/model selection, and model caches, then rebuilds the live runtime state.\n\
         After refreshing, run /connect to authenticate and choose a provider again."
    }

    async fn execute(&self, args: &str, _ctx: &mut CommandContext) -> CommandResult {
        if !args.trim().is_empty() {
            return CommandResult::Error("Usage: /refresh".to_string());
        }
        CommandResult::RefreshProviderState
    }
}

// ---- /caveman, /rocky, /normal -------------------------------------------

fn parse_speech_level(args: &str) -> String {
    match args.trim().to_lowercase().as_str() {
        "lite" | "light" => "lite".to_string(),
        "ultra" | "heavy" => "ultra".to_string(),
        "" | "full" | "moderate" | "default" => "full".to_string(),
        other => {
            // Unknown level, default to full
            tracing::warn!(level = other, "Unknown speech level, using full");
            "full".to_string()
        }
    }
}

#[async_trait]
impl SlashCommand for IncantCommand {
    fn name(&self) -> &str {
        "incant"
    }
    fn hidden(&self) -> bool {
        true
    }
    fn description(&self) -> &str {
        "Cast a speech incantation — change the model's voice (caveman, rocky) or lift it"
    }
    fn help(&self) -> &str {
        "Usage: /incant <voice> [lite|full|ultra] | /incant off\n\n\
         Incantations change how the model speaks, trading flourish for tokens.\n\
         Voices:\n\
         - caveman: why use many token when few token do trick (~75% reduction)\n\
         - rocky:   Eridian engineer from Project Hail Mary. Save big token. Good good good.\n\
         Intensity:\n\
         - lite:  light touch (~40% reduction)\n\
         - full:  the default (~75% reduction)\n\
         - ultra: maximum compression\n\n\
         /incant off lifts the active incantation and returns to normal speech."
    }
    async fn execute(&self, args: &str, _ctx: &mut CommandContext) -> CommandResult {
        let mut words = args.split_whitespace();
        let voice = words.next().unwrap_or("");
        let rest = words.next().unwrap_or("");
        match voice {
            "" => CommandResult::Error(
                "Usage: /incant <caveman|rocky> [lite|full|ultra] | /incant off".to_string(),
            ),
            "off" | "none" | "normal" => CommandResult::SpeechMode {
                mode: None,
                level: "full".to_string(),
            },
            "caveman" | "rocky" => CommandResult::SpeechMode {
                mode: Some(voice.to_string()),
                level: parse_speech_level(rest),
            },
            other => CommandResult::Error(format!(
                "Unknown incantation '{}'. Known voices: caveman, rocky. Use /incant off to lift.",
                other
            )),
        }
    }
}

// ---- /init ---------------------------------------------------------------

#[async_trait]
impl SlashCommand for InitCommand {
    fn name(&self) -> &str {
        "init"
    }
    fn description(&self) -> &str {
        "Initialize a new project with AGENTS.md"
    }

    async fn execute(&self, _args: &str, ctx: &mut CommandContext) -> CommandResult {
        let path = ctx.working_dir.join("AGENTS.md");
        if path.exists() {
            return CommandResult::Message(format!(
                "AGENTS.md already exists at {}",
                path.display()
            ));
        }

        let default_content = "# Project Instructions\n\n\
            Add project-specific instructions and context here.\n\n\
            ## Guidelines\n\n\
            - Describe your project structure\n\
            - Note any coding conventions\n\
            - List important files and their purposes\n";

        match tokio::fs::write(&path, default_content).await {
            Ok(()) => CommandResult::Message(format!("Created AGENTS.md at {}", path.display())),
            Err(e) => CommandResult::Error(format!("Failed to create AGENTS.md: {}", e)),
        }
    }
}

// ---- /learn --------------------------------------------------------------

#[async_trait]
impl SlashCommand for LearnCommand {
    fn name(&self) -> &str {
        "learn"
    }
    fn aliases(&self) -> Vec<&str> {
        vec!["scribe"]
    }
    fn description(&self) -> &str {
        "Codify a script or workflow we just built into a reusable skill (Hermes)"
    }
    fn help(&self) -> &str {
        "Usage: /learn [name] [path-or-description]\n\n\
         Summons Hermes — the coven's scribe — to watch the work that just\n\
         reached completion and transcribe its procedure into a reusable Skill.\n\
         The model distils the most recent script or workflow into a\n\
         `.coven-code/skills/<name>/SKILL.md` that future sessions can invoke as\n\
         `/<name>` or via the Skill tool, and that you can toggle in /skills.\n\n\
         - /learn                       infer the target from this conversation\n\
         - /learn deploy-staging        suggest the skill name explicitly\n\
         - /learn deploy scripts/deploy.sh   name + the exact script to wrap\n\n\
         Hermes only authors the skill — it does not re-run the wrapped script."
    }

    async fn execute(&self, args: &str, _ctx: &mut CommandContext) -> CommandResult {
        let args = args.trim();

        // The subject framing + step-1 instruction differ depending on whether
        // the user pointed Hermes at a specific target or left it to infer one.
        let (subject_block, locate_step) = if args.is_empty() {
            (
                "No target was named, so infer it: the script or workflow we most \
                 recently implemented together in THIS conversation."
                    .to_string(),
                "Look back over this conversation for the most recent script or \
                 workflow we built. Inspect `git diff`, the files edited earlier in \
                 the session, and anything under `scripts/` to pin down the exact \
                 entrypoint — the command line, file path, and arguments it takes."
                    .to_string(),
            )
        } else {
            (
                format!(
                    "The user pointed Hermes at: `{args}`. Treat this as the skill \
                     name and/or the path or description of the script/workflow to wrap."
                ),
                format!(
                    "Resolve `{args}` to a concrete script or workflow: if it is a \
                     path, read that file; if it is a name or description, find the \
                     matching work we just implemented (check `git diff`, recently \
                     edited files, and `scripts/`). Pin down the exact entrypoint — \
                     command line, file path, and arguments."
                ),
            )
        };

        let prompt = format!(
            "🪶 **/learn — Hermes, scribe of the coven.** Codify what we just built \
             into a reusable skill.\n\n\
             <role>\n\
             Act as Hermes: the messenger who watches a piece of work reach \
             completion and transcribes its procedure into a portable, reusable \
             Skill that future sessions — and the model itself — can invoke on \
             demand. You are not re-doing the work; you are distilling it into a \
             durable artifact.\n\
             </role>\n\n\
             <subject>\n{subject_block}\n</subject>\n\n\
             Follow these steps exactly:\n\n\
             1. **Identify the script/workflow.** {locate_step} Then restate, in one \
             or two sentences, what it does and the concrete way it is invoked.\n\n\
             2. **Name it.** Choose a short kebab-case skill `name`, a single-line \
             `description` (this lives in always-on context — keep it tight), and a \
             `when-to-use` trigger describing the situations that should reach for it.\n\n\
             3. **Author the skill file** at `.coven-code/skills/<name>/SKILL.md` \
             (create the directory if needed) with this exact shape:\n\n\
             ```\n\
             ---\n\
             name: <kebab-name>\n\
             description: <one line>\n\
             when-to-use: <trigger>\n\
             ---\n\n\
             # <Title>\n\n\
             <2-4 sentence overview of what running this skill accomplishes.>\n\n\
             ## Steps\n\
             1. <exact command(s) to run, with the real paths and flags>\n\
             ...\n\n\
             ## Inputs\n\
             <Use the literal token $ARGUMENTS where the skill should accept \
             runtime arguments.>\n\n\
             ## Guardrails\n\
             - <preconditions, what NOT to do, how to verify success>\n\
             ```\n\n\
             Bake the real command, paths, and flags from step 1 into the body — \
             not placeholders. A fresh session with no other context should be able \
             to run the script correctly from this file alone.\n\n\
             4. **Verify discovery.** Confirm the file parses as a skill: \
             frontmatter delimited by `---`, with `name` and `description` present. \
             It is auto-discovered under the project `.coven-code/skills/` root.\n\n\
             5. **Report.** Print the final path and a one-line summary. Tell the \
             user they can invoke it as `/<name>` (it joins the skill set on the next \
             launch), that the model can call it via the Skill tool, and that \
             `/skills` lets them toggle it or inspect its token cost.\n\n\
             Do NOT run the wrapped script now — Hermes only writes the skill. Keep \
             the frontmatter `description` short to respect the always-on context budget."
        );

        CommandResult::UserMessage(prompt)
    }
}

// ---- /review -------------------------------------------------------------

#[derive(Debug, Clone, serde::Deserialize, PartialEq, Eq)]
pub struct StructuredReviewOutput {
    #[serde(default)]
    pub findings: Vec<StructuredReviewFinding>,
}

#[derive(Debug, Clone, serde::Deserialize, PartialEq, Eq)]
pub struct StructuredReviewFinding {
    pub title: String,
    #[serde(default)]
    pub memory_refs: Vec<String>,
    #[serde(default)]
    pub memory_dependent: bool,
}

pub fn parse_structured_review_output(text: &str) -> Option<StructuredReviewOutput> {
    serde_json::from_str::<StructuredReviewOutput>(text).ok()
}

pub fn validate_structured_review_memory_refs(review: &StructuredReviewOutput) -> Vec<String> {
    review
        .findings
        .iter()
        .filter(|finding| finding.memory_dependent && finding.memory_refs.is_empty())
        .map(|finding| {
            format!(
                "finding '{}' is marked memory-dependent but has no memory_refs",
                finding.title
            )
        })
        .collect()
}

/// Extract `mem_...` citation tokens from free-form review text.
pub fn extract_memory_citations(text: &str) -> Vec<String> {
    let mut cited: Vec<String> = Vec::new();
    for token in text.split(|c: char| !(c.is_ascii_alphanumeric() || c == '_')) {
        if token.len() > "mem_".len()
            && token.starts_with("mem_")
            && !cited.iter().any(|existing| existing == token)
        {
            cited.push(token.to_string());
        }
    }
    cited
}

/// Validate the memory citations in a review against the loaded entry ids.
///
/// Returns one warning per citation that does not correspond to a loaded
/// memory entry, plus structured-output warnings for findings marked
/// memory-dependent without any `memory_refs`.
pub fn validate_review_memory_citations(review_text: &str, loaded_ids: &[String]) -> Vec<String> {
    let mut warnings: Vec<String> = extract_memory_citations(review_text)
        .into_iter()
        .filter(|cited| !loaded_ids.iter().any(|id| id == cited))
        .map(|cited| {
            format!(
                "review cites memory entry '{}' that was not among the loaded entries",
                cited
            )
        })
        .collect();
    if let Some(structured) = parse_structured_review_output(review_text) {
        warnings.extend(validate_structured_review_memory_refs(&structured));
    }
    warnings
}

/// Build the memory-citation prompt block for `/review`: lists every loaded
/// memory entry with its stable id and effective trust so the model can cite
/// them via `memory_refs`. Returns `None` when no memory entries are loaded.
fn build_review_memory_citation_block(
    files: &[claurst_core::claudemd::MemoryFileInfo],
    options: &claurst_core::claudemd::MemoryLoadOptions,
) -> Option<String> {
    if files.is_empty() {
        return None;
    }
    let mut block = String::from(
        "Loaded memory entries (when a finding depends on one, cite it with \
         memory_refs: [\"<id>\"] on that bullet):\n",
    );
    for file in files {
        let trust = serde_json::to_value(claurst_core::claudemd::effective_memory_trust(
            file, options,
        ))
        .ok()
        .and_then(|value| value.as_str().map(str::to_string))
        .unwrap_or_else(|| "unknown".to_string());
        block.push_str(&format!(
            "- {} (trust: {}, from {})\n",
            claurst_core::claudemd::memory_id(file),
            trust,
            file.path.display()
        ));
    }
    Some(block)
}

#[async_trait]
impl SlashCommand for ReviewCommand {
    fn name(&self) -> &str {
        "review"
    }
    fn description(&self) -> &str {
        "Review code changes via LLM and optionally post to GitHub PR"
    }
    fn help(&self) -> &str {
        "Usage: /review [base-ref] | /review security [path] | /review ultra [path]\n\n\
         Runs `git diff <base>...HEAD` (or `git diff --cached` when no base is given),\n\
         sends the diff to the LLM for a structured review, then optionally posts the\n\
         review as a comment to the associated GitHub PR.\n\n\
         Variants:\n\
           /review security  — security-focused review (vulnerabilities, secrets, injection)\n\
           /review ultra     — exhaustive multi-dimensional review\n\
           /review comments  — read comments on the active GitHub PR\n\n\
         GitHub posting requires:\n\
           GITHUB_TOKEN  — a personal access token with repo scope\n\
           CLAUDE_PR_NUMBER — the PR number (auto-detected from `git remote` if absent)\n\n\
         Examples:\n\
           /review            # diff of staged changes\n\
           /review main       # diff from main..HEAD\n\
           /review origin/main"
    }

    async fn execute(&self, args: &str, ctx: &mut CommandContext) -> CommandResult {
        let trimmed = args.trim();
        // /review security and /review ultra absorb the former standalone
        // /security-review and /ultrareview commands.
        let (head, rest) = match trimmed.split_once(char::is_whitespace) {
            Some((h, r)) => (h, r.trim()),
            None => (trimmed, ""),
        };
        match head {
            "security" => return SecurityReviewCommand.execute(rest, ctx).await,
            "ultra" | "ultrareview" => return UltrareviewCommand.execute(rest, ctx).await,
            // /review comments owns the retained pull-request implementation.
            "comments" | "pr-comments" => {
                return execute_named_command_from_slash("pr-comments", rest, ctx)
            }
            _ => {}
        }
        let base = trimmed;

        // ------------------------------------------------------------------
        // 1. Collect the diff
        // ------------------------------------------------------------------
        let repo_root = claurst_core::git_utils::get_repo_root(&ctx.working_dir)
            .unwrap_or_else(|| ctx.working_dir.clone());

        let diff = if base.is_empty() {
            // No base given — use staged changes; fall back to unstaged if empty.
            let staged = claurst_core::git_utils::get_staged_diff(&repo_root);
            if staged.is_empty() {
                claurst_core::git_utils::get_unstaged_diff(&repo_root)
            } else {
                staged
            }
        } else {
            // Run `git diff <base>...HEAD`
            let out = std::process::Command::new("git")
                .current_dir(&repo_root)
                .args(["diff", &format!("{}...HEAD", base)])
                .output();
            match out {
                Ok(o) if o.status.success() => {
                    String::from_utf8_lossy(&o.stdout).trim().to_string()
                }
                Ok(o) => {
                    let stderr = String::from_utf8_lossy(&o.stderr);
                    return CommandResult::Error(format!("git diff failed: {}", stderr.trim()));
                }
                Err(e) => return CommandResult::Error(format!("Failed to run git: {}", e)),
            }
        };

        if diff.is_empty() {
            return CommandResult::Message(
                "No diff found. Stage some changes or provide a base ref (e.g. /review main)."
                    .to_string(),
            );
        }

        // ------------------------------------------------------------------
        // 2. Summarise changed files for the TUI header
        // ------------------------------------------------------------------
        let changed_files: Vec<&str> = diff
            .lines()
            .filter(|l| l.starts_with("diff --git "))
            .filter_map(|l| {
                // "diff --git a/foo/bar.rs b/foo/bar.rs"  -> "foo/bar.rs"
                let parts: Vec<&str> = l.split(' ').collect();
                parts.get(3).map(|p| p.trim_start_matches("b/"))
            })
            .collect();

        let file_summary = if changed_files.is_empty() {
            "Changed files: (unknown)".to_string()
        } else {
            format!(
                "Changed files ({}):\n{}",
                changed_files.len(),
                changed_files
                    .iter()
                    .map(|f| format!("  - {}", f))
                    .collect::<Vec<_>>()
                    .join("\n")
            )
        };

        // Truncate diff to a sensible size for the LLM (≈ 100 k chars).
        const MAX_DIFF_CHARS: usize = 100_000;
        let diff_for_llm = if diff.len() > MAX_DIFF_CHARS {
            format!(
                "{}\n\n[... diff truncated at {} chars ...]",
                utf8_byte_prefix(&diff, MAX_DIFF_CHARS),
                MAX_DIFF_CHARS
            )
        } else {
            diff.clone()
        };

        // ------------------------------------------------------------------
        // 3. Call the LLM for a structured PR review
        // ------------------------------------------------------------------
        let model = stripped_model_for_provider(
            ctx.config.selected_provider_id(),
            ctx.config.effective_model(),
        )
        .to_owned();
        let provider = match provider_for_config(&ctx.config, &model).await {
            Some(provider) => provider,
            None => {
                return CommandResult::Error(
                    "Cannot initialise provider client for code review.".to_string(),
                );
            }
        };

        // Enumerate the loaded memory entries so the model can cite them and
        // the output can be validated against what was actually loaded.
        let memory_options = ctx.config.memory_load_options();
        let memory_files =
            claurst_core::claudemd::load_all_memory_files_with_options(&repo_root, &memory_options);
        let loaded_memory_ids: Vec<String> = memory_files
            .iter()
            .map(claurst_core::claudemd::memory_id)
            .collect();
        let memory_citation_block =
            build_review_memory_citation_block(&memory_files, &memory_options)
                .map(|block| format!("{block}\n"))
                .unwrap_or_default();

        let review_prompt = format!(
            "You are a senior software engineer performing a pull-request code review.\n\
             Provide a concise, actionable review of the following diff.\n\n\
             Structure your response as:\n\
             ## Summary\n\
             (1-3 sentences describing what changed)\n\n\
             ## Issues\n\
             (bulleted list: [CRITICAL|MAJOR|MINOR] file:line — description; \
             omit section if none; if the issue depends on a loaded memory entry, \
             include memory_refs: [\"mem_...\"] on that bullet)\n\n\
             ## Suggestions\n\
             (bulleted list of optional improvements; omit section if none)\n\n\
             ## Verdict\n\
             APPROVE / REQUEST_CHANGES / COMMENT — one line with brief rationale\n\n\
             ---\n\
             {}{}\n\n\
             ```diff\n\
             {}\n\
             ```",
            memory_citation_block, file_summary, diff_for_llm
        );

        let request = claurst_api::ProviderRequest {
            model,
            messages: vec![Message::user(review_prompt)],
            system_prompt: Some(claurst_api::SystemPrompt::Text(
                "You are a thorough, constructive code reviewer. \
                 Be concise but precise. Focus on correctness, security, and maintainability."
                    .to_string(),
            )),
            tools: vec![],
            max_tokens: 4096,
            temperature: None,
            top_p: None,
            top_k: None,
            stop_sequences: vec![],
            thinking: None,
            provider_options: serde_json::Value::Object(Default::default()),
            working_dir: Some(ctx.working_dir.clone()),
            cli_session: Default::default(),
            permission_mode: None,
        };

        let review_text = match provider.create_message(request).await {
            Err(e) => {
                return CommandResult::Error(format!("LLM call failed: {}", e));
            }
            Ok(response) => {
                let text = text_from_content_blocks(&response.content);
                if text.trim().is_empty() {
                    return CommandResult::Error("LLM returned an empty review.".to_string());
                }
                text
            }
        };

        // ------------------------------------------------------------------
        // 4. Optionally post to GitHub PR
        // ------------------------------------------------------------------
        let github_token = std::env::var("GITHUB_TOKEN").ok();
        let mut github_post_result: Option<String> = None;

        if let Some(ref token) = github_token {
            // Determine PR number
            let pr_number: Option<u64> = std::env::var("CLAUDE_PR_NUMBER")
                .ok()
                .and_then(|v| v.parse::<u64>().ok())
                .or_else(|| detect_pr_number_from_git(&repo_root));

            if let Some(pr_num) = pr_number {
                // Determine owner/repo from git remote
                if let Some((owner, repo)) = detect_github_owner_repo(&repo_root) {
                    let comment_body = format!(
                        "## Coven Code Review\n\n{}\n\n---\n*Generated by [Coven](https://claude.ai/claude-code)*",
                        review_text
                    );

                    let url = format!(
                        "https://api.github.com/repos/{}/{}/issues/{}/comments",
                        owner, repo, pr_num
                    );

                    let http = reqwest::Client::new();
                    let post_result = http
                        .post(&url)
                        .header("Authorization", format!("Bearer {}", token))
                        .header("User-Agent", "coven-code/1.0")
                        .header("Accept", "application/vnd.github+json")
                        .json(&serde_json::json!({ "body": comment_body }))
                        .send()
                        .await;

                    match post_result {
                        Ok(resp) if resp.status().is_success() => {
                            github_post_result = Some(format!(
                                "\nPosted review comment to PR #{} ({}/{}).",
                                pr_num, owner, repo
                            ));
                        }
                        Ok(resp) => {
                            let status = resp.status().as_u16();
                            let body = resp.text().await.unwrap_or_default();
                            github_post_result =
                                Some(format!("\nGitHub API returned {}: {}", status, body));
                        }
                        Err(e) => {
                            github_post_result = Some(format!("\nFailed to post to GitHub: {}", e));
                        }
                    }
                } else {
                    github_post_result = Some(
                        "\n(Could not detect GitHub owner/repo from git remote — \
                         review not posted.)"
                            .to_string(),
                    );
                }
            } else {
                github_post_result = Some(
                    "\n(GITHUB_TOKEN set but no PR number found. \
                     Set CLAUDE_PR_NUMBER=<n> to post the review.)"
                        .to_string(),
                );
            }
        }

        // ------------------------------------------------------------------
        // 5. Compose and return the final output
        // ------------------------------------------------------------------
        let mut output = format!("## Code Review\n\n{}\n\n{}", file_summary, review_text);

        let citation_warnings = validate_review_memory_citations(&review_text, &loaded_memory_ids);
        if !citation_warnings.is_empty() {
            output.push_str("\n\n### Memory citation warnings\n");
            for warning in &citation_warnings {
                output.push_str(&format!("- {}\n", warning));
            }
        }

        if let Some(ref note) = github_post_result {
            output.push_str(note);
        }

        CommandResult::Message(output)
    }
}

/// Try to detect the PR number from the GitHub API via `gh` CLI, then fall
/// back to parsing the upstream tracking branch name (e.g. `pr/42/head`).
fn detect_pr_number_from_git(repo_root: &std::path::Path) -> Option<u64> {
    // Attempt `gh pr view --json number -q .number`
    let out = std::process::Command::new("gh")
        .current_dir(repo_root)
        .args(["pr", "view", "--json", "number", "-q", ".number"])
        .output()
        .ok()?;

    if out.status.success() {
        let s = String::from_utf8_lossy(&out.stdout);
        return s.trim().parse::<u64>().ok();
    }

    // Fallback: look at the upstream tracking ref for a pattern like
    // `refs/pull/42/head` or branch name `pr/42`.
    let tracking = std::process::Command::new("git")
        .current_dir(repo_root)
        .args(["rev-parse", "--abbrev-ref", "--symbolic-full-name", "@{u}"])
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .unwrap_or_default();

    // Pattern: "origin/pr/42" or "refs/pull/42/head"
    for segment in tracking.split('/') {
        if let Ok(n) = segment.parse::<u64>() {
            return Some(n);
        }
    }

    None
}

/// Parse `origin` remote URL to extract GitHub owner and repo name.
/// Handles both HTTPS (`https://github.com/owner/repo.git`) and
/// SSH (`git@github.com:owner/repo.git`) formats.
fn detect_github_owner_repo(repo_root: &std::path::Path) -> Option<(String, String)> {
    let remote_url = std::process::Command::new("git")
        .current_dir(repo_root)
        .args(["remote", "get-url", "origin"])
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())?;

    parse_github_remote_url(&remote_url)
}

fn parse_github_remote_url(url: &str) -> Option<(String, String)> {
    // HTTPS: https://github.com/owner/repo.git  or  https://github.com/owner/repo
    if let Some(rest) = url
        .strip_prefix("https://github.com/")
        .or_else(|| url.strip_prefix("http://github.com/"))
    {
        let clean = rest.trim_end_matches(".git");
        let mut parts = clean.splitn(2, '/');
        let owner = parts.next()?.to_string();
        let repo = parts.next()?.to_string();
        return Some((owner, repo));
    }

    // SSH: git@github.com:owner/repo.git
    if let Some(rest) = url.strip_prefix("git@github.com:") {
        let clean = rest.trim_end_matches(".git");
        let mut parts = clean.splitn(2, '/');
        let owner = parts.next()?.to_string();
        let repo = parts.next()?.to_string();
        return Some((owner, repo));
    }

    None
}

// ---- /import-config ------------------------------------------------------

#[async_trait]
impl SlashCommand for ImportConfigCommand {
    fn name(&self) -> &str {
        "import-config"
    }
    fn hidden(&self) -> bool {
        true
    }
    fn description(&self) -> &str {
        "Import CLAUDE.md and settings.json from ~/.claude"
    }
    fn help(&self) -> &str {
        "Usage: /import-config\n\
         Import user-level Claude Code configuration from ~/.claude:\n\
           - ~/.claude/CLAUDE.md\n\
           - ~/.claude/settings.json\n\n\
         This command opens an interactive import dialog with preview and confirmation."
    }

    async fn execute(&self, _args: &str, _ctx: &mut CommandContext) -> CommandResult {
        CommandResult::OpenImportConfigOverlay
    }
}

// ---- /hooks --------------------------------------------------------------

#[async_trait]
impl SlashCommand for HooksCommand {
    fn name(&self) -> &str {
        "hooks"
    }
    fn hidden(&self) -> bool {
        true
    }
    fn description(&self) -> &str {
        "Show configured event hooks"
    }
    fn help(&self) -> &str {
        "Usage: /hooks\n\
         Show hooks configured in settings.json under 'hooks'.\n\
         Hooks fire shell commands on events: PreToolUse, PostToolUse, Stop, UserPromptSubmit."
    }

    async fn execute(&self, _args: &str, ctx: &mut CommandContext) -> CommandResult {
        // In TUI mode this command is intercepted by intercept_slash_command("hooks")
        // before execute() is ever called, so this path only runs in non-TUI
        // contexts (e.g., `claude hooks` on the CLI, pipes, or tests).
        //
        // Signal to the CLI driver that it should open the TUI overlay if possible;
        // the CLI will fall back to the text listing when no TUI is active.
        if ctx.config.hooks.is_empty() {
            // If there is nothing to show in the overlay, emit a helpful message
            // so the user knows what to do.
            return CommandResult::Message(
                "No hooks configured.\n\
                 Add hooks to ~/.coven-code/settings.json under the 'hooks' key.\n\
                 Example:\n\
                 \x20 \"hooks\": {\n\
                 \x20   \"PreToolUse\": [{ \"matcher\": \"*\", \"hooks\": [{ \"type\": \"command\", \"command\": \"echo $STDIN\" }] }]\n\
                 \x20 }"
                    .to_string(),
            );
        }

        // Return the overlay-open signal; the CLI driver will call
        // app.hooks_config_menu.open() or fall back to text output if running
        // without a TUI.
        CommandResult::OpenHooksOverlay
    }
}

// ---- /mcp ----------------------------------------------------------------

#[async_trait]
impl SlashCommand for McpCommand {
    fn name(&self) -> &str {
        "mcp"
    }
    fn hidden(&self) -> bool {
        true
    }
    fn description(&self) -> &str {
        "Show MCP server status and manage connections"
    }
    fn help(&self) -> &str {
        "Usage: /mcp [list|status|auth <server>|connect <server>|logs <server>|resources|prompts|get-prompt ...]\n\n\
         Manages Model Context Protocol (MCP) servers.\n\
         MCP servers extend Coven with external tools, resources, and prompt templates.\n\n\
         Subcommands:\n\
           /mcp                        — list configured servers with live status\n\
           /mcp list                   — same as above\n\
           /mcp status                 — detailed connection status for all servers\n\
           /mcp auth <server>          — show OAuth auth instructions for a server\n\
           /mcp connect <server>       — reconnect a disconnected server\n\
           /mcp logs <server>          — show recent errors/logs for a server\n\
           /mcp resources [server]     — list resources from connected servers\n\
           /mcp prompts [server]       — list prompt templates from connected servers\n\
           /mcp get-prompt <server> <prompt> [key=value ...]  — expand a prompt template\n\n\
         To add/remove MCP servers, edit ~/.coven-code/settings.json\n\
         under the 'mcpServers' key.\n\
         Docs: https://docs.anthropic.com/claude-code/mcp"
    }

    async fn execute(&self, args: &str, ctx: &mut CommandContext) -> CommandResult {
        let sub = args.trim();
        let first_word = sub.split_whitespace().next().unwrap_or("");

        // Delegate live-server subcommands (resources/prompts/get-prompt) to the async helper.
        if matches!(first_word, "resources" | "prompts" | "get-prompt") {
            if let Some(result) = McpCommand::handle_live_subcommand(sub, ctx).await {
                return result;
            }
            // Manager not available — fall through to show configured servers
        }

        // /mcp auth <server-name>
        if first_word == "auth" {
            let server_name = sub["auth".len()..].trim();
            if server_name.is_empty() {
                return CommandResult::Error(
                    "Usage: /mcp auth <server-name>\n\
                     Example: /mcp auth my-server"
                        .to_string(),
                );
            }
            return McpCommand::handle_auth(server_name, ctx).await;
        }

        // /mcp tools [server-name]
        if first_word == "tools" {
            let rest = sub["tools".len()..].trim();
            let server_filter = if rest.is_empty() { None } else { Some(rest) };
            return McpCommand::handle_tools(server_filter, ctx);
        }

        // /mcp connect <server-name>
        if first_word == "connect" {
            let server_name = sub["connect".len()..].trim();
            if server_name.is_empty() {
                return CommandResult::Error(
                    "Usage: /mcp connect <server-name>\n\
                     Example: /mcp connect my-server"
                        .to_string(),
                );
            }
            return McpCommand::handle_connect(server_name, ctx).await;
        }

        // /mcp logs <server-name>
        if first_word == "logs" {
            let server_name = sub["logs".len()..].trim();
            if server_name.is_empty() {
                return CommandResult::Error(
                    "Usage: /mcp logs <server-name>\n\
                     Example: /mcp logs my-server"
                        .to_string(),
                );
            }
            return McpCommand::handle_logs(server_name, ctx);
        }

        if ctx.config.effective_mcp_servers().next().is_none() {
            return CommandResult::Message(
                "No MCP servers configured.\n\n\
                 To add a MCP server, edit ~/.coven-code/settings.json:\n\
                 {\n\
                   \"mcpServers\": [\n\
                     {\n\
                       \"name\": \"my-server\",\n\
                       \"command\": \"npx\",\n\
                       \"args\": [\"-y\", \"@modelcontextprotocol/server-filesystem\", \"/tmp\"]\n\
                     }\n\
                   ]\n\
                 }\n\n\
                 Docs: https://docs.anthropic.com/claude-code/mcp"
                    .to_string(),
            );
        }

        // /mcp status — detailed status table
        if sub == "status" {
            let mut output = String::from("MCP Server Status\n─────────────────\n");
            for srv in ctx.config.effective_mcp_servers() {
                let kind = srv.server_type.as_str();
                let endpoint = srv
                    .url
                    .as_deref()
                    .or(srv.command.as_deref())
                    .unwrap_or("(unknown)");

                // Fetch live status from the manager if available.
                let live_status = ctx
                    .mcp_manager
                    .as_ref()
                    .map(|m| m.server_status(&srv.name).display())
                    .unwrap_or_else(|| "unknown (manager not active)".to_string());

                output.push_str(&format!(
                    "  {name:20} [{kind:10}] {status}\n    endpoint: {endpoint}\n",
                    name = srv.name,
                    kind = kind,
                    status = live_status,
                    endpoint = endpoint,
                ));
            }
            if ctx.mcp_manager.is_none() {
                output.push_str(
                    "\nNote: MCP manager is not active in this session.\n\
                     Restart Coven to connect to MCP servers.\n\
                     Use /mcp connect <server> to retry a single server.",
                );
            }
            return CommandResult::Message(output);
        }

        // Default: /mcp or /mcp list — show configured servers with live status inline
        let manager = ctx.mcp_manager.as_ref();
        let mut output = format!(
            "Configured MCP Servers ({})\n──────────────────────────\n",
            ctx.config.effective_mcp_servers().count()
        );
        for srv in ctx.config.effective_mcp_servers() {
            let cmd_display = if let Some(ref url) = srv.url {
                format!("url={}", url)
            } else if let Some(ref cmd) = srv.command {
                let args_str = srv.args.join(" ");
                if args_str.is_empty() {
                    cmd.clone()
                } else {
                    format!("{} {}", cmd, args_str)
                }
            } else {
                "(no command)".to_string()
            };

            let status_str = manager
                .map(|m| m.server_status(&srv.name).display())
                .unwrap_or_else(|| "not running".to_string());

            output.push_str(&format!(
                "  {name}  [{status}]\n    type: {type_}  |  {cmd}\n",
                name = srv.name,
                status = status_str,
                type_ = srv.server_type,
                cmd = cmd_display,
            ));
        }
        output.push_str(
            "\nSubcommands: status | auth <server> | connect <server> | logs <server>\n\
             Also: resources | prompts | get-prompt <server> <prompt> [key=val ...]",
        );
        CommandResult::Message(output)
    }
}

impl McpCommand {
    /// Handle `/mcp auth <server>` — initiate OAuth or show auth instructions.
    ///
    /// For HTTP/SSE servers: runs the browser-based OAuth flow, stores the
    /// resulting token, and requests the runtime to reconnect.
    ///
    /// For stdio servers: shows env-var auth instructions.
    async fn handle_auth(server_name: &str, ctx: &CommandContext) -> CommandResult {
        let srv = match ctx
            .config
            .effective_mcp_servers()
            .find(|s| s.name == server_name)
        {
            Some(s) => s,
            None => {
                let configured: Vec<&str> = ctx
                    .config
                    .effective_mcp_servers()
                    .map(|s| s.name.as_str())
                    .collect();
                return CommandResult::Error(format!(
                    "No MCP server named '{}' is configured.\n\
                     Configured servers: {}",
                    server_name,
                    if configured.is_empty() {
                        "(none)".to_string()
                    } else {
                        configured.join(", ")
                    }
                ));
            }
        };

        if let Some(plugin) = ctx
            .config
            .plugin_mcp_servers
            .iter()
            .find(|plugin| plugin.config.name == server_name)
        {
            if !ctx
                .config
                .mcp_servers
                .iter()
                .any(|user| user.name == server_name)
            {
                if let Err(error) = plugin.check_caller(Some(&ctx.working_dir)) {
                    return CommandResult::Error(error.to_string());
                }
            }
        }

        let is_http = matches!(srv.server_type.as_str(), "http" | "sse");

        if !is_http {
            // stdio — env-var / API-key auth
            let env_keys: Vec<&str> = srv.env.keys().map(|k| k.as_str()).collect();
            let env_note = if env_keys.is_empty() {
                "No environment variables configured.".to_string()
            } else {
                format!("Configured env vars: {}", env_keys.join(", "))
            };
            let token_note = match claurst_mcp::oauth::get_mcp_token(server_name) {
                Some(tok) if !tok.is_expired(60) => " (valid token stored)".to_string(),
                Some(_) => " (stored token is expired)".to_string(),
                None => " (no token stored)".to_string(),
            };
            return CommandResult::Message(format!(
                "MCP Server '{}' (stdio){}\n\
                 {}\n\n\
                 stdio servers authenticate via environment variables (API keys etc.).\n\
                 Add required variables to the 'env' block in ~/.coven-code/settings.json,\n\
                 then restart Coven or run /mcp connect {} to reconnect.",
                server_name, token_note, env_note, server_name
            ));
        }

        if let Some(manager) = &ctx.mcp_manager {
            use claurst_mcp::McpServerStatus;
            if matches!(
                manager.server_status(server_name),
                McpServerStatus::Connecting
            ) {
                return CommandResult::Message(format!(
                    "MCP server '{}' is currently connecting — try again shortly.",
                    server_name
                ));
            }

            if let Some(run_auth) = &ctx.mcp_auth_runner {
                // In the interactive CLI/TUI we start browser auth in the background
                // so the event loop stays responsive while waiting for the callback.
                match manager
                    .begin_auth(Some(&ctx.working_dir), server_name)
                    .await
                {
                    Ok(session) => {
                        let auth_url = session.auth_url.clone();
                        let redirect_uri = session.redirect_uri.clone();
                        run_auth(session);
                        return CommandResult::McpAuthFlow {
                            server_name: server_name.to_string(),
                            auth_url,
                            redirect_uri,
                        };
                    }
                    Err(e) => {
                        let server_url = srv.url.as_deref().unwrap_or("(URL not configured)");
                        return CommandResult::Message(format!(
                            "MCP OAuth — '{}'\n\
                             Could not initiate OAuth flow: {}\n\n\
                             Manual authentication fallback:\n  Open {} in your browser and complete the OAuth flow.\n\
                             Then run /mcp connect {} to reconnect.",
                            server_name, e, server_url, server_name
                        ));
                    }
                }
            }

            match manager
                .authenticate(Some(&ctx.working_dir), server_name)
                .await
            {
                Ok(result) => {
                    return CommandResult::Message(format!(
                        "MCP OAuth — '{}'\n\
                         Browser authentication completed; token saved to:\n  {}\n\n\
                         The runtime will attempt to reload the MCP connection; if it still does not reconnect, run /mcp connect {} manually.",
                        server_name,
                        result.token_path.display(),
                        server_name
                    ));
                }
                Err(e) => {
                    let server_url = srv.url.as_deref().unwrap_or("(URL not configured)");
                    return CommandResult::Message(format!(
                        "MCP OAuth — '{}'\n\
                         Could not complete OAuth flow: {}\n\n\
                         Manual authentication fallback:\n  Open {} in your browser and complete the OAuth flow.\n\
                         Then run /mcp connect {} to reconnect.",
                        server_name, e, server_url, server_name
                    ));
                }
            }
        }

        // No live manager — static instructions.
        let server_url = srv.url.as_deref().unwrap_or("(URL not configured)");
        let token_note = match claurst_mcp::oauth::get_mcp_token(server_name) {
            Some(tok) if !tok.is_expired(60) => " (valid token stored)".to_string(),
            Some(_) => " (stored token is expired)".to_string(),
            None => " (no token stored)".to_string(),
        };
        CommandResult::Message(format!(
            "MCP OAuth Authentication — '{}'{}\n\
             Server URL: {}\n\n\
             To authenticate:\n\
             1. Open the server URL in your browser and complete OAuth\n\
             2. The token is saved to ~/.coven-code/mcp-tokens/{}.json\n\
             3. Restart Coven — the token will be used automatically\n\n\
             Token storage: ~/.coven-code/mcp-tokens/{}.json",
            server_name, token_note, server_url, server_name, server_name
        ))
    }

    /// Handle `/mcp tools [server]` — list available tools.
    fn handle_tools(server_filter: Option<&str>, ctx: &CommandContext) -> CommandResult {
        let manager = match ctx.mcp_manager.as_ref() {
            Some(m) => m,
            None => {
                return CommandResult::Message(
                    "MCP manager is not active. No tool information available.\n\
                 Restart Coven to connect to MCP servers."
                        .to_string(),
                )
            }
        };

        let all_tools = manager.all_tool_definitions();
        let tools: Vec<_> = if let Some(filter) = server_filter {
            all_tools
                .iter()
                .filter(|(srv, _)| srv.as_str() == filter)
                .collect()
        } else {
            all_tools.iter().collect()
        };

        if tools.is_empty() {
            return CommandResult::Message(if let Some(filter) = server_filter {
                format!(
                    "No tools available from server '{}' (not connected or has no tools).",
                    filter
                )
            } else {
                "No tools available from any connected MCP server.".to_string()
            });
        }

        let title = if let Some(filter) = server_filter {
            format!("MCP Tools — '{}' ({})", filter, tools.len())
        } else {
            format!("MCP Tools — all servers ({})", tools.len())
        };
        let mut out = format!("{}\n{}\n", title, "─".repeat(title.len()));
        let mut last_server = "";
        for (server, tool) in &tools {
            if server.as_str() != last_server && server_filter.is_none() {
                out.push_str(&format!("[{}]\n", server));
                last_server = server.as_str();
            }
            // Strip the "servername_" prefix for display
            let bare = tool
                .name
                .strip_prefix(&format!("{}_", server))
                .unwrap_or(&tool.name);
            let preview: String = tool.description.chars().take(80).collect();
            let ellipsis = if tool.description.len() > 80 {
                "…"
            } else {
                ""
            };
            out.push_str(&format!("  {}\n    {}{}\n", bare, preview, ellipsis));
        }
        CommandResult::Message(out)
    }

    /// Handle `/mcp connect <server>` — attempt to reconnect a server.
    async fn handle_connect(server_name: &str, ctx: &CommandContext) -> CommandResult {
        // Validate that the server is configured.
        if !ctx
            .config
            .effective_mcp_servers()
            .any(|s| s.name == server_name)
        {
            let names: Vec<&str> = ctx
                .config
                .effective_mcp_servers()
                .map(|s| s.name.as_str())
                .collect();
            return CommandResult::Error(format!(
                "No MCP server named '{}' is configured.\n\
                 Configured servers: {}",
                server_name,
                if names.is_empty() {
                    "(none)".to_string()
                } else {
                    names.join(", ")
                }
            ));
        }

        match &ctx.mcp_manager {
            None => {
                // No live manager — give useful instructions.
                CommandResult::Message(format!(
                    "The MCP manager is not running in this session.\n\
                     To connect '{}', restart Coven — servers connect automatically\n\
                     on startup using the configuration in ~/.coven-code/settings.json.\n\
                     \n\
                     If the server requires authentication, run /mcp auth {} first.",
                    server_name, server_name
                ))
            }
            Some(manager) => {
                let current = manager.server_status(server_name);
                use claurst_mcp::McpServerStatus;
                match current {
                    McpServerStatus::Connected { tool_count } => CommandResult::Message(format!(
                        "MCP server '{}' is already connected ({} tool{} available).",
                        server_name,
                        tool_count,
                        if tool_count == 1 { "" } else { "s" }
                    )),
                    McpServerStatus::Connecting => CommandResult::Message(format!(
                        "MCP server '{}' is already in the process of connecting.\n\
                             Check back in a moment.",
                        server_name
                    )),
                    McpServerStatus::Disconnected { .. } | McpServerStatus::Failed { .. } => {
                        // The McpManager doesn't expose a reconnect method — it's built at
                        // startup.  Inform the user and suggest a restart.
                        CommandResult::Message(format!(
                            "MCP server '{}' is currently disconnected.\n\
                             Status: {}\n\
                             \n\
                             The runtime MCP manager reconnects servers automatically.\n\
                             If the server stays disconnected:\n\
                             1. Check authentication: /mcp auth {}\n\
                             2. Verify the command/URL in ~/.coven-code/settings.json\n\
                             3. Restart Coven to force a full reconnect",
                            server_name,
                            manager.server_status(server_name).display(),
                            server_name
                        ))
                    }
                }
            }
        }
    }

    /// Handle `/mcp logs <server>` — show recent error/log information.
    fn handle_logs(server_name: &str, ctx: &CommandContext) -> CommandResult {
        // Validate server name.
        if !ctx
            .config
            .effective_mcp_servers()
            .any(|s| s.name == server_name)
        {
            let names: Vec<&str> = ctx
                .config
                .effective_mcp_servers()
                .map(|s| s.name.as_str())
                .collect();
            return CommandResult::Error(format!(
                "No MCP server named '{}' is configured.\n\
                 Configured servers: {}",
                server_name,
                if names.is_empty() {
                    "(none)".to_string()
                } else {
                    names.join(", ")
                }
            ));
        }

        let mut lines = vec![format!(
            "MCP Server Logs — '{}'\n──────────────────────",
            server_name
        )];

        if let Some(manager) = &ctx.mcp_manager {
            use claurst_mcp::McpServerStatus;
            let status = manager.server_status(server_name);
            lines.push(format!("Current status:  {}", status.display()));

            match &status {
                McpServerStatus::Disconnected {
                    last_error: Some(e),
                } => {
                    lines.push(format!("\nLast connection error:\n  {}", e));
                    lines.push(String::new());
                    lines.push("Troubleshooting:".to_string());
                    lines.push(format!(
                        "  /mcp auth {}    — check authentication",
                        server_name
                    ));
                    lines.push(format!(
                        "  /mcp connect {} — attempt reconnect",
                        server_name
                    ));
                }
                McpServerStatus::Failed { error, retry_at } => {
                    lines.push(format!("\nConnection failure:\n  {}", error));
                    let retry_secs = retry_at
                        .saturating_duration_since(std::time::Instant::now())
                        .as_secs();
                    if retry_secs > 0 {
                        lines.push(format!("  Automatic retry in {}s", retry_secs));
                    }
                    let _ = retry_at; // used above
                }
                McpServerStatus::Connected { tool_count } => {
                    lines.push(format!(
                        "\nServer is healthy — {} tool{} available.",
                        tool_count,
                        if *tool_count == 1 { "" } else { "s" }
                    ));
                    // Show catalog info if available.
                    if let Some(catalog) = manager.server_catalog(server_name) {
                        if !catalog.resources.is_empty() {
                            lines.push(format!(
                                "Resources ({}): {}",
                                catalog.resource_count,
                                catalog.resources.join(", ")
                            ));
                        }
                        if !catalog.prompts.is_empty() {
                            lines.push(format!(
                                "Prompts ({}): {}",
                                catalog.prompt_count,
                                catalog.prompts.join(", ")
                            ));
                        }
                    }
                }
                McpServerStatus::Disconnected { last_error: None } => {
                    lines.push("\nServer disconnected cleanly (no error recorded).".to_string());
                    lines.push(format!("Run /mcp connect {} to reconnect.", server_name));
                }
                McpServerStatus::Connecting => {
                    lines.push("\nConnection in progress…".to_string());
                }
            }

            // Show failed server errors from the initial connect_all pass.
            for (name, err) in manager.failed_servers() {
                if name == server_name {
                    lines.push(format!("\nStartup connection error:\n  {}", err));
                    break;
                }
            }
        } else {
            lines.push("MCP manager is not active in this session.".to_string());
            lines.push("Restart Coven to start the MCP runtime.".to_string());
        }

        // Hint about log files.
        lines.push(String::new());
        lines.push(
            "Note: Detailed stdio output from MCP server processes is not\n\
                    captured by the manager. Run the server command directly in a\n\
                    terminal to see its full output."
                .to_string(),
        );

        CommandResult::Message(lines.join("\n"))
    }
}

// Helper: handle async /mcp resources|prompts|get-prompt subcommands via a separate trait impl.
// These need the mcp_manager from CommandContext.
impl McpCommand {
    async fn handle_live_subcommand(sub: &str, ctx: &CommandContext) -> Option<CommandResult> {
        let manager = ctx.mcp_manager.as_ref()?;
        let parts: Vec<&str> = sub.splitn(4, ' ').collect();
        match parts[0] {
            "resources" => {
                let filter = parts.get(1).copied();
                let resources = manager
                    .list_all_resources(Some(&ctx.working_dir), filter)
                    .await;
                if resources.is_empty() {
                    return Some(CommandResult::Message(
                        "No resources available (servers may not support resources/list)."
                            .to_string(),
                    ));
                }
                let mut out = format!("MCP Resources ({})\n──────────────────\n", resources.len());
                for r in &resources {
                    let server = r.get("server").and_then(|v| v.as_str()).unwrap_or("?");
                    let uri = r.get("uri").and_then(|v| v.as_str()).unwrap_or("?");
                    let name = r.get("name").and_then(|v| v.as_str()).unwrap_or(uri);
                    let desc = r.get("description").and_then(|v| v.as_str()).unwrap_or("");
                    if desc.is_empty() {
                        out.push_str(&format!("  [{server}] {name}\n    {uri}\n"));
                    } else {
                        out.push_str(&format!("  [{server}] {name} — {desc}\n    {uri}\n"));
                    }
                }
                Some(CommandResult::Message(out))
            }
            "prompts" => {
                let filter = parts.get(1).copied();
                let prompts = manager
                    .list_all_prompts(Some(&ctx.working_dir), filter)
                    .await;
                if prompts.is_empty() {
                    return Some(CommandResult::Message(
                        "No prompt templates available (servers may not support prompts/list)."
                            .to_string(),
                    ));
                }
                let mut out = format!(
                    "MCP Prompt Templates ({})\n─────────────────────────\n",
                    prompts.len()
                );
                for p in &prompts {
                    let server = p.get("server").and_then(|v| v.as_str()).unwrap_or("?");
                    let name = p.get("name").and_then(|v| v.as_str()).unwrap_or("?");
                    let desc = p.get("description").and_then(|v| v.as_str()).unwrap_or("");
                    let args: Vec<String> = p
                        .get("arguments")
                        .and_then(|a| a.as_array())
                        .map(|arr| {
                            arr.iter()
                                .filter_map(|a| {
                                    a.get("name")
                                        .and_then(|n| n.as_str())
                                        .map(|s| s.to_string())
                                })
                                .collect()
                        })
                        .unwrap_or_default();
                    let args_display = if args.is_empty() {
                        String::new()
                    } else {
                        format!(" ({})", args.join(", "))
                    };
                    if desc.is_empty() {
                        out.push_str(&format!("  [{server}] {name}{args_display}\n"));
                    } else {
                        out.push_str(&format!("  [{server}] {name}{args_display} — {desc}\n"));
                    }
                }
                out.push_str("\nUse: /mcp get-prompt <server> <prompt> [key=value ...]\n");
                Some(CommandResult::Message(out))
            }
            "get-prompt" => {
                // /mcp get-prompt <server> <prompt-name> [key=val key2=val2 ...]
                let server = match parts.get(1) {
                    Some(s) => *s,
                    None => {
                        return Some(CommandResult::Error(
                            "Usage: /mcp get-prompt <server> <prompt> [key=value ...]".to_string(),
                        ))
                    }
                };
                let prompt_name = match parts.get(2) {
                    Some(p) => *p,
                    None => {
                        return Some(CommandResult::Error(
                            "Usage: /mcp get-prompt <server> <prompt> [key=value ...]".to_string(),
                        ))
                    }
                };
                let mut args: std::collections::HashMap<String, String> =
                    std::collections::HashMap::new();
                if let Some(kv_str) = parts.get(3) {
                    for kv in kv_str.split_whitespace() {
                        if let Some((k, v)) = kv.split_once('=') {
                            args.insert(k.to_string(), v.to_string());
                        }
                    }
                }
                let arguments = if args.is_empty() { None } else { Some(args) };
                match manager
                    .get_prompt(Some(&ctx.working_dir), server, prompt_name, arguments)
                    .await
                {
                    Ok(result) => {
                        let mut injected = String::new();
                        for msg in &result.messages {
                            let text = match &msg.content {
                                claurst_mcp::PromptMessageContent::Text { text } => text.clone(),
                                claurst_mcp::PromptMessageContent::Image { .. } => {
                                    "[image]".to_string()
                                }
                                claurst_mcp::PromptMessageContent::Resource { resource } => {
                                    resource.to_string()
                                }
                            };
                            injected.push_str(&format!("[{}]: {}\n", msg.role, text));
                        }
                        Some(CommandResult::UserMessage(injected.trim().to_string()))
                    }
                    Err(e) => Some(CommandResult::Error(format!(
                        "Failed to get prompt '{}' from '{}': {}",
                        prompt_name, server, e
                    ))),
                }
            }
            _ => None,
        }
    }
}

// ---- /permissions --------------------------------------------------------

#[async_trait]
impl SlashCommand for PermissionsCommand {
    fn name(&self) -> &str {
        "permissions"
    }
    fn description(&self) -> &str {
        "View or change tool permission settings"
    }
    fn help(&self) -> &str {
        "Usage: /permissions [set <mode>|allow <tool>|deny <tool>|sandbox|reset]\n\n\
         Modes: default, accept-edits, bypass-permissions, plan\n\n\
         Examples:\n\
           /permissions                    — show current permissions\n\
           /permissions set accept-edits   — auto-accept file edits\n\
           /permissions allow Bash         — allow a specific tool\n\
           /permissions deny Write         — deny a specific tool\n\
           /permissions sandbox [on|off]   — configure sandboxed execution\n\
           /permissions reset              — clear overrides"
    }

    async fn execute(&self, args: &str, ctx: &mut CommandContext) -> CommandResult {
        let args = args.trim();

        if args.is_empty() {
            let allowed_display = if ctx.config.allowed_tools.is_empty() {
                "(all tools allowed)".to_string()
            } else {
                ctx.config.allowed_tools.join(", ")
            };
            let denied_display = if ctx.config.disallowed_tools.is_empty() {
                "(none)".to_string()
            } else {
                ctx.config.disallowed_tools.join(", ")
            };
            return CommandResult::Message(format!(
                "Permission Settings\n\
                 ───────────────────\n\
                 Mode:          {:?}\n\
                 Allowed tools: {}\n\
                 Denied tools:  {}\n\n\
                 Use /permissions set <mode> to change the permission mode.\n\
                 Use /permissions allow|deny <tool> to override individual tools.\n\
                 Use /permissions reset to clear all overrides.",
                ctx.config.permission_mode, allowed_display, denied_display,
            ));
        }

        let (sub, arg) = grouped_commands::split_subcommand(args);

        match sub {
            "sandbox" => SandboxToggleCommand.execute(arg, ctx).await,
            "set" => {
                let mode = match arg.to_lowercase().as_str() {
                    "default" => claurst_core::config::PermissionMode::Default,
                    "accept-edits" | "accept_edits" => {
                        claurst_core::config::PermissionMode::AcceptEdits
                    }
                    "bypass-permissions" | "bypass_permissions" => {
                        claurst_core::config::PermissionMode::BypassPermissions
                    }
                    "plan" => claurst_core::config::PermissionMode::Plan,
                    _ => {
                        return CommandResult::Error(
                            "Mode must be: default, accept-edits, bypass-permissions, or plan"
                                .to_string(),
                        )
                    }
                };
                let mut new_config = ctx.config.clone();
                new_config.permission_mode = mode.clone();
                if let Err(e) = save_settings_mutation(|s| s.config.permission_mode = mode.clone())
                {
                    return CommandResult::Error(format!("Failed to save: {}", e));
                }
                CommandResult::ConfigChangeMessage(
                    new_config,
                    format!("Permission mode set to {:?}.", mode),
                )
            }
            "allow" => {
                if arg.is_empty() {
                    return CommandResult::Error("Usage: /permissions allow <tool>".to_string());
                }
                let tool = arg.to_string();
                let mut new_config = ctx.config.clone();
                if !new_config.allowed_tools.contains(&tool) {
                    new_config.allowed_tools.push(tool.clone());
                }
                new_config.disallowed_tools.retain(|t| t != &tool);
                if let Err(e) = save_settings_mutation(|s| {
                    if !s.config.allowed_tools.contains(&tool) {
                        s.config.allowed_tools.push(tool.clone());
                    }
                    s.config.disallowed_tools.retain(|t| t != &tool);
                }) {
                    return CommandResult::Error(format!("Failed to save: {}", e));
                }
                CommandResult::ConfigChangeMessage(new_config, format!("Allowed tool: {}", tool))
            }
            "deny" => {
                if arg.is_empty() {
                    return CommandResult::Error("Usage: /permissions deny <tool>".to_string());
                }
                let tool = arg.to_string();
                let mut new_config = ctx.config.clone();
                if !new_config.disallowed_tools.contains(&tool) {
                    new_config.disallowed_tools.push(tool.clone());
                }
                new_config.allowed_tools.retain(|t| t != &tool);
                if let Err(e) = save_settings_mutation(|s| {
                    if !s.config.disallowed_tools.contains(&tool) {
                        s.config.disallowed_tools.push(tool.clone());
                    }
                    s.config.allowed_tools.retain(|t| t != &tool);
                }) {
                    return CommandResult::Error(format!("Failed to save: {}", e));
                }
                CommandResult::ConfigChangeMessage(new_config, format!("Denied tool: {}", tool))
            }
            "reset" => {
                let mut new_config = ctx.config.clone();
                new_config.allowed_tools.clear();
                new_config.disallowed_tools.clear();
                new_config.permission_mode = claurst_core::config::PermissionMode::Default;
                if let Err(e) = save_settings_mutation(|s| {
                    s.config.allowed_tools.clear();
                    s.config.disallowed_tools.clear();
                    s.config.permission_mode = claurst_core::config::PermissionMode::Default;
                }) {
                    return CommandResult::Error(format!("Failed to save: {}", e));
                }
                CommandResult::ConfigChangeMessage(
                    new_config,
                    "Permissions reset to defaults.".to_string(),
                )
            }
            other => CommandResult::Error(format!(
                "Unknown subcommand '{}'. Use: /permissions [set|allow|deny|reset]",
                other
            )),
        }
    }
}

// ---- /plan ---------------------------------------------------------------

#[async_trait]
impl SlashCommand for PlanCommand {
    fn name(&self) -> &str {
        "plan"
    }
    fn description(&self) -> &str {
        "Enter plan mode – model outputs a plan for approval before acting"
    }
    fn help(&self) -> &str {
        "Usage: /plan [description]\n\n\
         Switches to plan mode where the model will create a detailed plan before executing.\n\
         The plan must be approved before any file writes or command executions are performed.\n\
         Use /plan exit to leave plan mode."
    }

    async fn execute(&self, args: &str, _ctx: &mut CommandContext) -> CommandResult {
        if args.trim() == "exit" {
            return CommandResult::UserMessage(
                "[Exiting plan mode. Resuming normal execution.]".to_string(),
            );
        }
        let task_desc = if args.is_empty() {
            "the current task".to_string()
        } else {
            args.to_string()
        };
        CommandResult::UserMessage(format!(
            "[Entering plan mode for: {}]\n\
             Please create a detailed step-by-step plan. Do not execute any commands or \
             write any files until the plan has been reviewed and approved.",
            task_desc
        ))
    }
}

// ---- /tasks --------------------------------------------------------------

#[async_trait]
impl SlashCommand for TasksCommand {
    fn name(&self) -> &str {
        "tasks"
    }
    fn aliases(&self) -> Vec<&str> {
        vec!["bashes"]
    }
    fn description(&self) -> &str {
        "List and manage background tasks"
    }

    async fn execute(&self, _args: &str, _ctx: &mut CommandContext) -> CommandResult {
        CommandResult::UserMessage(
            "Please list all current tasks using the TaskList tool and show their status."
                .to_string(),
        )
    }
}

// ---- /session ------------------------------------------------------------

#[async_trait]
impl SlashCommand for SessionCommand {
    fn name(&self) -> &str {
        "session"
    }
    fn aliases(&self) -> Vec<&str> {
        vec!["remote"]
    }
    fn description(&self) -> &str {
        "Show or manage conversation sessions"
    }
    fn help(&self) -> &str {
        "Usage: /session [list|rename <name>|resume [id]|fork [name]|branch ...|tag ...|add-dir <path>]\n\n\
         Without arguments, shows the current session (or the active remote URL).\n\n\
         Subcommands:\n\
           /session list           — list saved sessions\n\
           /session rename <name>  — rename the current session\n\
           /session resume [id]    — resume a saved session\n\
           /session fork [name]    — fork the session into a new branch\n\
           /session branch ...     — create/switch/list conversation branches\n\
           /session tag ...        — toggle searchable session tags\n\
           /session add-dir <path> — add a workspace root to the session\n\n\
         Former /fork, /branch, /tag, and /add-dir roots now point here."
    }

    async fn execute(&self, args: &str, ctx: &mut CommandContext) -> CommandResult {
        let trimmed = args.trim();
        // /session rename [...] absorbs the former standalone /rename command.
        let (head, rest) = grouped_commands::split_subcommand(trimmed);
        if head == "rename" {
            return RenameCommand.execute(rest, ctx).await;
        }
        // Subcommands absorbed from the former /fork, /branch, /tag, and
        // /add-dir commands (issue #73).
        match head {
            "resume" => return ResumeCommand.execute(rest, ctx).await,
            "fork" => return ForkCommand.execute(rest, ctx).await,
            "branch" => return execute_named_command_from_slash("branch", rest, ctx),
            "tag" => return execute_named_command_from_slash("tag", rest, ctx),
            "add-dir" => return execute_named_command_from_slash("add-dir", rest, ctx),
            _ => {}
        }
        match trimmed {
            "list" => {
                let sessions = claurst_core::history::list_sessions().await;
                if sessions.is_empty() {
                    CommandResult::Message("No saved sessions found.".to_string())
                } else {
                    let mut output = String::from("Recent sessions:\n\n");
                    for sess in sessions.iter().take(10) {
                        let updated = sess.updated_at.format("%Y-%m-%d %H:%M").to_string();
                        let id_short = utf8_byte_prefix(&sess.id, 8);
                        output.push_str(&format!(
                            "  {} | {} | {} messages | {}\n",
                            id_short,
                            updated,
                            sess.messages.len(),
                            sess.title.as_deref().unwrap_or("(untitled)")
                        ));
                    }
                    output.push_str("\nUse /resume <id> to resume a session.");
                    CommandResult::Message(output)
                }
            }
            "" => {
                // If a bridge remote URL is active, show it prominently.
                if let Some(ref url) = ctx.remote_session_url {
                    let border = "─".repeat(url.len().min(60) + 4);
                    let display_url = if url.len() > 60 {
                        let mut end = 60;
                        while !url.is_char_boundary(end) {
                            end -= 1;
                        }
                        format!("{}…", &url[..end])
                    } else {
                        url.clone()
                    };
                    CommandResult::Message(format!(
                        "Remote session active\n\
                         ┌{border}┐\n\
                         │  {display_url}  │\n\
                         └{border}┘\n\n\
                         Open the URL above on any device to connect remotely.\n\
                         Session ID: {}",
                        ctx.session_id,
                    ))
                } else {
                    // Show current session info + recent sessions list.
                    let sessions = claurst_core::history::list_sessions().await;
                    let mut output = format!(
                        "Current session\n\
                         ───────────────\n\
                         ID:       {}\n\
                         Title:    {}\n\
                         Messages: {}\n\
                         Model:    {}\n",
                        ctx.session_id,
                        ctx.session_title.as_deref().unwrap_or("(untitled)"),
                        ctx.messages.len(),
                        ctx.config.effective_model()
                    );

                    if !sessions.is_empty() {
                        output.push_str("\nRecent sessions:\n\n");
                        for sess in sessions.iter().take(5) {
                            let updated = sess.updated_at.format("%Y-%m-%d %H:%M").to_string();
                            let id_short = utf8_byte_prefix(&sess.id, 8);
                            let marker = if sess.id == ctx.session_id {
                                " ◀ current"
                            } else {
                                ""
                            };
                            output.push_str(&format!(
                                "  {} | {} | {} messages | {}{}\n",
                                id_short,
                                updated,
                                sess.messages.len(),
                                sess.title.as_deref().unwrap_or("(untitled)"),
                                marker,
                            ));
                        }
                        output.push_str(
                            "\nUse /session list for all sessions, /resume <id> to switch.",
                        );
                    }

                    CommandResult::Message(output)
                }
            }
            _ => CommandResult::Error(format!(
                "Unknown subcommand: {}\n\nUsage: /session [list]",
                args
            )),
        }
    }
}

// ---- /fork ---------------------------------------------------------------

#[async_trait]
impl SlashCommand for ForkCommand {
    fn name(&self) -> &str {
        "fork"
    }
    fn hidden(&self) -> bool {
        true
    }
    fn description(&self) -> &str {
        "Fork the current session into a new branch"
    }
    fn help(&self) -> &str {
        "Usage: /fork [message_index]\n\n\
         Fork the current session at the specified message index (or at the\n\
         current point if no index is given).  Creates a new session containing\n\
         messages up to the fork point.\n\n\
         Examples:\n\
           /fork        \u{2014} fork at the current end of the conversation\n\
           /fork 5      \u{2014} fork after message 5"
    }

    async fn execute(&self, args: &str, ctx: &mut CommandContext) -> CommandResult {
        let fork_index: Option<usize> = args.trim().parse().ok();
        let messages = &ctx.messages;
        let fork_at = fork_index.unwrap_or(messages.len()).min(messages.len());
        let forked_messages: Vec<_> = messages[..fork_at].to_vec();

        let mut new_session = claurst_core::history::ConversationSession::new(
            ctx.config.effective_model().to_string(),
        );
        new_session.messages = forked_messages;
        new_session.parent_session_id = Some(ctx.session_id.clone());
        new_session.fork_point_message_index = Some(fork_at);
        new_session.title = Some(format!(
            "Fork of {}",
            ctx.session_title.as_deref().unwrap_or("session")
        ));
        new_session.working_dir = Some(ctx.working_dir.to_string_lossy().to_string());

        let new_id = new_session.id.clone();
        match claurst_core::history::save_session(&new_session).await {
            Ok(()) => CommandResult::Message(format!(
                "Session forked at message {}. New session: {}\nUse /resume {} to switch to it.",
                fork_at, new_id, new_id
            )),
            Err(e) => CommandResult::Error(format!("Failed to save forked session: {}", e)),
        }
    }
}

// ---- /thinking -----------------------------------------------------------

#[async_trait]
impl SlashCommand for ThinkingCommand {
    fn name(&self) -> &str {
        "thinking"
    }
    fn description(&self) -> &str {
        "Toggle extended thinking mode"
    }
    fn aliases(&self) -> Vec<&str> {
        vec!["think"]
    }

    fn help(&self) -> &str {
        #[cfg(feature = "steer")]
        {
            "Usage: /thinking [back ...|steer <message>]\n\n\
             Shows extended-thinking availability for the active model.\n\
             /thinking back [play] shows extended-thinking traces from previous\n\
             responses (absorbing the former /think-back command).\n\
             /thinking steer <message> queues guidance for a running turn in the TUI."
        }
        #[cfg(not(feature = "steer"))]
        {
            "Usage: /thinking [back ...]\n\n\
             Shows extended-thinking availability for the active model.\n\
             /thinking back [play] shows extended-thinking traces from previous\n\
             responses (absorbing the former /think-back command)."
        }
    }

    async fn execute(&self, args: &str, ctx: &mut CommandContext) -> CommandResult {
        // /thinking back owns the retained thinking-trace implementation.
        let trimmed = args.trim();
        let (subcommand, remaining_args) = grouped_commands::split_subcommand(trimmed);
        if subcommand == "back" {
            return ThinkBackCommand.execute(remaining_args, ctx).await;
        }
        #[cfg(feature = "steer")]
        if subcommand == "steer" {
            return CommandResult::Error(
                "Use /thinking steer <message> while an interactive turn is running.".to_string(),
            );
        }
        // Extended thinking is configured through the model; just inform the user
        let model = ctx.config.effective_model();
        if model.contains("claude-3-5") || model.contains("claude-3.5") {
            CommandResult::Message(
                "Extended thinking is not available for Claude 3.5 models.\n\
                 Use claude-opus-4-6 or claude-sonnet-4-6 for extended thinking."
                    .to_string(),
            )
        } else {
            CommandResult::Message(format!(
                "Extended thinking is available with {}.\n\
                 You can request thinking by asking Coven to 'think step by step' or \
                 'think carefully before answering'.",
                model
            ))
        }
    }
}

// ---- /export -------------------------------------------------------------

/// Format a single `Message` as a Markdown section.
///
/// User messages render as `## User\n<text>`.
/// Assistant messages render as `## Assistant\n<text>` followed by
/// `### Tool: <name>\n**Input:** …\n**Output:** …` for each tool call pair.
fn export_message_to_markdown(
    msg: &claurst_core::types::Message,
    all_messages: &[claurst_core::types::Message],
    msg_idx: usize,
) -> String {
    use claurst_core::types::{ContentBlock, MessageContent, Role, ToolResultContent};

    let role_label = match msg.role {
        Role::User => "User",
        Role::Assistant => "Assistant",
    };

    let mut out = format!("## {}\n", role_label);

    match &msg.content {
        MessageContent::Text(t) => {
            out.push_str(t);
            out.push('\n');
        }
        MessageContent::Blocks(blocks) => {
            // Collect text first
            let mut text_parts: Vec<&str> = Vec::new();
            let mut tool_uses: Vec<(&str, &str, &serde_json::Value)> = Vec::new(); // (id, name, input)

            for block in blocks {
                match block {
                    ContentBlock::Text { text } => {
                        text_parts.push(text.as_str());
                    }
                    ContentBlock::ToolUse { id, name, input } => {
                        tool_uses.push((id.as_str(), name.as_str(), input));
                    }
                    ContentBlock::Thinking { thinking, .. } => {
                        // Include thinking blocks as a collapsible hint
                        out.push_str("\n<details><summary>Thinking</summary>\n\n");
                        out.push_str(thinking);
                        out.push_str("\n</details>\n\n");
                    }
                    _ => {}
                }
            }

            if !text_parts.is_empty() {
                out.push_str(&text_parts.join(""));
                out.push('\n');
            }

            // For each tool use, look for the matching ToolResult in the NEXT user message
            for (tool_id, tool_name, tool_input) in &tool_uses {
                out.push_str(&format!("\n### Tool: {}\n", tool_name));
                let input_str = serde_json::to_string_pretty(tool_input)
                    .unwrap_or_else(|_| tool_input.to_string());
                out.push_str(&format!("**Input:** `{}`\n", input_str.replace('\n', " ")));

                // Search the next user message for a matching ToolResult
                let mut found_output: Option<String> = None;
                'search: for next_msg in all_messages.iter().skip(msg_idx + 1) {
                    if let MessageContent::Blocks(next_blocks) = &next_msg.content {
                        for nb in next_blocks {
                            if let ContentBlock::ToolResult {
                                tool_use_id,
                                content,
                                is_error,
                            } = nb
                            {
                                if tool_use_id.as_str() == *tool_id {
                                    let text = match content {
                                        ToolResultContent::Text(t) => t.clone(),
                                        ToolResultContent::Blocks(bs) => bs
                                            .iter()
                                            .filter_map(|b| {
                                                if let ContentBlock::Text { text } = b {
                                                    Some(text.as_str())
                                                } else {
                                                    None
                                                }
                                            })
                                            .collect::<Vec<_>>()
                                            .join(""),
                                    };
                                    let label = if is_error.unwrap_or(false) {
                                        "Error"
                                    } else {
                                        "Output"
                                    };
                                    found_output = Some(format!(
                                        "**{}:** `{}`\n",
                                        label,
                                        text.lines().next().unwrap_or(&text).trim()
                                    ));
                                    break 'search;
                                }
                            }
                        }
                    }
                }
                out.push_str(
                    found_output
                        .as_deref()
                        .unwrap_or("**Output:** *(pending)*\n"),
                );
            }
        }
    }

    out
}

/// Build the full markdown export string.
fn build_markdown_export(ctx: &CommandContext) -> String {
    let mut out = String::new();
    out.push_str("# Conversation Export\n\n");
    out.push_str(&format!("- **Session ID:** {}\n", ctx.session_id));
    out.push_str(&format!("- **Model:** {}\n", ctx.config.effective_model()));
    out.push_str(&format!(
        "- **Exported:** {}\n",
        chrono::Utc::now().to_rfc3339()
    ));
    if let Some(ref title) = ctx.session_title {
        out.push_str(&format!("- **Title:** {}\n", title));
    }
    out.push_str(&format!("- **Messages:** {}\n", ctx.messages.len()));
    out.push_str("\n---\n\n");

    let messages = ctx.messages.clone();
    for (i, msg) in messages.iter().enumerate() {
        out.push_str(&export_message_to_markdown(msg, &messages, i));
        out.push_str("\n---\n\n");
    }
    out
}

/// Build the full JSON export value.
fn build_json_export(ctx: &CommandContext) -> serde_json::Value {
    serde_json::json!({
        "exported_at": chrono::Utc::now().to_rfc3339(),
        "session_id": ctx.session_id,
        "session_title": ctx.session_title,
        "model": ctx.config.effective_model(),
        "message_count": ctx.messages.len(),
        "messages": ctx.messages.iter().map(|m| {
            serde_json::json!({
                "role": m.role,
                "content": m.content,
                "uuid": m.uuid,
            })
        }).collect::<Vec<_>>(),
    })
}

#[async_trait]
impl SlashCommand for ExportCommand {
    fn name(&self) -> &str {
        "export"
    }
    fn description(&self) -> &str {
        "Export conversation to markdown or JSON"
    }
    fn help(&self) -> &str {
        "Usage: /export [copy [n]|share] [--format markdown|json] [--output <file>]\n\n\
         Export the current conversation.\n\n\
         Subcommands:\n\
           copy [n]            Copy the (n-th most recent) assistant response\n\
                               to the clipboard (absorbs the former /copy)\n\
           share               Upload the session as a secret gist and return\n\
                               a shareable URL (absorbs the former /share)\n\n\
         Flags:\n\
           --format markdown   Render as readable Markdown (default for .md files)\n\
           --format json       Full structured JSON export (default)\n\
           --output <path>     Write to file; if omitted, prints to the terminal\n\n\
         Examples:\n\
           /export\n\
           /export copy\n\
           /export share\n\
           /export --format json --output chat.json\n\
           /export --output conversation.md"
    }

    async fn execute(&self, args: &str, ctx: &mut CommandContext) -> CommandResult {
        // ── Parse flags ────────────────────────────────────────────────────
        let args = args.trim();
        // /export owns the retained copy and share implementations.
        let (head, rest) = match args.split_once(char::is_whitespace) {
            Some((h, r)) => (h, r.trim()),
            None => (args, ""),
        };
        match head {
            "copy" => return CopyCommand.execute(rest, ctx).await,
            "share" => return ShareCommand.execute(rest, ctx).await,
            _ => {}
        }
        let mut format: Option<&str> = None; // "markdown" | "json"
        let mut output_path: Option<String> = None;

        // Simple hand-rolled flag parser (no clap dep in commands crate)
        let tokens: Vec<&str> = args.split_whitespace().collect();
        let mut i = 0;
        while i < tokens.len() {
            match tokens[i] {
                "--format" | "-f" => {
                    if i + 1 < tokens.len() {
                        format = Some(tokens[i + 1]);
                        i += 2;
                    } else {
                        return CommandResult::Error(
                            "--format requires a value: markdown or json".to_string(),
                        );
                    }
                }
                "--output" | "-o" => {
                    if i + 1 < tokens.len() {
                        output_path = Some(tokens[i + 1].to_string());
                        i += 2;
                    } else {
                        return CommandResult::Error("--output requires a file path".to_string());
                    }
                }
                other if !other.starts_with('-') => {
                    // Bare filename as positional arg (legacy compat)
                    if output_path.is_none() {
                        output_path = Some(other.to_string());
                    }
                    i += 1;
                }
                other => {
                    return CommandResult::Error(format!("Unknown flag: {}", other));
                }
            }
        }

        // ── Determine format from output path extension if not explicit ─────
        let resolved_format = match format {
            Some("markdown") | Some("md") => "markdown",
            Some("json") => "json",
            Some(other) => {
                return CommandResult::Error(format!(
                    "Unknown format '{}'. Use 'markdown' or 'json'.",
                    other
                ));
            }
            None => {
                // Infer from output file extension
                if let Some(ref path) = output_path {
                    if path.ends_with(".md") || path.ends_with(".markdown") {
                        "markdown"
                    } else {
                        "json"
                    }
                } else {
                    "json"
                }
            }
        };

        // ── Build content ───────────────────────────────────────────────────
        let content: String = match resolved_format {
            "markdown" => build_markdown_export(ctx),
            _ => {
                let val = build_json_export(ctx);
                match serde_json::to_string_pretty(&val) {
                    Ok(j) => j,
                    Err(e) => return CommandResult::Error(format!("Serialization error: {}", e)),
                }
            }
        };

        // ── Write or return ─────────────────────────────────────────────────
        match output_path {
            Some(ref filename) => {
                // Default extension if the user didn't provide one
                let filename = if !filename.contains('.') {
                    format!(
                        "{}.{}",
                        filename,
                        if resolved_format == "markdown" {
                            "md"
                        } else {
                            "json"
                        }
                    )
                } else {
                    filename.to_string()
                };

                let path = if std::path::Path::new(&filename).is_absolute() {
                    std::path::PathBuf::from(&filename)
                } else {
                    ctx.working_dir.join(&filename)
                };

                match tokio::fs::write(&path, &content).await {
                    Ok(()) => CommandResult::Message(format!(
                        "Conversation exported to {} ({} messages, {} format)",
                        path.display(),
                        ctx.messages.len(),
                        resolved_format,
                    )),
                    Err(e) => {
                        CommandResult::Error(format!("Failed to write {}: {}", path.display(), e))
                    }
                }
            }
            None => {
                // Print to terminal
                CommandResult::Message(content)
            }
        }
    }
}

// ---- /share --------------------------------------------------------------

#[async_trait]
impl SlashCommand for ShareCommand {
    fn name(&self) -> &str {
        "share"
    }
    fn hidden(&self) -> bool {
        true
    }
    fn description(&self) -> &str {
        "Upload the current session as a secret GitHub gist and return a shareable URL"
    }
    fn help(&self) -> &str {
        "Usage: /share\n\n\
         Renders the current session as a single self-contained HTML file,\n\
         uploads it as a secret GitHub gist via the `gh` CLI, and prints a\n\
         viewer URL of the form https://opencoven.github.io/coven-code/session/#<gist-id>.\n\n\
         Requirements:\n  \
           - GitHub CLI (gh) installed and logged in (`gh auth login`).\n\n\
         The viewer base URL can be overridden with COVEN_CODE_SHARE_VIEWER_URL.\n\
         Secret gists are unlisted but readable by anyone who has the link."
    }

    async fn execute(&self, _args: &str, ctx: &mut CommandContext) -> CommandResult {
        use claurst_core::share_export::{share_viewer_url, write_session_html, SessionExportMeta};

        // 1. Check that `gh` is installed and authenticated. Uses tokio::process
        //    so the TUI event loop keeps animating during the (occasionally
        //    slow) network round-trip.
        match tokio::process::Command::new("gh")
            .args(["auth", "status"])
            .output()
            .await
        {
            Err(_) => {
                return CommandResult::Error(
                    "GitHub CLI (gh) is not installed. Install it from https://cli.github.com/"
                        .to_string(),
                );
            }
            Ok(out) if !out.status.success() => {
                return CommandResult::Error(
                    "GitHub CLI is not logged in. Run `gh auth login` first.".to_string(),
                );
            }
            Ok(_) => {}
        }

        // 2. Build metadata + render HTML to a temp file.
        let meta = SessionExportMeta {
            session_id: ctx.session_id.clone(),
            title: ctx.session_title.clone(),
            model: ctx.config.effective_model().to_string(),
            working_dir: ctx.working_dir.display().to_string(),
            exported_at: chrono::Utc::now().to_rfc3339(),
            app_version: env!("CARGO_PKG_VERSION").to_string(),
        };

        let safe_id: String = ctx
            .session_id
            .chars()
            .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
            .collect();
        let stem = if safe_id.is_empty() {
            "session".to_string()
        } else {
            safe_id
        };
        let temp_dir = match tempfile::tempdir() {
            Ok(dir) => dir,
            Err(e) => {
                return CommandResult::Error(format!(
                    "Failed to create temporary directory for session HTML: {e}"
                ));
            }
        };
        let tmp = temp_dir.path().join(format!("claurst-session-{stem}.html"));

        if let Err(e) = write_session_html(&tmp, &ctx.messages, &meta) {
            return CommandResult::Error(format!("Failed to render session HTML: {e}"));
        }

        tracing::info!(target: "share", path = %tmp.display(), "Uploading session HTML as secret gist");

        // 3. Upload as a secret gist (async, so the TUI stays responsive).
        let result = tokio::process::Command::new("gh")
            .args(["gist", "create", "--public=false"])
            .arg(&tmp)
            .output()
            .await;

        // Best-effort cleanup of the owned staging directory.
        drop(temp_dir);

        let output = match result {
            Ok(o) => o,
            Err(e) => return CommandResult::Error(format!("Failed to spawn gh: {e}")),
        };
        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr);
            let msg = stderr.trim();
            return CommandResult::Error(format!(
                "gh gist create failed: {}",
                if msg.is_empty() { "unknown error" } else { msg }
            ));
        }

        // 4. Parse gist URL and derive the viewer URL.
        let stdout = String::from_utf8_lossy(&output.stdout);
        let gist_url = stdout.trim();
        let gist_id = gist_url.rsplit('/').next().unwrap_or("").trim();
        if gist_id.is_empty() {
            return CommandResult::Error(format!(
                "Could not parse gist id from gh output: {gist_url:?}"
            ));
        }
        let viewer = share_viewer_url(gist_id);

        // Auto-open in the system browser unless the user opted out — saves the
        // copy/paste dance after a /share. Skipped when `COVEN_CODE_SHARE_NO_OPEN`
        // is set (e.g. on a headless box) or when `open` can't find a handler.
        let opted_out = std::env::var_os("COVEN_CODE_SHARE_NO_OPEN")
            .map(|v| !v.is_empty() && v != "0")
            .unwrap_or(false);
        let opened = if opted_out {
            false
        } else {
            open::that(&viewer).is_ok()
        };

        let footer = if opened {
            "Opened in your browser. The gist is secret (unlisted); delete it to revoke access."
        } else if opted_out {
            "The gist is secret (unlisted). Anyone with the link can view it; delete the gist to revoke access."
        } else {
            "Could not auto-open the link. Copy the URL above. The gist is secret (unlisted); delete the gist to revoke access."
        };

        CommandResult::Message(format!("Share URL: {viewer}\nGist: {gist_url}\n\n{footer}"))
    }
}

// ---- /skills -------------------------------------------------------------

#[async_trait]
impl SlashCommand for SkillsCommand {
    fn name(&self) -> &str {
        "skills"
    }
    fn aliases(&self) -> Vec<&str> {
        vec!["skill"]
    }
    fn description(&self) -> &str {
        "List available skills in .coven-code/commands/"
    }

    async fn execute(&self, _args: &str, ctx: &mut CommandContext) -> CommandResult {
        let mut found: Vec<String> = Vec::new();
        let dirs = [
            ctx.working_dir.join(".coven-code").join("commands"),
            dirs::home_dir()
                .unwrap_or_default()
                .join(".coven-code")
                .join("commands"),
        ];

        for dir in &dirs {
            if let Ok(entries) = std::fs::read_dir(dir) {
                for entry in entries.flatten() {
                    let p = entry.path();
                    if p.extension().is_some_and(|e| e == "md") {
                        if let Some(stem) = p.file_stem().and_then(|s| s.to_str()) {
                            let name = stem.to_string();
                            if !found.contains(&name) {
                                found.push(name);
                            }
                        }
                    }
                }
            }
        }

        // Include skills contributed by installed plugins.
        if let Some(registry) = claurst_plugins::global_plugin_registry() {
            for skill_dir in registry.all_skill_paths() {
                if let Ok(entries) = std::fs::read_dir(&skill_dir) {
                    for entry in entries.flatten() {
                        let p = entry.path();
                        // Skills can be individual .md files or subdirs with SKILL.md.
                        if p.is_dir() {
                            if p.join("SKILL.md").exists() || p.join("skill.md").exists() {
                                if let Some(name) = p.file_name().and_then(|n| n.to_str()) {
                                    let skill_name = name.to_string();
                                    if !found.contains(&skill_name) {
                                        found.push(skill_name);
                                    }
                                }
                            }
                        } else if p.extension().is_some_and(|e| e == "md") {
                            if let Some(stem) = p.file_stem().and_then(|s| s.to_str()) {
                                let name = stem.to_string();
                                if !found.contains(&name) {
                                    found.push(name);
                                }
                            }
                        }
                    }
                }
            }
        }

        // Include discovered skills from .coven-code/skills/ and configured paths/URLs.
        let discovered = claurst_core::discover_skills(&ctx.working_dir, &ctx.config.skills);

        let mut output = if found.is_empty() && discovered.is_empty() {
            return CommandResult::Message(
                "No skills found.\nCreate .md files in .coven-code/commands/ to define skills.\n\
                 Example: .coven-code/commands/review.md"
                    .to_string(),
            );
        } else if found.is_empty() {
            String::new()
        } else {
            found.sort();
            format!(
                "Available skills ({}):\n{}",
                found.len(),
                found
                    .iter()
                    .map(|s| format!("  /{}", s))
                    .collect::<Vec<_>>()
                    .join("\n")
            )
        };

        if !discovered.is_empty() {
            let mut disc_list: Vec<(&String, &claurst_core::DiscoveredSkill)> =
                discovered.iter().collect();
            disc_list.sort_by_key(|(name, _)| name.as_str());

            if !output.is_empty() {
                output.push('\n');
            }
            output.push_str(&format!("\nDiscovered skills ({}):\n", disc_list.len()));
            for (name, skill) in disc_list {
                output.push_str(&format!(
                    "  /{} — {} ({})\n",
                    name,
                    skill.description,
                    skill.source_path.display()
                ));
            }
        }

        CommandResult::Message(output.trim_end().to_string())
    }
}

// ---- /rewind -------------------------------------------------------------

#[async_trait]
impl SlashCommand for RewindCommand {
    fn name(&self) -> &str {
        "rewind"
    }
    fn description(&self) -> &str {
        "Rewind the conversation or roll back a turn's file changes"
    }
    fn help(&self) -> &str {
        "Usage: /rewind [list|diff [n]|last|<n>|<uuid>]\n\n\
         Without arguments, opens an interactive overlay to pick the message to\n\
         rewind the conversation to (↑↓ to navigate, Enter to select, y/n to confirm).\n\n\
         With arguments, rolls back file changes recorded by the shadow-git\n\
         snapshot system (absorbing the former /undo and /revert):\n\
           /rewind list     — list assistant turns with recorded file changes\n\
           /rewind diff [n] — preview a turn's diff without reverting\n\
           /rewind last     — revert the most recent assistant turn\n\
           /rewind <n>      — revert the n-th most recent assistant turn\n\
           /rewind <uuid>   — revert the turn whose message id starts with <uuid>"
    }

    async fn execute(&self, args: &str, ctx: &mut CommandContext) -> CommandResult {
        let trimmed = args.trim();
        if trimmed.is_empty() {
            if ctx.messages.is_empty() {
                return CommandResult::Message(
                    "Nothing to rewind — conversation is empty.".to_string(),
                );
            }
            return CommandResult::OpenRewindOverlay;
        }
        // File-rollback forms absorbed from /undo and /revert. RevertCommand
        // already handles list / diff / <n> / <uuid>.
        match trimmed {
            "last" | "undo" => RevertCommand.execute("", ctx).await,
            _ => RevertCommand.execute(trimmed, ctx).await,
        }
    }
}

// ---- /stats --------------------------------------------------------------

#[async_trait]
impl SlashCommand for StatsCommand {
    fn name(&self) -> &str {
        "stats"
    }
    fn description(&self) -> &str {
        "Show token usage and cost statistics"
    }
    fn help(&self) -> &str {
        "Usage: /stats\n\n\
         Shows detailed token usage and cost breakdown for the current session,\n\
         including cache creation/read token counts, turn counts, and session duration.\n\
         Use /usage for quota and account info. Use /cost for a quick cost summary."
    }

    async fn execute(&self, _args: &str, ctx: &mut CommandContext) -> CommandResult {
        let input = ctx.cost_tracker.input_tokens();
        let output = ctx.cost_tracker.output_tokens();
        let cache_creation = ctx.cost_tracker.cache_creation_tokens();
        let cache_read = ctx.cost_tracker.cache_read_tokens();
        let total = ctx.cost_tracker.total_tokens();
        let cost = ctx.cost_tracker.total_cost_usd();
        let model = ctx.config.effective_model();

        // Count user/assistant turns separately.
        let user_turns = ctx
            .messages
            .iter()
            .filter(|m| m.role == claurst_core::types::Role::User)
            .count();
        let assistant_turns = ctx
            .messages
            .iter()
            .filter(|m| m.role == claurst_core::types::Role::Assistant)
            .count();

        // Count tool-use invocations.
        let tool_calls: usize = ctx
            .messages
            .iter()
            .map(|m| m.get_tool_use_blocks().len())
            .sum();

        // Cost breakdown note: cache-read tokens are cheaper than input, and
        // cache-creation tokens are slightly more expensive. Provide a note if
        // caching is active.
        let cache_note = if cache_creation > 0 || cache_read > 0 {
            format!(
                "\n  (Cache write: {:>10}    Cache read: {:>10})",
                cache_creation, cache_read
            )
        } else {
            String::new()
        };

        CommandResult::Message(format!(
            "Session Statistics\n\
             ══════════════════\n\
             Model:          {model}\n\
             \n\
             Conversation:\n\
               User turns:     {user_turns:>10}\n\
               Assistant turns:{assistant_turns:>10}\n\
               Tool calls:     {tool_calls:>10}\n\
             \n\
             Token usage:\n\
               Input:          {input:>10}\n\
               Output:         {output:>10}\n\
               Total:          {total:>10}{cache_note}\n\
             \n\
             Estimated cost:   ${cost:.4}\n\
             \n\
             Use /usage for quota info · /cost for quick cost",
            model = model,
            user_turns = user_turns,
            assistant_turns = assistant_turns,
            tool_calls = tool_calls,
            input = input,
            output = output,
            total = total,
            cache_note = cache_note,
            cost = cost,
        ))
    }
}

// ---- /rename -------------------------------------------------------------

#[async_trait]
impl SlashCommand for RenameCommand {
    fn name(&self) -> &str {
        "rename"
    }
    fn description(&self) -> &str {
        "Rename the current session"
    }
    fn help(&self) -> &str {
        "Usage: /rename [new name]\n\n\
         With a name: sets the session title immediately.\n\
         With no argument: auto-generates a kebab-case name from the conversation.\n\n\
         Examples:\n\
           /rename fix-login-bug\n\
           /rename              — auto-generate from conversation history"
    }

    async fn execute(&self, args: &str, ctx: &mut CommandContext) -> CommandResult {
        let name = args.trim();

        if !name.is_empty() {
            // Explicit name provided: rename immediately.
            return CommandResult::RenameSession(name.to_string());
        }

        // No name given — auto-generate from conversation context.
        if ctx.messages.is_empty() {
            return CommandResult::Error(
                "No conversation context yet. Usage: /rename <name>".to_string(),
            );
        }

        // Build a short conversation excerpt (up to ~2000 chars) for the model.
        let excerpt: String = ctx
            .messages
            .iter()
            .take(20)
            .filter_map(|m| {
                let text = m.get_all_text();
                if text.is_empty() {
                    return None;
                }
                let role = match m.role {
                    claurst_core::types::Role::User => "User",
                    claurst_core::types::Role::Assistant => "Assistant",
                };
                Some(format!(
                    "{}: {}",
                    role,
                    text.chars().take(300).collect::<String>()
                ))
            })
            .collect::<Vec<_>>()
            .join("\n");

        if excerpt.is_empty() {
            return CommandResult::Error(
                "No text content in conversation. Usage: /rename <name>".to_string(),
            );
        }

        let rename_model = resolve_fast_model_id(&ctx.config);
        let provider = match provider_for_config(&ctx.config, &rename_model).await {
            Some(provider) => provider,
            None => {
                return CommandResult::Error(
                    "Could not create a provider client for auto-naming.\n\
                     Use /rename <name> to set the name manually."
                        .to_string(),
                );
            }
        };

        let system_prompt = "Generate a short kebab-case name (2-4 words) that captures the \
            main topic of this conversation. Use lowercase words separated by hyphens. \
            Examples: fix-login-bug, add-auth-feature, refactor-api-client. \
            Respond with ONLY the name, nothing else.";

        let request = claurst_api::ProviderRequest {
            model: rename_model,
            messages: vec![Message::user(format!(
                "Conversation to name:\n\n{}",
                utf8_byte_prefix(&excerpt, 2000)
            ))],
            system_prompt: Some(claurst_api::SystemPrompt::Text(system_prompt.to_string())),
            tools: vec![],
            max_tokens: 64,
            temperature: None,
            top_p: None,
            top_k: None,
            stop_sequences: vec![],
            thinking: None,
            provider_options: serde_json::Value::Object(Default::default()),
            working_dir: Some(ctx.working_dir.clone()),
            cli_session: Default::default(),
            permission_mode: None,
        };

        match provider.create_message(request).await {
            Ok(response) => {
                let raw_text = text_from_content_blocks(&response.content)
                    .trim()
                    .to_string();

                let generated = raw_text
                    .to_lowercase()
                    .chars()
                    .filter(|c| c.is_alphanumeric() || *c == '-')
                    .collect::<String>();

                // Trim leading/trailing hyphens and ensure non-empty.
                let cleaned = generated.trim_matches('-').to_string();
                if cleaned.is_empty() {
                    return CommandResult::Error(
                        "Could not generate a valid name from conversation. \
                         Use /rename <name> to set manually."
                            .to_string(),
                    );
                }

                CommandResult::RenameSession(cleaned)
            }
            Err(e) => CommandResult::Error(format!(
                "Auto-name generation failed: {e}\n\
                 Use /rename <name> to set the name manually."
            )),
        }
    }
}

// ---- /effort -------------------------------------------------------------

#[async_trait]
impl SlashCommand for EffortCommand {
    fn name(&self) -> &str {
        "effort"
    }
    fn description(&self) -> &str {
        "Set the model's thinking effort (low | normal | high)"
    }
    fn help(&self) -> &str {
        "Usage: /effort [low|normal|high|fast [on|off]]\n\
         Sets how much computation the model uses for reasoning.\n\
         'high' enables extended thinking with a larger budget.\n\
         /effort fast toggles fast mode (smaller, quicker model),\n\
         absorbing the former /fast command."
    }

    async fn execute(&self, args: &str, ctx: &mut CommandContext) -> CommandResult {
        // /effort fast owns the retained fast-mode implementation.
        let trimmed = args.trim();
        let (subcommand, rest) = grouped_commands::split_subcommand(trimmed);
        if subcommand == "fast" {
            return FastCommand.execute(rest, ctx).await;
        }
        match args.trim() {
            "" => CommandResult::Message(
                "Current effort: normal\nUse /effort [low|normal|high] to change.".to_string(),
            ),
            "low" => {
                // Low effort: smaller max_tokens
                ctx.config.max_tokens = Some(4096);
                CommandResult::ConfigChange(ctx.config.clone())
            }
            "normal" => {
                ctx.config.max_tokens = None; // use default
                CommandResult::ConfigChange(ctx.config.clone())
            }
            "high" => {
                ctx.config.max_tokens = Some(32768);
                CommandResult::ConfigChange(ctx.config.clone())
            }
            other => CommandResult::Error(format!(
                "Unknown effort level '{}'. Use: low | normal | high",
                other
            )),
        }
    }
}

// ---- /commit -------------------------------------------------------------

#[async_trait]
impl SlashCommand for CommitCommand {
    fn name(&self) -> &str {
        "commit"
    }
    fn description(&self) -> &str {
        "Ask Coven to commit staged changes"
    }

    async fn execute(&self, args: &str, _ctx: &mut CommandContext) -> CommandResult {
        let extra = if args.trim().is_empty() {
            String::new()
        } else {
            format!(" with message: {}", args.trim())
        };

        CommandResult::UserMessage(format!(
            "Please commit the currently staged git changes{}. \
             Run `git diff --cached` to see what's staged, \
             write an appropriate commit message following the repository's conventions, \
             and run `git commit`.",
            extra
        ))
    }
}

// ---------------------------------------------------------------------------
// UI settings helpers (stored in ~/.coven-code/ui-settings.json)
// These hold things not present in the core Config struct.
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize, Default)]
struct UiSettings {
    #[serde(default)]
    pub editor_mode: Option<String>, // "vim" or "normal"
    #[serde(default)]
    pub fast_mode: Option<bool>,
    #[serde(default)]
    pub voice_enabled: Option<bool>,
    #[serde(default)]
    pub statusline_show_cost: Option<bool>,
    #[serde(default)]
    pub statusline_show_tokens: Option<bool>,
    #[serde(default)]
    pub statusline_show_model: Option<bool>,
    #[serde(default)]
    pub statusline_show_time: Option<bool>,
    #[serde(default)]
    pub prompt_color: Option<String>,
    #[serde(default)]
    pub sandbox_mode: Option<bool>,
    /// Shell command patterns excluded from sandboxing (glob-style strings).
    /// Mirrors TS `excludedCommands` in settings.local.json.
    #[serde(default)]
    pub sandbox_excluded_commands: Vec<String>,
}

fn ui_settings_path() -> std::path::PathBuf {
    claurst_core::config::Settings::config_dir().join("ui-settings.json")
}

fn load_ui_settings() -> UiSettings {
    read_ui_settings().unwrap_or_default()
}

fn read_ui_settings() -> anyhow::Result<UiSettings> {
    let path = ui_settings_path();
    let content = match std::fs::read_to_string(&path) {
        Ok(content) => content,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            return Ok(UiSettings::default());
        }
        Err(err) => {
            let message = format!("Failed to read UI settings at {}: {err}", path.display());
            return Err(anyhow::Error::new(err).context(message));
        }
    };
    serde_json::from_str(&content).map_err(|err| {
        anyhow::Error::new(err)
            .context(format!("Failed to parse UI settings at {}", path.display()))
    })
}

fn save_ui_settings(settings: &UiSettings) -> anyhow::Result<()> {
    let path = ui_settings_path();
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let json = serde_json::to_string_pretty(settings)?;
    std::fs::write(&path, json)?;
    Ok(())
}

fn mutate_ui_settings<F>(f: F) -> anyhow::Result<UiSettings>
where
    F: FnOnce(&mut UiSettings),
{
    let mut s = read_ui_settings()?;
    f(&mut s);
    save_ui_settings(&s)?;
    Ok(s)
}

// ---- /context ------------------------------------------------------------

#[async_trait]
impl SlashCommand for ContextCommand {
    fn name(&self) -> &str {
        "context"
    }
    fn hidden(&self) -> bool {
        true
    }
    fn description(&self) -> &str {
        "Show context window usage (tokens used / available)"
    }
    fn help(&self) -> &str {
        "Usage: /context\n\n\
         Displays the current context window utilization:\n\
         - Estimated tokens consumed by current conversation\n\
         - Context window limit for the active model\n\
         - Percentage used"
    }

    async fn execute(&self, _args: &str, ctx: &mut CommandContext) -> CommandResult {
        let model = ctx.config.effective_model();

        // Determine context window size from known model names
        let context_window: u64 = 200_000;

        let used_tokens = ctx.cost_tracker.total_tokens();
        let pct = if context_window > 0 {
            (used_tokens as f64 / context_window as f64) * 100.0
        } else {
            0.0
        };

        let bar_width = 40usize;
        let filled = ((pct / 100.0) * bar_width as f64).round() as usize;
        let bar: String = "█".repeat(filled) + &"░".repeat(bar_width.saturating_sub(filled));

        // Estimate approximate message tokens from the message list
        let msg_char_count: usize = ctx.messages.iter().map(|m| m.get_all_text().len()).sum();
        // Rough estimate: ~4 chars per token for message text
        let msg_token_estimate = msg_char_count / 4;

        CommandResult::Message(format!(
            "Context Window Usage\n\
             ────────────────────\n\
             Model:          {model}\n\
             Context window: {window:>10} tokens\n\
             API tokens used:{used:>10} tokens  ({pct:.1}%)\n\
             Est. msg size:  {msg:>10} tokens  (approx)\n\
             Messages:       {msgs:>10}\n\n\
             [{bar}] {pct:.1}%\n\n\
             Use /compact to reduce context usage.",
            model = model,
            window = context_window,
            used = used_tokens,
            pct = pct,
            msg = msg_token_estimate,
            msgs = ctx.messages.len(),
            bar = bar,
        ))
    }
}

// ---- /copy ---------------------------------------------------------------

#[async_trait]
impl SlashCommand for CopyCommand {
    fn name(&self) -> &str {
        "copy"
    }
    fn hidden(&self) -> bool {
        true
    }
    fn description(&self) -> &str {
        "Copy the last assistant response to the clipboard"
    }
    fn help(&self) -> &str {
        "Usage: /copy [n]\n\n\
         Copies the most recent assistant response to the system clipboard.\n\
         Optionally pass a number to copy the Nth most-recent response."
    }

    async fn execute(&self, args: &str, ctx: &mut CommandContext) -> CommandResult {
        let n: usize = args.trim().parse().unwrap_or(1).max(1);

        // Find the Nth most recent assistant message
        let assistant_msgs: Vec<&claurst_core::types::Message> = ctx
            .messages
            .iter()
            .rev()
            .filter(|m| m.role == claurst_core::types::Role::Assistant)
            .take(n)
            .collect();

        let msg = match assistant_msgs.last() {
            Some(m) => m,
            None => {
                return CommandResult::Message(
                    "No assistant messages found in conversation.".to_string(),
                )
            }
        };

        let text = msg.get_all_text();
        if text.is_empty() {
            return CommandResult::Message("Last assistant message is empty.".to_string());
        }

        // Try system clipboard via arboard
        #[cfg(not(target_os = "linux"))]
        {
            match arboard::Clipboard::new().and_then(|mut cb| cb.set_text(text.clone())) {
                Ok(()) => {
                    let preview: String = text.chars().take(80).collect();
                    let ellipsis = if text.len() > 80 { "…" } else { "" };
                    return CommandResult::Message(format!(
                        "Copied {} chars to clipboard.\nPreview: {}{}",
                        text.len(),
                        preview,
                        ellipsis
                    ));
                }
                Err(e) => {
                    tracing::warn!("Clipboard write failed: {}", e);
                    // Fall through to file fallback
                }
            }
        }

        // Fallback: write to a temp file and inform the user
        let tmp_path = std::env::temp_dir().join("claude_copy.md");
        match std::fs::write(&tmp_path, &text) {
            Ok(()) => {
                let preview: String = text.chars().take(80).collect();
                let ellipsis = if text.len() > 80 { "…" } else { "" };
                CommandResult::Message(format!(
                    "Clipboard not available; saved {} chars to {}\nPreview: {}{}",
                    text.len(),
                    tmp_path.display(),
                    preview,
                    ellipsis
                ))
            }
            Err(e) => CommandResult::Error(format!("Failed to copy: {}", e)),
        }
    }
}

// ---- /chrome -------------------------------------------------------------
//
// Real CDP-over-WebSocket implementation.
//
// Chrome must be launched with:
//   chrome --remote-debugging-port=9222 --no-first-run
//
// The connection is stored in a process-wide lazy mutex so subsequent
// subcommand calls reuse the same WebSocket session.

mod chrome_cdp {
    use base64::Engine as _;
    use futures::{SinkExt, StreamExt};
    use once_cell::sync::Lazy;
    use parking_lot::Mutex;
    use serde_json::{json, Value};
    use std::sync::atomic::{AtomicU64, Ordering};
    use tokio::net::TcpStream;
    use tokio_tungstenite::{
        connect_async, tungstenite::Message as WsMessage, MaybeTlsStream, WebSocketStream,
    };

    // -----------------------------------------------------------------------
    // Global session state
    // -----------------------------------------------------------------------

    #[allow(dead_code)]
    pub struct ChromeSession {
        pub ws: WebSocketStream<MaybeTlsStream<TcpStream>>,
        pub port: u16,
        pub tab_url: String,
    }

    static SESSION: Lazy<Mutex<Option<ChromeSession>>> = Lazy::new(|| Mutex::new(None));
    static MSG_ID: AtomicU64 = AtomicU64::new(1);

    fn next_id() -> u64 {
        MSG_ID.fetch_add(1, Ordering::Relaxed)
    }

    // -----------------------------------------------------------------------
    // Low-level CDP helpers
    // -----------------------------------------------------------------------

    /// Send a CDP method call and wait for the matching response.
    /// Returns the full response object (including `result` / `error`).
    async fn cdp_call(
        ws: &mut WebSocketStream<MaybeTlsStream<TcpStream>>,
        method: &str,
        params: Value,
    ) -> anyhow::Result<Value> {
        let id = next_id();
        let request = json!({ "id": id, "method": method, "params": params });
        ws.send(WsMessage::Text(request.to_string())).await?;

        // Drain messages until we get the one with our id (ignore events).
        loop {
            let raw = ws
                .next()
                .await
                .ok_or_else(|| anyhow::anyhow!("WebSocket closed unexpectedly"))??;
            let text: String = match raw {
                WsMessage::Text(t) => t.to_string(),
                WsMessage::Ping(_) | WsMessage::Pong(_) => continue,
                WsMessage::Close(_) => {
                    return Err(anyhow::anyhow!("WebSocket closed by Chrome"));
                }
                _ => continue,
            };
            let val: Value = serde_json::from_str(&text)?;
            if val["id"] == id {
                if let Some(err) = val.get("error") {
                    return Err(anyhow::anyhow!("CDP error: {}", err));
                }
                return Ok(val);
            }
            // It's an event or different response — keep waiting.
        }
    }

    // -----------------------------------------------------------------------
    // Session take/restore helpers
    //
    // We avoid holding a MutexGuard across await points by taking ownership
    // of the session, performing all async operations with it, then putting
    // it back into the global.
    // -----------------------------------------------------------------------

    fn take_session() -> anyhow::Result<ChromeSession> {
        SESSION.lock().take().ok_or_else(|| {
            anyhow::anyhow!("No active Chrome session. Run `/chrome connect` first.")
        })
    }

    fn store_session(s: ChromeSession) {
        *SESSION.lock() = Some(s);
    }

    // -----------------------------------------------------------------------
    // Public helpers called from the SlashCommand impl
    // -----------------------------------------------------------------------

    /// Look up an executable on PATH.
    fn which_in_path(name: &str) -> Option<std::path::PathBuf> {
        let path = std::env::var_os("PATH")?;
        std::env::split_paths(&path)
            .map(|dir| dir.join(name))
            .find(|p| p.is_file())
    }

    /// Locate a Chrome/Chromium-family binary on this machine.
    fn find_chrome_binary() -> Option<std::path::PathBuf> {
        let candidates: &[&str] = if cfg!(target_os = "macos") {
            &[
                "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome",
                "/Applications/Chromium.app/Contents/MacOS/Chromium",
                "/Applications/Brave Browser.app/Contents/MacOS/Brave Browser",
                "/Applications/Microsoft Edge.app/Contents/MacOS/Microsoft Edge",
            ]
        } else if cfg!(target_os = "windows") {
            &[
                r"C:\Program Files\Google\Chrome\Application\chrome.exe",
                r"C:\Program Files (x86)\Google\Chrome\Application\chrome.exe",
                r"C:\Program Files\Microsoft\Edge\Application\msedge.exe",
            ]
        } else {
            &[
                "/usr/bin/google-chrome",
                "/usr/bin/google-chrome-stable",
                "/usr/bin/chromium",
                "/usr/bin/chromium-browser",
                "/snap/bin/chromium",
            ]
        };
        candidates
            .iter()
            .map(std::path::PathBuf::from)
            .find(|p| p.is_file())
            .or_else(|| {
                [
                    "google-chrome",
                    "google-chrome-stable",
                    "chromium",
                    "chromium-browser",
                    "chrome",
                ]
                .iter()
                .find_map(|name| which_in_path(name))
            })
    }

    /// Launch Chrome with remote debugging enabled on `port`.
    ///
    /// Uses a dedicated profile dir: Chrome silently ignores
    /// --remote-debugging-port when it would join an already-running instance,
    /// so a separate --user-data-dir is required to guarantee a fresh process
    /// that actually opens the port.
    fn launch_chrome(port: u16) -> anyhow::Result<std::path::PathBuf> {
        let bin = find_chrome_binary()
            .ok_or_else(|| anyhow::anyhow!("no Chrome/Chromium binary found on this machine"))?;
        let profile_dir = std::env::temp_dir().join(format!("coven-chrome-cdp-{}", port));
        std::fs::create_dir_all(&profile_dir)?;
        std::process::Command::new(&bin)
            .arg(format!("--remote-debugging-port={}", port))
            .arg(format!("--user-data-dir={}", profile_dir.display()))
            .arg("--no-first-run")
            .arg("--no-default-browser-check")
            .arg("about:blank")
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .map_err(|e| anyhow::anyhow!("failed to launch {}: {}", bin.display(), e))?;
        Ok(bin)
    }

    /// Fetch the DevTools target list from a debugging endpoint.
    async fn fetch_tabs(client: &reqwest::Client, port: u16) -> anyhow::Result<Value> {
        let http_url = format!("http://localhost:{}/json/list", port);
        Ok(client.get(&http_url).send().await?.json().await?)
    }

    /// Connect to Chrome at the given port, auto-launching it if nothing is
    /// listening there. Picks the first available target (tab/page).
    pub async fn connect(port: u16) -> anyhow::Result<String> {
        let client = reqwest::Client::builder()
            .timeout(std::time::Duration::from_secs(3))
            .build()?;

        let mut launched: Option<std::path::PathBuf> = None;
        let tabs: Value = match fetch_tabs(&client, port).await {
            Ok(t) => t,
            Err(first_err) => {
                // Nothing listening — launch Chrome ourselves, then poll until
                // the DevTools endpoint comes up (or ~15s elapse).
                let bin = launch_chrome(port).map_err(|launch_err| {
                    anyhow::anyhow!("{first_err}; auto-launch failed: {launch_err}")
                })?;
                launched = Some(bin);
                let mut tabs = None;
                for _ in 0..60 {
                    tokio::time::sleep(std::time::Duration::from_millis(250)).await;
                    if let Ok(t) = fetch_tabs(&client, port).await {
                        tabs = Some(t);
                        break;
                    }
                }
                tabs.ok_or_else(|| {
                    anyhow::anyhow!(
                        "launched Chrome but the DevTools endpoint on port {} never came up",
                        port
                    )
                })?
            }
        };

        let ws_url = tabs
            .as_array()
            .and_then(|arr| {
                arr.iter()
                    .find(|t| t["type"] == "page")
                    .and_then(|t| t["webSocketDebuggerUrl"].as_str().map(|s| s.to_string()))
            })
            .ok_or_else(|| {
                anyhow::anyhow!(
                    "No debuggable page found on port {}. \
                     Make sure Chrome has at least one open tab.",
                    port
                )
            })?;

        let tab_url = tabs
            .as_array()
            .and_then(|arr| {
                arr.iter()
                    .find(|t| t["type"] == "page")
                    .and_then(|t| t["url"].as_str().map(|s| s.to_string()))
            })
            .unwrap_or_default();

        let (ws, _) = connect_async(&ws_url)
            .await
            .map_err(|e| anyhow::anyhow!("WebSocket connect to {} failed: {}", ws_url, e))?;

        let mut session = ChromeSession {
            ws,
            port,
            tab_url: tab_url.clone(),
        };
        // Enable Page domain so captureScreenshot etc. work.
        cdp_call(&mut session.ws, "Page.enable", json!({})).await?;
        // Enable Runtime domain for eval/click/fill.
        cdp_call(&mut session.ws, "Runtime.enable", json!({})).await?;

        store_session(session);

        Ok(match launched {
            Some(bin) => {
                let name = bin
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_else(|| "Chrome".to_string());
                format!(
                    "Launched {} with remote debugging and connected on port {} (tab: {})",
                    name, port, tab_url
                )
            }
            None => format!("Connected to Chrome on port {} (tab: {})", port, tab_url),
        })
    }

    /// Disconnect the current session.
    pub fn disconnect() -> String {
        let mut guard = SESSION.lock();
        if guard.is_some() {
            *guard = None;
            "Disconnected from Chrome.".to_string()
        } else {
            "No active Chrome session.".to_string()
        }
    }

    /// Navigate to a URL.
    pub async fn navigate(url: &str) -> anyhow::Result<String> {
        let url = url.to_string();
        let mut s = take_session()?;
        let result = async {
            let resp = cdp_call(&mut s.ws, "Page.navigate", json!({ "url": url })).await?;
            let frame_id = resp["result"]["frameId"].as_str().unwrap_or("unknown");
            Ok(format!("Navigated. frameId={}", frame_id))
        }
        .await;
        store_session(s);
        result
    }

    /// Take a screenshot, write PNG to a temp file, return the path.
    pub async fn screenshot() -> anyhow::Result<String> {
        let mut s = take_session()?;
        let result = async {
            let resp = cdp_call(
                &mut s.ws,
                "Page.captureScreenshot",
                json!({ "format": "png", "captureBeyondViewport": false }),
            )
            .await?;
            let b64 = resp["result"]["data"]
                .as_str()
                .ok_or_else(|| anyhow::anyhow!("No screenshot data in response"))?;
            let bytes = base64::engine::general_purpose::STANDARD.decode(b64)?;

            let tmp = tempfile::Builder::new()
                .prefix("cc-chrome-")
                .suffix(".png")
                .tempfile()?;
            let path = tmp.path().to_path_buf();
            std::fs::write(&path, &bytes)?;
            // Persist file past the NamedTempFile drop.
            let _ = tmp.keep()?;
            Ok(format!("Screenshot saved to {}", path.display()))
        }
        .await;
        store_session(s);
        result
    }

    /// Click the first element matching a CSS selector.
    pub async fn click(selector: &str) -> anyhow::Result<String> {
        let sel_json = serde_json::to_string(selector)?;
        let js = format!(
            r#"(function(){{
                var el=document.querySelector({sel});
                if(!el)return 'ELEMENT_NOT_FOUND';
                var r=el.getBoundingClientRect();
                return JSON.stringify({{x:r.left+r.width/2,y:r.top+r.height/2}});
            }})()"#,
            sel = sel_json
        );
        let selector = selector.to_string();
        let mut s = take_session()?;
        let result = async {
            let resp = cdp_call(
                &mut s.ws,
                "Runtime.evaluate",
                json!({ "expression": js, "returnByValue": true }),
            )
            .await?;
            let val_str = resp["result"]["result"]["value"].as_str().unwrap_or("");
            if val_str == "ELEMENT_NOT_FOUND" {
                return Err(anyhow::anyhow!(
                    "No element found for selector: {}",
                    selector
                ));
            }
            let coords: Value = serde_json::from_str(val_str)?;
            let x = coords["x"].as_f64().unwrap_or(0.0);
            let y = coords["y"].as_f64().unwrap_or(0.0);

            cdp_call(
                &mut s.ws,
                "Input.dispatchMouseEvent",
                json!({
                    "type": "mousePressed", "x": x, "y": y,
                    "button": "left", "clickCount": 1
                }),
            )
            .await?;
            cdp_call(
                &mut s.ws,
                "Input.dispatchMouseEvent",
                json!({
                    "type": "mouseReleased", "x": x, "y": y,
                    "button": "left", "clickCount": 1
                }),
            )
            .await?;

            Ok(format!("Clicked '{}' at ({:.0}, {:.0})", selector, x, y))
        }
        .await;
        store_session(s);
        result
    }

    /// Fill an input field.
    pub async fn fill(selector: &str, text: &str) -> anyhow::Result<String> {
        let js = format!(
            r#"(function(){{
                var el=document.querySelector({sel});
                if(!el)return false;
                el.focus();
                el.value={val};
                el.dispatchEvent(new Event('input',{{bubbles:true}}));
                el.dispatchEvent(new Event('change',{{bubbles:true}}));
                return true;
            }})()"#,
            sel = serde_json::to_string(selector)?,
            val = serde_json::to_string(text)?
        );
        let selector = selector.to_string();
        let text = text.to_string();
        let mut s = take_session()?;
        let result = async {
            let resp = cdp_call(
                &mut s.ws,
                "Runtime.evaluate",
                json!({ "expression": js, "returnByValue": true }),
            )
            .await?;
            let ok = resp["result"]["result"]["value"].as_bool().unwrap_or(false);
            if ok {
                Ok(format!("Filled '{}' with {:?}", selector, text))
            } else {
                Err(anyhow::anyhow!(
                    "No element found for selector: {}",
                    selector
                ))
            }
        }
        .await;
        store_session(s);
        result
    }

    /// Evaluate arbitrary JavaScript and return the result as a string.
    pub async fn eval(js: &str) -> anyhow::Result<String> {
        let js = js.to_string();
        let mut s = take_session()?;
        let result = async {
            let resp = cdp_call(
                &mut s.ws,
                "Runtime.evaluate",
                json!({ "expression": js, "returnByValue": true }),
            )
            .await?;
            let result_val = &resp["result"]["result"];
            let out = if let Some(v) = result_val["value"].as_str() {
                v.to_string()
            } else if !result_val["value"].is_null() {
                result_val["value"].to_string()
            } else if let Some(desc) = result_val["description"].as_str() {
                desc.to_string()
            } else {
                result_val.to_string()
            };
            Ok(out)
        }
        .await;
        store_session(s);
        result
    }
}

// ---- SlashCommand impl -------------------------------------------------------

#[async_trait]
impl SlashCommand for ChromeCommand {
    fn name(&self) -> &str {
        "chrome"
    }
    fn hidden(&self) -> bool {
        true
    }
    fn description(&self) -> &str {
        "Browser automation via Chrome DevTools Protocol (CDP)"
    }
    fn help(&self) -> &str {
        "Usage: /chrome <subcommand> [args]\n\n\
         Control a Chrome/Chromium browser via CDP.\n\n\
         `/chrome connect` attaches to a Chrome already running with\n\
         --remote-debugging-port, or auto-launches one (with a dedicated\n\
         profile) if nothing is listening.\n\n\
         Subcommands:\n\
           /chrome connect [--port 9222]      — connect (auto-launches Chrome)\n\
           /chrome navigate <url>             — navigate to URL\n\
           /chrome screenshot                 — take screenshot, save to temp file\n\
           /chrome click <selector>           — click CSS selector\n\
           /chrome fill <selector> <text>     — fill input field\n\
           /chrome eval <js>                  — evaluate JavaScript\n\
           /chrome disconnect                 — disconnect"
    }

    async fn execute(&self, args: &str, _ctx: &mut CommandContext) -> CommandResult {
        let mut parts = args.trim().splitn(2, char::is_whitespace);
        let sub = parts.next().unwrap_or("").trim();
        let rest = parts.next().unwrap_or("").trim();

        match sub {
            // ------------------------------------------------------------------
            // /chrome connect [--port <N>]
            // ------------------------------------------------------------------
            "connect" => {
                let port: u16 = if let Some(p) = rest.strip_prefix("--port ").map(str::trim) {
                    match p.parse() {
                        Ok(n) => n,
                        Err(_) => {
                            return CommandResult::Error(format!("Invalid port number: {}", p));
                        }
                    }
                } else if rest.is_empty() {
                    9222
                } else {
                    match rest.parse() {
                        Ok(n) => n,
                        Err(_) => {
                            return CommandResult::Error(format!(
                                "Usage: /chrome connect [--port <N>]\nInvalid argument: {}",
                                rest
                            ));
                        }
                    }
                };

                match chrome_cdp::connect(port).await {
                    Ok(msg) => CommandResult::Message(msg),
                    Err(e) => CommandResult::Error(format!(
                        "Failed to connect to Chrome on port {}: {}\n\n\
                         Auto-launch was attempted. To start Chrome manually, run:\n\
                           chrome --remote-debugging-port={} --no-first-run",
                        port, e, port
                    )),
                }
            }

            // ------------------------------------------------------------------
            // /chrome navigate <url>
            // ------------------------------------------------------------------
            "navigate" => {
                if rest.is_empty() {
                    return CommandResult::Error(
                        "Usage: /chrome navigate <url>\nExample: /chrome navigate https://example.com"
                            .to_string(),
                    );
                }
                match chrome_cdp::navigate(rest).await {
                    Ok(msg) => CommandResult::Message(msg),
                    Err(e) => CommandResult::Error(e.to_string()),
                }
            }

            // ------------------------------------------------------------------
            // /chrome screenshot
            // ------------------------------------------------------------------
            "screenshot" => match chrome_cdp::screenshot().await {
                Ok(msg) => CommandResult::Message(msg),
                Err(e) => CommandResult::Error(e.to_string()),
            },

            // ------------------------------------------------------------------
            // /chrome click <selector>
            // ------------------------------------------------------------------
            "click" => {
                if rest.is_empty() {
                    return CommandResult::Error(
                        "Usage: /chrome click <css-selector>\nExample: /chrome click button#submit"
                            .to_string(),
                    );
                }
                match chrome_cdp::click(rest).await {
                    Ok(msg) => CommandResult::Message(msg),
                    Err(e) => CommandResult::Error(e.to_string()),
                }
            }

            // ------------------------------------------------------------------
            // /chrome fill <selector> <text>
            // ------------------------------------------------------------------
            "fill" => {
                // Split selector and text at first whitespace.
                let mut fill_parts = rest.splitn(2, char::is_whitespace);
                let selector = fill_parts.next().unwrap_or("").trim();
                let text = fill_parts.next().unwrap_or("").trim();
                if selector.is_empty() {
                    return CommandResult::Error(
                        "Usage: /chrome fill <css-selector> <text>\nExample: /chrome fill input#email user@example.com"
                            .to_string(),
                    );
                }
                match chrome_cdp::fill(selector, text).await {
                    Ok(msg) => CommandResult::Message(msg),
                    Err(e) => CommandResult::Error(e.to_string()),
                }
            }

            // ------------------------------------------------------------------
            // /chrome eval <js>
            // ------------------------------------------------------------------
            "eval" => {
                if rest.is_empty() {
                    return CommandResult::Error(
                        "Usage: /chrome eval <javascript>\nExample: /chrome eval document.title"
                            .to_string(),
                    );
                }
                match chrome_cdp::eval(rest).await {
                    Ok(result) => CommandResult::Message(format!("=> {}", result)),
                    Err(e) => CommandResult::Error(e.to_string()),
                }
            }

            // ------------------------------------------------------------------
            // /chrome disconnect
            // ------------------------------------------------------------------
            "disconnect" => CommandResult::Message(chrome_cdp::disconnect()),

            // ------------------------------------------------------------------
            // No subcommand or unknown
            // ------------------------------------------------------------------
            "" => CommandResult::Message(self.help().to_string()),
            other => CommandResult::Error(format!(
                "Unknown subcommand: '{}'\n\n{}",
                other,
                self.help()
            )),
        }
    }
}

// ---- /vim (/vi) ----------------------------------------------------------

#[async_trait]
impl SlashCommand for VimCommand {
    fn name(&self) -> &str {
        "vim"
    }
    fn hidden(&self) -> bool {
        true
    }
    fn aliases(&self) -> Vec<&str> {
        vec!["vi"]
    }
    fn description(&self) -> &str {
        "Toggle vim keybinding mode on/off"
    }
    fn help(&self) -> &str {
        "Usage: /vim [on|off]\n\n\
         Toggles vim keybinding mode in the REPL input.\n\
         When enabled, use Esc to switch between INSERT and NORMAL modes.\n\n\
         The setting is persisted to ~/.coven-code/ui-settings.json."
    }

    async fn execute(&self, args: &str, _ctx: &mut CommandContext) -> CommandResult {
        let current = load_ui_settings();
        let current_mode = current.editor_mode.as_deref().unwrap_or("normal");

        let new_mode = match args.trim() {
            "on" | "vim" => "vim",
            "off" | "normal" => "normal",
            "" => {
                // Toggle
                if current_mode == "vim" {
                    "normal"
                } else {
                    "vim"
                }
            }
            other => {
                return CommandResult::Error(format!(
                    "Unknown argument '{}'. Use: /vim [on|off]",
                    other
                ))
            }
        };

        match mutate_ui_settings(|s| s.editor_mode = Some(new_mode.to_string())) {
            Ok(_) => CommandResult::Message(format!(
                "Editor mode set to {}.\n{}",
                new_mode,
                if new_mode == "vim" {
                    "Use Esc to switch between INSERT and NORMAL modes.\n\
                     Restart the REPL for the change to take effect."
                } else {
                    "Using standard (readline-style) keyboard bindings.\n\
                     Restart the REPL for the change to take effect."
                }
            )),
            Err(e) => CommandResult::Error(format!("Failed to save setting: {}", e)),
        }
    }
}

// ---- /voice --------------------------------------------------------------

#[async_trait]
impl SlashCommand for VoiceCommand {
    fn name(&self) -> &str {
        "voice"
    }
    fn hidden(&self) -> bool {
        true
    }
    fn description(&self) -> &str {
        "Toggle voice input mode on/off"
    }
    fn help(&self) -> &str {
        "Usage: /voice [on|off|status]\n\n\
         Enables or disables voice input (push-to-talk).\n\
         Setting is persisted to ~/.coven-code/ui-settings.json.\n\n\
         Transcription is performed via a Whisper-compatible API.\n\
         Set one of these env vars for the API key:\n\
           OPENAI_API_KEY   — OpenAI Whisper (default endpoint)\n\
           ANTHROPIC_API_KEY — used as a fallback key\n\n\
         To use a local Whisper server instead of OpenAI:\n\
           export WHISPER_ENDPOINT_URL=http://localhost:8080/v1/audio/transcriptions\n\
           export OPENAI_API_KEY=any-value  (local servers often ignore the key)\n\n\
         On Linux, ALSA must be set up: sudo apt install libasound2-dev\n\
         Check available devices with: arecord -l\n\n\
         Controls:\n\
           Alt+V — start recording; Alt+V or Esc — stop and transcribe"
    }

    async fn execute(&self, args: &str, _ctx: &mut CommandContext) -> CommandResult {
        let current = load_ui_settings();
        let currently_enabled = current.voice_enabled.unwrap_or(false);

        let enable = match args.trim() {
            "on" | "enable" | "enabled" | "true" | "1" => true,
            "off" | "disable" | "disabled" | "false" | "0" => false,
            "" => !currently_enabled, // toggle
            "status" => {
                let state = if currently_enabled {
                    "enabled"
                } else {
                    "disabled"
                };
                let endpoint = std::env::var("WHISPER_ENDPOINT_URL").unwrap_or_else(|_| {
                    "https://api.openai.com/v1/audio/transcriptions (default)".to_string()
                });
                let key_source = if std::env::var("OPENAI_API_KEY").is_ok() {
                    "OPENAI_API_KEY"
                } else if std::env::var("ANTHROPIC_API_KEY").is_ok() {
                    "ANTHROPIC_API_KEY"
                } else {
                    "(none — transcription will fail)"
                };
                return CommandResult::Message(format!(
                    "Voice mode: {}\n\
                     Endpoint:   {}\n\
                     API key:    {}",
                    state, endpoint, key_source
                ));
            }
            other => {
                return CommandResult::Error(format!(
                    "Unknown argument '{}'. Use: /voice [on|off|status]",
                    other
                ))
            }
        };

        match mutate_ui_settings(|s| s.voice_enabled = Some(enable)) {
            Ok(_) => {
                if enable {
                    let endpoint = std::env::var("WHISPER_ENDPOINT_URL")
                        .unwrap_or_else(|_| "OpenAI Whisper (default)".to_string());
                    let key_hint = if std::env::var("OPENAI_API_KEY").is_ok()
                        || std::env::var("ANTHROPIC_API_KEY").is_ok()
                    {
                        String::new()
                    } else {
                        "\nWarning: no OPENAI_API_KEY found — transcription will fail. \
                         Set OPENAI_API_KEY or WHISPER_ENDPOINT_URL for a local server."
                            .to_string()
                    };
                    CommandResult::Message(format!(
                        "Voice recording activated.\n\
                         Press Alt+V to start recording; Alt+V or Esc to stop and transcribe.\n\
                         Endpoint: {}{}",
                        endpoint, key_hint
                    ))
                } else {
                    CommandResult::Message("Voice recording deactivated.".to_string())
                }
            }
            Err(e) => CommandResult::Error(format!("Failed to save voice setting: {}", e)),
        }
    }
}

// ---- /upgrade ------------------------------------------------------------

struct LatestRelease {
    version: String,
    url: String,
}

async fn fetch_latest_release(current: &str) -> anyhow::Result<LatestRelease> {
    let api_url = format!("https://api.github.com/repos/{COVEN_CODE_REPO}/releases/latest");
    let client = reqwest::Client::builder()
        .user_agent(format!("coven-code/{current}"))
        .timeout(std::time::Duration::from_secs(8))
        .build()?;
    let mut req = client.get(&api_url);
    if let Some(token) = github_token() {
        req = req.bearer_auth(token);
    }

    let resp = match req.send().await {
        Ok(resp) => resp,
        Err(err) => {
            return fetch_latest_release_from_redirect(current)
                .await
                .map_err(|fallback_err| {
                    anyhow::anyhow!(
                        "GitHub API request failed for {api_url}: {err}; redirect fallback failed: {fallback_err}"
                    )
                });
        }
    };

    if !resp.status().is_success() {
        let status = resp.status();
        return fetch_latest_release_from_redirect(current)
            .await
            .map_err(|fallback_err| {
                anyhow::anyhow!(
                    "GitHub API returned {status} for {api_url}; redirect fallback failed: {fallback_err}"
                )
            });
    }

    let json: serde_json::Value = resp.json().await?;
    let tag = json
        .get("tag_name")
        .and_then(|value| value.as_str())
        .ok_or_else(|| anyhow::anyhow!("no tag_name in GitHub API response"))?;
    let version = tag.trim_start_matches('v').to_string();
    let url = json
        .get("html_url")
        .and_then(|value| value.as_str())
        .map(str::to_string)
        .unwrap_or_else(|| release_url_for_version(&version));
    Ok(LatestRelease { version, url })
}

async fn fetch_latest_release_from_redirect(current: &str) -> anyhow::Result<LatestRelease> {
    let latest_url = format!("https://github.com/{COVEN_CODE_REPO}/releases/latest");
    let client = reqwest::Client::builder()
        .user_agent(format!("coven-code/{current}"))
        .timeout(std::time::Duration::from_secs(8))
        .redirect(reqwest::redirect::Policy::none())
        .build()?;
    let resp = client.get(&latest_url).send().await?;
    let location = resp
        .headers()
        .get(reqwest::header::LOCATION)
        .and_then(|value| value.to_str().ok())
        .ok_or_else(|| {
            anyhow::anyhow!("GitHub latest release redirect did not include a Location header")
        })?;
    let version = latest_release_version_from_location(location).ok_or_else(|| {
        anyhow::anyhow!("could not parse release version from redirect: {location}")
    })?;
    let url = release_url_for_version(&version);
    Ok(LatestRelease { version, url })
}

fn latest_release_version_from_location(location: &str) -> Option<String> {
    let without_fragment = location.split('#').next().unwrap_or(location);
    let path = without_fragment
        .split('?')
        .next()
        .unwrap_or(without_fragment);
    let tag = path.split("/releases/tag/").nth(1)?.split('/').next()?;
    let version = tag.trim_start_matches('v').trim();
    if version.is_empty() {
        None
    } else {
        Some(version.to_string())
    }
}

fn release_url_for_version(version: &str) -> String {
    format!("https://github.com/{COVEN_CODE_REPO}/releases/tag/v{version}")
}

fn github_token() -> Option<String> {
    std::env::var("GITHUB_TOKEN")
        .or_else(|_| std::env::var("GH_TOKEN"))
        .ok()
        .map(|token| token.trim().to_string())
        .filter(|token| !token.is_empty())
}

#[async_trait]
impl SlashCommand for UpgradeCommand {
    fn name(&self) -> &str {
        "update"
    }
    fn aliases(&self) -> Vec<&str> {
        vec!["upgrade"]
    }
    fn description(&self) -> &str {
        "Check for updates and download the latest release"
    }
    fn help(&self) -> &str {
        "Usage: /update [version|notes]\n\n\
         Installs the latest release and exits so you can restart Coven Code.\n\
         Use /update version to show the installed version or /update notes for highlights."
    }

    async fn execute(&self, args: &str, ctx: &mut CommandContext) -> CommandResult {
        let (subcommand, remaining_args) = grouped_commands::split_subcommand(args);
        match subcommand {
            "version" => return VersionCommand.execute(remaining_args, ctx).await,
            "notes" | "release-notes" => {
                return ReleaseNotesCommand.execute(remaining_args, ctx).await
            }
            "" => {}
            _ => return CommandResult::Error(self.help().to_string()),
        }
        let current = claurst_core::constants::APP_VERSION;

        match fetch_latest_release(current).await {
            Ok(latest) => {
                if !claurst_core::update_check::is_newer(&latest.version, current) {
                    CommandResult::Message(format!(
                        "Coven v{current} - you are up to date.\n\
                         Release page: {}",
                        latest.url
                    ))
                } else {
                    CommandResult::InstallUpdate(latest.version)
                }
            }
            Err(e) => CommandResult::Message(format!(
                "Current version: v{current}\n\
                 Could not check for updates: {e}\n\
                 Visit https://github.com/OpenCoven/coven-code/releases for updates."
            )),
        }
    }
}

// ---- /statusline ---------------------------------------------------------

#[async_trait]
impl SlashCommand for StatuslineCommand {
    fn name(&self) -> &str {
        "statusline"
    }
    fn hidden(&self) -> bool {
        true
    }
    fn description(&self) -> &str {
        "Configure what is shown in the status line"
    }
    fn help(&self) -> &str {
        "Usage: /statusline [show|hide] [cost|tokens|model|time|all]\n\n\
         Controls which items appear in the TUI status bar at the bottom.\n\
         Settings are persisted to ~/.coven-code/ui-settings.json.\n\n\
         Examples:\n\
           /statusline               — show current configuration\n\
           /statusline show cost     — show cost in status line\n\
           /statusline hide tokens   — hide token count\n\
           /statusline show all      — show everything\n\
           /statusline hide all      — hide everything"
    }

    async fn execute(&self, args: &str, _ctx: &mut CommandContext) -> CommandResult {
        let args = args.trim();
        let current = load_ui_settings();

        if args.is_empty() {
            return CommandResult::Message(format!(
                "Status line configuration\n\
                 ─────────────────────────\n\
                 Show cost:   {cost}\n\
                 Show tokens: {tokens}\n\
                 Show model:  {model}\n\
                 Show time:   {time}\n\n\
                 Use /statusline [show|hide] [cost|tokens|model|time|all] to change.",
                cost = fmt_bool(current.statusline_show_cost.unwrap_or(true)),
                tokens = fmt_bool(current.statusline_show_tokens.unwrap_or(true)),
                model = fmt_bool(current.statusline_show_model.unwrap_or(true)),
                time = fmt_bool(current.statusline_show_time.unwrap_or(true)),
            ));
        }

        let mut parts = args.splitn(2, ' ');
        let verb = parts.next().unwrap_or("").trim();
        let item = parts.next().unwrap_or("").trim();

        let show = match verb {
            "show" | "enable" | "on" => true,
            "hide" | "disable" | "off" => false,
            _ => {
                return CommandResult::Error(
                    "Usage: /statusline [show|hide] [cost|tokens|model|time|all]".to_string(),
                )
            }
        };

        if item.is_empty() || item == "all" {
            match mutate_ui_settings(|s| {
                s.statusline_show_cost = Some(show);
                s.statusline_show_tokens = Some(show);
                s.statusline_show_model = Some(show);
                s.statusline_show_time = Some(show);
            }) {
                Ok(_) => {
                    return CommandResult::Message(format!(
                        "Status line: all items {}.",
                        if show { "shown" } else { "hidden" }
                    ))
                }
                Err(e) => return CommandResult::Error(format!("Failed to save: {}", e)),
            }
        }

        let result = match item {
            "cost" => mutate_ui_settings(|s| s.statusline_show_cost = Some(show)),
            "tokens" | "token" => mutate_ui_settings(|s| s.statusline_show_tokens = Some(show)),
            "model" => mutate_ui_settings(|s| s.statusline_show_model = Some(show)),
            "time" | "clock" => mutate_ui_settings(|s| s.statusline_show_time = Some(show)),
            other => {
                return CommandResult::Error(format!(
                    "Unknown item '{}'. Use: cost, tokens, model, time, or all.",
                    other
                ))
            }
        };

        match result {
            Ok(_) => CommandResult::Message(format!(
                "Status line: {} {}.",
                item,
                if show { "shown" } else { "hidden" }
            )),
            Err(e) => CommandResult::Error(format!("Failed to save: {}", e)),
        }
    }
}

fn fmt_bool(v: bool) -> &'static str {
    if v {
        "on"
    } else {
        "off"
    }
}

// ---- /security-review ----------------------------------------------------

#[async_trait]
impl SlashCommand for SecurityReviewCommand {
    fn name(&self) -> &str {
        "security-review"
    }
    fn description(&self) -> &str {
        "Run a security review of the current project"
    }
    fn help(&self) -> &str {
        "Usage: /security-review [path]\n\n\
         Asks Coven to perform a security review of the codebase.\n\
         Analyzes for common vulnerabilities: injection attacks, auth issues,\n\
         secrets exposure, unsafe deserialization, path traversal, etc."
    }

    async fn execute(&self, args: &str, ctx: &mut CommandContext) -> CommandResult {
        let target = if args.trim().is_empty() {
            ctx.working_dir.display().to_string()
        } else {
            args.trim().to_string()
        };

        CommandResult::UserMessage(format!(
            "Please perform a comprehensive security review of the code in `{target}`.\n\n\
             Focus on identifying:\n\
             1. Injection vulnerabilities (SQL, command, LDAP, XSS, SSTI)\n\
             2. Authentication and authorization flaws\n\
             3. Hardcoded secrets, API keys, or passwords\n\
             4. Insecure deserialization\n\
             5. Path traversal or file inclusion vulnerabilities\n\
             6. Cryptographic weaknesses (weak algorithms, bad IV usage, key reuse)\n\
             7. Dependency vulnerabilities (check for outdated packages)\n\
             8. Race conditions and TOCTOU issues\n\
             9. Information disclosure (verbose errors, debug endpoints)\n\
             10. Any OWASP Top 10 issues relevant to this codebase\n\n\
             For each finding, provide:\n\
             - Severity: Critical/High/Medium/Low/Informational\n\
             - File and line number\n\
             - Description of the vulnerability\n\
             - Proof of concept or reproduction steps\n\
             - Recommended remediation\n\n\
             Start by reading the main source files and any dependency manifests.",
            target = target,
        ))
    }
}

// ---- /terminal-setup -----------------------------------------------------

#[async_trait]
impl SlashCommand for TerminalSetupCommand {
    fn name(&self) -> &str {
        "terminal-setup"
    }
    fn hidden(&self) -> bool {
        true
    }
    fn description(&self) -> &str {
        "Help configure your terminal for optimal Coven use"
    }
    fn help(&self) -> &str {
        "Usage: /terminal-setup\n\n\
         Diagnoses your terminal environment and gives recommendations for\n\
         optimal Coven display (font, color support, Unicode, etc.)."
    }

    async fn execute(&self, _args: &str, _ctx: &mut CommandContext) -> CommandResult {
        let mut checks: Vec<String> = Vec::new();

        // Check TERM variable
        let term = std::env::var("TERM").unwrap_or_default();
        let colorterm = std::env::var("COLORTERM").unwrap_or_default();
        let term_program = std::env::var("TERM_PROGRAM").unwrap_or_default();

        // Terminal identification
        let terminal_name = if !term_program.is_empty() {
            term_program.clone()
        } else {
            term.clone()
        };
        checks.push(format!("Terminal:      {}", terminal_name));

        // Color depth
        let color_depth = if colorterm == "truecolor" || colorterm == "24bit" {
            "24-bit true color (optimal)"
        } else if term.contains("256color") || colorterm == "256color" {
            "256 colors (good)"
        } else if !term.is_empty() {
            "Basic colors (limited)"
        } else {
            "Unknown"
        };
        checks.push(format!("Colors:        {}", color_depth));

        // Check if UNICODE is likely supported
        let lang = std::env::var("LANG").unwrap_or_default();
        let lc_all = std::env::var("LC_ALL").unwrap_or_default();
        let unicode_env =
            lang.to_lowercase().contains("utf") || lc_all.to_lowercase().contains("utf");
        checks.push(format!(
            "Unicode/UTF-8: {}",
            if unicode_env {
                "likely supported (LANG/LC_ALL contains UTF)"
            } else {
                "check LANG env var"
            }
        ));

        // Check for known good terminals
        let is_good_terminal = matches!(
            term_program.to_lowercase().as_str(),
            "iterm.app" | "iterm2" | "hyper" | "warp" | "alacritty" | "kitty" | "wezterm"
        ) || term_program.to_lowercase().contains("vscode")
            || term_program.to_lowercase().contains("terminal");

        checks.push(format!(
            "Terminal type: {}",
            if is_good_terminal {
                "well-known terminal (good)"
            } else {
                "verify settings below"
            }
        ));

        // Shell detection
        let shell = std::env::var("SHELL").unwrap_or_else(|_| "unknown".to_string());
        checks.push(format!("Shell:         {}", shell));

        // Check for Nerd Fonts (heuristic: environment variable set by some terminals)
        let nerd_font =
            std::env::var("NERD_FONT").is_ok() || std::env::var("TERM_NERD_FONT").is_ok();

        CommandResult::Message(format!(
            "Terminal Setup Diagnostic\n\
             ─────────────────────────\n\
             {checks}\n\n\
             Recommendations for optimal Coven experience:\n\
             ─────────────────────────────────────────────────\n\
             1. Font: Use a Nerd Font for box-drawing characters and icons\n\
                {nerd_hint}\n\
                Download: https://www.nerdfonts.com/\n\
             2. Color: Enable 24-bit true color:\n\
                export COLORTERM=truecolor\n\
             3. Unicode: Ensure UTF-8 locale:\n\
                export LANG=en_US.UTF-8\n\
             4. Recommended terminals:\n\
                - WezTerm (all platforms)\n\
                - Alacritty (all platforms)\n\
                - Kitty (macOS/Linux)\n\
                - Windows Terminal (Windows)\n\
                - iTerm2 (macOS)\n\
             5. Set terminal to unlimited scrollback for long conversations",
            checks = checks.join("\n  "),
            nerd_hint = if nerd_font {
                "[ok] Nerd Font detected"
            } else {
                "[!] Nerd Font not detected — box-drawing may appear broken"
            },
        ))
    }
}

// ---- /advisor ------------------------------------------------------------

#[async_trait]
impl SlashCommand for AdvisorCommand {
    fn name(&self) -> &str {
        "advisor"
    }
    fn hidden(&self) -> bool {
        true
    }
    fn description(&self) -> &str {
        "Set or unset the server-side advisor model"
    }
    fn help(&self) -> &str {
        "Usage: /advisor [<model>|off|unset]\n\n\
         Sets the advisor model used for server-side suggestions.\n\
         Examples:\n\
           /advisor claude-opus-4-6   — set advisor model\n\
           /advisor off               — disable the advisor\n\
           /advisor                   — show current advisor setting"
    }

    async fn execute(&self, args: &str, _ctx: &mut CommandContext) -> CommandResult {
        let arg = args.trim();
        let settings_dir = claurst_core::config::Settings::config_dir();
        let settings_path = settings_dir.join("settings.json");

        let unset = matches!(arg, "off" | "unset" | "none");
        if !arg.is_empty() && !unset && !arg.starts_with("claude-") && !arg.contains('/') {
            return CommandResult::Message(format!(
                "Unknown model '{arg}'. Model IDs should start with 'claude-'.\n\
                 Use /model to see available models."
            ));
        }

        let loaded = (|| -> Result<serde_json::Value, String> {
            let content = match std::fs::read_to_string(&settings_path) {
                Ok(content) => content,
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                    return Ok(serde_json::json!({}));
                }
                Err(err) => {
                    return Err(format!(
                        "Failed to read advisor settings at {}: {err}",
                        settings_path.display()
                    ));
                }
            };
            serde_json::from_str(&content).map_err(|err| {
                format!(
                    "Failed to parse advisor settings at {} ({:?}, line {}, column {})",
                    settings_path.display(),
                    err.classify(),
                    err.line(),
                    err.column()
                )
            })
        })();
        if arg.is_empty() {
            let settings_val = loaded.unwrap_or_else(|_| serde_json::json!({}));
            let current = settings_val
                .get("advisorModel")
                .and_then(|v| v.as_str())
                .unwrap_or("(not set)");
            return CommandResult::Message(format!("Advisor model: {current}"));
        }
        let mut settings_val = match loaded {
            Ok(value) => value,
            Err(message) => return CommandResult::Error(message),
        };
        let message = if unset {
            if let Some(settings) = settings_val.as_object_mut() {
                settings.remove("advisorModel");
            }
            "Advisor model unset.".to_string()
        } else {
            if !settings_val.is_object() && !settings_val.is_null() {
                return CommandResult::Error(format!(
                    "Failed to set advisor model: settings at {} must be a JSON object or null",
                    settings_path.display()
                ));
            }
            settings_val["advisorModel"] = serde_json::Value::String(arg.to_string());
            format!("Advisor model set to: {arg}")
        };
        let json = match serde_json::to_string_pretty(&settings_val) {
            Ok(json) => json,
            Err(err) => {
                return CommandResult::Error(format!(
                    "Failed to serialize advisor settings at {}: {err}",
                    settings_path.display()
                ));
            }
        };
        if let Err(err) = std::fs::create_dir_all(&settings_dir)
            .and_then(|()| std::fs::write(&settings_path, json))
        {
            return CommandResult::Error(format!(
                "Failed to save advisor settings at {}: {err}",
                settings_path.display()
            ));
        }
        CommandResult::Message(message)
    }
}

// ---- /fast (/speed) ------------------------------------------------------

#[async_trait]
impl SlashCommand for FastCommand {
    fn name(&self) -> &str {
        "fast"
    }
    fn hidden(&self) -> bool {
        true
    }
    fn aliases(&self) -> Vec<&str> {
        vec!["speed"]
    }
    fn description(&self) -> &str {
        "Toggle fast mode (uses a faster/cheaper model)"
    }
    fn help(&self) -> &str {
        "Usage: /fast [on|off]\n\n\
         Fast mode switches to the active provider's smaller, faster model\n\
         for quick responses. Toggle without argument to switch.\n\
         The setting is persisted to ~/.coven-code/ui-settings.json."
    }

    async fn execute(&self, args: &str, ctx: &mut CommandContext) -> CommandResult {
        let current = load_ui_settings();
        let currently_on = current.fast_mode.unwrap_or(false);

        let enable = match args.trim() {
            "on" | "enable" | "true" | "1" => true,
            "off" | "disable" | "false" | "0" => false,
            "" => !currently_on,
            other => {
                return CommandResult::Error(format!(
                    "Unknown argument '{}'. Use: /fast [on|off]",
                    other
                ))
            }
        };

        if let Err(e) = mutate_ui_settings(|s| s.fast_mode = Some(enable)) {
            return CommandResult::Error(format!("Failed to save setting: {}", e));
        }

        let provider_id = ctx.config.selected_provider_id();
        let fast_model = resolve_fast_model_id(&ctx.config);
        let normal_model =
            stripped_model_for_provider(provider_id, ctx.config.effective_model()).to_string();

        if enable {
            let mut new_config = ctx.config.clone();
            new_config.model = Some(canonical_model_for_provider(provider_id, &fast_model));
            CommandResult::ConfigChangeMessage(
                new_config,
                format!(
                    "Fast mode ON. Using {} for quicker, cheaper responses.\n\
                     Use /fast off to return to {}.",
                    fast_model, normal_model
                ),
            )
        } else {
            let mut new_config = ctx.config.clone();
            // Restore default / saved model
            new_config.model = None;
            let restored_model =
                stripped_model_for_provider(provider_id, new_config.effective_model()).to_string();
            CommandResult::ConfigChangeMessage(
                new_config,
                format!(
                    "Fast mode OFF. Restored to default model ({}).",
                    restored_model
                ),
            )
        }
    }
}

// ---- /think-back ---------------------------------------------------------

#[async_trait]
impl SlashCommand for ThinkBackCommand {
    fn name(&self) -> &str {
        "think-back"
    }
    fn hidden(&self) -> bool {
        true
    }
    fn aliases(&self) -> Vec<&str> {
        vec!["thinkback"]
    }
    fn description(&self) -> &str {
        "Show thinking traces from previous responses in this session"
    }
    fn help(&self) -> &str {
        "Usage: /think-back [n] | /think-back play [n]\n\n\
         Displays the thinking/reasoning traces from the most recent model responses.\n\
         Pass a number to show the Nth most recent thinking block.\n\
         `/think-back play` replays a trace as an animated walkthrough."
    }

    async fn execute(&self, args: &str, ctx: &mut CommandContext) -> CommandResult {
        let trimmed = args.trim();
        // /think-back play absorbs the former standalone /thinkback-play command.
        if let Some(rest) = trimmed.strip_prefix("play") {
            return ThinkBackPlayCommand.execute(rest.trim(), ctx).await;
        }
        let n: usize = trimmed.parse().unwrap_or(1).max(1);

        // Scan messages for thinking blocks
        let thinking_blocks: Vec<(usize, String)> = ctx
            .messages
            .iter()
            .enumerate()
            .filter(|(_, m)| m.role == claurst_core::types::Role::Assistant)
            .filter_map(|(idx, m)| {
                let blocks = m.get_thinking_blocks();
                if blocks.is_empty() {
                    return None;
                }
                let thinking: String = blocks
                    .iter()
                    .filter_map(|b| {
                        if let claurst_core::types::ContentBlock::Thinking { thinking, .. } = b {
                            Some(thinking.as_str())
                        } else {
                            None
                        }
                    })
                    .collect::<Vec<_>>()
                    .join("\n\n");
                if thinking.is_empty() {
                    None
                } else {
                    Some((idx, thinking))
                }
            })
            .collect();

        if thinking_blocks.is_empty() {
            return CommandResult::Message(
                "No thinking traces found in this session.\n\
                 Thinking traces appear when the model uses extended thinking mode.\n\
                 Try asking Coven to 'think step by step' or 'think carefully'."
                    .to_string(),
            );
        }

        // Show the Nth most recent (1-indexed)
        let total = thinking_blocks.len();
        let target_idx = total.saturating_sub(n);
        let (msg_idx, trace) = &thinking_blocks[target_idx];

        CommandResult::Message(format!(
            "Thinking trace ({n} of {total} found, from message {msg}):\n\
             ─────────────────────────────────────\n\
             {trace}\n\
             ─────────────────────────────────────\n\
             Use /think-back <n> to see older traces.",
            n = n,
            total = total,
            msg = msg_idx + 1,
            trace = trace,
        ))
    }
}

// ---- /thinkback-play -----------------------------------------------------

#[async_trait]
impl SlashCommand for ThinkBackPlayCommand {
    fn name(&self) -> &str {
        "thinkback-play"
    }
    fn description(&self) -> &str {
        "Replay a thinking trace as an animated walkthrough"
    }
    fn help(&self) -> &str {
        "Usage: /thinkback-play [n]\n\n\
         Replays a previous thinking trace, formatted for easy reading.\n\
         Pass a number to replay the Nth most recent trace."
    }

    async fn execute(&self, args: &str, ctx: &mut CommandContext) -> CommandResult {
        let n: usize = args.trim().parse().unwrap_or(1).max(1);

        let thinking_blocks: Vec<String> = ctx
            .messages
            .iter()
            .filter(|m| m.role == claurst_core::types::Role::Assistant)
            .filter_map(|m| {
                let blocks = m.get_thinking_blocks();
                if blocks.is_empty() {
                    return None;
                }
                let t: String = blocks
                    .iter()
                    .filter_map(|b| {
                        if let claurst_core::types::ContentBlock::Thinking { thinking, .. } = b {
                            Some(thinking.as_str())
                        } else {
                            None
                        }
                    })
                    .collect::<Vec<_>>()
                    .join("\n\n");
                if t.is_empty() {
                    None
                } else {
                    Some(t)
                }
            })
            .collect();

        if thinking_blocks.is_empty() {
            return CommandResult::Message(
                "No thinking traces to replay in this session.".to_string(),
            );
        }

        let total = thinking_blocks.len();
        let idx = total.saturating_sub(n);
        let trace = &thinking_blocks[idx];

        // Format the trace with step numbering
        let steps: Vec<&str> = trace.split('\n').filter(|l| !l.trim().is_empty()).collect();
        let mut formatted = format!(
            "Thinking Trace Replay ({}/{total})\n\
             ══════════════════════════════════\n",
            n,
            total = total
        );
        for (i, step) in steps.iter().enumerate() {
            formatted.push_str(&format!("  Step {}: {}\n", i + 1, step));
        }
        formatted.push_str("══════════════════════════════════\n");
        formatted.push_str(&format!(
            "{} steps shown. Use /think-back for raw traces.",
            steps.len()
        ));

        CommandResult::Message(formatted)
    }
}

// ---- /search -------------------------------------------------------------

#[async_trait]
impl SlashCommand for SearchCommand {
    fn name(&self) -> &str {
        "search"
    }
    fn description(&self) -> &str {
        "Search across all sessions"
    }
    fn help(&self) -> &str {
        "Usage: /search <query>\n\n\
         Searches session titles and message content in the local SQLite\n\
         session database (~/.coven-code/sessions.db).  Returns the 50 best\n\
         matching sessions, ordered by most recently updated.\n\n\
         Example: /search refactor authentication"
    }

    async fn execute(&self, args: &str, _ctx: &mut CommandContext) -> CommandResult {
        let query = args.trim();
        if query.is_empty() {
            return CommandResult::Error(
                "Usage: /search <query>\n\
                 Provide a search term to look up across all sessions."
                    .to_string(),
            );
        }

        let db_path = claurst_core::config::Settings::config_dir().join("sessions.db");

        let store = match claurst_core::SqliteSessionStore::open(&db_path) {
            Ok(s) => s,
            Err(e) => {
                return CommandResult::Error(format!(
                    "Failed to open session database: {}\n\
                     The database is created automatically once sessions are stored.",
                    e
                ))
            }
        };

        let results = match store.search_sessions(query) {
            Ok(r) => r,
            Err(e) => return CommandResult::Error(format!("Search failed: {}", e)),
        };

        if results.is_empty() {
            return CommandResult::Message(format!("No sessions found matching \"{}\".", query));
        }

        let mut out = format!(
            "Search results for \"{}\": {} session(s)\n\n",
            query,
            results.len()
        );
        for s in &results {
            let title = s.title.as_deref().unwrap_or("(untitled)");
            let mut date_end = s.updated_at.len().min(10);
            while !s.updated_at.is_char_boundary(date_end) {
                date_end -= 1;
            }
            out.push_str(&format!(
                "  [{}] {} — {} ({} messages, updated {})\n",
                utf8_byte_prefix(&s.id, 12),
                title,
                s.model,
                s.message_count,
                &s.updated_at[..date_end],
            ));
        }
        out.push_str("\nTip: use /resume <session-id> to continue a session.");
        CommandResult::Message(out)
    }
}

// ---- /btw ----------------------------------------------------------------

#[async_trait]
impl SlashCommand for BtwCommand {
    fn name(&self) -> &str {
        "whisper"
    }
    fn hidden(&self) -> bool {
        true
    }
    fn aliases(&self) -> Vec<&str> {
        vec!["btw"]
    }
    fn description(&self) -> &str {
        "Whisper a side question to your familiar without adding it to history"
    }
    fn help(&self) -> &str {
        "Usage: /whisper <question>\n\n\
         Whispers a background question to the model without it becoming part of\n\
         the main conversation context. The response is shown inline but not\n\
         stored in the message history.\n\n\
         Example:\n\
           /whisper what is the capital of France?"
    }

    async fn execute(&self, args: &str, _ctx: &mut CommandContext) -> CommandResult {
        let question = args.trim();
        if question.is_empty() {
            return CommandResult::Error(
                "Usage: /whisper <question>  — provide a question after /whisper".to_string(),
            );
        }

        // Surface as a special user message tagged as a side-question so the
        // REPL/TUI can handle it as a non-history query. We inject a system tag
        // that tells the backend to answer but not record the exchange.
        CommandResult::UserMessage(format!(
            "[/btw side-question — answer inline, do not store in history]: {}",
            question
        ))
    }
}

// ---- /sandbox-toggle -----------------------------------------------------

#[async_trait]
impl SlashCommand for SandboxToggleCommand {
    fn name(&self) -> &str {
        "sandbox"
    }
    fn hidden(&self) -> bool {
        true
    }
    fn aliases(&self) -> Vec<&str> {
        vec!["sandbox-toggle"]
    }
    fn description(&self) -> &str {
        "Enable or disable sandboxed execution of shell commands"
    }
    fn help(&self) -> &str {
        "Usage: /sandbox-toggle [on|off|exclude <pattern>|status]\n\n\
         Toggles sandboxed execution of bash/shell commands.\n\
         When sandbox mode is enabled, shell commands run in an isolated\n\
         environment to prevent unintended side effects.\n\n\
         Subcommands:\n\
           /sandbox-toggle           — toggle the current state\n\
           /sandbox-toggle on        — enable sandbox mode\n\
           /sandbox-toggle off       — disable sandbox mode\n\
           /sandbox-toggle status    — show current state and excluded patterns\n\
           /sandbox-toggle exclude <pattern>  — add a command pattern to exclusions\n\n\
         Sandbox is supported on macOS, Linux, and WSL2.\n\
         Note: A restart is recommended for full effect."
    }

    async fn execute(&self, args: &str, _ctx: &mut CommandContext) -> CommandResult {
        let args = args.trim();

        // Platform support check: sandbox requires macOS or Linux (not Windows native).
        let platform = std::env::consts::OS;
        let is_wsl =
            std::env::var("WSL_DISTRO_NAME").is_ok() || std::env::var("WSL_INTEROP").is_ok();
        let is_supported = matches!(platform, "linux" | "macos") || is_wsl;

        // Handle subcommand: status
        if args == "status" {
            let ui = load_ui_settings();
            let mode = if ui.sandbox_mode.unwrap_or(false) {
                "enabled"
            } else {
                "disabled"
            };
            let excl = if ui.sandbox_excluded_commands.is_empty() {
                "(none)".to_string()
            } else {
                ui.sandbox_excluded_commands
                    .iter()
                    .map(|p| format!("  - {}", p))
                    .collect::<Vec<_>>()
                    .join("\n")
            };
            let platform_note = if is_supported {
                format!("\u{2713} Supported on this platform ({})", platform)
            } else {
                format!(
                    "\u{2717} Not supported on this platform ({}). Requires macOS, Linux, or WSL2.",
                    platform
                )
            };
            return CommandResult::Message(format!(
                "Sandbox mode: {}\n\
                 Platform:     {}\n\
                 Excluded command patterns:\n{}\n\n\
                 Use /sandbox-toggle [on|off] to change mode.\n\
                 Use /sandbox-toggle exclude <pattern> to add exclusions.",
                mode, platform_note, excl
            ));
        }

        // Handle subcommand: exclude <pattern>
        if let Some(rest) = args.strip_prefix("exclude").map(str::trim) {
            if rest.is_empty() {
                return CommandResult::Error(
                    "Usage: /sandbox-toggle exclude <command-pattern>\n\
                     Example: /sandbox-toggle exclude \"npm run test:*\""
                        .to_string(),
                );
            }
            // Strip surrounding quotes if present
            let pattern = rest.trim_matches(|c| c == '"' || c == '\'').to_string();
            if pattern.is_empty() {
                return CommandResult::Error("Pattern cannot be empty.".to_string());
            }
            match mutate_ui_settings(|s| {
                if !s.sandbox_excluded_commands.contains(&pattern) {
                    s.sandbox_excluded_commands.push(pattern.clone());
                }
            }) {
                Ok(_) => {
                    let settings_path = ui_settings_path();
                    return CommandResult::Message(format!(
                        "Added \"{}\" to sandbox excluded commands.\n\
                         Saved to: {}",
                        pattern,
                        settings_path.display()
                    ));
                }
                Err(e) => return CommandResult::Error(format!("Failed to save exclusion: {}", e)),
            }
        }

        // Platform guard for toggling on/off
        if !is_supported
            && (args == "on"
                || args == "enable"
                || args == "enabled"
                || args == "true"
                || args == "1"
                || args.is_empty())
        {
            let msg = if is_wsl {
                "Error: Sandboxing requires WSL2. WSL1 is not supported.".to_string()
            } else {
                format!(
                    "Error: Sandboxing is currently only supported on macOS, Linux, and WSL2.\n\
                     Current platform: {}",
                    platform
                )
            };
            // Only hard-block enabling; allow off/status even on unsupported platforms.
            if args != "off"
                && args != "disable"
                && args != "disabled"
                && args != "false"
                && args != "0"
            {
                return CommandResult::Error(msg);
            }
        }

        // Read current sandbox state from ui-settings
        let current_ui = load_ui_settings();
        let currently_enabled = current_ui.sandbox_mode.unwrap_or(false);

        let enable = match args {
            "on" | "enable" | "enabled" | "true" | "1" => true,
            "off" | "disable" | "disabled" | "false" | "0" => false,
            "" => !currently_enabled,
            other => {
                return CommandResult::Error(format!(
                    "Unknown argument '{}'. Use: /sandbox-toggle [on|off|status|exclude <pattern>]",
                    other
                ))
            }
        };

        match mutate_ui_settings(|s| s.sandbox_mode = Some(enable)) {
            Ok(_) => {
                let state = if enable { "enabled" } else { "disabled" };
                CommandResult::Message(format!(
                    "Sandbox mode {}. Restart recommended for full effect.\n\
                     Use /sandbox-toggle exclude <pattern> to bypass sandboxing for specific commands.",
                    state
                ))
            }
            Err(e) => CommandResult::Error(format!("Failed to save sandbox setting: {}", e)),
        }
    }
}

// ---- /ultrareview --------------------------------------------------------

#[async_trait]
impl SlashCommand for UltrareviewCommand {
    fn name(&self) -> &str {
        "ultrareview"
    }
    fn description(&self) -> &str {
        "Run an exhaustive multi-dimensional code review"
    }
    fn help(&self) -> &str {
        "Usage: /ultrareview [path]\n\n\
         Runs a comprehensive code review that goes beyond /review and\n\
         /security-review. Covers: security (OWASP Top 10), performance,\n\
         maintainability, test coverage, error handling, API design,\n\
         documentation, accessibility, and architectural concerns.\n\
         Each finding is tagged by category and severity."
    }

    async fn execute(&self, args: &str, ctx: &mut CommandContext) -> CommandResult {
        let target = if args.trim().is_empty() {
            ctx.working_dir.display().to_string()
        } else {
            args.trim().to_string()
        };

        CommandResult::UserMessage(format!(
            "Please perform an **ultra-comprehensive code review** of the code in `{target}`.\n\n\
             This review must go beyond a standard review and cover ALL of the following dimensions:\n\n\
             ## 1. Security (OWASP Top 10 + extras)\n\
             - Injection vulnerabilities (SQL, command, LDAP, XSS, SSTI, CRLF)\n\
             - Broken authentication / session management\n\
             - Sensitive data exposure (secrets, PII, tokens in logs or source)\n\
             - XML/JSON External Entity (XXE) processing\n\
             - Broken access control and privilege escalation paths\n\
             - Security misconfiguration (default creds, open ports, verbose errors)\n\
             - Cross-site scripting (Stored, Reflected, DOM-based)\n\
             - Insecure deserialization\n\
             - Using components with known vulnerabilities (outdated deps)\n\
             - Insufficient logging and monitoring\n\
             - Path traversal and file inclusion\n\
             - Race conditions, TOCTOU, deadlocks\n\
             - Cryptographic weaknesses (weak algorithms, key reuse, bad IV)\n\
             - Supply chain / dependency confusion risks\n\n\
             ## 2. Performance\n\
             - Algorithmic complexity: O(n²) or worse in hot paths\n\
             - Unnecessary allocations, copies, or clones\n\
             - Database N+1 query patterns\n\
             - Missing indexes on frequently queried fields\n\
             - Blocking I/O in async contexts\n\
             - Unbounded loops or recursion\n\
             - Memory leaks or resource leaks (file handles, sockets)\n\
             - Caching opportunities\n\n\
             ## 3. Maintainability & Code Quality\n\
             - Functions / methods exceeding 50 lines\n\
             - Deep nesting (>4 levels)\n\
             - Duplicated logic (DRY violations)\n\
             - Magic numbers and strings without named constants\n\
             - Misleading names (variables, functions, types)\n\
             - Dead code and unused imports\n\
             - Overly complex conditionals\n\
             - Coupling: tight coupling between unrelated modules\n\n\
             ## 4. Error Handling\n\
             - Swallowed errors (empty catch blocks, `unwrap()` without context)\n\
             - Panic-able paths in library code\n\
             - Missing input validation at trust boundaries\n\
             - Unclear error messages that hinder debugging\n\
             - Error type inconsistency across the codebase\n\n\
             ## 5. Test Coverage\n\
             - Missing unit tests for critical logic\n\
             - Missing integration tests for external boundaries\n\
             - Tests with no assertions\n\
             - Tests that are brittle (time-dependent, order-dependent)\n\
             - Missing negative / edge-case tests\n\
             - Mocking strategy concerns\n\n\
             ## 6. API Design\n\
             - Unclear or inconsistent naming conventions\n\
             - Functions with too many parameters (>5)\n\
             - Mutable global state\n\
             - Missing or incorrect use of visibility modifiers\n\
             - Breaking changes risk in public interfaces\n\
             - Lack of builder or fluent patterns where appropriate\n\n\
             ## 7. Documentation\n\
             - Missing doc comments on public items\n\
             - Outdated or misleading comments\n\
             - Undocumented panics, unsafe blocks, or invariants\n\
             - Missing README or high-level architectural overview\n\n\
             ## 8. Architectural Concerns\n\
             - Single Responsibility Principle violations\n\
             - Circular dependencies\n\
             - Missing abstraction layers\n\
             - Hardcoded configuration that should be externalised\n\
             - Observability gaps (missing tracing, metrics, structured logs)\n\n\
             ## Output Format\n\
             For **every** finding, provide:\n\
             - **Category** (from the dimensions above)\n\
             - **Severity**: Critical / High / Medium / Low / Informational\n\
             - **File** and **line number** (if applicable)\n\
             - **Description** of the issue\n\
             - **Impact**: what can go wrong\n\
             - **Recommended fix** with a code snippet where helpful\n\n\
             Start by reading the main source files, dependency manifests, and any CI/CD configuration.\n\
             Group findings by severity (Critical first). Conclude with a prioritised action plan.",
            target = target,
        ))
    }
}

// ---- Named-command slash adapters ----------------------------------------

#[async_trait]
impl SlashCommand for NamedCommandAdapter {
    fn name(&self) -> &str {
        self.slash_name
    }

    fn aliases(&self) -> Vec<&str> {
        self.slash_aliases.to_vec()
    }

    fn description(&self) -> &str {
        self.slash_description
    }

    fn help(&self) -> &str {
        self.slash_help
    }

    fn hidden(&self) -> bool {
        self.slash_hidden
    }

    async fn execute(&self, args: &str, ctx: &mut CommandContext) -> CommandResult {
        execute_named_command_from_slash(self.target_name, args, ctx)
    }
}

// ---- /revert ---------------------------------------------------------------

#[async_trait]
impl SlashCommand for RevertCommand {
    fn name(&self) -> &str {
        "revert"
    }
    fn hidden(&self) -> bool {
        true
    }
    fn description(&self) -> &str {
        "Revert file changes from an assistant turn back to pre-turn state"
    }
    fn help(&self) -> &str {
        "Usage: /revert [<n>|<uuid>] | /revert list | /revert diff [<n>]\n\n\
         Without args: revert the most recent assistant turn.\n\
         With a number n: revert the n-th most recent assistant turn (1 = latest).\n\
         With a uuid: revert the turn whose message id starts with that string.\n\
         `/revert list` shows turns that have recorded file changes.\n\
         `/revert diff` previews the shadow-git diff for a turn without reverting.\n\n\
         This uses the shadow-git snapshot to restore all files that were\n\
         changed during the target turn, and removes that turn (and any later\n\
         turns) from the session transcript.\n\n\
         Examples:\n\
           /revert        — revert last turn\n\
           /revert 2      — revert the second-to-last turn\n\
           /revert abc123 — revert the turn with uuid starting 'abc123'"
    }

    async fn execute(&self, args: &str, ctx: &mut CommandContext) -> CommandResult {
        let trimmed = args.trim();
        // /revert list and /revert diff absorb the former standalone
        // /checkpoints and /snapshot commands.
        if trimmed == "list" {
            return CheckpointsCommand.execute("", ctx).await;
        }
        if let Some(rest) = trimmed.strip_prefix("diff") {
            return SnapshotDiffCommand.execute(rest.trim(), ctx).await;
        }
        let snap = match claurst_core::snapshot::get_or_create(&ctx.working_dir) {
            Some(s) => s,
            None => {
                return CommandResult::Error(
                    "Snapshot system unavailable (git not found or not a git repo).".into(),
                )
            }
        };

        // Collect assistant messages that have a snapshot patch (newest last).
        let checkpoints: Vec<&claurst_core::types::Message> = ctx
            .messages
            .iter()
            .filter(|m| {
                m.role == claurst_core::types::Role::Assistant && m.snapshot_patch.is_some()
            })
            .collect();

        if checkpoints.is_empty() {
            return CommandResult::Message(
                "No revertible turns found. Run /checkpoints to see recorded file changes.".into(),
            );
        }

        // Select the target turn.
        let args = args.trim();
        let target = if args.is_empty() {
            checkpoints.last().copied()
        } else if let Ok(n) = args.parse::<usize>() {
            if n == 0 || n > checkpoints.len() {
                return CommandResult::Error(format!(
                    "Turn {} out of range (1–{}).",
                    n,
                    checkpoints.len()
                ));
            }
            Some(checkpoints[checkpoints.len() - n])
        } else {
            checkpoints
                .iter()
                .copied()
                .find(|m| m.uuid.as_deref().is_some_and(|u| u.starts_with(args)))
        };

        let target = match target {
            Some(m) => m,
            None => return CommandResult::Error(format!("No turn found matching '{args}'.")),
        };

        // Collect all patches from this turn onward to revert.
        let target_uuid = match target.uuid.clone() {
            Some(u) => u,
            None => return CommandResult::Error("Target turn has no uuid; cannot revert.".into()),
        };

        let patches: Vec<claurst_core::snapshot::Patch> = ctx
            .messages
            .iter()
            .skip_while(|m| m.uuid.as_deref() != Some(&target_uuid))
            .filter_map(|m| m.snapshot_patch.clone())
            .collect();

        if patches.is_empty() {
            return CommandResult::Message("No file changes recorded for that turn.".into());
        }

        // Revert files.
        snap.revert(&patches).await;

        // Truncate the session transcript at the target turn.
        let project_root = claurst_core::git_utils::get_repo_root(&ctx.working_dir)
            .unwrap_or_else(|| ctx.working_dir.clone());
        let path =
            match claurst_core::session_storage::transcript_path(&project_root, &ctx.session_id) {
                Ok(path) => path,
                Err(e) => {
                    return CommandResult::Error(format!(
                        "Invalid session id for transcript lookup: {e}"
                    ))
                }
            };
        if path.exists() {
            if let Err(e) = claurst_core::session_storage::truncate_after(&path, &target_uuid).await
            {
                return CommandResult::Error(format!(
                    "Reverted files but could not trim transcript: {e}"
                ));
            }
        }

        let file_count: usize = patches.iter().map(|p| p.files.len()).sum();
        CommandResult::Message(format!(
            "Reverted {} file(s) changed during turn {}. Transcript trimmed.",
            file_count,
            &target_uuid[..target_uuid.len().min(8)],
        ))
    }
}

// ---- /checkpoints ----------------------------------------------------------

#[async_trait]
impl SlashCommand for CheckpointsCommand {
    fn name(&self) -> &str {
        "checkpoints"
    }
    fn description(&self) -> &str {
        "List assistant turns that have recorded file changes"
    }
    fn help(&self) -> &str {
        "Usage: /checkpoints\n\nShows all assistant turns in this session that modified files,\n\
         with file counts.  Use /revert <n> to roll back to a specific turn."
    }

    async fn execute(&self, _args: &str, ctx: &mut CommandContext) -> CommandResult {
        let checkpoints: Vec<(usize, &claurst_core::types::Message)> = ctx
            .messages
            .iter()
            .enumerate()
            .filter(|(_, m)| {
                m.role == claurst_core::types::Role::Assistant && m.snapshot_patch.is_some()
            })
            .collect();

        if checkpoints.is_empty() {
            return CommandResult::Message(
                "No file-change checkpoints recorded yet for this session.\n\
                 Checkpoints are created automatically when the assistant modifies files."
                    .into(),
            );
        }

        let total = checkpoints.len();
        let mut lines = vec![format!("{} checkpoint(s):", total)];
        for (rank, (_, msg)) in checkpoints.iter().rev().enumerate() {
            let uuid_short = msg
                .uuid
                .as_deref()
                .map(|u| &u[..u.len().min(8)])
                .unwrap_or("?");
            let file_count = msg.snapshot_patch.as_ref().map_or(0, |p| p.files.len());
            let preview: Vec<String> = msg
                .snapshot_patch
                .as_ref()
                .map(|p| {
                    p.files
                        .iter()
                        .take(3)
                        .map(|f| {
                            f.file_name()
                                .map(|n| n.to_string_lossy().to_string())
                                .unwrap_or_default()
                        })
                        .collect()
                })
                .unwrap_or_default();
            let preview_str = if preview.len() == file_count {
                preview.join(", ")
            } else {
                format!("{}, …", preview.join(", "))
            };
            lines.push(format!(
                "  [{}] {} — {} file(s): {}",
                rank + 1,
                uuid_short,
                file_count,
                preview_str
            ));
        }
        lines.push(String::new());
        lines.push("Use /revert <n> to revert to before turn [n].".into());
        CommandResult::Message(lines.join("\n"))
    }
}

// ---- /snapshot (show snapshot diff for a recorded turn) ------------------

#[async_trait]
impl SlashCommand for SnapshotDiffCommand {
    fn name(&self) -> &str {
        "snapshot"
    }
    fn description(&self) -> &str {
        "Show shadow-git diff of file changes from an assistant turn"
    }
    fn help(&self) -> &str {
        "Usage: /snapshot [<n>|<hash>]\n\n\
         Without args: show unified diff for the most recent assistant turn.\n\
         With a number: show diff for the n-th most recent turn (1 = latest).\n\
         With a hash: show diff against that explicit snapshot tree hash.\n\n\
         See also: /checkpoints (list turns), /revert (roll back files)."
    }

    async fn execute(&self, args: &str, ctx: &mut CommandContext) -> CommandResult {
        let snap = match claurst_core::snapshot::get_or_create(&ctx.working_dir) {
            Some(s) => s,
            None => {
                return CommandResult::Error(
                    "Snapshot system unavailable (git not found or not a git repo).".into(),
                )
            }
        };

        let args = args.trim();

        // If a raw hash was passed, use it directly.
        let hash = if !args.is_empty()
            && args.chars().all(|c| c.is_ascii_hexdigit())
            && args.len() >= 8
        {
            args.to_string()
        } else {
            // Otherwise find the n-th most recent checkpoint.
            let checkpoints: Vec<&claurst_core::snapshot::Patch> = ctx
                .messages
                .iter()
                .filter_map(|m| {
                    if m.role == claurst_core::types::Role::Assistant {
                        m.snapshot_patch.as_ref()
                    } else {
                        None
                    }
                })
                .collect();

            if checkpoints.is_empty() {
                return CommandResult::Message(
                    "No snapshot checkpoints recorded yet. File changes will appear here after the next assistant turn.".into()
                );
            }

            let idx = if args.is_empty() {
                0
            } else {
                match args.parse::<usize>() {
                    Ok(n) if n >= 1 && n <= checkpoints.len() => n - 1,
                    _ => {
                        return CommandResult::Error(format!(
                            "Turn '{}' out of range (1–{}).",
                            args,
                            checkpoints.len()
                        ))
                    }
                }
            };
            // Reverse so idx=0 is newest.
            let patch = checkpoints[checkpoints.len() - 1 - idx];
            patch.hash.clone()
        };

        let diff = snap.diff(&hash).await;
        if diff.is_empty() {
            CommandResult::Message(format!(
                "No changes since snapshot {}.",
                &hash[..hash.len().min(8)]
            ))
        } else {
            CommandResult::Message(diff)
        }
    }
}

// ---- /providers -------------------------------------------------------------

#[async_trait]
impl SlashCommand for ProvidersCommand {
    fn name(&self) -> &str {
        "providers"
    }
    fn hidden(&self) -> bool {
        true
    }
    fn description(&self) -> &str {
        "List available AI providers and their status"
    }
    fn help(&self) -> &str {
        "Usage: /providers\n\nList all providers registered in the model registry with their\nmodel counts, context windows, and pricing information."
    }

    async fn execute(&self, _args: &str, _ctx: &mut CommandContext) -> CommandResult {
        let registry = claurst_api::ModelRegistry::cached();
        let all = registry.list_all();

        if all.is_empty() {
            return CommandResult::Message("No providers available.".to_string());
        }

        // Group by provider
        use std::collections::HashMap;
        let mut by_provider: HashMap<String, Vec<_>> = HashMap::new();
        for entry in &all {
            by_provider
                .entry(entry.info.provider_id.to_string())
                .or_default()
                .push(entry);
        }

        // Sort providers alphabetically for stable output
        let mut provider_keys: Vec<String> = by_provider.keys().cloned().collect();
        provider_keys.sort();

        let mut lines = vec!["Available providers:\n".to_string()];
        for provider in &provider_keys {
            let models = &by_provider[provider];
            lines.push(format!(
                "\n{} ({} model{})",
                provider.to_uppercase(),
                models.len(),
                if models.len() == 1 { "" } else { "s" }
            ));
            for m in models.iter().take(3) {
                let cost_str = match (m.cost_input, m.cost_output) {
                    (Some(i), Some(o)) => format!("${:.2}/${:.2} per 1M", i, o),
                    _ => "free/local".to_string(),
                };
                lines.push(format!(
                    "  {} — {}K ctx, {}",
                    m.info.id,
                    m.info.context_window / 1000,
                    cost_str
                ));
            }
            if models.len() > 3 {
                lines.push(format!("  ... and {} more", models.len() - 3));
            }
        }

        CommandResult::Message(lines.join("\n"))
    }
}

// ---- /connect -------------------------------------------------------------

#[async_trait]
impl SlashCommand for ConnectCommand {
    fn name(&self) -> &str {
        "connect"
    }
    fn hidden(&self) -> bool {
        true
    }
    fn description(&self) -> &str {
        "Connect an AI provider"
    }
    fn help(&self) -> &str {
        "Usage: /connect\n\nOpens the interactive provider picker dialog.\nSelect a provider to see setup instructions."
    }

    async fn execute(&self, _args: &str, _ctx: &mut CommandContext) -> CommandResult {
        // This is handled by the TUI interceptor — opening the connect dialog.
        CommandResult::Message("Use the connect dialog to set up a provider.".to_string())
    }
}

// ---- /familiar — unified familiar & agent surface -------------------------
//
// Familiars (daemon roster in `~/.coven/familiars.toml`) and agents
// (built-ins + workspace definitions) resolve through the same runtime
// agent map — `default_agents_with_familiars_and_config` — so they share a
// single command. `/familiar` absorbs the former `/agent` (which had
// absorbed `/agents` and `/managed-agents`, issue #73); `agent` stays as an
// ergonomic alias while the removed slash roots point users here.
//
// Switching updates settings.json AND live-swaps app.config so the mascot
// changes immediately; the TUI main loop also activates the familiar's
// agent definition, which re-filters the tool list to its access tier.

/// Return daemon-declared familiars from `~/.coven/familiars.toml` as
/// `(id, description, resolved access tier)` rows.
fn current_familiar_roster() -> Vec<(String, String, &'static str)> {
    let mut out: Vec<(String, String, &'static str)> = Vec::new();

    if let Some(daemon) = claurst_core::coven_shared::load_familiars() {
        for f in daemon {
            let desc = format_daemon_familiar(&f);
            let access = f.resolved_access();
            out.push((f.id, desc, access));
        }
    }
    out
}

/// The true runtime agent map: built-ins, workspace agents, and familiars
/// merged with the security precedence the query loop actually uses
/// (reserved built-in and familiar ids cannot be shadowed by settings).
fn merged_runtime_agents(
    ctx: &CommandContext,
) -> std::collections::HashMap<String, claurst_core::AgentDefinition> {
    claurst_core::coven_shared::default_agents_with_familiars_and_config(&ctx.config.agents)
}

/// Details for one entry of the runtime agent map, familiar-aware.
fn format_agent_detail(
    name: &str,
    def: &claurst_core::AgentDefinition,
    roster: &[(String, String, &'static str)],
) -> String {
    let is_familiar = roster.iter().any(|(id, _, _)| id == name);
    let mut output = if is_familiar {
        format!("Familiar: {}\n", name)
    } else {
        format!("Agent: @{}\n", name)
    };
    if let Some(ref desc) = def.description {
        output.push_str(&format!("Description: {}\n", desc));
    }
    output.push_str(&format!("Access: {}\n", def.access));
    if let Some(ref model) = def.model {
        output.push_str(&format!("Model: {}\n", model));
    }
    if let Some(t) = def.max_turns {
        output.push_str(&format!("Max turns: {}\n", t));
    }
    if let Some(ref color) = def.color {
        output.push_str(&format!("Color: {}\n", color));
    }
    if let Some(ref prompt) = def.prompt {
        output.push_str(&format!("\nSystem prompt prefix:\n  {}\n", prompt));
    }
    if is_familiar {
        output.push_str(&format!("\nActivate: /familiar {}", name));
    } else {
        output.push_str(&format!("\nTo activate: coven-code --agent {}", name));
    }
    output
}

/// The bare `/familiar` overview: current familiar, roster (with access
/// tiers), and the remaining agents from the true runtime map.
fn familiar_overview(ctx: &CommandContext) -> String {
    let roster = current_familiar_roster();
    let from_daemon = claurst_core::coven_shared::coven_home().is_some() && !roster.is_empty();
    let current = current_familiar_display(ctx.config.familiar.as_deref(), &roster);
    let auto_hint = infer_familiar_from_env()
        .map(|f| format!(" (auto-detect suggests: {})", f))
        .unwrap_or_default();

    let mut out = format!("Current familiar: {}{}\n", current, auto_hint);

    if roster.is_empty() {
        out.push_str(
            "\nNo familiars saved. Define them in ~/.coven/familiars.toml (Coven daemon).\n",
        );
    } else {
        let source = if from_daemon {
            " (from ~/.coven/familiars.toml)"
        } else {
            ""
        };
        out.push_str(&format!("\nRoster{}:\n", source));
        for (name, desc, access) in &roster {
            let marker = if name == current { " ◀" } else { "" };
            out.push_str(&format!("  {:<8} {}  [{}]{}\n", name, desc, access, marker));
        }
    }

    // Agents from the same runtime map, minus roster ids already shown.
    let agents = merged_runtime_agents(ctx);
    let roster_ids: std::collections::HashSet<&str> =
        roster.iter().map(|(id, _, _)| id.as_str()).collect();
    let mut keys: Vec<&String> = agents
        .iter()
        .filter(|(k, d)| d.visible && !roster_ids.contains(k.as_str()))
        .map(|(k, _)| k)
        .collect();
    keys.sort();
    if !keys.is_empty() {
        out.push_str("\nAgents:\n");
        for name in keys {
            let def = &agents[name];
            out.push_str(&format!(
                "  @{:<10} {}  [{}]\n",
                name,
                def.description.as_deref().unwrap_or(""),
                def.access,
            ));
        }
    }

    out.push_str(
        "\nSwitch familiar: /familiar <name> · Details: /familiar info <name>\n\
         Manage agents: /familiar list|create|edit|delete · Architecture: /familiar managed",
    );
    out
}

fn format_daemon_familiar(f: &claurst_core::coven_shared::CovenFamiliar) -> String {
    let emoji = f.emoji.as_deref().unwrap_or("").trim();
    let role = f.role.as_deref().unwrap_or("").trim();
    let desc = f.description.as_deref().unwrap_or("").trim();
    let mut parts: Vec<String> = Vec::new();
    if !emoji.is_empty() {
        parts.push(emoji.to_string());
    }
    let tail = match (role.is_empty(), desc.is_empty()) {
        (true, true) => f.display_name.clone().unwrap_or_else(|| f.id.clone()),
        (false, true) => role.to_string(),
        (true, false) => desc.to_string(),
        (false, false) => format!("{} — {}", role, desc),
    };
    parts.push(tail);
    parts.join(" ")
}

fn current_familiar_display<'a>(
    configured: Option<&'a str>,
    roster: &'a [(String, String, &'static str)],
) -> &'a str {
    match configured {
        Some(current) if roster.iter().any(|(name, _, _)| name == current) => current,
        _ => "none",
    }
}

/// Infer a familiar from the system username using the saved Coven roster.
fn infer_familiar_from_env() -> Option<String> {
    let user = std::env::var("USER")
        .or_else(|_| std::env::var("USERNAME"))
        .ok()?;
    let user_lc = user.to_lowercase();
    claurst_core::coven_shared::load_familiars().and_then(|familiars| {
        familiars.into_iter().find_map(|fam| {
            if user_lc.contains(&fam.id.to_lowercase()) {
                return Some(fam.id);
            }
            if let Some(display_name) = &fam.display_name {
                if user_lc.contains(&display_name.to_lowercase()) {
                    return Some(fam.id);
                }
            }
            None
        })
    })
}

/// Refusal message when the Coven daemon owns the roster file.
fn daemon_owned_refusal() -> CommandResult {
    CommandResult::Error(
        "Familiars are managed by the running Coven daemon — add, rename, or remove them \
         through the daemon. coven-code only writes ~/.coven/familiars.toml in standalone mode."
            .to_string(),
    )
}

/// `/familiar new <id> [display name...]` — create a standalone familiar.
fn familiar_new(rest: &str) -> CommandResult {
    let mut parts = rest.splitn(2, char::is_whitespace);
    let id = parts.next().unwrap_or("").trim();
    if id.is_empty() {
        return CommandResult::Error("Usage: /familiar new <id> [display name]".to_string());
    }
    if !claurst_core::coven_shared::can_write_familiars() {
        return daemon_owned_refusal();
    }
    let display = parts.next().map(str::trim).filter(|s| !s.is_empty());
    let fam = claurst_core::coven_shared::CovenFamiliar {
        id: id.to_string(),
        display_name: display.map(str::to_string),
        emoji: None,
        role: None,
        description: None,
        pronouns: None,
        access: Some(claurst_core::coven_shared::DEFAULT_FAMILIAR_ACCESS.to_string()),
        model: None,
    };
    match claurst_core::coven_shared::create_familiar(fam) {
        Ok(()) => CommandResult::Message(format!(
            "Created familiar '{id}' (access: {}). Edit ~/.coven/familiars.toml to customize, \
             then switch with /familiar {id}.",
            claurst_core::coven_shared::DEFAULT_FAMILIAR_ACCESS,
        )),
        Err(e) => CommandResult::Error(format!("Could not create familiar: {e}")),
    }
}

/// `/familiar remove <id>` — delete a standalone familiar. Clears the active
/// familiar too if it was the one removed.
fn familiar_remove(rest: &str, ctx: &CommandContext) -> CommandResult {
    let id = rest.trim();
    if id.is_empty() {
        return CommandResult::Error("Usage: /familiar remove <id>".to_string());
    }
    if !claurst_core::coven_shared::can_write_familiars() {
        return daemon_owned_refusal();
    }
    match claurst_core::coven_shared::remove_familiar(id) {
        Ok(removed) => {
            let was_active = ctx
                .config
                .familiar
                .as_deref()
                .map(|a| a.eq_ignore_ascii_case(&removed.id))
                .unwrap_or(false);
            if was_active {
                let _ = save_settings_mutation(|s| s.config.familiar = None);
                let mut new_config = ctx.config.clone();
                new_config.familiar = None;
                return CommandResult::ConfigChangeMessage(
                    new_config,
                    format!("Removed familiar '{}' (was active — cleared).", removed.id),
                );
            }
            CommandResult::Message(format!("Removed familiar '{}'.", removed.id))
        }
        Err(e) => CommandResult::Error(format!("Could not remove familiar: {e}")),
    }
}

/// `/familiar rename <old> <new>` — rename a standalone familiar's id.
fn familiar_rename(rest: &str) -> CommandResult {
    let mut parts = rest.split_whitespace();
    let (old_id, new_id) = (parts.next(), parts.next());
    let (Some(old_id), Some(new_id)) = (old_id, new_id) else {
        return CommandResult::Error("Usage: /familiar rename <old-id> <new-id>".to_string());
    };
    if !claurst_core::coven_shared::can_write_familiars() {
        return daemon_owned_refusal();
    }
    match claurst_core::coven_shared::rename_familiar(old_id, new_id) {
        Ok(()) => CommandResult::Message(format!("Renamed familiar '{old_id}' → '{new_id}'.")),
        Err(e) => CommandResult::Error(format!("Could not rename familiar: {e}")),
    }
}

#[async_trait]
impl SlashCommand for HandoffCommand {
    fn name(&self) -> &str {
        "handoff"
    }

    fn hidden(&self) -> bool {
        true
    }

    fn description(&self) -> &str {
        "Hand work to a familiar in the TUI"
    }

    async fn execute(&self, _args: &str, _ctx: &mut CommandContext) -> CommandResult {
        CommandResult::Silent
    }
}

#[cfg(feature = "steer")]
#[async_trait]
impl SlashCommand for SteerCommand {
    fn name(&self) -> &str {
        "steer"
    }

    fn hidden(&self) -> bool {
        true
    }

    fn description(&self) -> &str {
        "Queue guidance for the running turn in the TUI"
    }

    async fn execute(&self, _args: &str, _ctx: &mut CommandContext) -> CommandResult {
        CommandResult::Silent
    }
}

#[async_trait]
impl SlashCommand for FamiliarCommand {
    fn name(&self) -> &str {
        "familiar"
    }

    fn description(&self) -> &str {
        "Your familiar & agents — switch persona, inspect, and manage"
    }
    fn aliases(&self) -> Vec<&str> {
        vec!["familiars", "agent"]
    }
    fn help(&self) -> &str {
        "Usage: /familiar [name | incant ... | whisper <question> | handoff <name> | info <name> | list|create|edit|delete [name] | managed ... | clear | wipe-roster | auto]\n\n\
         One surface for familiars and agents — both resolve through the same\n\
         runtime agent map and access-tier security under the hood.\n\n\
         /familiar                  Current familiar, roster, and agents (with access tiers)\n\
         /familiar <name>           Switch familiar — persists and applies the persona's\n\
                                    agent definition + tool access immediately\n\
         /familiar <agent>          Details for a built-in or workspace agent\n\
         /familiar incant ...       Change the model's speech incantation\n\
         /familiar whisper <text>   Ask a side question without history\n\
         /familiar handoff <name>   Hand the current work to a familiar in the TUI\n\
         /familiar account <name> [provider/id|default]   Inspect or change its account\n\
         /familiar info <name>      Details for any familiar or agent\n\
         /familiar list|create|edit|delete [name]   Manage workspace agents\n\
         /familiar new <id> [name]  Create a familiar (standalone; writes ~/.coven/familiars.toml)\n\
         /familiar rename <old> <new>   Rename a familiar (standalone)\n\
         /familiar remove <id>      Delete a familiar (standalone)\n\
         /familiar managed ...      Manager-executor architecture (presets, budget)\n\
         /familiar clear            Step back to no active familiar (alias: reset)\n\
         /familiar wipe-roster      DESTRUCTIVE — delete saved familiars + workspace\n\
                                    agents. Requires `wipe-roster confirm` (alias: reset-roster)\n\
         /familiar auto             Infer your familiar from the system username\n\n\
         Roster lives in ~/.coven/familiars.toml (Coven daemon). In the TUI,\n\
         bare /familiar opens the visual menu and F2 is the quick switcher."
    }

    async fn execute(&self, args: &str, ctx: &mut CommandContext) -> CommandResult {
        let trimmed = args.trim();
        let (head, rest) = grouped_commands::split_subcommand(trimmed);

        match head {
            "account" => {
                use claurst_core::accounts::FamiliarAccount;
                let mut args = rest.split_whitespace();
                let Some(familiar) = args.next() else {
                    return CommandResult::Message("Usage: /familiar account <familiar> [<provider>/<profile-id>|default]. See /account list --viable.".into());
                };
                let familiar = familiar.to_lowercase();
                if !current_familiar_roster()
                    .iter()
                    .any(|(id, _, _)| id.eq_ignore_ascii_case(&familiar))
                {
                    return CommandResult::Error(
                        "Unknown familiar. Run /familiar to see the roster.".into(),
                    );
                }
                let selection = args.next();
                if args.next().is_some() {
                    return CommandResult::Error(
                        "Specify exactly one provider/profile-id or default.".into(),
                    );
                }
                let result = match selection {
                    None => match FamiliarAccount::load(&familiar) {
                        Ok(Some(account)) => {
                            let status = if account.eligible().await {
                                "locally eligible"
                            } else {
                                "unavailable; select another account"
                            };
                            Ok(format!(
                                "{familiar} uses {}/{} ({status}).",
                                account.provider, account.id
                            ))
                        }
                        Ok(None) => Ok(format!("{familiar} uses the session default.")),
                        Err(e) => Err(e),
                    },
                    Some("default") => FamiliarAccount::clear(&familiar)
                        .map(|()| format!("{familiar} uses the session default.")),
                    Some(value) => {
                        let Some((provider, id)) = value.split_once('/') else {
                            return CommandResult::Error(
                                "Use a provider-qualified ID from /account list --viable.".into(),
                            );
                        };
                        let account = FamiliarAccount {
                            provider: provider.to_owned(),
                            id: id.to_owned(),
                        };
                        if !account.eligible().await {
                            return CommandResult::Error(
                                "Account unavailable. Choose an ID from /account list --viable."
                                    .into(),
                            );
                        }
                        account.save(&familiar).map(|()| format!("{familiar} uses {value} for the next turn. Select a {provider} model with /model."))
                    }
                };
                return match result {
                    Ok(message) => CommandResult::Message(message),
                    Err(e) => CommandResult::Error(format!("Familiar account: {e}")),
                };
            }
            "incant" => return IncantCommand.execute(rest, ctx).await,
            "whisper" => return BtwCommand.execute(rest, ctx).await,
            "handoff" => return CommandResult::Silent,
            // Workspace agent management (absorbed from /agents via /agent).
            // The list reads live familiar statuses from the daemon, off the
            // loop's thread (#580).
            "list" => {
                return CommandResult::DaemonListing(DaemonListing::Agents {
                    working_dir: ctx.working_dir.clone(),
                })
            }
            "create" | "edit" | "delete" => {
                return execute_named_command_from_slash("agents", trimmed, ctx);
            }
            // Manager-executor architecture (absorbed from /managed-agents).
            "managed" => return ManagedAgentsCommand.execute(rest, ctx).await,
            // The old `/agents reset` roster wipe. `/familiar reset`/`clear`
            // clears the active familiar instead, so the destructive variant
            // gets an explicit, unambiguous name AND a confirmation gate —
            // `reset` and `reset-roster` are one keystroke apart and the latter
            // is irreversible.
            "reset-roster" | "wipe-roster" => {
                let confirmed = matches!(
                    rest.trim().to_lowercase().as_str(),
                    "confirm" | "yes" | "--yes" | "-y"
                );
                if !confirmed {
                    return CommandResult::Message(
                        "\u{26a0} /familiar wipe-roster is destructive. It deletes \
                         ~/.coven/familiars.toml, removes workspace agents \
                         (.coven-code/agents/*.md), and clears your active familiar.\n\n\
                         Re-run `/familiar wipe-roster confirm` to proceed.\n\
                         To simply step back to no active familiar, use `/familiar clear`."
                            .to_string(),
                    );
                }
                return execute_named_command_from_slash("agents", "reset", ctx);
            }
            "info" => {
                if rest.is_empty() {
                    return CommandResult::Error("Usage: /familiar info <name>".to_string());
                }
                let agents = merged_runtime_agents(ctx);
                let roster = current_familiar_roster();
                let key = rest.to_lowercase();
                return match agents.get(&key) {
                    Some(def) => CommandResult::Message(format_agent_detail(&key, def, &roster)),
                    None => CommandResult::Error(format!(
                        "Unknown familiar or agent '{}'. Run /familiar to see what's available.",
                        rest
                    )),
                };
            }
            // Standalone-only roster writes. When the Coven daemon is running it
            // owns ~/.coven/familiars.toml, so these refuse and defer to it.
            "new" => return familiar_new(rest),
            "remove" => return familiar_remove(rest, ctx),
            "rename" => return familiar_rename(rest),
            _ => {}
        }

        let arg = trimmed.to_lowercase();
        let roster = current_familiar_roster();

        if arg.is_empty() || arg == "status" {
            return CommandResult::Message(familiar_overview(ctx));
        }

        // Resolve switch target. `clear` is the preferred, unambiguous name
        // for stepping back to no active familiar; `reset` is kept as an alias.
        let target = if arg == "reset" || arg == "clear" {
            None
        } else if arg == "auto" {
            match infer_familiar_from_env() {
                Some(familiar) => Some(familiar),
                None => {
                    return CommandResult::Error(
                        "Could not infer a familiar from USER/USERNAME and the saved roster."
                            .to_string(),
                    );
                }
            }
        } else if roster.iter().any(|(n, _, _)| n == &arg) {
            Some(arg.clone())
        } else {
            // Not a roster familiar — fall back to agent details from the
            // true runtime map (the old /agent <name> behavior).
            let agents = merged_runtime_agents(ctx);
            if let Some(def) = agents.get(&arg) {
                return CommandResult::Message(format_agent_detail(&arg, def, &roster));
            }
            let names: Vec<&str> = roster.iter().map(|(n, _, _)| n.as_str()).collect();
            return CommandResult::Error(if names.is_empty() {
                format!(
                    "Unknown familiar or agent '{}'. Run /familiar to see what's available.",
                    arg
                )
            } else {
                format!(
                    "Unknown familiar or agent '{}'. Familiars: {}. Run /familiar for agents.",
                    arg,
                    names.join(", ")
                )
            });
        };

        // Persist to settings.json.
        let target_clone = target.clone();
        if let Err(e) = save_settings_mutation(|s| s.config.familiar = target_clone) {
            return CommandResult::Error(format!("Failed to save familiar: {}", e));
        }

        // Live-swap config so render picks it up immediately. The TUI main
        // loop reacts to the familiar change by activating the matching
        // agent definition and re-filtering tools to its access tier.
        let mut new_config = ctx.config.clone();
        new_config.familiar = target.clone();

        let msg = match &target {
            Some(name) => {
                let (desc, access) = roster
                    .iter()
                    .find(|(n, _, _)| n == name)
                    .map(|(_, d, a)| (d.as_str(), *a))
                    .unwrap_or(("", claurst_core::coven_shared::DEFAULT_FAMILIAR_ACCESS));
                format!(
                    "Familiar set to {} — {} [{}]. Persona and tool access applied.",
                    name, desc, access
                )
            }
            None => "Familiar cleared — no active persona.".to_string(),
        };

        CommandResult::ConfigChangeMessage(new_config, msg)
    }
}

// ---- /managed-agents -----------------------------------------------------

#[async_trait]
impl SlashCommand for ManagedAgentsCommand {
    fn name(&self) -> &str {
        "managed-agents"
    }
    fn hidden(&self) -> bool {
        true
    }
    fn description(&self) -> &str {
        "Configure and manage the manager-executor agent architecture"
    }
    fn help(&self) -> &str {
        "Usage: /managed-agents [subcommand]\n\n\
         Subcommands:\n\
           (none) | status                        — show current config\n\
           presets                                — list built-in presets\n\
           preset <name>                          — apply a named preset\n\
           setup                                  — show setup instructions\n\
           configure manager-model <value>        — set manager model\n\
           configure executor-model <value>       — set executor model\n\
           configure executor-turns <n>           — set executor max turns\n\
           configure concurrent <n>               — set max concurrent executors\n\
           configure isolation on|off             — set executor isolation\n\
           configure budget-split shared|percentage:<pct>|fixed:<mgr>:<exe>\n\
           budget <amount>                        — set total budget in USD (0 to clear)\n\
           enable                                 — enable managed agents\n\
           disable                                — disable managed agents\n\
           reset                                  — remove config entirely"
    }

    async fn execute(&self, args: &str, ctx: &mut CommandContext) -> CommandResult {
        use claurst_core::{builtin_managed_agent_presets, BudgetSplitPolicy, ManagedAgentConfig};

        let args = args.trim();

        // Helper to format current config as status string
        fn format_status(cfg: &Option<ManagedAgentConfig>) -> String {
            match cfg {
                None => {
                    "Managed Agents: NOT CONFIGURED\n\nRun /managed-agents setup to get started."
                        .to_string()
                }
                Some(c) => {
                    let state = if c.enabled {
                        "ACTIVE"
                    } else {
                        "CONFIGURED but inactive"
                    };
                    let budget_str = match c.total_budget_usd {
                        Some(b) => format!("${:.2} total", b),
                        None => "no cap".to_string(),
                    };
                    let split_str = match &c.budget_split {
                        BudgetSplitPolicy::SharedPool => "shared pool".to_string(),
                        BudgetSplitPolicy::Percentage { manager_pct } => {
                            format!("{}% manager", manager_pct)
                        }
                        BudgetSplitPolicy::FixedCaps {
                            manager_usd,
                            executor_usd,
                        } => {
                            format!("${:.2} mgr / ${:.2} exe", manager_usd, executor_usd)
                        }
                    };
                    let preset = c.preset_name.as_deref().unwrap_or("custom");
                    let isolation = if c.executor_isolation { "on" } else { "off" };
                    format!(
                        "Managed Agents: {}\n  Manager:    {}\n  Executor:   {}\n  Preset:     {}\n  Budget:     {}  |  split: {}\n  Exec limits: {} turns, {} concurrent, isolation: {}\n\nRun /managed-agents <subcommand> — presets | setup | configure | enable | disable | budget | reset",
                        state,
                        c.manager_model,
                        c.executor_model,
                        preset,
                        budget_str,
                        split_str,
                        c.executor_max_turns,
                        c.max_concurrent_executors,
                        isolation,
                    )
                }
            }
        }

        if args.is_empty() || args == "status" {
            return CommandResult::Message(format_status(&ctx.config.managed_agents));
        }

        if args == "presets" {
            let presets = builtin_managed_agent_presets();
            let mut out = "Built-in managed agent presets:\n\n".to_string();
            for p in &presets {
                out.push_str(&format!(
                    "  {:<28} — {}\n    Manager:  {}\n    Executor: {}\n\n",
                    p.name, p.description, p.manager_model, p.executor_model
                ));
            }
            out.push_str("Use: /managed-agents preset <name> to apply a preset.");
            return CommandResult::Message(out);
        }

        if args == "setup" {
            let presets = builtin_managed_agent_presets();
            let mut out = "Managed Agents Setup\n\nQuickstart — apply a preset:\n\n".to_string();
            for p in &presets {
                out.push_str(&format!(
                    "  /managed-agents preset {}\n    {}\n\n",
                    p.name, p.description
                ));
            }
            out.push_str("\nOr configure manually:\n  /managed-agents configure manager-model <provider/model>\n  /managed-agents configure executor-model <provider/model>\n  /managed-agents enable\n\nModel format: provider/model (e.g. anthropic/claude-opus-4-6, openai/gpt-4o, google/gemini-2.5-flash)\nAny provider registered in the ProviderRegistry can be used.");
            return CommandResult::Message(out);
        }

        if let Some(preset_name) = args.strip_prefix("preset ").map(str::trim) {
            let presets = builtin_managed_agent_presets();
            let found = presets
                .iter()
                .find(|p| p.name.eq_ignore_ascii_case(preset_name));
            match found {
                None => {
                    let names: Vec<&str> = presets.iter().map(|p| p.name).collect();
                    return CommandResult::Error(format!(
                        "Unknown preset '{}'. Available: {}",
                        preset_name,
                        names.join(", ")
                    ));
                }
                Some(p) => {
                    let new_cfg = ManagedAgentConfig {
                        enabled: true,
                        manager_model: p.manager_model.to_string(),
                        executor_model: p.executor_model.to_string(),
                        executor_max_turns: p.executor_max_turns,
                        max_concurrent_executors: p.max_concurrent_executors,
                        budget_split: BudgetSplitPolicy::SharedPool,
                        total_budget_usd: None,
                        preset_name: Some(p.name.to_string()),
                        executor_isolation: false,
                    };
                    let name = p.name.to_string();
                    if let Err(e) = save_settings_mutation(|settings| {
                        settings.managed_agents = Some(new_cfg.clone());
                        settings.config.managed_agents = Some(new_cfg.clone());
                    }) {
                        return CommandResult::Error(format!("Failed to save: {}", e));
                    }
                    let mut new_config = ctx.config.clone();
                    new_config.managed_agents = Some(new_cfg);
                    return CommandResult::ConfigChangeMessage(
                        new_config,
                        format!("Applied preset '{}'. Managed agents ENABLED.", name),
                    );
                }
            }
        }

        if let Some(rest) = args.strip_prefix("configure ").map(str::trim) {
            let mut cfg = ctx
                .config
                .managed_agents
                .clone()
                .unwrap_or(ManagedAgentConfig {
                    enabled: false,
                    manager_model: String::new(),
                    executor_model: String::new(),
                    executor_max_turns: 10,
                    max_concurrent_executors: 4,
                    budget_split: BudgetSplitPolicy::SharedPool,
                    total_budget_usd: None,
                    preset_name: None,
                    executor_isolation: false,
                });

            if let Some(val) = rest.strip_prefix("manager-model ").map(str::trim) {
                cfg.manager_model = val.to_string();
                cfg.preset_name = None;
            } else if let Some(val) = rest.strip_prefix("executor-model ").map(str::trim) {
                cfg.executor_model = val.to_string();
                cfg.preset_name = None;
            } else if let Some(val) = rest.strip_prefix("executor-turns ").map(str::trim) {
                match val.parse::<u32>() {
                    Ok(n) => cfg.executor_max_turns = n,
                    Err(_) => return CommandResult::Error(format!("Invalid number: '{}'", val)),
                }
            } else if let Some(val) = rest.strip_prefix("concurrent ").map(str::trim) {
                match val.parse::<u32>() {
                    Ok(n) => cfg.max_concurrent_executors = n,
                    Err(_) => return CommandResult::Error(format!("Invalid number: '{}'", val)),
                }
            } else if let Some(val) = rest.strip_prefix("isolation ").map(str::trim) {
                match val {
                    "on" => cfg.executor_isolation = true,
                    "off" => cfg.executor_isolation = false,
                    _ => return CommandResult::Error("Use 'on' or 'off'".to_string()),
                }
            } else if let Some(val) = rest.strip_prefix("budget-split ").map(str::trim) {
                if val == "shared" {
                    cfg.budget_split = BudgetSplitPolicy::SharedPool;
                } else if let Some(pct_str) = val.strip_prefix("percentage:") {
                    match pct_str.parse::<u8>() {
                        Ok(pct) => {
                            cfg.budget_split = BudgetSplitPolicy::Percentage { manager_pct: pct }
                        }
                        Err(_) => {
                            return CommandResult::Error(format!(
                                "Invalid percentage: '{}'",
                                pct_str
                            ))
                        }
                    }
                } else if let Some(caps_str) = val.strip_prefix("fixed:") {
                    let parts: Vec<&str> = caps_str.splitn(2, ':').collect();
                    if parts.len() == 2 {
                        match (parts[0].parse::<f64>(), parts[1].parse::<f64>()) {
                            (Ok(m), Ok(e)) => {
                                cfg.budget_split = BudgetSplitPolicy::FixedCaps {
                                    manager_usd: m,
                                    executor_usd: e,
                                }
                            }
                            _ => {
                                return CommandResult::Error(
                                    "Invalid fixed caps format. Use fixed:<manager>:<executor>"
                                        .to_string(),
                                )
                            }
                        }
                    } else {
                        return CommandResult::Error(
                            "Invalid fixed caps format. Use fixed:<manager>:<executor>".to_string(),
                        );
                    }
                } else {
                    return CommandResult::Error(
                        "Use: shared | percentage:<pct> | fixed:<manager>:<executor>".to_string(),
                    );
                }
            } else {
                return CommandResult::Error(format!(
                    "Unknown configure option: '{}'\nOptions: manager-model, executor-model, executor-turns, concurrent, isolation, budget-split",
                    rest
                ));
            }

            if let Err(e) = save_settings_mutation(|settings| {
                settings.managed_agents = Some(cfg.clone());
                settings.config.managed_agents = Some(cfg.clone());
            }) {
                return CommandResult::Error(format!("Failed to save: {}", e));
            }
            let mut new_config = ctx.config.clone();
            new_config.managed_agents = Some(cfg);
            return CommandResult::ConfigChangeMessage(
                new_config,
                "Managed agents configuration updated.".to_string(),
            );
        }

        if let Some(amount_str) = args.strip_prefix("budget ").map(str::trim) {
            match amount_str.parse::<f64>() {
                Err(_) => return CommandResult::Error(format!("Invalid amount: '{}'", amount_str)),
                Ok(amount) => {
                    let mut cfg = match ctx.config.managed_agents.clone() {
                        None => {
                            return CommandResult::Error(
                                "No managed agents config. Run /managed-agents setup first."
                                    .to_string(),
                            )
                        }
                        Some(c) => c,
                    };
                    cfg.total_budget_usd = if amount <= 0.0 { None } else { Some(amount) };
                    if let Err(e) = save_settings_mutation(|settings| {
                        settings.managed_agents = Some(cfg.clone());
                        settings.config.managed_agents = Some(cfg.clone());
                    }) {
                        return CommandResult::Error(format!("Failed to save: {}", e));
                    }
                    let mut new_config = ctx.config.clone();
                    let msg = if amount <= 0.0 {
                        "Budget cap cleared.".to_string()
                    } else {
                        format!("Budget set to ${:.2}.", amount)
                    };
                    new_config.managed_agents = Some(cfg);
                    return CommandResult::ConfigChangeMessage(new_config, msg);
                }
            }
        }

        if args == "enable" {
            let mut cfg = match ctx.config.managed_agents.clone() {
                None => {
                    return CommandResult::Error(
                        "No managed agents config. Run /managed-agents setup first.".to_string(),
                    )
                }
                Some(c) => c,
            };
            if cfg.manager_model.is_empty() || cfg.executor_model.is_empty() {
                return CommandResult::Error(
                    "manager_model and executor_model must be set before enabling.".to_string(),
                );
            }
            cfg.enabled = true;
            if let Err(e) = save_settings_mutation(|settings| {
                settings.managed_agents = Some(cfg.clone());
                settings.config.managed_agents = Some(cfg.clone());
            }) {
                return CommandResult::Error(format!("Failed to save: {}", e));
            }
            let mut new_config = ctx.config.clone();
            new_config.managed_agents = Some(cfg);
            return CommandResult::ConfigChangeMessage(
                new_config,
                "Managed agents ENABLED.".to_string(),
            );
        }

        if args == "disable" {
            let mut cfg = match ctx.config.managed_agents.clone() {
                None => return CommandResult::Error("No managed agents config.".to_string()),
                Some(c) => c,
            };
            cfg.enabled = false;
            if let Err(e) = save_settings_mutation(|settings| {
                settings.managed_agents = Some(cfg.clone());
                settings.config.managed_agents = Some(cfg.clone());
            }) {
                return CommandResult::Error(format!("Failed to save: {}", e));
            }
            let mut new_config = ctx.config.clone();
            new_config.managed_agents = Some(cfg);
            return CommandResult::ConfigChangeMessage(
                new_config,
                "Managed agents disabled.".to_string(),
            );
        }

        if args == "reset" {
            if let Err(e) = save_settings_mutation(|settings| {
                settings.managed_agents = None;
                settings.config.managed_agents = None;
            }) {
                return CommandResult::Error(format!("Failed to save: {}", e));
            }
            let mut new_config = ctx.config.clone();
            new_config.managed_agents = None;
            return CommandResult::ConfigChangeMessage(
                new_config,
                "Managed agents configuration removed.".to_string(),
            );
        }

        CommandResult::Error(format!(
            "Unknown subcommand: '{}'\nRun /managed-agents to see usage.",
            args
        ))
    }
}

// ---------------------------------------------------------------------------
// /coven — substrate (daemon) control surface
// ---------------------------------------------------------------------------
//
// The `/coven` command lets users drive the local Coven daemon
// (`~/.coven/coven.sock`) from inside Coven Code without leaving the TUI.
// Read-only operations go through the in-process `DaemonClient`; mutating
// rituals that the daemon does not currently expose over HTTP (archive,
// summon, sacrifice, doctor, patch, pc, daemon lifecycle) shell out to the
// `coven` binary, matching the exact verbs `coven-cli`'s slash TUI uses.

fn coven_help_text() -> &'static str {
    "Usage: /coven <subcommand> [args]\n\
     \n\
     Status & lifecycle\n\
       /coven                          Daemon health + active session count\n\
       /coven status                   Same as /coven\n\
       /coven goal <objective>         Set or manage a durable autonomous goal\n\
       /coven capabilities             Daemon capability catalog (harness manifests)\n\
       /coven runtimes [--json]        List accepted runtime registry entries\n\
       /coven familiars                List familiar statuses\n\
       /coven doctor                   Detect installed harness CLIs\n\
       /coven daemon start|status|stop|restart\n\
     \n\
     Sessions (read-only)\n\
       /coven sessions [--all]         List active (or all) daemon sessions\n\
       /coven info <session-id>        Show full session record\n\
       /coven log <session-id>         Fetch the redacted log preview\n\
       /coven events <id> [--after N] [--limit M]   Stream a page of session events\n\
     \n\
     Sessions (live control)\n\
       /coven run <harness> <prompt>   Launch a new harness session\n\
       /coven send <session-id> <txt>  Forward input to a live session\n\
       /coven kill <session-id>        Terminate a live session\n\
       /coven attach <session-id>      Replay/follow a running session\n\
     \n\
     Session rituals\n\
       /coven summon <session-id>      Restore an archived session\n\
       /coven archive <session-id>     Archive a non-running session\n\
       /coven sacrifice <session-id>   Permanently delete a session\n\
     \n\
     Control plane\n\
       /coven actions <action> [json]  POST a control-plane action\n\
     \n\
     Coven Calls (delegation ledger)\n\
       /coven calls [--limit N]        Read ~/.coven/cave-coven-calls.json\n\
     \n\
     Parallel-work protocol\n\
       /coven claim acquire|release|status|heartbeat|canary [args]\n\
       /coven hooks-install            Install git hooks for the claim protocol\n\
     \n\
     Harness adapters & maintenance\n\
       /coven adapter list [--json]    List configured harness adapters\n\
       /coven adapter doctor [id]      Diagnose configured harness adapters\n\
       /coven adapter install <id>     Install a trusted local adapter recipe\n\
       /coven logs prune [--days N]\n\
       /coven wt <branch>|--list|--doctor|--prune-merged|--prune-stale [DAYS]\n\
     \n\
     Workflows\n\
       /coven patch [name] [issue]     Open the OpenClaw repair flow\n\
       /coven pc [status|top|disk|...] macOS system diagnostics\n\
     \n\
     /coven help                       Show this help"
}

/// Expected API version negotiated against `coven.daemon.v1`. Bump this
/// when coven-code is ready to talk to a newer daemon contract.
const COVEN_DAEMON_EXPECTED_API: &str = "coven.daemon.v1";

/// Render a [`DaemonError`] into a user-facing string. Offline errors are
/// rewritten to suggest `/coven daemon start`; other errors surface the
/// structured code so users can distinguish `session_not_live` from
/// `session_not_found` etc.
fn coven_render_error(err: &claurst_core::coven_shared::DaemonError) -> String {
    if err.is_offline() {
        return "Coven daemon offline. Try `/coven daemon start`.".to_string();
    }
    err.to_string()
}

fn coven_format_health(client: &claurst_core::coven_shared::DaemonClient) -> String {
    let mut out = String::new();
    if !client.is_online() {
        out.push_str("Coven daemon: offline\n");
        out.push_str("  Start it with `/coven daemon start` (or run `coven daemon start`).\n");
        return out;
    }
    match client.health() {
        Ok(h) => {
            out.push_str(&format!(
                "Coven daemon: online ({api}, coven {ver})\n",
                api = if h.api_version.is_empty() {
                    "unknown api"
                } else {
                    h.api_version.as_str()
                },
                ver = if h.coven_version.is_empty() {
                    "?"
                } else {
                    h.coven_version.as_str()
                },
            ));
            if !h.api_version.is_empty() && h.api_version != COVEN_DAEMON_EXPECTED_API {
                out.push_str(&format!(
                    "  warning: client expects {} — features may misbehave on this daemon.\n",
                    COVEN_DAEMON_EXPECTED_API
                ));
            }
            if let Some(pid) = h.pid {
                out.push_str(&format!("  pid: {pid}\n"));
            }
            if let Some(sock) = h.socket.as_deref() {
                out.push_str(&format!("  socket: {sock}\n"));
            }
            if let Some(started) = h.started_at.as_deref() {
                out.push_str(&format!("  started: {started}\n"));
            }
        }
        Err(e) => {
            out.push_str(&format!("Coven daemon: online (health unavailable: {e})\n"));
        }
    }
    match client.active_sessions() {
        Ok(sessions) => out.push_str(&format!(
            "  active sessions: {}\n",
            sessions.iter().filter(|s| s.is_live()).count()
        )),
        Err(e) => out.push_str(&format!("  active sessions: ? ({e})\n")),
    }
    out
}

fn coven_format_sessions(
    sessions: &[claurst_core::coven_shared::DaemonSession],
    include_archived: bool,
) -> String {
    if sessions.is_empty() {
        return if include_archived {
            "No sessions found in the daemon ledger.".to_string()
        } else {
            "No active daemon sessions. Launch one with `/coven run <harness> <prompt>`."
                .to_string()
        };
    }
    let mut out = String::new();
    out.push_str(&format!(
        "{:<36}  {:<8}  {:<10}  {}\n",
        "id", "harness", "status", "title"
    ));
    out.push_str(&format!("{}\n", "-".repeat(78)));
    for s in sessions {
        let title = if s.title.is_empty() {
            "(untitled)"
        } else {
            s.title.as_str()
        };
        let status = if s.archived_at.is_some() {
            "archived"
        } else {
            s.status.as_str()
        };
        out.push_str(&format!(
            "{:<36}  {:<8}  {:<10}  {}\n",
            s.id, s.harness, status, title
        ));
    }
    out
}

/// Read and pretty-print the Coven Calls delegation ledger written by
/// `coven-cli/src/coven_calls.rs`.  Returns a user-facing message —
/// either a rendered table of the most recent `limit` calls, or an
/// explanatory string when the file is missing/empty/unparsable.
///
/// The on-disk shape (camelCase JSON, ledger version 1) is:
/// `{ "version": 1, "calls": [ { id, callerFamiliarId, calleeFamiliarId,
/// request, status, createdAt, endedAt?, sessionId?, artifact? } ] }`.
fn coven_read_calls_ledger(limit: usize) -> String {
    let Some(home) = claurst_core::coven_shared::coven_home() else {
        return "Could not determine ~/.coven; is the daemon installed?".to_string();
    };
    let path = home.join("cave-coven-calls.json");
    let bytes = match std::fs::read(&path) {
        Ok(b) => b,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return format!(
                "No delegation ledger yet at {}. Familiars only write here once they cast a Coven Call.",
                path.display()
            );
        }
        Err(e) => return format!("Could not read {}: {e}", path.display()),
    };
    let value: serde_json::Value = match serde_json::from_slice(&bytes) {
        Ok(v) => v,
        Err(e) => return format!("Could not parse {}: {e}", path.display()),
    };
    let calls = match value.get("calls").and_then(|v| v.as_array()) {
        Some(c) if !c.is_empty() => c,
        _ => return "Delegation ledger is empty.".to_string(),
    };
    let total = calls.len();
    let take = limit.max(1).min(total);
    let mut out = String::new();
    out.push_str(&format!(
        "{:<8}  {:<8}  {:<10}  {:<20}  request\n",
        "caller", "callee", "status", "createdAt"
    ));
    out.push_str(&format!("{}\n", "-".repeat(78)));
    for call in calls.iter().rev().take(take) {
        let caller = call
            .get("callerFamiliarId")
            .and_then(|v| v.as_str())
            .unwrap_or("?");
        let callee = call
            .get("calleeFamiliarId")
            .and_then(|v| v.as_str())
            .unwrap_or("?");
        let status = call.get("status").and_then(|v| v.as_str()).unwrap_or("?");
        let created = call
            .get("createdAt")
            .and_then(|v| v.as_str())
            .unwrap_or("?");
        let request = call.get("request").and_then(|v| v.as_str()).unwrap_or("");
        let trimmed = if request.chars().count() > 36 {
            let s: String = request.chars().take(36).collect();
            format!("{s}…")
        } else {
            request.to_string()
        };
        out.push_str(&format!(
            "{:<8}  {:<8}  {:<10}  {:<20}  {}\n",
            caller, callee, status, created, trimmed
        ));
    }
    if take < total {
        out.push_str(&format!(
            "\n…showing {take} most recent of {total} calls. Use `/coven calls --limit N` to widen.\n"
        ));
    }
    out
}

#[cfg(test)]
fn coven_executable_names() -> Vec<String> {
    coven_executable_candidate_names("coven")
}

fn coven_executable_candidate_names(executable: &str) -> Vec<String> {
    #[cfg(target_os = "windows")]
    {
        let mut names = vec![executable.to_string()];
        if let Some(path_ext) = std::env::var_os("PATHEXT") {
            for ext in std::env::split_paths(&path_ext) {
                let ext = ext.to_string_lossy();
                let ext = ext.trim();
                if ext.is_empty() {
                    continue;
                }
                let suffix = if ext.starts_with('.') {
                    ext.to_ascii_lowercase()
                } else {
                    format!(".{}", ext.to_ascii_lowercase())
                };
                let candidate = format!("{executable}{suffix}");
                if !names
                    .iter()
                    .any(|name| name.eq_ignore_ascii_case(&candidate))
                {
                    names.push(candidate);
                }
            }
        }
        names
    }
    #[cfg(not(target_os = "windows"))]
    {
        vec![executable.to_string()]
    }
}

fn coven_executable_name_is_bare(executable: &str) -> bool {
    !executable.trim().is_empty()
        && !executable.contains('/')
        && !executable.contains('\\')
        && !executable.chars().any(char::is_whitespace)
}

fn coven_executable_in_dir(dir: &Path, executable: &str) -> Option<PathBuf> {
    if !coven_executable_name_is_bare(executable) {
        return None;
    }
    for name in coven_executable_candidate_names(executable) {
        let candidate = dir.join(name);
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

fn coven_path_entry_is_trusted(dir: &Path, cwd: Option<&Path>) -> bool {
    if !dir.is_absolute() {
        return false;
    }
    if let Some(cwd) = cwd {
        if let (Ok(canonical_dir), Ok(canonical_cwd)) = (dir.canonicalize(), cwd.canonicalize()) {
            return canonical_dir != canonical_cwd;
        }
    }
    true
}

fn coven_binary_from_path(path: Option<&std::ffi::OsStr>, cwd: Option<&Path>) -> Option<PathBuf> {
    coven_executable_from_path("coven", path, cwd)
}

fn coven_executable_from_path(
    executable: &str,
    path: Option<&std::ffi::OsStr>,
    cwd: Option<&Path>,
) -> Option<PathBuf> {
    let path = path?;
    for dir in std::env::split_paths(path) {
        if !coven_path_entry_is_trusted(&dir, cwd) {
            continue;
        }
        if let Some(candidate) = coven_executable_in_dir(&dir, executable) {
            return Some(candidate);
        }
    }
    None
}

fn coven_binary_path() -> Result<PathBuf, String> {
    if let Ok(current_exe) = std::env::current_exe() {
        if let Some(dir) = current_exe.parent() {
            if let Some(candidate) = coven_executable_in_dir(dir, "coven") {
                return Ok(candidate);
            }
        }
    }

    coven_binary_from_path(
        std::env::var_os("PATH").as_deref(),
        std::env::current_dir().ok().as_deref(),
    )
    .ok_or_else(|| {
        concat!(
            "Could not find a trusted `coven` binary. For security, /coven shell-outs ignore ",
            "the current directory and relative PATH entries. Install Coven in an absolute ",
            "PATH directory, or run the `coven` command directly from a trusted terminal."
        )
        .to_string()
    })
}

/// Spawn the `coven` binary with the given argv tail and capture stdout/stderr.
/// Returns the combined human-readable output (or an explanatory error if the
/// binary is missing).
fn coven_shell_out(args: &[&str]) -> String {
    let coven_bin = match coven_binary_path() {
        Ok(path) => path,
        Err(msg) => return msg,
    };
    let mut cmd = std::process::Command::new(coven_bin);
    cmd.args(args);
    match cmd.output() {
        Ok(out) => {
            let stdout = String::from_utf8_lossy(&out.stdout).to_string();
            let stderr = String::from_utf8_lossy(&out.stderr).to_string();
            let mut buf = String::new();
            if !stdout.is_empty() {
                buf.push_str(&stdout);
            }
            if !stderr.is_empty() {
                if !buf.is_empty() && !buf.ends_with('\n') {
                    buf.push('\n');
                }
                buf.push_str(&stderr);
            }
            if !out.status.success() {
                if !buf.is_empty() && !buf.ends_with('\n') {
                    buf.push('\n');
                }
                buf.push_str(&format!(
                    "(coven exited with status {})",
                    out.status.code().unwrap_or(-1)
                ));
            }
            if buf.is_empty() {
                "(no output)".to_string()
            } else {
                buf
            }
        }
        Err(e) => format!(
            "Could not launch the `coven` binary: {e}\n\
             Install it from https://github.com/OpenCoven/coven or `npm install -g @opencoven/cli`."
        ),
    }
}

fn coven_registry_runtime_installed(executable: &str) -> bool {
    coven_executable_from_path(
        executable,
        std::env::var_os("PATH").as_deref(),
        std::env::current_dir().ok().as_deref(),
    )
    .is_some()
}

#[derive(serde::Serialize)]
struct CovenRuntimeListing<'a> {
    id: &'a str,
    label: &'a str,
    version: &'a str,
    installed: bool,
    capabilities: BTreeMap<&'static str, bool>,
}

fn coven_runtimes_listing(json: bool) -> String {
    let registry = RegistryIndex::canonical();
    let mut listings = Vec::new();
    for id in registry.runtime_ids() {
        let entry = match registry.resolve_latest(id) {
            Ok(entry) => entry,
            Err(err) => {
                return format!("Could not resolve runtime `{id}` from canonical registry: {err}");
            }
        };
        let adapter = &entry.adapter;
        let installed = coven_registry_runtime_installed(&adapter.executable);
        let capabilities = adapter.capabilities.as_pairs().into_iter().collect();
        listings.push(CovenRuntimeListing {
            id,
            label: adapter.label.as_str(),
            version: entry.version.as_str(),
            installed,
            capabilities,
        });
    }

    if json {
        return match serde_json::to_string_pretty(&listings) {
            Ok(body) => body,
            Err(err) => format!("Could not serialize runtime registry listing: {err}"),
        };
    }

    let mut out = String::new();
    out.push_str("Accepted runtime registry\n");
    out.push_str(&format!(
        "{:<12}  {:<24}  {:<10}  {:<9}  capabilities\n",
        "id", "label", "version", "installed"
    ));
    out.push_str(&format!("{}\n", "-".repeat(82)));
    for listing in &listings {
        let installed = if listing.installed { "yes" } else { "no" };
        let capabilities = listing
            .capabilities
            .iter()
            .filter_map(|(name, enabled)| enabled.then_some(*name))
            .collect::<Vec<_>>();
        let capabilities = if capabilities.is_empty() {
            "baseline".to_string()
        } else {
            capabilities.join(", ")
        };
        out.push_str(&format!(
            "{:<12}  {:<24}  {:<10}  {:<9}  {}\n",
            listing.id, listing.label, listing.version, installed, capabilities
        ));
        if !listing.installed {
            let registry_entry = match registry.resolve_latest(listing.id) {
                Ok(entry) => entry,
                Err(_) => continue,
            };
            out.push_str(&format!(
                "  install: {}\n",
                registry_entry.adapter.install_hint
            ));
        }
    }
    out
}

fn coven_local_adapter_ids() -> Vec<String> {
    let Some(home) = claurst_core::coven_shared::coven_home() else {
        return Vec::new();
    };
    let adapters_dir = home.join("adapters");
    let Ok(entries) = std::fs::read_dir(adapters_dir) else {
        return Vec::new();
    };
    let mut ids = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_file() || path.extension().and_then(|ext| ext.to_str()) != Some("json") {
            continue;
        }
        if let Some(stem) = path.file_stem().and_then(|stem| stem.to_str()) {
            ids.push(stem.to_string());
        }
    }
    ids.sort();
    ids.dedup();
    ids
}

fn coven_known_harness_ids() -> BTreeSet<String> {
    let mut ids = BTreeSet::from(["claude".to_string(), "codex".to_string()]);
    let registry = RegistryIndex::canonical();
    ids.extend(registry.runtime_ids().into_iter().map(str::to_string));
    ids.extend(coven_local_adapter_ids());
    ids
}

fn coven_suggest_harness_id<'a>(harness: &str, ids: &'a BTreeSet<String>) -> Option<&'a str> {
    if harness.is_empty() {
        return None;
    }
    ids.iter().map(String::as_str).find(|id| {
        id.starts_with(harness)
            || harness.starts_with(*id)
            || id.contains(harness)
            || harness.contains(*id)
    })
}

fn coven_run_harness_validation_error(harness: &str) -> Option<String> {
    if matches!(harness, "claude" | "codex") {
        return None;
    }

    let registry = RegistryIndex::canonical();
    if let Ok(entry) = registry.resolve_latest(harness) {
        if coven_registry_runtime_installed(&entry.adapter.executable) {
            return None;
        }
        return Some(format!(
            "Runtime `{harness}` is accepted, but executable `{}` is not installed.\nInstall hint: {}",
            entry.adapter.executable, entry.adapter.install_hint
        ));
    }

    if coven_local_adapter_ids().iter().any(|id| id == harness) {
        return None;
    }

    let ids = coven_known_harness_ids();
    let mut msg = format!(
        "Unknown runtime `{harness}`.\nValid harness ids: {}",
        ids.iter().cloned().collect::<Vec<_>>().join(", ")
    );
    if let Some(suggestion) = coven_suggest_harness_id(harness, &ids) {
        msg.push_str(&format!("\nDid you mean `{suggestion}`?"));
        if let Ok(entry) = registry.resolve_latest(suggestion) {
            if !coven_registry_runtime_installed(&entry.adapter.executable) {
                msg.push_str(&format!(
                    "\nInstall hint for `{suggestion}`: {}",
                    entry.adapter.install_hint
                ));
            }
        }
    }
    Some(msg)
}

fn coven_adapter_manifest_paths() -> Vec<PathBuf> {
    let Some(home) = claurst_core::coven_shared::coven_home() else {
        return Vec::new();
    };
    let adapters_dir = home.join("adapters");
    let Ok(entries) = std::fs::read_dir(adapters_dir) else {
        return Vec::new();
    };
    let mut paths = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_file() && path.extension().and_then(|ext| ext.to_str()) == Some("json") {
            paths.push(path);
        }
    }
    paths.sort();
    paths
}

fn coven_file_label(path: &Path) -> String {
    path.file_name()
        .and_then(|name| name.to_str())
        .map(str::to_string)
        .unwrap_or_else(|| path.display().to_string())
}

fn coven_adapter_spec_validation_report() -> String {
    let paths = coven_adapter_manifest_paths();
    let mut adapter_count = 0usize;
    let mut violations = Vec::new();
    let mut notes = Vec::new();

    for path in paths {
        let label = coven_file_label(&path);
        let raw = match std::fs::read_to_string(&path) {
            Ok(raw) => raw,
            Err(err) => {
                violations.push(format!("{label}:\n  read error: {err}"));
                continue;
            }
        };
        let manifest = match AdapterManifest::from_json(&raw) {
            Ok(manifest) => manifest,
            Err(err) => {
                violations.push(format!("{label}:\n  parse error: {err}"));
                continue;
            }
        };
        if manifest.adapters.is_empty() {
            violations.push(format!(
                "{label}:\n  manifest [adapters]: manifest declares no adapters"
            ));
            continue;
        }
        for adapter in &manifest.adapters {
            adapter_count += 1;
            if adapter.capabilities.is_baseline() {
                notes.push(format!(
                    "{label}: {} capabilities: baseline (one-shot only)",
                    adapter.id
                ));
            }
            let errors = validate_adapter(adapter);
            if errors.is_empty() {
                continue;
            }
            let mut section = format!("{label}:");
            for error in errors {
                section.push_str(&format!("\n  {error}"));
            }
            violations.push(section);
        }
    }

    let mut out = String::new();
    out.push_str("Runtime adapter spec validation\n");
    if violations.is_empty() {
        out.push_str(&format!("spec: OK ({adapter_count} adapter(s))\n"));
    } else {
        out.push_str("spec violations:\n");
        for violation in violations {
            out.push_str(&violation);
            out.push('\n');
        }
    }
    for note in notes {
        out.push_str("  ");
        out.push_str(&note);
        out.push('\n');
    }
    out
}

#[async_trait]
impl SlashCommand for CovenCommand {
    fn name(&self) -> &str {
        "coven"
    }
    fn description(&self) -> &str {
        "Drive the local Coven daemon (sessions, harness runs, rituals)"
    }
    fn help(&self) -> &str {
        coven_help_text()
    }
    async fn execute(&self, args: &str, ctx: &mut CommandContext) -> CommandResult {
        use claurst_core::coven_shared::DaemonClient;

        let trimmed = args.trim();
        let mut parts = trimmed.splitn(2, char::is_whitespace);
        let sub = parts.next().unwrap_or("").trim();
        let rest = parts.next().unwrap_or("").trim();

        // /coven goal owns the retained durable-goal implementation.
        if sub == "goal" {
            return GoalCommand.execute(rest, ctx).await;
        }

        // No subcommand → status. Matches `coven` (default) UX in coven-cli.
        if sub.is_empty() || sub == "status" {
            match DaemonClient::new() {
                Some(_) => return CommandResult::DaemonListing(DaemonListing::Status),
                None => {
                    let not_found = match claurst_core::coven_shared::daemon_socket_path() {
                        Some(sock) => {
                            format!("Coven daemon socket not found at {}.", sock.display())
                        }
                        None => "Coven daemon socket not found: COVEN_HOME is unset or empty and \
                                 no home directory was found."
                            .to_string(),
                    };
                    return CommandResult::Message(format!(
                        "{not_found}\n\
                         Start it with `/coven daemon start` (or `coven daemon start`)."
                    ));
                }
            }
        }

        if sub == "help" || sub == "--help" || sub == "-h" {
            return CommandResult::Message(coven_help_text().to_string());
        }

        match sub {
            // Read-only listings — use the in-process client.
            // The daemon is asked off the loop's thread (#580).
            "sessions" => {
                let include_archived = rest.split_whitespace().any(|t| t == "--all" || t == "-a");
                if DaemonClient::new().is_none() {
                    return CommandResult::Message(
                        "Coven daemon offline. Try `/coven daemon start`.".to_string(),
                    );
                }
                CommandResult::DaemonListing(DaemonListing::Sessions { include_archived })
            }

            // Native-API verbs. The daemon's HTTP contract exposes these
            // directly, so we hit it in-process and bypass the shell-out
            // path entirely.
            "familiars" => {
                if DaemonClient::new().is_none() {
                    return CommandResult::Message(
                        "Coven daemon offline. Try `/coven daemon start`.".to_string(),
                    );
                }
                CommandResult::DaemonListing(DaemonListing::Familiars)
            }
            "log" => {
                if rest.is_empty() {
                    return CommandResult::Error("Usage: /coven log <session-id>".to_string());
                }
                if DaemonClient::new().is_none() {
                    return CommandResult::Message(
                        "Coven daemon offline. Try `/coven daemon start`.".to_string(),
                    );
                }
                CommandResult::DaemonListing(DaemonListing::Log {
                    id: rest.to_owned(),
                })
            }
            "send" => {
                let mut split = rest.splitn(2, char::is_whitespace);
                let id = split.next().unwrap_or("");
                let input = split.next().unwrap_or("").trim();
                if id.is_empty() || input.is_empty() {
                    return CommandResult::Error(
                        "Usage: /coven send <session-id> <text>".to_string(),
                    );
                }
                if DaemonClient::new().is_none() {
                    return CommandResult::Message(
                        "Coven daemon offline. Try `/coven daemon start`.".to_string(),
                    );
                }
                CommandResult::DaemonListing(DaemonListing::Send {
                    id: id.to_owned(),
                    input: input.to_owned(),
                })
            }
            "kill" => {
                if rest.is_empty() {
                    return CommandResult::Error("Usage: /coven kill <session-id>".to_string());
                }
                if DaemonClient::new().is_none() {
                    return CommandResult::Message(
                        "Coven daemon offline. Try `/coven daemon start`.".to_string(),
                    );
                }
                CommandResult::DaemonListing(DaemonListing::Kill {
                    id: rest.to_owned(),
                })
            }
            "capabilities" => {
                if DaemonClient::new().is_none() {
                    return CommandResult::Message(
                        "Coven daemon offline. Try `/coven daemon start`.".to_string(),
                    );
                }
                CommandResult::DaemonListing(DaemonListing::Capabilities)
            }
            "runtimes" => {
                let mut json = false;
                for token in rest.split_whitespace() {
                    if token == "--json" {
                        json = true;
                    } else {
                        return CommandResult::Error("Usage: /coven runtimes [--json]".to_string());
                    }
                }
                CommandResult::Message(coven_runtimes_listing(json))
            }
            "info" => {
                if rest.is_empty() {
                    return CommandResult::Error("Usage: /coven info <session-id>".to_string());
                }
                if DaemonClient::new().is_none() {
                    return CommandResult::Message(
                        "Coven daemon offline. Try `/coven daemon start`.".to_string(),
                    );
                }
                CommandResult::DaemonListing(DaemonListing::Info {
                    id: rest.to_owned(),
                })
            }
            "events" => {
                if rest.is_empty() {
                    return CommandResult::Error(
                        "Usage: /coven events <session-id> [--after N] [--limit M]".to_string(),
                    );
                }
                let mut tokens = rest.split_whitespace();
                let id = tokens.next().unwrap_or("");
                let mut after: Option<i64> = None;
                // Default page size so a user doesn't accidentally fetch
                // every event in a long session. `/coven events <id>
                // --limit 0` opts back into the daemon-default (unset).
                let mut limit: Option<u32> = Some(50);
                while let Some(tok) = tokens.next() {
                    match tok {
                        "--after" | "--after-seq" => {
                            if let Some(v) = tokens.next() {
                                after = v.parse().ok();
                            }
                        }
                        "--limit" => {
                            if let Some(v) = tokens.next() {
                                match v.parse::<u32>() {
                                    Ok(0) => limit = None,
                                    Ok(n) => limit = Some(n),
                                    Err(_) => {}
                                }
                            }
                        }
                        _ => {
                            return CommandResult::Error(format!(
                                "Unknown flag '{tok}'.\nUsage: /coven events <session-id> [--after N] [--limit M]"
                            ));
                        }
                    }
                }
                if DaemonClient::new().is_none() {
                    return CommandResult::Message(
                        "Coven daemon offline. Try `/coven daemon start`.".to_string(),
                    );
                }
                CommandResult::DaemonListing(DaemonListing::Events {
                    id: id.to_owned(),
                    after,
                    limit,
                })
            }
            "actions" => {
                if rest.is_empty() {
                    return CommandResult::Error(
                        "Usage: /coven actions <action> [json-args]".to_string(),
                    );
                }
                let mut split = rest.splitn(2, char::is_whitespace);
                let action = split.next().unwrap_or("").trim();
                let args_raw = split.next().unwrap_or("").trim();
                let args = if args_raw.is_empty() {
                    None
                } else {
                    match serde_json::from_str::<serde_json::Value>(args_raw) {
                        Ok(v) => Some(v),
                        Err(e) => {
                            return CommandResult::Error(format!(
                                "Could not parse args as JSON: {e}\nUsage: /coven actions <action> [json-args]"
                            ));
                        }
                    }
                };
                if DaemonClient::new().is_none() {
                    return CommandResult::Message(
                        "Coven daemon offline. Try `/coven daemon start`.".to_string(),
                    );
                }
                CommandResult::DaemonListing(DaemonListing::Actions {
                    action: action.to_owned(),
                    args,
                })
            }

            // Verbs that shell out — the daemon's HTTP API does not expose
            // these yet, but the `coven` CLI implements them against the same
            // store. We keep the verb names identical to coven-cli/src/tui/shell.rs.
            "run" => {
                if rest.is_empty() {
                    return CommandResult::Error(
                        "Usage: /coven run <harness> <prompt>".to_string(),
                    );
                }
                let mut harness_split = rest.splitn(2, char::is_whitespace);
                let harness = harness_split.next().unwrap_or("");
                let prompt = harness_split.next().unwrap_or("").trim();
                if harness.is_empty() || prompt.is_empty() {
                    return CommandResult::Error(
                        "Usage: /coven run <harness> <prompt>".to_string(),
                    );
                }
                if let Some(msg) = coven_run_harness_validation_error(harness) {
                    return CommandResult::Message(msg);
                }
                CommandResult::Message(coven_shell_out(&["run", harness, prompt]))
            }
            "attach" => {
                if rest.is_empty() {
                    return CommandResult::Error("Usage: /coven attach <session-id>".to_string());
                }
                CommandResult::Message(coven_shell_out(&["attach", rest]))
            }
            "summon" => {
                if rest.is_empty() {
                    return CommandResult::Error("Usage: /coven summon <session-id>".to_string());
                }
                CommandResult::Message(coven_shell_out(&["summon", rest]))
            }
            "archive" => {
                if rest.is_empty() {
                    return CommandResult::Error("Usage: /coven archive <session-id>".to_string());
                }
                CommandResult::Message(coven_shell_out(&["archive", rest]))
            }
            "sacrifice" => {
                if rest.is_empty() {
                    return CommandResult::Error(
                        "Usage: /coven sacrifice <session-id>\n\
                         Sacrifice is irreversible; the underlying CLI requires --yes."
                            .to_string(),
                    );
                }
                // The coven CLI requires --yes for sacrifice; injecting it
                // mirrors the slash-TUI behavior in coven-cli where users
                // confirm by typing the slash command.
                CommandResult::Message(coven_shell_out(&["sacrifice", rest, "--yes"]))
            }
            "doctor" => CommandResult::Message(coven_shell_out(&["doctor"])),
            "daemon" => {
                let action = rest.split_whitespace().next().unwrap_or("status");
                if !matches!(action, "start" | "status" | "stop" | "restart") {
                    return CommandResult::Error(format!(
                        "Unknown daemon action: '{action}'.\nUse start | status | stop | restart."
                    ));
                }
                CommandResult::Message(coven_shell_out(&["daemon", action]))
            }
            "patch" => {
                // Pass the remainder through verbatim — `coven patch` takes a
                // flexible mix of positional name + issue text + flags.
                let mut argv: Vec<&str> = vec!["patch"];
                argv.extend(rest.split_whitespace());
                CommandResult::Message(coven_shell_out(&argv))
            }
            "pc" => {
                let mut argv: Vec<&str> = vec!["pc"];
                argv.extend(rest.split_whitespace());
                CommandResult::Message(coven_shell_out(&argv))
            }

            // Coven-specific integrations.
            "calls" => {
                // Native FS read of the delegation ledger written by
                // coven-cli/src/coven_calls.rs.  The shape is documented in
                // that file and in coven-cave's lib/coven-calls-types.ts.
                let mut limit: usize = 20;
                let mut tokens = rest.split_whitespace();
                while let Some(tok) = tokens.next() {
                    if tok == "--limit" {
                        if let Some(v) = tokens.next() {
                            limit = v.parse().unwrap_or(limit);
                        }
                    }
                }
                CommandResult::Message(coven_read_calls_ledger(limit))
            }
            "claim" => {
                if rest.is_empty() {
                    return CommandResult::Error(
                        "Usage: /coven claim acquire|release|status|heartbeat|canary [args]"
                            .to_string(),
                    );
                }
                let mut argv: Vec<&str> = vec!["claim"];
                argv.extend(rest.split_whitespace());
                CommandResult::Message(coven_shell_out(&argv))
            }
            "hooks-install" | "hooks" => {
                // Both names map to `coven hooks install`. We accept "hooks"
                // as an alias to mirror the coven-cli subcommand shape.
                CommandResult::Message(coven_shell_out(&["hooks", "install"]))
            }
            "adapter" => {
                if rest.is_empty() {
                    return CommandResult::Error(
                        "Usage: /coven adapter list [--json] | adapter doctor [id] | adapter install <id>".to_string(),
                    );
                }
                let mut argv: Vec<&str> = vec!["adapter"];
                argv.extend(rest.split_whitespace());
                let mut out = coven_shell_out(&argv);
                if rest.split_whitespace().next() == Some("doctor") {
                    if !out.ends_with('\n') {
                        out.push('\n');
                    }
                    out.push('\n');
                    out.push_str(&coven_adapter_spec_validation_report());
                }
                CommandResult::Message(out)
            }
            "logs" => {
                if rest.is_empty() {
                    return CommandResult::Error("Usage: /coven logs prune [--days N]".to_string());
                }
                let mut argv: Vec<&str> = vec!["logs"];
                argv.extend(rest.split_whitespace());
                CommandResult::Message(coven_shell_out(&argv))
            }
            "wt" => {
                let mut argv: Vec<&str> = vec!["wt"];
                argv.extend(rest.split_whitespace());
                CommandResult::Message(coven_shell_out(&argv))
            }

            other => CommandResult::Error(format!(
                "Unknown /coven subcommand: '{other}'.\nRun `/coven help` for usage."
            )),
        }
    }
}

// ---------------------------------------------------------------------------
// Registry
// ---------------------------------------------------------------------------

// ---- /link and /attach — structured link/attachment stash ------------------

/// Split an argument string into positional tokens and `--flag value...` pairs.
/// Tokens may be quoted with single or double quotes to include spaces
/// (`--title "API spec"`). Flag values run until the next `--flag` token.
/// `--tags` values are comma-separated.
fn parse_stash_args(args: &str) -> (Vec<String>, BTreeMap<String, String>) {
    let mut positional = Vec::new();
    let mut flags = BTreeMap::new();
    let mut current_flag: Option<String> = None;
    let mut current_value: Vec<String> = Vec::new();

    for token in tokenize_stash_args(args) {
        if let Some(name) = token.strip_prefix("--") {
            if let Some(flag) = current_flag.take() {
                flags.insert(flag, current_value.join(" "));
                current_value.clear();
            }
            current_flag = Some(name.to_string());
        } else if current_flag.is_some() {
            current_value.push(token);
        } else {
            positional.push(token);
        }
    }
    if let Some(flag) = current_flag {
        flags.insert(flag, current_value.join(" "));
    }
    (positional, flags)
}

/// Whitespace tokenizer with single/double-quote support. Quotes group words
/// into one token and are stripped; there is no escape syntax.
fn tokenize_stash_args(args: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    let mut current = String::new();
    let mut quote: Option<char> = None;

    for ch in args.chars() {
        match quote {
            Some(q) if ch == q => quote = None,
            Some(_) => current.push(ch),
            None if ch == '"' || ch == '\'' => quote = Some(ch),
            None if ch.is_whitespace() => {
                if !current.is_empty() {
                    tokens.push(std::mem::take(&mut current));
                }
            }
            None => current.push(ch),
        }
    }
    if !current.is_empty() {
        tokens.push(current);
    }
    tokens
}

fn stash_tags_from_flags(flags: &BTreeMap<String, String>) -> Vec<String> {
    flags
        .get("tags")
        .map(|raw| {
            raw.split(',')
                .map(|t| t.trim().to_string())
                .filter(|t| !t.is_empty())
                .collect()
        })
        .unwrap_or_default()
}

/// The project scope items are recorded under: the git repo root when inside
/// a repository, otherwise the working directory.
fn stash_project_scope(ctx: &CommandContext) -> String {
    claurst_core::git_utils::get_repo_root(&ctx.working_dir)
        .unwrap_or_else(|| ctx.working_dir.clone())
        .display()
        .to_string()
}

fn stash_hosted_refusal(ctx: &CommandContext) -> Option<CommandResult> {
    if ctx.config.hosted_review_enabled() {
        Some(CommandResult::Message(
            "The link/attachment stash is a personal local store and is disabled in \
             hosted review mode."
                .to_string(),
        ))
    } else {
        None
    }
}

fn format_stash_items(items: &[claurst_core::stash::StashItem], heading: &str) -> String {
    if items.is_empty() {
        return format!("{}: none.", heading);
    }
    let mut lines = vec![format!("{} ({}):", heading, items.len())];
    for item in items {
        let date =
            chrono::DateTime::<chrono::Utc>::from_timestamp_millis(item.created_at_ms as i64)
                .map(|d| d.format("%Y-%m-%d").to_string())
                .unwrap_or_default();
        let mut line = format!("  {}  {}", item.short_id(), date);
        if let Some(ref title) = item.title {
            line.push_str(&format!("  {}", title));
        }
        line.push_str(&format!("  {}", item.value));
        if !item.tags.is_empty() {
            line.push_str(&format!("  [{}]", item.tags.join(", ")));
        }
        if let Some(ref note) = item.note {
            line.push_str(&format!("\n      note: {}", note));
        }
        lines.push(line);
    }
    lines.join("\n")
}

fn open_stash_store() -> Result<claurst_core::stash::StashStore, String> {
    claurst_core::stash::StashStore::open_default()
        .map_err(|e| format!("Could not open stash: {}", e))
}

fn looks_like_url(token: &str) -> bool {
    token.starts_with("http://") || token.starts_with("https://") || token.starts_with("www.")
}

#[async_trait]
impl SlashCommand for LinkCommand {
    fn name(&self) -> &str {
        "link"
    }
    fn hidden(&self) -> bool {
        true
    }
    fn aliases(&self) -> Vec<&str> {
        vec!["links"]
    }
    fn description(&self) -> &str {
        "Save and manage links in the structured stash"
    }
    fn help(&self) -> &str {
        "Usage:\n\
         /link <url> [--title ...] [--note ...] [--tags a,b]   — save a link\n\
         /link add <url> [flags]                               — same as above\n\
         /link list [--tag <tag>] [--project]                  — list saved links\n\
         /link search <term>                                   — search links\n\
         /link remove <id>                                     — delete a link\n\n\
         Links are stored in ~/.coven-code/stash.sqlite with title, note,\n\
         tags, project, and session metadata. Use the short id shown by\n\
         /link list to remove entries.\n\n\
         Examples:\n\
         /link https://docs.rs/tokio --title Tokio docs --tags rust,async\n\
         /link list --tag rust\n\
         /link remove 1a2b3c4d"
    }

    async fn execute(&self, args: &str, ctx: &mut CommandContext) -> CommandResult {
        if let Some(refusal) = stash_hosted_refusal(ctx) {
            return refusal;
        }
        let (positional, flags) = parse_stash_args(args);
        let sub = positional.first().map(String::as_str).unwrap_or("list");

        match sub {
            "list" => {
                let store = match open_stash_store() {
                    Ok(s) => s,
                    Err(e) => return CommandResult::Error(e),
                };
                let filter = claurst_core::stash::StashFilter {
                    kind: Some(claurst_core::stash::StashKind::Link),
                    tag: flags.get("tag").cloned(),
                    project: flags
                        .contains_key("project")
                        .then(|| stash_project_scope(ctx)),
                };
                match store.list(&filter) {
                    Ok(items) => CommandResult::Message(format_stash_items(&items, "Links")),
                    Err(e) => CommandResult::Error(e.to_string()),
                }
            }
            "search" => {
                let term = positional[1..].join(" ");
                if term.is_empty() {
                    return CommandResult::Message("Usage: /link search <term>".to_string());
                }
                let store = match open_stash_store() {
                    Ok(s) => s,
                    Err(e) => return CommandResult::Error(e),
                };
                match store.search(&term, Some(claurst_core::stash::StashKind::Link)) {
                    Ok(items) => CommandResult::Message(format_stash_items(
                        &items,
                        &format!("Links matching '{}'", term),
                    )),
                    Err(e) => CommandResult::Error(e.to_string()),
                }
            }
            "remove" | "rm" => {
                let Some(id) = positional.get(1) else {
                    return CommandResult::Message("Usage: /link remove <id>".to_string());
                };
                let store = match open_stash_store() {
                    Ok(s) => s,
                    Err(e) => return CommandResult::Error(e),
                };
                match store.remove(id, Some(claurst_core::stash::StashKind::Link)) {
                    Ok(item) => CommandResult::Message(format!(
                        "Removed link {} ({}).",
                        item.short_id(),
                        item.value
                    )),
                    Err(e) => CommandResult::Error(e.to_string()),
                }
            }
            _ => {
                // `/link add <url>` or bare `/link <url>`.
                let url = if sub == "add" {
                    positional.get(1).cloned()
                } else if looks_like_url(sub) {
                    Some(sub.to_string())
                } else {
                    None
                };
                let Some(url) = url else {
                    return CommandResult::Message(self.help().to_string());
                };
                let store = match open_stash_store() {
                    Ok(s) => s,
                    Err(e) => return CommandResult::Error(e),
                };
                let tags = stash_tags_from_flags(&flags);
                let project = stash_project_scope(ctx);
                match store.add_link(
                    &url,
                    flags.get("title").map(String::as_str),
                    flags.get("note").map(String::as_str),
                    &tags,
                    Some(&project),
                    Some(&ctx.session_id),
                ) {
                    Ok(item) => CommandResult::Message(format!(
                        "Saved link {} — {}",
                        item.short_id(),
                        item.value
                    )),
                    Err(e) => CommandResult::Error(e.to_string()),
                }
            }
        }
    }
}

#[async_trait]
impl SlashCommand for AttachCommand {
    fn name(&self) -> &str {
        "attach"
    }
    fn hidden(&self) -> bool {
        true
    }
    fn aliases(&self) -> Vec<&str> {
        vec!["attachments"]
    }
    fn description(&self) -> &str {
        "Save and manage file attachments in the structured stash"
    }
    fn help(&self) -> &str {
        "Usage:\n\
         /attach <path> [--title ...] [--note ...] [--tags a,b]  — save a file\n\
         /attach add <path> [flags]                              — same as above\n\
         /attach list [--tag <tag>] [--project]                  — list attachments\n\
         /attach search <term>                                   — search attachments\n\
         /attach show <id>                                       — show stored/original paths\n\
         /attach remove <id>                                     — delete an attachment\n\n\
         Files are copied into ~/.coven-code/attachments/<id>/ so the stored\n\
         copy survives even if the original moves. Metadata lives in\n\
         ~/.coven-code/stash.sqlite alongside saved links.\n\n\
         Examples:\n\
         /attach ./design/spec.pdf --title API spec --tags design\n\
         /attach list --tag design\n\
         /attach show 1a2b3c4d"
    }

    async fn execute(&self, args: &str, ctx: &mut CommandContext) -> CommandResult {
        if let Some(refusal) = stash_hosted_refusal(ctx) {
            return refusal;
        }
        let (positional, flags) = parse_stash_args(args);
        let sub = positional.first().map(String::as_str).unwrap_or("list");

        match sub {
            "list" => {
                let store = match open_stash_store() {
                    Ok(s) => s,
                    Err(e) => return CommandResult::Error(e),
                };
                let filter = claurst_core::stash::StashFilter {
                    kind: Some(claurst_core::stash::StashKind::Attachment),
                    tag: flags.get("tag").cloned(),
                    project: flags
                        .contains_key("project")
                        .then(|| stash_project_scope(ctx)),
                };
                match store.list(&filter) {
                    Ok(items) => CommandResult::Message(format_stash_items(&items, "Attachments")),
                    Err(e) => CommandResult::Error(e.to_string()),
                }
            }
            "search" => {
                let term = positional[1..].join(" ");
                if term.is_empty() {
                    return CommandResult::Message("Usage: /attach search <term>".to_string());
                }
                let store = match open_stash_store() {
                    Ok(s) => s,
                    Err(e) => return CommandResult::Error(e),
                };
                match store.search(&term, Some(claurst_core::stash::StashKind::Attachment)) {
                    Ok(items) => CommandResult::Message(format_stash_items(
                        &items,
                        &format!("Attachments matching '{}'", term),
                    )),
                    Err(e) => CommandResult::Error(e.to_string()),
                }
            }
            "show" => {
                let Some(id) = positional.get(1) else {
                    return CommandResult::Message("Usage: /attach show <id>".to_string());
                };
                let store = match open_stash_store() {
                    Ok(s) => s,
                    Err(e) => return CommandResult::Error(e),
                };
                match store.get(id, Some(claurst_core::stash::StashKind::Attachment)) {
                    Ok(item) => {
                        let mut out =
                            format!("Attachment {}\n  stored:   {}", item.short_id(), item.value);
                        if let Some(ref original) = item.original_path {
                            out.push_str(&format!("\n  original: {}", original));
                        }
                        if let Some(ref title) = item.title {
                            out.push_str(&format!("\n  title:    {}", title));
                        }
                        if !item.tags.is_empty() {
                            out.push_str(&format!("\n  tags:     {}", item.tags.join(", ")));
                        }
                        if let Some(ref note) = item.note {
                            out.push_str(&format!("\n  note:     {}", note));
                        }
                        CommandResult::Message(out)
                    }
                    Err(e) => CommandResult::Error(e.to_string()),
                }
            }
            "remove" | "rm" => {
                let Some(id) = positional.get(1) else {
                    return CommandResult::Message("Usage: /attach remove <id>".to_string());
                };
                let store = match open_stash_store() {
                    Ok(s) => s,
                    Err(e) => return CommandResult::Error(e),
                };
                match store.remove(id, Some(claurst_core::stash::StashKind::Attachment)) {
                    Ok(item) => CommandResult::Message(format!(
                        "Removed attachment {} and its stored copy.",
                        item.short_id()
                    )),
                    Err(e) => CommandResult::Error(e.to_string()),
                }
            }
            _ => {
                // Join the remaining positionals so unquoted paths with
                // spaces still resolve (quoting also works).
                let raw_path = if sub == "add" {
                    (positional.len() > 1).then(|| positional[1..].join(" "))
                } else {
                    Some(positional.join(" "))
                };
                let Some(raw_path) = raw_path.filter(|p| !p.is_empty()) else {
                    return CommandResult::Message(self.help().to_string());
                };
                let mut path = PathBuf::from(&raw_path);
                if let Ok(stripped) = path.strip_prefix("~") {
                    if let Some(home) = dirs::home_dir() {
                        path = home.join(stripped);
                    }
                }
                if path.is_relative() {
                    path = ctx.working_dir.join(path);
                }
                let store = match open_stash_store() {
                    Ok(s) => s,
                    Err(e) => return CommandResult::Error(e),
                };
                let tags = stash_tags_from_flags(&flags);
                let project = stash_project_scope(ctx);
                match store.add_attachment(
                    &path,
                    &claurst_core::stash::StashStore::default_attachments_dir(),
                    flags.get("title").map(String::as_str),
                    flags.get("note").map(String::as_str),
                    &tags,
                    Some(&project),
                    Some(&ctx.session_id),
                ) {
                    Ok(item) => CommandResult::Message(format!(
                        "Saved attachment {} — stored at {}",
                        item.short_id(),
                        item.value
                    )),
                    Err(e) => CommandResult::Error(e.to_string()),
                }
            }
        }
    }
}

static COMMANDS: Lazy<Vec<Box<dyn SlashCommand>>> = Lazy::new(|| {
    let mut commands: Vec<Box<dyn SlashCommand>> = vec![
        Box::new(AccountCommand),
        Box::new(HelpCommand),
        Box::new(ClearCommand),
        Box::new(CompactCommand),
        Box::new(ExitCommand),
        Box::new(ModelCommand),
        Box::new(ConfigCommand),
        Box::new(PluginCommand),
        Box::new(VersionCommand),
        Box::new(ReleaseNotesCommand),
        Box::new(ResumeCommand),
        Box::new(StatusCommand),
        Box::new(DiffCommand),
        Box::new(MemoryCommand),
        Box::new(BugCommand),
        Box::new(UsageCommand),
        Box::new(LoginCommand),
        Box::new(LogoutCommand),
        Box::new(AccountsCommand),
        Box::new(IncantCommand),
        Box::new(InitCommand),
        Box::new(LearnCommand),
        Box::new(ReviewCommand),
        Box::new(HooksCommand),
        Box::new(McpCommand),
        Box::new(PermissionsCommand),
        Box::new(PlanCommand),
        Box::new(TasksCommand),
        Box::new(SessionCommand),
        Box::new(ThinkingCommand),
        Box::new(SplashCommand),
        Box::new(ExportCommand),
        Box::new(SkillsCommand),
        Box::new(RewindCommand),
        Box::new(EffortCommand),
        Box::new(CommitCommand),
        Box::new(ChromeCommand),
        Box::new(UpgradeCommand),
        Box::new(BtwCommand),
        Box::new(SandboxToggleCommand),
        Box::new(ProvidersCommand),
        Box::new(ConnectCommand),
        Box::new(FamiliarCommand),
        Box::new(HandoffCommand),
        #[cfg(feature = "steer")]
        Box::new(SteerCommand),
        Box::new(SearchCommand),
        Box::new(LinkCommand),
        Box::new(AttachCommand),
        Box::new(CovenCommand),
        Box::new(IntegrationsCommand),
        Box::new(StashCommand),
    ];
    let catalog = catalog::builtin_catalog_template();
    commands.retain(|command| {
        !catalog::find_catalog_spec(&catalog, command.name())
            .is_some_and(|spec| matches!(spec.lifecycle, catalog::CommandLifecycle::Removed { .. }))
    });
    commands
});

/// Return all built-in slash commands.
pub fn all_commands() -> &'static [Box<dyn SlashCommand>] {
    &COMMANDS
}

/// Find a command by name or alias.
pub fn find_command(name: &str) -> Option<&'static dyn SlashCommand> {
    let name = name.trim_start_matches('/');
    all_commands()
        .iter()
        .find(|c| c.name() == name || c.aliases().contains(&name))
        .map(|c| c.as_ref())
}

/// Return built-in catalog metadata with registered primary command summaries.
pub fn builtin_catalog() -> Vec<catalog::CommandSpec> {
    let mut catalog = catalog::builtin_catalog_template();

    for spec in &mut catalog {
        if let Some(command) = all_commands()
            .iter()
            .find(|command| command.name() == spec.path)
        {
            spec.summary = SlashCommand::description(command.as_ref()).to_string();
        }
    }

    catalog
}

impl From<catalog::CommandSpec> for claurst_tui::CommandPaletteEntry {
    fn from(spec: catalog::CommandSpec) -> Self {
        let source = match spec.source {
            catalog::CommandSource::BuiltIn => "built_in",
            catalog::CommandSource::User => "user",
            catalog::CommandSource::Skill => "skill",
            catalog::CommandSource::Plugin => "plugin",
        };
        Self {
            path: spec.path,
            aliases: spec.aliases,
            summary: spec.summary,
            usage: spec.usage,
            category: spec.category.label().to_string(),
            keywords: spec.keywords,
            source: source.to_string(),
            suggest_when: spec.suggest_when,
            children: spec.children.into_iter().map(Self::from).collect(),
        }
    }
}

fn dynamic_catalog_entry(
    path: String,
    summary: String,
    source: catalog::CommandSource,
) -> catalog::CommandSpec {
    catalog::CommandSpec::active(
        &path,
        &summary,
        &format!("/{path} [arguments]"),
        catalog::CommandCategory::Extend,
        &[&path],
    )
    .with_source(source)
}

fn sort_catalog_for_presentation(catalog: &mut [catalog::CommandSpec]) {
    for spec in catalog.iter_mut() {
        sort_catalog_for_presentation(&mut spec.children);
    }
    catalog.sort_by(|left, right| {
        left.category
            .rank()
            .cmp(&right.category.rank())
            .then(left.path.cmp(&right.path))
    });
}

fn retain_presentable_children(spec: &mut catalog::CommandSpec) {
    spec.children.retain(|child| {
        matches!(
            &child.lifecycle,
            catalog::CommandLifecycle::Active | catalog::CommandLifecycle::Advanced
        )
    });
    for child in &mut spec.children {
        retain_presentable_children(child);
    }
}

fn visible_builtin_presentation_catalog() -> Vec<catalog::CommandSpec> {
    builtin_catalog()
        .into_iter()
        .filter(|spec| {
            matches!(
                &spec.lifecycle,
                catalog::CommandLifecycle::Active | catalog::CommandLifecycle::Advanced
            )
        })
        .filter_map(|mut spec| {
            match find_command(&spec.path) {
                Some(command) if command.hidden() => return None,
                None if !TUI_ONLY_RESERVED_IDENTIFIERS.contains(&spec.path.as_str()) => {
                    return None
                }
                _ => {}
            }
            retain_presentable_children(&mut spec);
            Some(spec)
        })
        .collect()
}

const TUI_ONLY_RESERVED_IDENTIFIERS: &[&str] = &[
    "changes", "context", "cost", "find", "rename", "stats", "vim", "voice",
];

fn builtin_reserved_identifiers() -> BTreeSet<String> {
    catalog::flatten_catalog(&builtin_catalog())
        .into_iter()
        .flat_map(|spec| {
            std::iter::once(spec.path.as_str()).chain(spec.aliases.iter().map(String::as_str))
        })
        .chain(
            all_commands()
                .iter()
                .flat_map(|command| std::iter::once(command.name()).chain(command.aliases())),
        )
        .chain(TUI_ONLY_RESERVED_IDENTIFIERS.iter().copied())
        .map(str::to_string)
        .collect()
}

fn filter_dynamic_builtin_collisions(
    dynamic_entries: Vec<catalog::CommandSpec>,
) -> Vec<catalog::CommandSpec> {
    let builtin_identifiers = builtin_reserved_identifiers();

    dynamic_entries
        .into_iter()
        .filter(|spec| {
            spec.flattened().into_iter().all(|entry| {
                std::iter::once(entry.path.as_str())
                    .chain(entry.aliases.iter().map(String::as_str))
                    .all(|identifier| !builtin_identifiers.contains(identifier))
            })
        })
        .collect()
}

/// Build the catalog presented by the current TUI command discovery surfaces.
pub fn composed_catalog(
    config: &claurst_core::config::Config,
    cwd: &std::path::Path,
    plugin_command_defs: &[claurst_plugins::PluginCommandDef],
) -> Vec<claurst_tui::CommandPaletteEntry> {
    let user_templates = filter_dynamic_builtin_collisions(
        config
            .commands
            .iter()
            .map(|(name, template)| {
                dynamic_catalog_entry(
                    name.clone(),
                    template
                        .description
                        .clone()
                        .unwrap_or_else(|| "Custom command".to_string()),
                    catalog::CommandSource::User,
                )
            })
            .collect(),
    );

    let mut discovered_skills = claurst_core::discover_skills(cwd, &config.skills)
        .into_values()
        .collect::<Vec<_>>();
    discovered_skills.sort_by(|left, right| left.name.cmp(&right.name));
    let discovered_skills = filter_dynamic_builtin_collisions(
        discovered_skills
            .into_iter()
            .map(|skill| {
                dynamic_catalog_entry(
                    skill.name,
                    if skill.description.is_empty() {
                        "Discovered skill".to_string()
                    } else {
                        skill.description
                    },
                    catalog::CommandSource::Skill,
                )
            })
            .collect(),
    );

    let plugin_commands = filter_dynamic_builtin_collisions(
        plugin_command_defs
            .iter()
            .map(|command| {
                dynamic_catalog_entry(
                    command.name.clone(),
                    command.description.clone(),
                    catalog::CommandSource::Plugin,
                )
            })
            .collect(),
    );

    let mut catalog = catalog::compose_catalogs(
        visible_builtin_presentation_catalog(),
        user_templates,
        discovered_skills,
        plugin_commands,
    );
    sort_catalog_for_presentation(&mut catalog);

    catalog
        .into_iter()
        .map(claurst_tui::CommandPaletteEntry::from)
        .collect()
}

// ---------------------------------------------------------------------------
// User-defined command templates (Feature 2)
// ---------------------------------------------------------------------------

/// A slash command backed by a user-defined template in `settings.json`.
struct TemplateCommand {
    name: String,
    template: claurst_core::CommandTemplate,
}

#[async_trait]
impl SlashCommand for TemplateCommand {
    fn name(&self) -> &str {
        &self.name
    }
    fn description(&self) -> &str {
        self.template
            .description
            .as_deref()
            .unwrap_or("Custom command")
    }
    async fn execute(&self, args: &str, _ctx: &mut CommandContext) -> CommandResult {
        let mut words = args.split_whitespace();
        let arg1 = words.next().unwrap_or("");
        let arg2 = words.next().unwrap_or("");
        let prompt = self
            .template
            .template
            .replace("$ARGUMENTS", args)
            .replace("$1", arg1)
            .replace("$2", arg2);
        CommandResult::UserMessage(prompt)
    }
}

/// Build slash commands from user-defined command templates stored in
/// `settings.commands`.
pub fn commands_from_settings(settings: &claurst_core::Settings) -> Vec<Box<dyn SlashCommand>> {
    settings
        .commands
        .iter()
        .map(|(name, template)| {
            Box::new(TemplateCommand {
                name: name.clone(),
                template: template.clone(),
            }) as Box<dyn SlashCommand>
        })
        .collect()
}

// ---------------------------------------------------------------------------
// Discovered skill commands (from .coven-code/skills/ and git URLs)
// ---------------------------------------------------------------------------

/// A slash command backed by a discovered skill markdown file.
struct SkillCommand {
    name: String,
    description: String,
    template: String,
}

#[async_trait]
impl SlashCommand for SkillCommand {
    fn name(&self) -> &str {
        &self.name
    }
    fn description(&self) -> &str {
        &self.description
    }

    async fn execute(&self, args: &str, _ctx: &mut CommandContext) -> CommandResult {
        let mut words = args.split_whitespace();
        let arg1 = words.next().unwrap_or("");
        let arg2 = words.next().unwrap_or("");
        let prompt = self
            .template
            .replace("$ARGUMENTS", args)
            .replace("$1", arg1)
            .replace("$2", arg2);
        CommandResult::UserMessage(prompt)
    }
}

/// Build slash commands from skill markdown files discovered on the filesystem
/// and from configured git URLs.
///
/// Pass the project `cwd` and the `skills` section of the effective config.
/// Bundled skills take precedence — any discovered skill whose name clashes
/// with a built-in command will be silently skipped.
pub fn commands_from_discovered_skills(
    cwd: &std::path::Path,
    skills_config: &claurst_core::SkillsConfig,
) -> Vec<Box<dyn SlashCommand>> {
    let discovered = claurst_core::discover_skills(cwd, skills_config);
    // Build a set of built-in command names so we can skip collisions.
    let all_cmds = all_commands();
    let builtin_names: std::collections::HashSet<&str> =
        all_cmds.iter().map(|c| c.name()).collect();

    discovered
        .into_values()
        .filter(|skill| !builtin_names.contains(skill.name.as_str()))
        .map(|skill| {
            Box::new(SkillCommand {
                name: skill.name,
                description: skill.description,
                template: skill.template,
            }) as Box<dyn SlashCommand>
        })
        .collect()
}

struct CatalogCommandResolution {
    path: String,
    input_path: String,
    lifecycle: catalog::CommandLifecycle,
    dispatch_name: String,
    dispatch_args: String,
}

fn resolve_catalog_command(name: &str, args: &str) -> Option<CatalogCommandResolution> {
    let name = name.trim_start_matches('/').trim().to_ascii_lowercase();
    let catalog = catalog::builtin_catalog_template();
    let (child, remaining_args) = grouped_commands::split_subcommand(args);
    let child = child.to_ascii_lowercase();
    let child_input = (!child.is_empty()).then(|| format!("{name} {child}"));
    let child_spec = child_input
        .as_deref()
        .and_then(|path| catalog::find_catalog_spec(&catalog, path))
        .filter(|spec| spec.path.contains(' '));
    let direct_spec = catalog::find_catalog_spec(&catalog, &name);
    let (spec, matched_child_input) = child_spec
        .map(|spec| (spec, true))
        .or_else(|| direct_spec.map(|spec| (spec, false)))?;

    let (dispatch_name, dispatch_args) = match spec.path.split_once(' ') {
        Some((parent, canonical_child)) => {
            let child_args = if matched_child_input {
                remaining_args
            } else {
                args.trim()
            };
            let dispatch_args = if child_args.is_empty() {
                canonical_child.to_string()
            } else {
                format!("{canonical_child} {child_args}")
            };
            (parent.to_string(), dispatch_args)
        }
        None => (name.to_string(), args.trim().to_string()),
    };

    Some(CatalogCommandResolution {
        path: spec.path.clone(),
        input_path: if matched_child_input {
            child_input.unwrap_or_else(|| name.to_string())
        } else {
            name.to_string()
        },
        lifecycle: spec.lifecycle.clone(),
        dispatch_name,
        dispatch_args,
    })
}

/// Resolve a built-in catalog path to its canonical path.
pub fn canonical_catalog_path(name: &str, args: &str) -> Option<String> {
    resolve_catalog_command(name, args).map(|resolution| resolution.path)
}

/// Validate a parsed interactive slash command before a presentation layer
/// intercepts it. This prevents removed paths from opening or mutating TUI
/// surfaces. Removed paths never dispatch to a retained implementation.
pub fn preflight_interactive_slash_command(
    name: &str,
    args: &str,
    _ctx: &mut CommandContext,
) -> Result<(), String> {
    let Some(resolution) = resolve_catalog_command(name, args) else {
        return Ok(());
    };

    match &resolution.lifecycle {
        catalog::CommandLifecycle::Removed { replacement } => Err(format!(
            "/{} was removed; use /{}",
            resolution.input_path, replacement
        )),
        catalog::CommandLifecycle::Active | catalog::CommandLifecycle::Advanced => Ok(()),
    }
}

/// Execute a slash command string (with leading /).
pub async fn execute_command(input: &str, ctx: &mut CommandContext) -> Option<CommandResult> {
    if !claurst_tui::input::is_slash_command(input) {
        return None;
    }
    let (name, args) = claurst_tui::input::parse_slash_command(input);

    if let Err(error) = preflight_interactive_slash_command(name, args, ctx) {
        return Some(CommandResult::Error(error));
    }

    if let Some(resolution) = resolve_catalog_command(name, args) {
        if let Some(cmd) = find_command(&resolution.dispatch_name) {
            return Some(cmd.execute(&resolution.dispatch_args, ctx).await);
        }

        let tui_route = TUI_ONLY_RESERVED_IDENTIFIERS.contains(&resolution.path.as_str())
            || matches!(resolution.path.as_str(), "familiar handoff")
            || cfg!(feature = "steer")
                && matches!(resolution.path.as_str(), "steer" | "thinking steer");
        if tui_route {
            return Some(CommandResult::Silent);
        }
    }

    let cmd_name = name.trim_start_matches('/');
    if builtin_reserved_identifiers().contains(cmd_name) {
        return Some(CommandResult::Error(format!(
            "Unknown command: /{cmd_name}"
        )));
    }

    // Check user-defined command templates from settings.
    if let Some(tmpl) = ctx.config.commands.get(cmd_name).cloned() {
        let tc = TemplateCommand {
            name: cmd_name.to_string(),
            template: tmpl,
        };
        return Some(tc.execute(args, ctx).await);
    }

    // Check discovered skill commands (from .coven-code/skills/, git URLs, etc.).
    {
        let discovered = claurst_core::discover_skills(&ctx.working_dir, &ctx.config.skills);
        if let Some(skill) = discovered.get(cmd_name) {
            let sc = SkillCommand {
                name: skill.name.clone(),
                description: skill.description.clone(),
                template: skill.template.clone(),
            };
            return Some(sc.execute(args, ctx).await);
        }
    }

    // Then check plugin-defined slash commands.
    if claurst_plugins::global_plugin_registry().is_some() {
        let registry = loaded_plugin_registry(&ctx.working_dir).await;
        for cmd_def in registry.all_command_defs() {
            if cmd_def.name == cmd_name {
                let adapter = PluginSlashCommandAdapter { def: cmd_def };
                return Some(adapter.execute(args, ctx).await);
            }
        }
    }

    None
}

// ---------------------------------------------------------------------------
// Named commands module (top-level `claude <name>` subcommands)
// ---------------------------------------------------------------------------
pub mod catalog;
mod grouped_commands;
pub mod named_commands;
pub use grouped_commands::{AccountCommand, IntegrationsCommand, StashCommand};

// ---------------------------------------------------------------------------
// Stats analytics (persisted transcript aggregation) — backs `coven-code stats`.
// The current-session `/stats` slash command lives above; this module reads
// JSONL transcripts on disk.
// ---------------------------------------------------------------------------
pub mod stats;

#[cfg(test)]
pub(crate) mod test_env {
    use std::path::{Path, PathBuf};
    use std::sync::{Mutex, MutexGuard};

    static ENV_LOCK: Mutex<()> = Mutex::new(());

    #[test]
    fn goal_dispatch_payload_keeps_its_captured_authority() {
        use super::{CommandContext, CommandResult, GoalCommand, SlashCommand};

        let _lock = ENV_LOCK.lock().unwrap_or_else(|error| error.into_inner());
        struct RestoreEnv(Vec<(&'static str, Option<std::ffi::OsString>)>);
        impl Drop for RestoreEnv {
            fn drop(&mut self) {
                for (name, value) in &self.0 {
                    match value {
                        Some(value) => std::env::set_var(name, value),
                        None => std::env::remove_var(name),
                    }
                }
            }
        }
        let names = [
            "COVEN_CODE_HOME",
            "COVEN_CODE_TEST_HOME",
            "COVEN_CODE_GOALS",
        ];
        let _restore = RestoreEnv(names.map(|name| (name, std::env::var_os(name))).to_vec());
        let dir = tempfile::tempdir().unwrap();
        std::env::set_var("COVEN_CODE_HOME", dir.path());
        std::env::remove_var("COVEN_CODE_TEST_HOME");
        std::env::remove_var("COVEN_CODE_GOALS");
        let mut ctx = CommandContext {
            config: Default::default(),
            cost_tracker: claurst_core::cost::CostTracker::new(),
            messages: vec![],
            working_dir: dir.path().to_path_buf(),
            session_id: "goal-payload".into(),
            session_title: None,
            remote_session_url: None,
            mcp_manager: None,
            mcp_auth_runner: None,
        };
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let mut captures = Vec::new();
        for input in ["original objective", "complete"] {
            let result = runtime.block_on(GoalCommand.execute(input, &mut ctx));
            let CommandResult::GoalUserMessage { message, turn } = result else {
                panic!("goal payload lost its captured authority: {input}: {result:?}");
            };
            assert!(message.contains("original objective"));
            assert_eq!(turn.goal().objective, "original objective");
            assert_eq!(turn.goal().session_id, ctx.session_id);
            assert_eq!(
                turn.store_path(),
                claurst_core::GoalStore::default_path()
                    .canonicalize()
                    .unwrap()
            );
            captures.push(turn);
        }
        let store = claurst_core::GoalStore::open_default().unwrap();
        let replacement = store
            .set_goal(&ctx.session_id, "replacement", None)
            .unwrap();
        for turn in captures {
            assert!(matches!(
                turn.validate(),
                Err(claurst_core::GoalError::Replaced { .. })
            ));
            assert!(store
                .capture_goal_turn(&ctx.session_id, &turn.goal().id)
                .is_err());
        }
        assert_eq!(
            store.try_get_goal(&ctx.session_id).unwrap().unwrap().id,
            replacement.id
        );
    }

    pub(crate) struct CommandEnvGuard {
        old_home: Option<String>,
        old_test_home: Option<String>,
        old_userprofile: Option<String>,
        old_coven_home: Option<String>,
        old_user: Option<String>,
        old_username: Option<String>,
        coven_home: PathBuf,
        _tmp: Option<tempfile::TempDir>,
        _lock: MutexGuard<'static, ()>,
    }

    impl CommandEnvGuard {
        pub(crate) fn set(home: &Path, coven_home: &Path, user: Option<&str>) -> Self {
            let lock = ENV_LOCK.lock().unwrap_or_else(|err| err.into_inner());
            let guard = Self {
                old_home: std::env::var("HOME").ok(),
                old_test_home: std::env::var("COVEN_CODE_TEST_HOME").ok(),
                old_userprofile: std::env::var("USERPROFILE").ok(),
                old_coven_home: std::env::var("COVEN_HOME").ok(),
                old_user: std::env::var("USER").ok(),
                old_username: std::env::var("USERNAME").ok(),
                coven_home: coven_home.to_path_buf(),
                _tmp: None,
                _lock: lock,
            };
            std::env::set_var("HOME", home);
            std::env::set_var("COVEN_CODE_TEST_HOME", home);
            std::env::set_var("USERPROFILE", home);
            std::env::set_var("COVEN_HOME", coven_home);
            match user {
                Some(value) => std::env::set_var("USER", value),
                None => std::env::remove_var("USER"),
            }
            std::env::remove_var("USERNAME");
            guard
        }

        pub(crate) fn with_coven_home(user: Option<&str>) -> Self {
            let tmp = tempfile::tempdir().expect("tempdir");
            let home = tmp.path().join("home");
            let coven_home = tmp.path().join("coven");
            std::fs::create_dir_all(&home).expect("home dir");
            std::fs::create_dir_all(&coven_home).expect("coven home dir");
            let mut guard = Self::set(&home, &coven_home, user);
            guard._tmp = Some(tmp);
            guard
        }

        pub(crate) fn coven_home(&self) -> &Path {
            &self.coven_home
        }
    }

    impl Drop for CommandEnvGuard {
        fn drop(&mut self) {
            match &self.old_home {
                Some(value) => std::env::set_var("HOME", value),
                None => std::env::remove_var("HOME"),
            }
            match &self.old_test_home {
                Some(value) => std::env::set_var("COVEN_CODE_TEST_HOME", value),
                None => std::env::remove_var("COVEN_CODE_TEST_HOME"),
            }
            match &self.old_userprofile {
                Some(value) => std::env::set_var("USERPROFILE", value),
                None => std::env::remove_var("USERPROFILE"),
            }
            match &self.old_coven_home {
                Some(value) => std::env::set_var("COVEN_HOME", value),
                None => std::env::remove_var("COVEN_HOME"),
            }
            match &self.old_user {
                Some(value) => std::env::set_var("USER", value),
                None => std::env::remove_var("USER"),
            }
            match &self.old_username {
                Some(value) => std::env::set_var("USERNAME", value),
                None => std::env::remove_var("USERNAME"),
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_env::CommandEnvGuard;
    use claurst_core::cost::CostTracker;

    fn make_ctx() -> CommandContext {
        CommandContext {
            config: claurst_core::config::Config::default(),
            cost_tracker: CostTracker::new(),
            messages: vec![],
            working_dir: std::path::PathBuf::from("."),
            session_id: "test-session".to_string(),
            session_title: None,
            remote_session_url: None,
            mcp_manager: None,
            mcp_auth_runner: None,
        }
    }

    // ---- Command registry tests ---------------------------------------------

    #[test]
    fn test_all_commands_non_empty() {
        assert!(!all_commands().is_empty());
    }

    #[test]
    fn grouped_command_roots_are_registered() {
        for name in ["account", "integrations", "stash"] {
            assert!(
                find_command(name).is_some(),
                "/{name} should be registered as a canonical grouped command"
            );
        }
    }

    #[test]
    fn non_hidden_registered_primaries_match_the_canonical_command_set() {
        let actual = all_commands()
            .iter()
            .filter(|command| !command.hidden())
            .map(|command| command.name())
            .collect::<BTreeSet<_>>();
        let expected = [
            "account",
            "clear",
            "commit",
            "compact",
            "config",
            "coven",
            "diff",
            "effort",
            "exit",
            "export",
            "familiar",
            "help",
            "init",
            "integrations",
            "learn",
            "memory",
            "model",
            "permissions",
            "plan",
            "plugin",
            "review",
            "rewind",
            "search",
            "session",
            "skills",
            "stash",
            "status",
            "tasks",
            "thinking",
            "update",
            "usage",
        ]
        .into_iter()
        .collect::<BTreeSet<_>>();

        assert_eq!(actual.len(), 31);
        assert_eq!(actual, expected);
    }

    #[test]
    fn active_catalog_child_aliases_dispatch_through_their_parent() {
        for (name, args) in [
            ("reload", ""),
            ("plugin", "refresh"),
            ("plugins", "reload"),
            ("plugins", "refresh"),
        ] {
            let resolution = resolve_catalog_command(name, args)
                .unwrap_or_else(|| panic!("/{name} {args} should resolve"));
            assert_eq!(resolution.path, "plugin reload");
            assert_eq!(resolution.dispatch_name, "plugin");
            assert_eq!(resolution.dispatch_args, "reload");
            assert!(matches!(
                resolution.lifecycle,
                catalog::CommandLifecycle::Active
            ));
        }
    }

    #[test]
    fn plugin_toggles_resolve_to_parent_with_arguments_intact() {
        use claurst_plugins::PluginSubCommand;
        for command in ["plugin", "plugins"] {
            for (args, expected) in [
                (
                    "enable fixture",
                    PluginSubCommand::Enable("fixture".to_string()),
                ),
                (
                    "disable fixture",
                    PluginSubCommand::Disable("fixture".to_string()),
                ),
            ] {
                let input = format!("/{command} {args}");
                let (name, parsed_args) = claurst_tui::input::parse_slash_command(&input);
                let resolution = resolve_catalog_command(name, parsed_args).unwrap();
                assert_eq!(resolution.path, "plugin");
                assert_eq!(resolution.dispatch_args, args);
                assert_eq!(claurst_plugins::parse_plugin_args(parsed_args), expected);
            }
        }
    }

    #[tokio::test]
    async fn grouped_parents_delegate_and_explain_unknown_children() {
        let _guard = CommandEnvGuard::with_coven_home(None);
        let mut ctx = make_ctx();

        assert!(matches!(
            execute_command("/account login --codex", &mut ctx).await,
            Some(CommandResult::StartLoginForProvider { provider, .. })
                if provider == claurst_core::accounts::PROVIDER_CODEX
        ));
        assert!(matches!(
            execute_command("/account refresh", &mut ctx).await,
            Some(CommandResult::RefreshProviderState)
        ));
        assert!(matches!(
            execute_command("/account connect", &mut ctx).await,
            Some(CommandResult::Message(message)) if message.contains("connect dialog")
        ));
        assert!(matches!(
            execute_command("/integrations hooks", &mut ctx).await,
            Some(CommandResult::Message(message)) if message.contains("No hooks configured")
        ));
        assert!(matches!(
            execute_command("/integrations chrome", &mut ctx).await,
            Some(CommandResult::Message(message)) if message.contains("Usage: /chrome")
        ));
        assert!(matches!(
            execute_command("/stash link not-a-url", &mut ctx).await,
            Some(CommandResult::Message(message)) if message.contains("Usage:")
        ));

        for (input, children) in [
            ("/account mystery", "login, logout, list, dedupe"),
            ("/integrations mystery", "hooks, mcp, chrome"),
            ("/stash mystery", "link, links, attach, attachments"),
        ] {
            let result = execute_command(input, &mut ctx).await;
            let Some(CommandResult::Error(message)) = result else {
                panic!("{input} should reject an unknown child");
            };
            assert!(message.contains("Valid children:"), "{message}");
            assert!(message.contains(children), "{message}");
            assert!(message.contains("Usage: /"), "{message}");
        }
    }

    #[tokio::test]
    async fn canonical_parent_subcommands_delegate_to_existing_handlers() {
        let _guard = CommandEnvGuard::with_coven_home(None);
        let mut ctx = make_ctx();

        assert!(matches!(
            execute_command("/config splash show", &mut ctx).await,
            Some(CommandResult::ConfigChangeMessage(_, _))
        ));
        assert!(matches!(
            execute_command("/permissions sandbox status", &mut ctx).await,
            Some(CommandResult::Message(message)) if message.contains("Sandbox mode")
        ));
        assert!(matches!(
            execute_command("/familiar incant caveman", &mut ctx).await,
            Some(CommandResult::SpeechMode { .. })
        ));
        assert!(matches!(
            execute_command("/familiar whisper explain this", &mut ctx).await,
            Some(CommandResult::UserMessage(message)) if message.contains("explain this")
        ));
        assert!(matches!(
            execute_command("/update version", &mut ctx).await,
            Some(CommandResult::Message(message)) if message.contains("Coven v")
        ));
        assert!(matches!(
            execute_command("/update notes", &mut ctx).await,
            Some(CommandResult::Message(message)) if message.contains("What's new")
        ));
        assert!(matches!(
            execute_command("/thinking back", &mut ctx).await,
            Some(CommandResult::Message(_))
        ));

        let session_result = execute_command("/session resume", &mut ctx).await;
        assert!(
            !matches!(
                session_result,
                Some(CommandResult::Error(message)) if message.contains("Unknown subcommand")
            ),
            "/session resume should delegate to ResumeCommand"
        );
    }

    #[tokio::test]
    async fn removed_paths_return_exact_replacements_before_dynamic_templates() {
        let mut ctx = make_ctx();
        let removed = [
            ("reload-plugins", "plugin reload"),
            ("doctor", "status doctor"),
            ("switch", "account switch"),
            ("refresh", "account refresh"),
            ("import-config", "config import"),
            ("fork", "session fork"),
            ("theme", "config theme"),
            ("output-style", "config output-style"),
            ("keybindings", "config keybindings"),
            ("share", "export share"),
            ("add-dir", "session add-dir"),
            ("agents", "familiar list"),
            ("branch", "session branch"),
            ("tag", "session tag"),
            ("pr-comments", "review pr-comments"),
            ("copy", "export copy"),
            ("fast", "effort fast"),
            ("think-back", "thinking back"),
            ("advisor", "config advisor"),
            ("managed-agents", "familiar managed"),
            ("goal", "coven goal"),
        ];

        for (name, replacement) in removed {
            assert_eq!(
                preflight_interactive_slash_command(name, "", &mut ctx),
                Err(format!("/{name} was removed; use /{replacement}")),
                "/{name} did not return its exact interactive preflight error"
            );
            ctx.config.commands.insert(
                name.to_string(),
                claurst_core::CommandTemplate {
                    template: "dynamic command must not run".to_string(),
                    ..Default::default()
                },
            );
            let result = execute_command(&format!("/{name}"), &mut ctx).await;
            assert!(
                matches!(
                    result,
                    Some(CommandResult::Error(message))
                        if message == format!("/{name} was removed; use /{replacement}")
                ),
                "/{name} did not return its exact removal error"
            );
        }
    }

    #[test]
    fn deprecated_accounts_dedupe_has_specific_replacement() {
        let resolution =
            resolve_catalog_command("accounts", "dedupe").expect("accounts dedupe should resolve");
        assert_eq!(resolution.path, "accounts dedupe");
        assert_eq!(resolution.dispatch_name, "accounts");
        assert_eq!(resolution.dispatch_args, "dedupe");
        assert!(matches!(
            resolution.lifecycle,
            catalog::CommandLifecycle::Removed { ref replacement, .. }
                if replacement == "account dedupe"
        ));
    }

    // ---- Stash command tests -------------------------------------------------

    #[test]
    fn parse_stash_args_splits_positionals_and_flags() {
        let (positional, flags) =
            parse_stash_args("add https://example.com --title Example site --tags a,b --note x y");
        assert_eq!(positional, vec!["add", "https://example.com"]);
        assert_eq!(flags.get("title").map(String::as_str), Some("Example site"));
        assert_eq!(flags.get("tags").map(String::as_str), Some("a,b"));
        assert_eq!(flags.get("note").map(String::as_str), Some("x y"));
    }

    #[test]
    fn parse_stash_args_handles_valueless_flags() {
        let (positional, flags) = parse_stash_args("list --project");
        assert_eq!(positional, vec!["list"]);
        assert_eq!(flags.get("project").map(String::as_str), Some(""));
    }

    #[test]
    fn parse_stash_args_supports_quoted_tokens() {
        let (positional, flags) =
            parse_stash_args("add \"/tmp/My Docs/spec v2.pdf\" --title 'API spec (v2)' --tags a,b");
        assert_eq!(positional, vec!["add", "/tmp/My Docs/spec v2.pdf"]);
        assert_eq!(
            flags.get("title").map(String::as_str),
            Some("API spec (v2)")
        );
        assert_eq!(flags.get("tags").map(String::as_str), Some("a,b"));
    }

    #[test]
    fn parse_stash_args_quoted_value_keeps_dashes() {
        let (_, flags) = parse_stash_args("x --note \"see --verbose flag\"");
        assert_eq!(
            flags.get("note").map(String::as_str),
            Some("see --verbose flag")
        );
        assert!(!flags.contains_key("verbose"));
    }

    #[test]
    fn stash_tags_are_trimmed_and_non_empty() {
        let (_, flags) = parse_stash_args("x --tags a, b ,,c");
        assert_eq!(stash_tags_from_flags(&flags), vec!["a", "b", "c"]);
    }

    #[tokio::test]
    async fn link_command_refuses_hosted_mode() {
        let mut ctx = make_ctx();
        ctx.config.hosted_review.enabled = true;
        let result = LinkCommand.execute("list", &mut ctx).await;
        match result {
            CommandResult::Message(msg) => assert!(msg.contains("hosted review")),
            other => panic!("expected refusal message, got {:?}", other),
        }
    }

    #[tokio::test]
    async fn attach_command_refuses_hosted_mode() {
        let mut ctx = make_ctx();
        ctx.config.hosted_review.enabled = true;
        let result = AttachCommand.execute("list", &mut ctx).await;
        match result {
            CommandResult::Message(msg) => assert!(msg.contains("hosted review")),
            other => panic!("expected refusal message, got {:?}", other),
        }
    }

    fn message_text(result: CommandResult) -> String {
        match result {
            CommandResult::Message(msg) => msg,
            other => panic!("expected message, got {:?}", other),
        }
    }

    #[tokio::test]
    async fn link_and_attach_round_trip_against_temp_home() {
        let _guard = CommandEnvGuard::with_coven_home(Some("tester"));
        let mut ctx = make_ctx();

        // Save and list a link.
        let saved = message_text(
            LinkCommand
                .execute(
                    "https://example.com/docs --title \"Example docs\" --tags demo",
                    &mut ctx,
                )
                .await,
        );
        assert!(saved.contains("Saved link"), "{saved}");
        let listing = message_text(LinkCommand.execute("list --tag demo", &mut ctx).await);
        assert!(listing.contains("https://example.com/docs"), "{listing}");
        assert!(listing.contains("Example docs"), "{listing}");

        // Attach a file whose path contains spaces (quoted).
        let files = tempfile::tempdir().unwrap();
        let src = files.path().join("my spec.txt");
        std::fs::write(&src, "attached-content").unwrap();
        let saved = message_text(
            AttachCommand
                .execute(
                    &format!("\"{}\" --title \"API spec\"", src.display()),
                    &mut ctx,
                )
                .await,
        );
        assert!(saved.contains("Saved attachment"), "{saved}");
        // "Saved attachment <id> — stored at <path>"
        let attachment_id = saved
            .split_whitespace()
            .nth(2)
            .map(str::to_string)
            .unwrap_or_default();
        let stored_path = saved
            .split(" stored at ")
            .nth(1)
            .map(str::trim)
            .map(std::path::PathBuf::from)
            .unwrap_or_default();
        assert!(stored_path.exists(), "stored copy missing: {saved}");
        assert_eq!(
            std::fs::read_to_string(&stored_path).unwrap(),
            "attached-content"
        );

        // Kind scoping: /link remove cannot resolve the attachment id.
        let cross = LinkCommand
            .execute(&format!("remove {attachment_id}"), &mut ctx)
            .await;
        assert!(
            matches!(cross, CommandResult::Error(_)),
            "cross-kind removal must fail, got {:?}",
            cross
        );
        assert!(stored_path.exists());

        // /attach remove deletes the row and the stored copy.
        let removed = message_text(
            AttachCommand
                .execute(&format!("remove {attachment_id}"), &mut ctx)
                .await,
        );
        assert!(removed.contains("Removed attachment"), "{removed}");
        assert!(!stored_path.exists());

        // /link remove cleans up the link too.
        let listing = message_text(LinkCommand.execute("list", &mut ctx).await);
        let link_id = listing
            .lines()
            .nth(1)
            .and_then(|line| line.split_whitespace().next())
            .map(str::to_string)
            .unwrap_or_default();
        let removed = message_text(
            LinkCommand
                .execute(&format!("remove {link_id}"), &mut ctx)
                .await,
        );
        assert!(removed.contains("Removed link"), "{removed}");
        let listing = message_text(LinkCommand.execute("list", &mut ctx).await);
        assert!(listing.contains("none"), "{listing}");
    }

    #[test]
    fn test_all_commands_have_unique_names() {
        let mut names = std::collections::HashSet::new();
        for cmd in all_commands() {
            assert!(
                names.insert(cmd.name().to_string()),
                "Duplicate command name: {}",
                cmd.name()
            );
        }
    }

    #[test]
    fn active_presentation_paths_are_unique() {
        let mut paths = std::collections::HashSet::new();
        for spec in catalog::flatten_catalog(&visible_builtin_presentation_catalog()) {
            assert!(
                paths.insert(spec.path.as_str()),
                "duplicate presentation path"
            );
        }
    }

    #[test]
    fn catalog_presentation_includes_all_non_hidden_registered_primaries() {
        let catalog = visible_builtin_presentation_catalog();
        let paths = catalog::flatten_catalog(&catalog)
            .into_iter()
            .map(|spec| spec.path.as_str())
            .collect::<std::collections::HashSet<_>>();
        let registered_primaries = all_commands()
            .iter()
            .filter(|command| !command.hidden())
            .map(|command| command.name())
            .collect::<std::collections::HashSet<_>>();

        assert!(
            registered_primaries.is_subset(&paths),
            "non-hidden registered commands missing from presentation: {:?}",
            registered_primaries.difference(&paths).collect::<Vec<_>>()
        );
        for path in ["account", "integrations", "stash"] {
            assert!(
                paths.contains(path),
                "canonical grouped root /{path} is missing"
            );
        }
        for path in ["login", "accounts", "mcp", "attach", "resume"] {
            assert!(
                !paths.contains(path),
                "deprecated root /{path} must not be presented"
            );
        }
    }

    #[test]
    fn catalog_presentation_includes_all_active_folded_children() {
        let catalog = visible_builtin_presentation_catalog();
        let paths = catalog::flatten_catalog(&catalog)
            .into_iter()
            .map(|spec| spec.path.as_str())
            .collect::<std::collections::HashSet<_>>();

        for path in [
            "account login",
            "account logout",
            "account list",
            "account dedupe",
            "account providers",
            "account connect",
            "account switch",
            "account refresh",
            "config theme",
            "config output-style",
            "config splash",
            "usage cost",
            "usage context",
            "usage stats",
            "session rename",
            "session resume",
            "session fork",
            "session branch",
            "session tag",
            "session add-dir",
            "review pr-comments",
            "review security",
            "review ultra",
            "rewind list",
            "rewind diff",
            "thinking back",
            "effort fast",
            "export copy",
            "export share",
            "status doctor",
            "plugin reload",
            "integrations hooks",
            "integrations mcp",
            "integrations chrome",
            "stash link",
            "stash attach",
            "permissions sandbox",
            "update version",
            "update notes",
            "familiar account",
            "familiar incant",
            "familiar whisper",
            "familiar handoff",
        ] {
            assert!(paths.contains(path), "missing visible child path {path}");
        }
        #[cfg(feature = "steer")]
        assert!(paths.contains("thinking steer"));
    }

    #[test]
    fn active_catalog_children_have_a_command_or_tui_route() {
        let command_routes = [
            "help feedback",
            "account login",
            "account logout",
            "account list",
            "account dedupe",
            "account providers",
            "account switch",
            "account refresh",
            "config splash",
            "config theme",
            "config output-style",
            "config keybindings",
            "config import",
            "config advisor",
            "coven goal",
            "effort fast",
            "export share",
            "export copy",
            "familiar account",
            "familiar incant",
            "familiar whisper",
            "familiar list",
            "familiar managed",
            "integrations chrome",
            "permissions sandbox",
            "plugin reload",
            "review pr-comments",
            "review security",
            "review ultra",
            "rewind list",
            "rewind diff",
            "session rename",
            "session resume",
            "session fork",
            "session branch",
            "session tag",
            "session add-dir",
            "stash link",
            "stash attach",
            "status doctor",
            "thinking back",
            "update version",
            "update notes",
            "usage cost",
            "usage context",
            "usage stats",
        ]
        .into_iter()
        .collect::<BTreeSet<_>>();
        let tui_routes = [
            "account connect",
            "familiar handoff",
            "integrations hooks",
            "integrations mcp",
            "status logs",
        ]
        .into_iter()
        .collect::<BTreeSet<_>>();
        #[cfg(feature = "steer")]
        let tui_routes = {
            let mut routes = tui_routes;
            routes.insert("thinking steer");
            routes
        };

        for spec in catalog::flatten_catalog(&catalog::builtin_catalog_template()) {
            if spec.path.contains(' ')
                && matches!(
                    &spec.lifecycle,
                    catalog::CommandLifecycle::Active | catalog::CommandLifecycle::Advanced
                )
            {
                assert!(
                    command_routes.contains(spec.path.as_str())
                        || tui_routes.contains(spec.path.as_str()),
                    "{} has no command or TUI route",
                    spec.path
                );
            }
        }
    }

    #[test]
    fn dynamic_catalog_reserves_registered_catalog_and_tui_builtin_surfaces() {
        assert!(find_command("speed").is_none());
        assert!(matches!(
            catalog::find_catalog_spec(&builtin_catalog(), "login")
                .expect("login catalog metadata")
                .lifecycle,
            catalog::CommandLifecycle::Removed { .. }
        ));

        let entries = filter_dynamic_builtin_collisions(vec![
            dynamic_catalog_entry(
                "login".to_string(),
                "Custom login".to_string(),
                catalog::CommandSource::User,
            ),
            dynamic_catalog_entry(
                "speed".to_string(),
                "Custom speed".to_string(),
                catalog::CommandSource::Skill,
            ),
            dynamic_catalog_entry(
                "survey".to_string(),
                "Custom survey".to_string(),
                catalog::CommandSource::Plugin,
            ),
            dynamic_catalog_entry(
                "handoff".to_string(),
                "Custom handoff".to_string(),
                catalog::CommandSource::User,
            ),
            dynamic_catalog_entry(
                "stats".to_string(),
                "Custom stats".to_string(),
                catalog::CommandSource::Plugin,
            ),
        ]);

        assert!(entries.is_empty());
    }

    #[test]
    fn composed_catalog_includes_passed_plugin_command_definitions() {
        let plugin_commands = vec![claurst_plugins::PluginCommandDef {
            name: "catalog-plugin-fixture".to_string(),
            description: "Plugin catalog fixture".to_string(),
            plugin_name: "fixture".to_string(),
            plugin_source_id: "fixture-source".to_string(),
            run_action: claurst_plugins::CommandRunAction::StaticResponse(String::new()),
            plugin_capabilities: None,
        }];

        let catalog = composed_catalog(
            &claurst_core::config::Config::default(),
            std::path::Path::new("."),
            &plugin_commands,
        );

        assert!(catalog
            .iter()
            .any(|entry| { entry.path == "catalog-plugin-fixture" && entry.source == "plugin" }));
    }

    #[test]
    fn composed_catalog_uses_canonical_categories_and_path_order() {
        let plugin_commands = vec![claurst_plugins::PluginCommandDef {
            name: "catalog-plugin-fixture".to_string(),
            description: "Plugin catalog fixture".to_string(),
            plugin_name: "fixture".to_string(),
            plugin_source_id: "fixture-source".to_string(),
            run_action: claurst_plugins::CommandRunAction::StaticResponse(String::new()),
            plugin_capabilities: None,
        }];
        let catalog = composed_catalog(
            &claurst_core::config::Config::default(),
            std::path::Path::new("."),
            &plugin_commands,
        );
        let mut sections = Vec::new();

        for entry in &catalog {
            if sections.last() != Some(&entry.category) {
                sections.push(entry.category.clone());
            }
        }

        assert_eq!(
            sections,
            vec![
                "Start & Navigate",
                "Work & Review",
                "Conversation",
                "Account & Models",
                "Customize",
                "Extend",
                "Coven & Advanced",
            ]
        );
        assert!(catalog
            .iter()
            .find(|entry| entry.path == "catalog-plugin-fixture")
            .is_some_and(|entry| entry.category == "Extend" && entry.source == "plugin"));
        for entries in catalog.windows(2) {
            if entries[0].category == entries[1].category {
                assert!(
                    entries[0].path <= entries[1].path,
                    "{} should precede {} in {}",
                    entries[0].path,
                    entries[1].path,
                    entries[0].category,
                );
            }
        }
    }

    #[test]
    fn structured_review_output_parses_memory_refs() {
        let review = parse_structured_review_output(
            r#"{"findings":[{"title":"Auth check","memory_refs":["mem_auth"],"memory_dependent":true}]}"#,
        )
        .unwrap();

        assert_eq!(review.findings[0].memory_refs, vec!["mem_auth"]);
        assert!(validate_structured_review_memory_refs(&review).is_empty());
    }

    #[test]
    fn structured_review_output_warns_when_memory_refs_missing() {
        let review = parse_structured_review_output(
            r#"{"findings":[{"title":"Auth check","memory_dependent":true}]}"#,
        )
        .unwrap();

        let warnings = validate_structured_review_memory_refs(&review);
        assert_eq!(warnings.len(), 1);
        assert!(warnings[0].contains("Auth check"));
        assert!(warnings[0].contains("memory_refs"));
    }

    #[test]
    fn extract_memory_citations_finds_ids_in_prose() {
        // The hex id below is a fake memory id fixture. # gitleaks:allow
        let text = "Issue depends on mem_auth_policy (see memory_refs: [\"mem_1a2b3c4d5e6f7a8b\"]). mem_auth_policy repeated.";
        let cited = extract_memory_citations(text);
        assert_eq!(cited, vec!["mem_auth_policy", "mem_1a2b3c4d5e6f7a8b"]); // gitleaks:allow
    }

    #[test]
    fn review_citation_validation_flags_unknown_ids() {
        let loaded = vec!["mem_known".to_string()];
        let warnings = validate_review_memory_citations(
            "- [MAJOR] src/auth.rs:10 — violates mem_unknown policy",
            &loaded,
        );
        assert_eq!(warnings.len(), 1);
        assert!(warnings[0].contains("mem_unknown"));

        assert!(validate_review_memory_citations(
            "- [MAJOR] src/auth.rs:10 — violates mem_known policy",
            &loaded,
        )
        .is_empty());
    }

    #[test]
    fn review_citation_validation_covers_structured_output() {
        let loaded = vec!["mem_known".to_string()];
        let warnings = validate_review_memory_citations(
            r#"{"findings":[{"title":"Needs memory","memory_dependent":true}]}"#,
            &loaded,
        );
        assert_eq!(warnings.len(), 1);
        assert!(warnings[0].contains("memory_refs"));
    }

    #[test]
    fn review_memory_citation_block_lists_loaded_entries() {
        let options = claurst_core::claudemd::MemoryLoadOptions::hosted_review();
        let file = claurst_core::claudemd::MemoryFileInfo {
            path: std::path::PathBuf::from("managed.md"),
            scope: claurst_core::claudemd::MemoryScope::Managed,
            content: "Cite this policy.".to_string(),
            frontmatter: claurst_core::claudemd::MemoryFrontmatter {
                id: Some("mem_cite_policy".to_string()),
                trust: Some(claurst_core::hosted_review::MemorySourceTrust::MaintainerApproved),
                source: Some("managed-rules".to_string()),
                ..Default::default()
            },
            mtime: None,
        };

        let block = build_review_memory_citation_block(&[file], &options).unwrap();
        assert!(block.contains("mem_cite_policy"));
        assert!(block.contains("maintainer-approved"));

        assert!(build_review_memory_citation_block(&[], &options).is_none());
    }

    #[tokio::test]
    async fn test_learn_resolves_and_emits_skill_prompt() {
        // Resolvable by name and by alias.
        assert!(find_command("learn").is_some());
        assert!(find_command("scribe").is_some());

        let mut ctx = make_ctx();

        // No args → infer the target from the conversation.
        let result = LearnCommand.execute("", &mut ctx).await;
        let CommandResult::UserMessage(prompt) = result else {
            panic!("expected UserMessage");
        };
        assert!(prompt.contains("Hermes"), "names the Hermes persona");
        assert!(
            prompt.contains(".coven-code/skills/<name>/SKILL.md"),
            "writes to the discoverable skill path"
        );
        assert!(prompt.contains("when-to-use"), "instructs full frontmatter");
        assert!(
            prompt.contains("No target was named"),
            "empty args → infer-from-conversation framing"
        );

        // Explicit target → echoed into both the subject and locate steps.
        let result = LearnCommand
            .execute("deploy scripts/deploy.sh", &mut ctx)
            .await;
        let CommandResult::UserMessage(prompt) = result else {
            panic!("expected UserMessage");
        };
        assert!(
            prompt.contains("scripts/deploy.sh"),
            "interpolates the user-supplied target"
        );
    }

    #[test]
    fn test_find_command_by_name() {
        assert!(find_command("help").is_some());
        assert!(find_command("clear").is_some());
        assert!(find_command("exit").is_some());
        assert!(find_command("model").is_some());
        assert!(find_command("account").is_some());
        assert!(find_command("update").is_some());
    }

    #[tokio::test]
    async fn splash_command_hides_and_persists_welcome_screen() {
        let _guard = CommandEnvGuard::with_coven_home(None);
        let mut ctx = make_ctx();
        ctx.config.show_splash = Some(true);

        let command = find_command("config").expect("/config command");
        let result = command.execute("splash hide", &mut ctx).await;

        match result {
            CommandResult::ConfigChangeMessage(config, message) => {
                assert_eq!(config.show_splash, Some(false));
                assert!(message.contains("hidden"));
            }
            other => panic!("expected ConfigChangeMessage, got {other:?}"),
        }

        let settings = Settings::load_sync().expect("settings load");
        assert_eq!(settings.config.show_splash, Some(false));
    }

    #[tokio::test]
    async fn splash_command_toggles_by_default() {
        let _guard = CommandEnvGuard::with_coven_home(None);
        let mut ctx = make_ctx();
        ctx.config.show_splash = Some(true);

        let command = find_command("config").expect("/config command");
        let result = command.execute("splash ", &mut ctx).await;

        match result {
            CommandResult::ConfigChangeMessage(config, message) => {
                assert_eq!(config.show_splash, Some(false));
                assert!(message.contains("hidden"));
            }
            other => panic!("expected ConfigChangeMessage, got {other:?}"),
        }
    }

    #[test]
    fn test_find_command_with_slash_prefix() {
        // find_command should strip the leading / before lookup
        assert!(find_command("/help").is_some());
        assert!(find_command("/clear").is_some());
    }

    #[test]
    fn phase_two_legacy_aliases_are_removed() {
        // The Phase 2 hidden aliases' one-release grace period ended with
        // this release (issue #73 housekeeping): the names no longer resolve.
        // Their functionality lives on as subcommands of /config, /usage,
        // and /rewind.
        for name in [
            "color",
            "context",
            "cost",
            "revert",
            "statusline",
            "terminal-setup",
            "undo",
            "vim",
            "voice",
        ] {
            assert!(
                find_command(name).is_none(),
                "{name} should be fully removed after its alias grace period"
            );
        }
    }

    #[test]
    fn expired_roots_are_absent_from_the_registry() {
        let expired = [
            "reload-plugins",
            "doctor",
            "switch",
            "refresh",
            "import-config",
            "fork",
            "theme",
            "output-style",
            "keybindings",
            "share",
            "add-dir",
            "agents",
            "branch",
            "tag",
            "pr-comments",
            "copy",
            "fast",
            "think-back",
            "advisor",
            "managed-agents",
            "goal",
        ];

        assert_eq!(expired.len(), 21);
        for name in expired {
            assert!(
                find_command(name).is_none(),
                "{name} should be absent after its compatibility window"
            );
        }
    }

    #[test]
    fn retired_roots_are_not_registered() {
        for name in [
            "login",
            "logout",
            "accounts",
            "providers",
            "connect",
            "hooks",
            "mcp",
            "chrome",
            "link",
            "attach",
            "resume",
            "splash",
            "sandbox",
            "incant",
            "whisper",
            "version",
            "release-notes",
            "feedback",
            "handoff",
        ] {
            assert!(
                find_command(name).is_none(),
                "{name} must no longer dispatch"
            );
        }
        #[cfg(feature = "steer")]
        {
            assert!(find_command("steer").is_none());
        }
    }

    #[tokio::test]
    async fn usage_stats_subcommand_routes_to_stats() {
        let _guard = CommandEnvGuard::with_coven_home(None);
        let mut ctx = make_ctx();
        let command = find_command("usage").unwrap();
        let result = command.execute("stats", &mut ctx).await;
        match result {
            CommandResult::Message(message) => {
                assert!(message.contains("Session Statistics") || message.contains("oken"))
            }
            other => panic!("expected stats message, got {:?}", other),
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn session_and_export_absorb_their_clusters() {
        let _guard = CommandEnvGuard::with_coven_home(None);
        let mut ctx = make_ctx();

        // /session list still works and fork/branch/tag/add-dir route to
        // their absorbed implementations (never an unknown-subcommand error).
        let session = find_command("session").unwrap();
        for sub in ["tag list", "branch list", "add-dir"] {
            let result = session.execute(sub, &mut ctx).await;
            if let CommandResult::Error(message) = &result {
                assert!(
                    !message.contains("Unknown subcommand"),
                    "/session {sub} should route to the absorbed command, got: {message}"
                );
            }
        }

        // /export copy routes to the clipboard copy path.
        let export = find_command("export").unwrap();
        let result = export.execute("copy", &mut ctx).await;
        match result {
            CommandResult::Message(message) => {
                assert!(message.contains("No assistant messages"))
            }
            other => panic!("expected copy-path message, got {:?}", other),
        }
    }

    #[tokio::test]
    async fn account_thinking_effort_absorb_their_clusters() {
        let _guard = CommandEnvGuard::with_coven_home(None);
        let mut ctx = make_ctx();

        // /account refresh routes to the provider-reset path.
        let login = find_command("account").unwrap();
        let result = login.execute("refresh", &mut ctx).await;
        assert!(
            matches!(result, CommandResult::RefreshProviderState),
            "/account refresh should route to the refresh path"
        );

        // /thinking back routes to the think-back trace viewer.
        let thinking = find_command("thinking").unwrap();
        let result = thinking.execute("back", &mut ctx).await;
        assert!(
            !matches!(result, CommandResult::Error(_)),
            "/thinking back should route to the think-back path"
        );

        // /effort fast routes to the fast-mode toggle.
        let effort = find_command("effort").unwrap();
        let result = effort.execute("fast on", &mut ctx).await;
        assert!(
            matches!(result, CommandResult::ConfigChangeMessage(_, _)),
            "/effort fast should route to the fast-mode toggle"
        );
        assert!(matches!(
            effort.execute("faston", &mut ctx).await,
            CommandResult::Error(_)
        ));
    }

    #[tokio::test]
    async fn config_review_status_absorb_their_clusters() {
        let _guard = CommandEnvGuard::with_coven_home(None);
        let mut ctx = make_ctx();

        // /config advisor routes to the advisor settings path.
        let config = find_command("config").unwrap();
        let result = config.execute("advisor", &mut ctx).await;
        match result {
            CommandResult::Message(message) => assert!(message.contains("Advisor model")),
            other => panic!("expected advisor message, got {:?}", other),
        }

        // /config output-style shows/sets the output style.
        let result = config.execute("output-style", &mut ctx).await;
        assert!(
            !matches!(result, CommandResult::Error(_)),
            "/config output-style should route to the output-style command"
        );

        // /status doctor routes to the diagnostic suite.
        let status = find_command("status").unwrap();
        let result = status.execute("doctor", &mut ctx).await;
        match result {
            CommandResult::Message(message) => {
                assert!(message.to_lowercase().contains("coven"))
            }
            other => panic!("expected doctor diagnostics, got {:?}", other),
        }
    }

    #[tokio::test]
    async fn agent_command_absorbs_agents_and_managed() {
        let _guard = CommandEnvGuard::with_coven_home(None);
        let mut ctx = make_ctx();
        let command = find_command("agent").unwrap();

        // /agent list routes to the named agents command's listing, read
        // off the loop's thread.
        let result = command.execute("list", &mut ctx).await;
        let CommandResult::DaemonListing(listing) = result else {
            panic!("/agent list should route to the agents listing, got {result:?}");
        };
        assert_eq!(listing.command(), "/familiar list");
        assert!(listing
            .run()
            .is_ok_and(|text| text.starts_with("Available Agents")));

        // /agent managed routes to the managed-agents surface.
        let result = command.execute("managed", &mut ctx).await;
        assert!(
            !matches!(result, CommandResult::Error(_)),
            "/agent managed should route to the managed-agents surface"
        );
    }

    #[tokio::test]
    async fn config_command_owns_folded_ui_settings() {
        let _guard = CommandEnvGuard::with_coven_home(None);
        let mut ctx = make_ctx();
        let command = find_command("config").unwrap();

        let result = command.execute("color", &mut ctx).await;
        match result {
            CommandResult::Message(message) => assert!(message.contains("Current prompt color")),
            other => panic!("expected color status message, got {:?}", other),
        }

        let result = command.execute("statusline", &mut ctx).await;
        match result {
            CommandResult::Message(message) => {
                assert!(message.contains("Status line configuration"))
            }
            other => panic!("expected statusline message, got {:?}", other),
        }

        let result = command.execute("voice status", &mut ctx).await;
        match result {
            CommandResult::Message(message) => assert!(message.contains("Voice mode")),
            other => panic!("expected voice status message, got {:?}", other),
        }

        let result = command.execute("vim on", &mut ctx).await;
        match result {
            CommandResult::Message(message) => assert!(message.contains("Editor mode set to vim")),
            other => panic!("expected vim setting message, got {:?}", other),
        }
    }

    #[tokio::test]
    async fn usage_command_owns_cost_and_context_views() {
        let mut ctx = make_ctx();
        let command = find_command("usage").unwrap();

        let result = command.execute("cost", &mut ctx).await;
        match result {
            CommandResult::Message(message) => assert!(message.contains("Session Cost")),
            other => panic!("expected cost message, got {:?}", other),
        }

        let result = command.execute("context", &mut ctx).await;
        match result {
            CommandResult::Message(message) => assert!(message.contains("Context Window Usage")),
            other => panic!("expected context message, got {:?}", other),
        }
    }

    #[tokio::test]
    async fn rewind_with_args_routes_to_file_rollback_not_overlay() {
        let _guard = CommandEnvGuard::with_coven_home(None);
        let mut ctx = make_ctx();
        ctx.messages.push(claurst_core::types::Message::user("hi"));
        let command = find_command("rewind").unwrap();

        // `list` must reach the checkpoints path, never the overlay.
        let result = command.execute("list", &mut ctx).await;
        assert!(
            !matches!(result, CommandResult::OpenRewindOverlay),
            "/rewind list must route to the revert/checkpoints path"
        );

        // `diff` must reach the snapshot-diff path, never the overlay.
        let result = command.execute("diff", &mut ctx).await;
        assert!(
            !matches!(result, CommandResult::OpenRewindOverlay),
            "/rewind diff must route to the snapshot diff path"
        );
    }

    #[tokio::test]
    async fn rewind_without_args_keeps_existing_behavior() {
        let mut ctx = make_ctx();
        let command = find_command("rewind").unwrap();
        let result = command.execute("", &mut ctx).await;
        match result {
            CommandResult::Message(message) => assert!(message.contains("Nothing to rewind")),
            other => panic!("expected empty-conversation message, got {:?}", other),
        }
    }

    #[test]
    fn test_find_command_by_alias() {
        // /help has aliases "h" and "?"
        assert!(find_command("h").is_some());
        assert!(find_command("?").is_some());
        // /clear has alias "c"
        assert!(find_command("c").is_some());
        assert!(find_command("settings").is_some());
        assert!(find_command("continue").is_none());
        assert!(find_command("bug").is_none());
        assert!(find_command("bashes").is_some());
        assert!(find_command("remote").is_some());
        assert!(find_command("sandbox-toggle").is_none());
        assert!(find_command("btw").is_none());
    }

    #[test]
    fn upgrade_command_parses_latest_release_redirect_locations() {
        assert_eq!(
            latest_release_version_from_location(
                "https://github.com/OpenCoven/coven-code/releases/tag/v0.2.0"
            )
            .as_deref(),
            Some("0.2.0")
        );
        assert_eq!(
            latest_release_version_from_location(
                "/OpenCoven/coven-code/releases/tag/v1.2.3?expanded=true"
            )
            .as_deref(),
            Some("1.2.3")
        );
        assert_eq!(
            latest_release_version_from_location(
                "https://github.com/OpenCoven/coven-code/releases"
            ),
            None
        );
    }

    #[test]
    fn test_find_command_not_found() {
        assert!(find_command("nonexistent_command_xyz").is_none());
    }

    #[test]
    fn test_core_commands_present() {
        let expected = [
            "help",
            "clear",
            "compact",
            "exit",
            "model",
            "config",
            "account",
            "integrations",
            "stash",
            "status",
            "diff",
            "memory",
            "permissions",
            "plan",
            "tasks",
            "session",
            "usage",
            "update",
            "plugin",
            "review",
            "coven",
            "familiar",
        ];
        for name in &expected {
            assert!(
                find_command(name).is_some(),
                "Expected command '{}' not in all_commands()",
                name
            );
        }
    }

    // ---- Command execution tests --------------------------------------------

    #[tokio::test]
    async fn help_resolves_grouped_paths_and_preserves_feedback() {
        let mut ctx = make_ctx();
        assert!(
            matches!(execute_command("/help account login", &mut ctx).await,
            Some(CommandResult::Message(message)) if message.contains("Usage: /account login [anthropic|codex|--codex] [--console] [--label <name>]"))
        );
        assert!(
            matches!(execute_command("/help feedback usability report", &mut ctx).await,
            Some(CommandResult::Message(message)) if message.contains("Suggested report summary: usability report"))
        );
    }

    #[tokio::test]
    async fn help_preserves_argument_rich_command_details() {
        let mut ctx = make_ctx();
        for (path, expected) in [
            ("config", "/config set"),
            ("export", "--output"),
            ("effort", "low|normal|high"),
            ("coven sessions", "sessions"),
            ("session fork", "[message_index]"),
        ] {
            assert!(
                matches!(execute_command(&format!("/help {path}"), &mut ctx).await,
                Some(CommandResult::Message(message)) if message.contains(expected)),
                "{path}"
            );
        }
    }

    #[tokio::test]
    async fn every_retired_path_and_alias_rejects_execution() {
        let mut ctx = make_ctx();
        let catalog = builtin_catalog();
        for entry in catalog::flatten_catalog(&catalog) {
            if let catalog::CommandLifecycle::Removed { replacement } = &entry.lifecycle {
                for path in std::iter::once(&entry.path).chain(entry.aliases.iter()) {
                    assert!(
                        matches!(execute_command(&format!("/{path}"), &mut ctx).await,
                        Some(CommandResult::Error(message)) if message == format!("/{path} was removed; use /{replacement}")),
                        "retired path /{path} must not execute"
                    );
                }
            }
        }
    }

    #[tokio::test]
    async fn test_clear_command_returns_clear_conversation() {
        let mut ctx = make_ctx();
        let cmd = find_command("clear").unwrap();
        let result = cmd.execute("", &mut ctx).await;
        assert!(matches!(result, CommandResult::ClearConversation));
    }

    #[tokio::test]
    async fn account_refresh_requests_provider_reset() {
        let mut ctx = make_ctx();
        let cmd = find_command("account").unwrap();
        let result = cmd.execute("refresh", &mut ctx).await;
        assert!(matches!(result, CommandResult::RefreshProviderState));
    }

    #[tokio::test]
    async fn test_exit_command_returns_exit() {
        let mut ctx = make_ctx();
        let cmd = find_command("exit").unwrap();
        let result = cmd.execute("", &mut ctx).await;
        assert!(matches!(result, CommandResult::Exit));
    }

    #[tokio::test]
    async fn test_doctor_command_reports_coven_substrate() {
        // /doctor must surface a "Coven Substrate" section regardless of
        // whether the daemon is online. This pins the Phase 7 diagnostics-
        // coverage requirement so future doctor refactors don't accidentally
        // drop the substrate report and silently regress the gap closure.
        let mut ctx = make_ctx();
        let cmd = find_command("status").expect("/status must be registered");
        let result = cmd.execute("doctor", &mut ctx).await;
        match result {
            CommandResult::Message(msg) => {
                assert!(
                    msg.contains("Coven Substrate"),
                    "/doctor output must include a 'Coven Substrate' section, got:\n{msg}"
                );
                // Either the daemon is installed and we report status/version,
                // or it isn't and we point at the install hint. Both paths
                // must produce a non-empty section.
                #[cfg(unix)]
                let has_status = msg.contains("Daemon online")
                    || msg.contains("Daemon socket present")
                    || msg.contains("Daemon not installed");
                #[cfg(not(unix))]
                let has_status = msg
                    .contains("The Coven daemon client is unsupported on this platform.")
                    && !msg.contains("Daemon not installed")
                    && !msg.contains("npm install -g @opencoven/coven");
                assert!(
                    has_status,
                    "/doctor substrate section is empty, got:\n{msg}"
                );
            }
            other => panic!("expected Message from /doctor, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn test_doctor_help_mentions_substrate() {
        // The /doctor help text must document the substrate check so users
        // can tell what `/doctor` covers without running it.
        let cmd = DoctorCommand;
        assert!(
            cmd.help().contains("Coven Substrate"),
            "/doctor help should mention Coven Substrate, got:\n{}",
            cmd.help()
        );
    }

    #[tokio::test]
    async fn test_version_command_returns_message() {
        let mut ctx = make_ctx();
        let cmd = find_command("update").unwrap();
        let result = cmd.execute("version", &mut ctx).await;
        assert!(matches!(result, CommandResult::Message(_)));
        if let CommandResult::Message(msg) = result {
            assert!(
                msg.contains("claude") || msg.contains("Coven") || msg.contains('.'),
                "Version message should contain version number, got: {}",
                msg
            );
        }
    }

    #[tokio::test]
    async fn test_usage_cost_returns_message() {
        let mut ctx = make_ctx();
        let cmd = find_command("usage").unwrap();
        let result = cmd.execute("cost", &mut ctx).await;
        assert!(matches!(result, CommandResult::Message(_)));
    }

    #[tokio::test]
    async fn test_login_command_starts_oauth_flow() {
        let mut ctx = make_ctx();
        let cmd = find_command("account").unwrap();
        // Default (no --console) → Anthropic, login_with_claude_ai = true
        let result = cmd.execute("login ", &mut ctx).await;
        match result {
            CommandResult::StartLoginForProvider {
                provider,
                login_with_claude_ai,
                label,
            } => {
                assert_eq!(provider, claurst_core::accounts::PROVIDER_ANTHROPIC);
                assert!(login_with_claude_ai);
                assert!(label.is_none());
            }
            other => panic!("expected StartLoginForProvider, got {:?}", other),
        }
    }

    #[tokio::test]
    async fn test_login_command_console_flag() {
        let mut ctx = make_ctx();
        let cmd = find_command("account").unwrap();
        let result = cmd.execute("login --console", &mut ctx).await;
        match result {
            CommandResult::StartLoginForProvider {
                provider,
                login_with_claude_ai,
                ..
            } => {
                assert_eq!(provider, claurst_core::accounts::PROVIDER_ANTHROPIC);
                assert!(!login_with_claude_ai);
            }
            other => panic!("expected StartLoginForProvider, got {:?}", other),
        }
    }

    #[tokio::test]
    async fn test_login_command_codex_flag() {
        let mut ctx = make_ctx();
        let cmd = find_command("account").unwrap();
        let result = cmd.execute("login --codex --label work", &mut ctx).await;
        match result {
            CommandResult::StartLoginForProvider {
                provider, label, ..
            } => {
                assert_eq!(provider, claurst_core::accounts::PROVIDER_CODEX);
                assert_eq!(label.as_deref(), Some("work"));
            }
            other => panic!("expected StartLoginForProvider, got {:?}", other),
        }
    }

    #[tokio::test]
    async fn account_login_accepts_named_providers_and_rejects_bad_flags() {
        let mut ctx = make_ctx();
        assert!(matches!(
            execute_command("/account login codex --label work", &mut ctx).await,
            Some(CommandResult::StartLoginForProvider { provider, label, .. })
                if provider == "codex" && label.as_deref() == Some("work")
        ));
        for input in [
            "/account login codex --console",
            "/account login --label --codex",
            "/account login unknown",
        ] {
            assert!(matches!(
                execute_command(input, &mut ctx).await,
                Some(CommandResult::Error(_))
            ));
        }
    }

    #[tokio::test]
    async fn test_switch_no_args_lists_accounts() {
        let mut ctx = make_ctx();
        let cmd = find_command("account").unwrap();
        let result = cmd.execute("switch", &mut ctx).await;
        // /switch with no args lists stored accounts (absorbs old /accounts).
        assert!(matches!(result, CommandResult::Message(_)));
    }

    #[tokio::test]
    async fn familiar_empty_args_uses_saved_roster_only() {
        let _guard = CommandEnvGuard::with_coven_home(Some("helper"));
        let mut ctx = make_ctx();
        ctx.config.familiar = Some("helper".to_string());

        assert!(current_familiar_roster().is_empty());

        let cmd = find_command("familiar").unwrap();
        let result = cmd.execute("", &mut ctx).await;

        match result {
            CommandResult::Message(msg) => {
                assert!(msg.contains("Current familiar: none"), "{msg}");
                assert!(!msg.contains("helper"), "{msg}");
            }
            other => panic!("expected Message, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn familiar_auto_without_saved_roster_returns_error() {
        let _guard = CommandEnvGuard::with_coven_home(Some("researcher"));
        let mut ctx = make_ctx();
        ctx.config.familiar = Some("existing".to_string());

        let cmd = find_command("familiar").unwrap();
        let result = cmd.execute("auto", &mut ctx).await;

        match result {
            CommandResult::Error(msg) => assert_eq!(
                msg,
                "Could not infer a familiar from USER/USERNAME and the saved roster."
            ),
            other => panic!("expected Error, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn agent_alias_resolves_to_unified_familiar_command() {
        let _guard = CommandEnvGuard::with_coven_home(None);
        let cmd = find_command("agent").expect("/agent should resolve");
        assert_eq!(
            cmd.name(),
            "familiar",
            "/agent must be an alias of the unified /familiar command"
        );
    }

    #[tokio::test]
    async fn familiar_info_shows_builtin_agent_with_access_tier() {
        let _guard = CommandEnvGuard::with_coven_home(None);
        let mut ctx = make_ctx();
        let cmd = find_command("familiar").unwrap();
        let result = cmd.execute("info build", &mut ctx).await;
        match result {
            CommandResult::Message(msg) => {
                assert!(msg.contains("Agent: @build"), "{msg}");
                assert!(msg.contains("Access: full"), "{msg}");
            }
            other => panic!("expected Message, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn familiar_bare_name_falls_back_to_agent_details() {
        // The old /agent <name> behavior: a non-roster name that exists in
        // the runtime agent map shows details instead of erroring.
        let _guard = CommandEnvGuard::with_coven_home(None);
        let mut ctx = make_ctx();
        let cmd = find_command("familiar").unwrap();
        let result = cmd.execute("plan", &mut ctx).await;
        match result {
            CommandResult::Message(msg) => {
                assert!(msg.contains("Agent: @plan"), "{msg}");
                assert!(msg.contains("Access: read-only"), "{msg}");
            }
            other => panic!("expected Message, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn familiar_overview_lists_runtime_agents_with_access() {
        let _guard = CommandEnvGuard::with_coven_home(None);
        let mut ctx = make_ctx();
        let cmd = find_command("familiar").unwrap();
        let result = cmd.execute("", &mut ctx).await;
        match result {
            CommandResult::Message(msg) => {
                assert!(msg.contains("Current familiar: none"), "{msg}");
                assert!(msg.contains("@build"), "{msg}");
                assert!(msg.contains("[full]"), "{msg}");
                assert!(msg.contains("[read-only]"), "{msg}");
            }
            other => panic!("expected Message, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn familiar_switch_reports_access_tier_and_persists() {
        let guard = CommandEnvGuard::with_coven_home(None);
        std::fs::write(
            guard.coven_home().join("familiars.toml"),
            "[[familiar]]\nid = \"orchestrator\"\nrole = \"Coordinator\"\naccess = \"full\"\n",
        )
        .expect("write roster");

        let mut ctx = make_ctx();
        let cmd = find_command("familiar").unwrap();
        let result = cmd.execute("orchestrator", &mut ctx).await;
        match result {
            CommandResult::ConfigChangeMessage(cfg, msg) => {
                assert_eq!(cfg.familiar.as_deref(), Some("orchestrator"));
                assert!(msg.contains("[full]"), "{msg}");
            }
            other => panic!("expected ConfigChangeMessage, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn familiar_roster_shows_resolved_access_tiers() {
        let guard = CommandEnvGuard::with_coven_home(None);
        std::fs::write(
            guard.coven_home().join("familiars.toml"),
            "[[familiar]]\nid = \"researcher\"\nrole = \"Research\"\n",
        )
        .expect("write roster");

        let mut ctx = make_ctx();
        let cmd = find_command("familiar").unwrap();
        let result = cmd.execute("", &mut ctx).await;
        match result {
            CommandResult::Message(msg) => {
                // Access omitted in the roster file → fails closed to read-only,
                // and the overview must say so.
                assert!(msg.contains("researcher"), "{msg}");
                assert!(msg.contains("[read-only]"), "{msg}");
            }
            other => panic!("expected Message, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn test_switch_command_requires_id() {
        let mut ctx = make_ctx();
        let cmd = find_command("account").unwrap();
        // A flag with no profile id is still an error.
        let result = cmd.execute("switch --codex", &mut ctx).await;
        assert!(matches!(result, CommandResult::Error(_)));
    }

    #[tokio::test]
    async fn test_help_command_returns_message() {
        let mut ctx = make_ctx();
        let cmd = find_command("help").unwrap();
        let result = cmd.execute("", &mut ctx).await;
        let CommandResult::Message(output) = result else {
            panic!("help should return grouped text output");
        };

        let headings = [
            "Start & Navigate",
            "Work & Review",
            "Conversation",
            "Account & Models",
            "Customize",
            "Extend",
            "Coven & Advanced",
        ];
        let heading_positions = headings.map(|heading| {
            output
                .find(&format!("\n{heading}\n"))
                .unwrap_or_else(|| panic!("missing help heading {heading}: {output}"))
        });
        assert!(
            heading_positions.windows(2).all(|pair| pair[0] < pair[1]),
            "help headings are not in stable catalog order: {output}"
        );

        for command in ["/account", "/integrations", "/stash"] {
            assert!(
                output.contains(command),
                "help must list canonical grouped command {command}: {output}"
            );
        }

        for (command, heading_index) in [
            ("/clear", 0),
            ("/commit", 1),
            ("/compact", 2),
            ("/model", 3),
            ("/config", 4),
            ("/plugin", 5),
            ("/coven", 6),
        ] {
            let group_start = heading_positions[heading_index];
            let group_end = heading_positions
                .get(heading_index + 1)
                .copied()
                .unwrap_or(output.len());
            assert!(
                output[group_start..group_end].contains(command),
                "{command} is not listed under {}: {output}",
                headings[heading_index]
            );
        }
    }

    #[tokio::test]
    async fn test_removed_upsell_commands_are_gone() {
        for name in [
            "web-setup",
            "passes",
            "desktop",
            "mobile",
            "stickers",
            "install-github-app",
            "install-slack-app",
            "privacy-settings",
        ] {
            assert!(find_command(name).is_none(), "'{}' should be removed", name);
        }
    }

    #[tokio::test]
    async fn test_import_config_command_opens_overlay() {
        let mut ctx = make_ctx();
        let cmd = find_command("config").unwrap();
        let result = cmd.execute("import", &mut ctx).await;
        assert!(matches!(result, CommandResult::OpenImportConfigOverlay));
    }

    #[tokio::test]
    async fn test_coven_command_registered() {
        // `/coven` must be wired into the registry so the TUI autocompletes it.
        assert!(find_command("coven").is_some());
    }

    #[tokio::test]
    async fn test_coven_help_returns_usage_message() {
        let mut ctx = make_ctx();
        let cmd = find_command("coven").unwrap();
        let result = cmd.execute("help", &mut ctx).await;
        match result {
            CommandResult::Message(msg) => {
                assert!(msg.contains("Usage: /coven"));
                assert!(msg.contains("sessions"));
                assert!(msg.contains("attach"));
                assert!(msg.contains("sacrifice"));
            }
            other => panic!("expected Message, got {:?}", other),
        }
    }

    #[tokio::test]
    async fn test_coven_attach_without_id_errors() {
        let mut ctx = make_ctx();
        let cmd = find_command("coven").unwrap();
        let result = cmd.execute("attach", &mut ctx).await;
        assert!(matches!(result, CommandResult::Error(_)));
    }

    #[tokio::test]
    async fn test_coven_unknown_subcommand_errors() {
        let mut ctx = make_ctx();
        let cmd = find_command("coven").unwrap();
        let result = cmd.execute("nonsense", &mut ctx).await;
        assert!(matches!(result, CommandResult::Error(_)));
    }

    #[tokio::test]
    async fn test_coven_daemon_rejects_bad_action() {
        let mut ctx = make_ctx();
        let cmd = find_command("coven").unwrap();
        let result = cmd.execute("daemon explode", &mut ctx).await;
        assert!(matches!(result, CommandResult::Error(_)));
    }

    #[tokio::test]
    async fn test_coven_send_requires_id_and_text() {
        let mut ctx = make_ctx();
        let cmd = find_command("coven").unwrap();
        assert!(matches!(
            cmd.execute("send", &mut ctx).await,
            CommandResult::Error(_)
        ));
        assert!(matches!(
            cmd.execute("send abc-123", &mut ctx).await,
            CommandResult::Error(_)
        ));
    }

    #[tokio::test]
    async fn test_coven_kill_requires_id() {
        let mut ctx = make_ctx();
        let cmd = find_command("coven").unwrap();
        let result = cmd.execute("kill", &mut ctx).await;
        assert!(matches!(result, CommandResult::Error(_)));
    }

    #[tokio::test]
    async fn test_coven_log_requires_id() {
        let mut ctx = make_ctx();
        let cmd = find_command("coven").unwrap();
        let result = cmd.execute("log", &mut ctx).await;
        assert!(matches!(result, CommandResult::Error(_)));
    }

    #[tokio::test]
    async fn test_coven_help_lists_native_subcommands() {
        let mut ctx = make_ctx();
        let cmd = find_command("coven").unwrap();
        let result = cmd.execute("help", &mut ctx).await;
        match result {
            CommandResult::Message(msg) => {
                for verb in [
                    "familiars",
                    "log",
                    "send",
                    "kill",
                    "capabilities",
                    "info",
                    "events",
                    "actions",
                ] {
                    assert!(msg.contains(verb), "help should mention {verb}: {msg}");
                }
            }
            other => panic!("expected Message, got {:?}", other),
        }
    }

    #[tokio::test]
    async fn test_coven_info_requires_id() {
        let mut ctx = make_ctx();
        let cmd = find_command("coven").unwrap();
        let result = cmd.execute("info", &mut ctx).await;
        assert!(matches!(result, CommandResult::Error(_)));
    }

    #[tokio::test]
    async fn test_coven_events_requires_id() {
        let mut ctx = make_ctx();
        let cmd = find_command("coven").unwrap();
        let result = cmd.execute("events", &mut ctx).await;
        assert!(matches!(result, CommandResult::Error(_)));
    }

    #[tokio::test]
    async fn test_coven_events_rejects_unknown_flag() {
        let mut ctx = make_ctx();
        let cmd = find_command("coven").unwrap();
        let result = cmd.execute("events abc-123 --wat 1", &mut ctx).await;
        assert!(matches!(result, CommandResult::Error(_)));
    }

    #[tokio::test]
    async fn test_coven_actions_requires_name() {
        let mut ctx = make_ctx();
        let cmd = find_command("coven").unwrap();
        let result = cmd.execute("actions", &mut ctx).await;
        assert!(matches!(result, CommandResult::Error(_)));
    }

    #[tokio::test]
    async fn test_coven_actions_rejects_bad_json_args() {
        let mut ctx = make_ctx();
        let cmd = find_command("coven").unwrap();
        let result = cmd
            .execute("actions coven.capabilities.refresh not-json", &mut ctx)
            .await;
        assert!(matches!(result, CommandResult::Error(_)));
    }

    #[tokio::test]
    async fn test_coven_help_lists_integration_subcommands() {
        let mut ctx = make_ctx();
        let cmd = find_command("coven").unwrap();
        let result = cmd.execute("help", &mut ctx).await;
        match result {
            CommandResult::Message(msg) => {
                for verb in ["calls", "claim", "hooks-install", "adapter", "logs", "wt"] {
                    assert!(msg.contains(verb), "help should mention {verb}: {msg}");
                }
                assert!(
                    msg.contains("/coven adapter install <id>"),
                    "help should show the adapter install path: {msg}"
                );
            }
            other => panic!("expected Message, got {:?}", other),
        }
    }

    #[tokio::test]
    async fn test_coven_claim_requires_action() {
        let mut ctx = make_ctx();
        let cmd = find_command("coven").unwrap();
        let result = cmd.execute("claim", &mut ctx).await;
        assert!(matches!(result, CommandResult::Error(_)));
    }

    #[tokio::test]
    async fn test_coven_adapter_requires_subaction() {
        let mut ctx = make_ctx();
        let cmd = find_command("coven").unwrap();
        let result = cmd.execute("adapter", &mut ctx).await;
        match result {
            CommandResult::Error(msg) => {
                assert!(
                    msg.contains("adapter install <id>"),
                    "usage should include adapter install: {msg}"
                );
            }
            other => panic!("expected Error, got {:?}", other),
        }
    }

    #[tokio::test]
    async fn test_coven_runtimes_lists_canonical_registry_entries() {
        let mut ctx = make_ctx();
        let cmd = find_command("coven").unwrap();
        let result = cmd.execute("runtimes", &mut ctx).await;
        match result {
            CommandResult::Message(msg) => {
                assert!(msg.contains("copilot"), "should list copilot: {msg}");
                assert!(msg.contains("hermes"), "should list hermes: {msg}");
                assert!(
                    msg.contains("capabilities"),
                    "should show capabilities: {msg}"
                );
            }
            other => panic!("expected Message, got {:?}", other),
        }
    }

    #[tokio::test]
    async fn test_coven_runtimes_json_is_valid_json() {
        let mut ctx = make_ctx();
        let cmd = find_command("coven").unwrap();
        let result = cmd.execute("runtimes --json", &mut ctx).await;
        match result {
            CommandResult::Message(msg) => {
                let value: serde_json::Value = serde_json::from_str(&msg).unwrap();
                let runtimes = value.as_array().unwrap();
                assert!(
                    runtimes
                        .iter()
                        .any(|entry| entry.get("id").and_then(|id| id.as_str()) == Some("copilot")),
                    "json should list copilot: {msg}"
                );
                assert!(
                    runtimes
                        .iter()
                        .any(|entry| entry.get("id").and_then(|id| id.as_str()) == Some("hermes")),
                    "json should list hermes: {msg}"
                );
            }
            other => panic!("expected Message, got {:?}", other),
        }
    }

    #[tokio::test]
    async fn test_coven_run_unknown_harness_returns_validation_error_without_shelling_out() {
        let _guard = CommandEnvGuard::with_coven_home(None);
        let mut ctx = make_ctx();
        let cmd = find_command("coven").unwrap();
        let result = cmd.execute("run unknown-harness do work", &mut ctx).await;
        match result {
            CommandResult::Message(msg) => {
                assert!(
                    msg.contains("Unknown runtime `unknown-harness`"),
                    "should reject unknown harness: {msg}"
                );
                assert!(
                    msg.contains("Valid harness ids"),
                    "should list valid ids: {msg}"
                );
                assert!(msg.contains("claude"), "should include built-in ids: {msg}");
                assert!(msg.contains("codex"), "should include built-in ids: {msg}");
                assert!(
                    msg.contains("copilot"),
                    "should include registry ids: {msg}"
                );
                assert!(
                    !msg.contains("Could not find a trusted `coven` binary"),
                    "unknown harness should not shell out: {msg}"
                );
            }
            other => panic!("expected Message, got {:?}", other),
        }
    }

    #[tokio::test]
    async fn test_coven_adapter_doctor_validates_local_adapter_specs() {
        let guard = CommandEnvGuard::with_coven_home(None);
        let adapters_dir = guard.coven_home().join("adapters");
        std::fs::create_dir_all(&adapters_dir).unwrap();
        std::fs::write(
            adapters_dir.join("valid.json"),
            r#"{
              "adapters": [{
                "id": "localgood",
                "label": "Local Good",
                "executable": "localgood",
                "non_interactive_prompt_prefix_args": ["run"],
                "install_hint": "install localgood"
              }]
            }"#,
        )
        .unwrap();
        std::fs::write(
            adapters_dir.join("invalid.json"),
            r#"{
              "adapters": [{
                "id": "Bad Id!",
                "label": "",
                "executable": "bad tool",
                "non_interactive_prompt_prefix_args": ["run"],
                "install_hint": ""
              }]
            }"#,
        )
        .unwrap();

        let mut ctx = make_ctx();
        let cmd = find_command("coven").unwrap();
        let result = cmd.execute("adapter doctor", &mut ctx).await;

        match result {
            CommandResult::Message(msg) => {
                let spec_index = msg.find("Runtime adapter spec validation").unwrap();
                assert!(
                    spec_index > 0,
                    "existing shell-out output should remain first: {msg}"
                );
                assert!(
                    msg.contains("invalid.json"),
                    "should name invalid file: {msg}"
                );
                assert!(msg.contains("valid.json"), "should name valid file: {msg}");
                assert!(
                    msg.contains("invalid id"),
                    "should report spec violation: {msg}"
                );
                assert!(
                    msg.contains("capabilities: baseline (one-shot only)"),
                    "should report baseline capabilities: {msg}"
                );
            }
            other => panic!("expected Message, got {:?}", other),
        }
    }

    #[tokio::test]
    async fn test_coven_logs_requires_subaction() {
        let mut ctx = make_ctx();
        let cmd = find_command("coven").unwrap();
        let result = cmd.execute("logs", &mut ctx).await;
        assert!(matches!(result, CommandResult::Error(_)));
    }

    fn write_fake_coven(dir: &Path) -> PathBuf {
        std::fs::create_dir_all(dir).unwrap();
        let path = dir.join(coven_executable_names().remove(0));
        std::fs::write(&path, "fake coven").unwrap();
        path
    }

    #[test]
    fn coven_binary_from_path_ignores_current_dir_and_relative_entries() {
        let tmp = tempfile::tempdir().unwrap();
        let project = tmp.path().join("project");
        let relative = tmp.path().join("relative-bin");
        let trusted = tmp.path().join("trusted-bin");
        let trusted_coven = write_fake_coven(&trusted);
        write_fake_coven(&project);
        write_fake_coven(&relative);

        let path = std::env::join_paths([
            project.as_path(),
            Path::new("relative-bin"),
            trusted.as_path(),
        ])
        .unwrap();

        let resolved = coven_binary_from_path(Some(path.as_os_str()), Some(&project));
        assert_eq!(resolved.as_deref(), Some(trusted_coven.as_path()));
    }

    #[test]
    fn coven_binary_from_path_rejects_untrusted_entries_without_fallback() {
        let tmp = tempfile::tempdir().unwrap();
        let project = tmp.path().join("project");
        write_fake_coven(&project);

        let path = std::env::join_paths([project.as_path(), Path::new(".")]).unwrap();

        assert!(coven_binary_from_path(Some(path.as_os_str()), Some(&project)).is_none());
    }

    /// #514: with no daemon socket, `/coven status` must name the socket the
    /// client checked (`$COVEN_HOME/coven.sock`), not a fixed `~/.coven` path.
    /// The guard points HOME and COVEN_HOME at a fresh tempdir with no socket,
    /// so this never reads the real `~/.coven` or reaches a running daemon.
    #[test]
    fn coven_status_names_the_socket_under_coven_home() {
        let guard = CommandEnvGuard::with_coven_home(None);
        let expected = guard.coven_home().join("coven.sock");
        assert!(!expected.exists());
        let coven = find_command("coven").expect("/coven command must be registered");
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        for args in ["", "status"] {
            let mut ctx = make_ctx();
            let CommandResult::Message(msg) = runtime.block_on(coven.execute(args, &mut ctx))
            else {
                panic!("/coven {args:?} without a socket must return a message");
            };
            assert!(
                msg.contains(&format!(
                    "Coven daemon socket not found at {}.",
                    expected.display()
                )),
                "/coven {args:?} must name the socket it checked: {msg}"
            );
            assert!(!msg.contains("~/.coven"), "/coven {args:?}: {msg}");
            assert!(
                msg.contains("Start it with `/coven daemon start`"),
                "/coven {args:?} lost the start hint: {msg}"
            );
        }
    }

    /// #527: with no daemon socket, the Coven Substrate section of
    /// `/status doctor` must name the socket the client checked
    /// (`$COVEN_HOME/coven.sock`), not a fixed `~/.coven` path. The guard
    /// points HOME and COVEN_HOME at a fresh tempdir with no socket, so this
    /// never reads the real `~/.coven` or reaches a running daemon.
    #[cfg(unix)]
    #[test]
    fn doctor_names_the_socket_under_coven_home() {
        let guard = CommandEnvGuard::with_coven_home(None);
        let expected = guard.coven_home().join("coven.sock");
        assert!(!expected.exists());
        let status = find_command("status").expect("/status command must be registered");
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        // First with an empty COVEN_HOME directory, then with COVEN_HOME
        // naming a directory that does not exist.
        for coven_home_exists in [true, false] {
            if !coven_home_exists {
                std::fs::remove_dir_all(guard.coven_home()).unwrap();
            }
            let mut ctx = make_ctx();
            let CommandResult::Message(msg) = runtime.block_on(status.execute("doctor", &mut ctx))
            else {
                panic!("/status doctor must return a message");
            };
            let substrate = msg
                .split_once("Coven Substrate\n")
                .map(|(_, section)| section)
                .unwrap_or_else(|| {
                    panic!("/status doctor lost its Coven Substrate section: {msg}")
                });
            assert_eq!(
                substrate.lines().next(),
                Some(format!("  • Daemon not installed (no {})", expected.display()).as_str()),
                "/status doctor must name the socket it checked \
                 (COVEN_HOME exists: {coven_home_exists}): {msg}"
            );
            assert!(!msg.contains("~/.coven"), "{msg}");
            assert!(
                substrate.contains("Install: npm install -g @opencoven/coven"),
                "/status doctor lost the install hint: {msg}"
            );
        }
    }

    #[test]
    fn coven_calls_ledger_returns_message_when_file_missing() {
        let _guard = CommandEnvGuard::with_coven_home(None);
        let msg = coven_read_calls_ledger(20);
        assert!(
            msg.contains("No delegation ledger yet") || msg.contains("Could not"),
            "expected friendly message, got: {msg}"
        );
    }

    #[test]
    fn coven_calls_ledger_renders_recent_entries() {
        let guard = CommandEnvGuard::with_coven_home(None);
        let ledger = r#"{
          "version": 1,
          "calls": [
            {"id":"a","callerFamiliarId":"orchestrator","calleeFamiliarId":"researcher",
             "request":"first task","status":"completed","createdAt":"2026-06-07T00:00:00Z"},
            {"id":"b","callerFamiliarId":"researcher","calleeFamiliarId":"helper",
             "request":"second task","status":"running","createdAt":"2026-06-07T00:01:00Z"}
          ]
        }"#;
        std::fs::write(guard.coven_home().join("cave-coven-calls.json"), ledger).unwrap();
        let out = coven_read_calls_ledger(20);
        assert!(out.contains("orchestrator"));
        assert!(out.contains("researcher"));
        assert!(out.contains("helper"));
        assert!(out.contains("running"));
    }

    /// End-to-end integration test for `/coven` against a mock daemon
    /// running on a real Unix socket. We boot a `UnixListener` in a
    /// scratch tempdir, point `COVEN_HOME` at it, and exercise the two
    /// structured-error scenarios from the daemon's HTTP contract:
    /// 409 `session_not_live` (live-control endpoints) and 404
    /// `session_not_found` (per-session reads). The assertions pin
    /// that the daemon's error code reaches the user-visible
    /// `CommandResult::Error` payload instead of being collapsed to a
    /// generic "daemon offline" fallback.
    //
    // The MutexGuard is held across `.await` on purpose: `COVEN_HOME`
    // is a process-global env var that the synchronous DaemonClient
    // reads each time, and we must keep it pinned to our tempdir for
    // the entire test. The lock only serializes tests in this same
    // file, so there is no real deadlock risk — only a clippy
    // false-positive.
    #[cfg(unix)]
    #[tokio::test]
    #[allow(clippy::await_holding_lock)]
    async fn coven_command_integrates_with_daemon_mock() {
        use std::io::{Read, Write};
        use std::os::unix::net::UnixListener;

        // Spawn a single thread that serves `responses` sequentially —
        // one connection per response, in order. Each connection reads
        // the HTTP request and writes the canned body. Returns when all
        // responses have been delivered.
        fn serve_sequence(
            listener: UnixListener,
            responses: Vec<&'static str>,
        ) -> std::thread::JoinHandle<()> {
            std::thread::spawn(move || {
                for response in responses {
                    let (mut stream, _) = match listener.accept() {
                        Ok(pair) => pair,
                        Err(_) => return,
                    };
                    let mut buf = [0_u8; 4096];
                    let _ = stream.read(&mut buf);
                    // Best-effort write: the client may have hung up
                    // already on a 4xx/5xx scenario, so a broken pipe
                    // here is not the test's failure mode.
                    let _ = stream.write_all(response.as_bytes());
                }
            })
        }

        let guard = CommandEnvGuard::with_coven_home(None);
        let dir = guard.coven_home().to_path_buf();

        let sock_path = dir.join("coven.sock");
        let coven = find_command("coven").expect("/coven command must be registered");

        // ---- /coven send against 409 session_not_live ----
        {
            let listener = UnixListener::bind(&sock_path).unwrap();
            let server = serve_sequence(
                listener,
                vec![
                    "HTTP/1.0 409 Conflict\r\nContent-Type: application/json\r\n\r\n\
                     {\"error\":{\"code\":\"session_not_live\",\
                     \"message\":\"Session is not running.\"}}",
                ],
            );
            let mut ctx = make_ctx();
            let CommandResult::DaemonListing(request) =
                coven.execute("send dead-session hello", &mut ctx).await
            else {
                panic!("command should defer its daemon request");
            };
            let result = request.run();
            let _ = server.join();
            match result {
                Err(msg) => {
                    assert!(
                        msg.contains("session_not_live"),
                        "expected session_not_live code, got: {msg}"
                    );
                    assert!(msg.contains("409"), "expected status, got: {msg}");
                    assert!(
                        !msg.contains("daemon offline"),
                        "structured 409 must not be reported as 'daemon offline': {msg}"
                    );
                }
                other => panic!("expected Error from /coven send, got {other:?}"),
            }
            std::fs::remove_file(&sock_path).ok();
        }

        // ---- /coven info <missing> against 404 session_not_found ----
        {
            let listener = UnixListener::bind(&sock_path).unwrap();
            let server = serve_sequence(
                listener,
                vec![
                    "HTTP/1.0 404 Not Found\r\nContent-Type: application/json\r\n\r\n\
                     {\"error\":{\"code\":\"session_not_found\",\
                     \"message\":\"Session was not found.\"}}",
                ],
            );
            let mut ctx = make_ctx();
            let CommandResult::DaemonListing(request) = coven.execute("info ghost", &mut ctx).await
            else {
                panic!("command should defer its daemon request");
            };
            let result = request.run();
            let _ = server.join();
            match result {
                Err(msg) => {
                    assert!(
                        msg.contains("session_not_found"),
                        "expected session_not_found code, got: {msg}"
                    );
                    assert!(msg.contains("404"), "expected status, got: {msg}");
                }
                other => panic!("expected Error from /coven info, got {other:?}"),
            }
            std::fs::remove_file(&sock_path).ok();
        }

        // ---- /coven sessions against a healthy daemon ----
        {
            let listener = UnixListener::bind(&sock_path).unwrap();
            let server = serve_sequence(
                listener,
                vec![
                    "HTTP/1.0 200 OK\r\nContent-Type: application/json\r\n\r\n\
                     [{\"id\":\"abc-123\",\"harness\":\"openclaw\",\
                     \"title\":\"hello world\",\"status\":\"running\",\
                     \"project_root\":\"/tmp/p\"}]",
                ],
            );
            let mut ctx = make_ctx();
            let result = coven.execute("sessions", &mut ctx).await;
            let CommandResult::DaemonListing(listing) = result else {
                panic!("expected a daemon listing from /coven sessions, got {result:?}");
            };
            assert_eq!(
                listing,
                DaemonListing::Sessions {
                    include_archived: false
                }
            );
            let msg = listing.run().expect("the daemon answered");
            let _ = server.join();
            assert!(
                msg.contains("abc-123"),
                "expected session id in list, got: {msg}"
            );
            assert!(msg.contains("openclaw"), "expected harness, got: {msg}");
            assert!(msg.contains("hello world"), "expected title, got: {msg}");
            std::fs::remove_file(&sock_path).ok();
        }
    }

    /// #580: the three daemon listings return to the event loop at once. A
    /// daemon that accepts every connection and never answers used to hold
    /// each of them for the whole request timeout, with nothing drawn or
    /// read meanwhile.
    //
    // The env guard is held across `.await` on purpose, as in
    // `coven_command_integrates_with_daemon_mock`: `COVEN_HOME` must stay
    // pinned to this test's directory throughout, and the lock only
    // serializes tests in this file.
    #[cfg(unix)]
    #[tokio::test]
    #[allow(clippy::await_holding_lock)]
    async fn the_daemon_listings_do_not_wait_for_the_daemon() {
        use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
        use std::time::Duration;

        let guard = CommandEnvGuard::with_coven_home(None);
        let coven_home = guard.coven_home().to_path_buf();
        std::fs::write(
            coven_home.join("familiars.toml"),
            "[[familiar]]\nid = \"wisp\"\n",
        )
        .unwrap();
        // Accepts every connection and holds it open, silent.
        let listener =
            std::os::unix::net::UnixListener::bind(coven_home.join("coven.sock")).unwrap();
        listener.set_nonblocking(true).unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let accepted = Arc::new(AtomicUsize::new(0));
        let silent = {
            let stop = Arc::clone(&stop);
            let accepted = Arc::clone(&accepted);
            std::thread::spawn(move || {
                let mut held = Vec::new();
                while !stop.load(Ordering::Acquire) {
                    match listener.accept() {
                        Ok((stream, _)) => {
                            accepted.fetch_add(1, Ordering::AcqRel);
                            held.push(stream);
                        }
                        Err(_) => std::thread::sleep(Duration::from_millis(5)),
                    }
                }
            })
        };

        for (input, command) in [
            ("/coven sessions", "/coven sessions"),
            ("/coven familiars", "/coven familiars"),
            ("/familiar list", "/familiar list"),
            ("/coven info abc", "/coven info"),
            ("/coven events abc", "/coven events"),
            ("/coven log abc", "/coven log"),
            ("/coven kill abc", "/coven kill"),
            ("/coven send abc text", "/coven send"),
            ("/coven actions ping", "/coven actions"),
            ("/coven capabilities", "/coven capabilities"),
            ("/coven status", "/coven status"),
        ] {
            let mut ctx = make_ctx();
            let started = std::time::Instant::now();
            let result = execute_command(input, &mut ctx).await;
            let elapsed = started.elapsed();
            assert!(
                elapsed < Duration::from_secs(1),
                "{input} held the event loop for {elapsed:?}: {result:?}"
            );
            // The daemon is asked only when the loop runs the listing.
            let Some(CommandResult::DaemonListing(listing)) = result else {
                panic!("{input} did not hand back a daemon listing: {result:?}");
            };
            assert_eq!(listing.command(), command);
            assert_eq!(
                accepted.load(Ordering::Acquire),
                0,
                "{input} asked the daemon"
            );
        }
        stop.store(true, Ordering::Release);
        silent.join().unwrap();
    }

    /// The listings' answers once the daemon gives them: `/coven familiars`
    /// formats the statuses, and a daemon error is the listing's error.
    /// (`/familiar list` reads statuses through a process-wide cache, so its
    /// badge is covered by the agents view's own tests.)
    #[cfg(unix)]
    #[test]
    fn daemon_listings_format_the_daemon_answer() {
        use std::io::{Read, Write};

        let guard = CommandEnvGuard::with_coven_home(None);
        let coven_home = guard.coven_home().to_path_buf();
        let listener =
            std::os::unix::net::UnixListener::bind(coven_home.join("coven.sock")).unwrap();
        let answers = [
            "HTTP/1.0 200 OK\r\n\r\n[{\"id\":\"wisp\",\"display_name\":\"Wisp\",\"status\":\"online\",\"active_sessions\":2}]",
            "HTTP/1.0 500 Internal Server Error\r\n\r\n{\"error\":{\"code\":\"store_unavailable\",\"message\":\"Store is down.\"}}",
        ];
        let server = std::thread::spawn(move || {
            for answer in answers {
                let (mut stream, _) = listener.accept().unwrap();
                let mut request = [0_u8; 4096];
                let _ = stream.read(&mut request);
                let _ = stream.write_all(answer.as_bytes());
            }
        });

        let familiars = DaemonListing::Familiars.run().expect("the daemon answered");
        assert!(
            familiars.contains("wisp") && familiars.contains("Wisp"),
            "{familiars}"
        );
        let error = DaemonListing::Sessions {
            include_archived: true,
        }
        .run()
        .expect_err("the daemon refused");
        assert!(error.contains("store_unavailable"), "{error}");
        server.join().unwrap();
    }

    /// `/coven status` and `/status doctor` count only live sessions as
    /// active (#528). The fake daemon lists one running, one idle, one
    /// completed, one failed and one archived running session: two are live.
    #[cfg(unix)]
    #[tokio::test]
    #[allow(clippy::await_holding_lock)]
    async fn coven_status_and_doctor_count_only_live_sessions() {
        use std::io::{Read, Write};
        use std::os::unix::net::UnixListener;
        use std::sync::atomic::{AtomicBool, Ordering};
        use std::sync::Arc;

        const HEALTH: &str = "{\"ok\":true,\"apiVersion\":\"coven.daemon.v1\",\
                              \"covenVersion\":\"0.5.0\",\"daemon\":{\"pid\":77}}";
        const SESSIONS: &str = "[\
            {\"id\":\"s-running\",\"status\":\"running\"},\
            {\"id\":\"s-idle\",\"status\":\"idle\"},\
            {\"id\":\"s-completed\",\"status\":\"completed\"},\
            {\"id\":\"s-failed\",\"status\":\"failed\"},\
            {\"id\":\"s-archived\",\"status\":\"running\",\
             \"archived_at\":\"2026-11-18T00:00:00Z\"}]";

        let guard = CommandEnvGuard::with_coven_home(None);
        let sock_path = guard.coven_home().join("coven.sock");
        let listener = UnixListener::bind(&sock_path).expect("bind socket");
        listener
            .set_nonblocking(true)
            .expect("nonblocking listener");
        let stop = Arc::new(AtomicBool::new(false));
        let server = {
            let stop = Arc::clone(&stop);
            std::thread::spawn(move || {
                while !stop.load(Ordering::SeqCst) {
                    let mut stream = match listener.accept() {
                        Ok((stream, _)) => stream,
                        Err(_) => {
                            std::thread::sleep(std::time::Duration::from_millis(5));
                            continue;
                        }
                    };
                    let _ = stream.set_nonblocking(false);
                    let mut buf = [0_u8; 4096];
                    let n = stream.read(&mut buf).unwrap_or(0);
                    let request = String::from_utf8_lossy(&buf[..n]);
                    let body = if request.starts_with("GET /api/v1/health ") {
                        HEALTH
                    } else if request.starts_with("GET /api/v1/sessions ") {
                        SESSIONS
                    } else {
                        "[]"
                    };
                    let _ = stream.write_all(
                        format!(
                            "HTTP/1.0 200 OK\r\nContent-Type: application/json\r\n\
                             Content-Length: {}\r\n\r\n{body}",
                            body.len()
                        )
                        .as_bytes(),
                    );
                }
            })
        };

        let mut ctx = make_ctx();
        let coven = find_command("coven").expect("/coven command must be registered");
        let CommandResult::DaemonListing(status) = coven.execute("status", &mut ctx).await else {
            panic!("daemon status must run on the worker");
        };
        let status = status.run().unwrap();
        let status_cmd = find_command("status").expect("/status must be registered");
        let CommandResult::DaemonListing(doctor) = status_cmd.execute("doctor", &mut ctx).await
        else {
            panic!("daemon diagnostics must run on the worker");
        };
        let doctor = doctor.run().unwrap();
        stop.store(true, Ordering::SeqCst);
        let _ = server.join();

        assert!(status.contains("active sessions: 2\n"), "{status}");
        assert!(doctor.contains("Active daemon sessions: 2\n"), "{doctor}");
    }

    #[test]
    fn test_split_command_args_preserves_quoted_segments() {
        assert_eq!(
            split_command_args("create \"agent alpha\" 'second value'"),
            vec![
                "create".to_string(),
                "agent alpha".to_string(),
                "second value".to_string(),
            ]
        );
    }
}
