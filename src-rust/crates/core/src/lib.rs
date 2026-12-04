// cc-core: Core types, error handling, configuration, settings, and constants
// for Coven Code.
//
// All sub-modules are defined inline below.

pub mod command_context;
pub use command_context::CommandContextSignal;

// Branded provider / model identifier newtypes.
pub mod provider_id;
pub use provider_id::{ModelId, ProviderId};

// Session transcript persistence (JSONL, matches TS sessionStorage.ts schema).
pub mod session_storage;

// SQLite-backed session storage (faster alternative to JSONL).
pub mod sqlite_storage;
pub use sqlite_storage::{SessionSummary, SqliteSessionStore};

// Attachment pipeline — assembles per-turn context attachments (T1-6).
pub mod attachments;

// Git utilities (T4-3).
pub mod git_utils;

// Credential storage for provider API keys and OAuth tokens.
pub mod auth_store;
pub use auth_store::{AuthStore, StoredCredential};

// GitHub Device Code Flow (RFC 8628) for OAuth device authorization.
pub mod device_code;

// Utility modules ported from src/utils/
pub mod auto_mode;
pub mod child_diagnostics;
pub mod crypto_utils;
pub mod format_utils;
pub mod secret_file;
pub mod shell;
pub mod spinner;
pub mod status_notices;
pub mod token_budget;
pub mod traffic_opt_out;
pub mod truncate;
pub use spinner::{
    sample_completion_verb, sample_spinner_verb, SPINNER_VERBS, TURN_COMPLETION_VERBS,
};

// Remote session sync and cloud session API (T3-1, T3-2).
pub mod cloud_session;
pub mod remote_session;

// AGENTS.md hierarchical memory loading (T4-1).
pub mod claudemd;

// Hosted review runtime isolation model.
pub mod hosted_review;
pub mod stash;

// OpenClaw installation/agent detection used by Coven integrations.
pub mod openclaw_agent;

// Message manipulation utilities (T4-2).
pub mod message_utils;

// Per-session file modification history (T4-6).
pub mod file_history;

// Snapshot/undo system — tracks file changes per session for /undo support.
pub mod snapshot;

// Per-session durable objectives (/goal feature).
pub mod goal;
pub use goal::{
    goal_continuation_message, goal_kickoff_message, goal_system_prompt_addendum, goals_enabled,
    Goal, GoalError, GoalStatus, GoalStore, MAX_GOAL_TURNS, MAX_OBJECTIVE_CHARS,
};

// Feature flag management via GrowthBook.
pub mod feature_flags;

// MCP resource prompt template rendering with variable substitution.
pub mod mcp_templates;
pub mod plugin_mcp;

// IDE environment detection (VS Code, Cursor, JetBrains, …).

// Background update checker — compares running version against GitHub releases.
pub mod update_check;
pub use update_check::{check_for_updates, UpdateInfo};

// Self-contained HTML export of a session, used by the `/share` slash command.
pub mod share_export;

// Re-export commonly used types at the crate root
pub use config::{
    builtin_managed_agent_presets, default_agents, strip_jsonc_comments, substitute_env_vars,
    AgentDefinition, BudgetSplitPolicy, CommandTemplate, Config, FormatterConfig,
    ManagedAgentConfig, ManagedAgentPreset, McpServerConfig, OutputFormat, PermissionMode,
    ProviderConfig, RestoredPermissionMode, Settings, SkillsConfig, Theme,
};
pub use error::{ClaudeError, Result};
pub use import_config::{
    build_import_preview, execute_import, summarize_import_result, ClaudeMdPreview,
    ImportExecutionResult, ImportPaths, ImportPreview, ImportSelection, PreviewAction,
    PreviewField, SettingsPreview,
};
pub use types::{
    CitationsConfig, ContentBlock, DocumentSource, ImageSource, Message, MessageContent,
    MessageCost, Role, ToolDefinition, ToolResultContent, UsageInfo,
};

// Skill discovery: filesystem and git URL skill loading.
pub mod skill_discovery;
pub use skill_discovery::{
    discover_skills, estimate_tokens, parse_skill_file, DiscoveredSkill, SkillScope,
};

// Coven daemon shared state — read-only bridge to ~/.coven/.
pub mod coven_shared;
// Tier B IPC — blocking HTTP-over-Unix-socket client for the live daemon.
pub mod coven_daemon;
// Best-effort session lifecycle notifications to the Coven daemon ledger.
pub mod coven_ledger;
pub mod roster_reset;

// One-time, best-effort relocation of the engine home from legacy
// ~/.coven-code/ to ~/.coven/code/ when running under the unified coven CLI.
pub mod home_migration;
pub use cost::CostTracker;
pub use feature_flags::FeatureFlagManager;
pub use history::ConversationSession;
pub use permissions::{
    format_permission_reason, AutoPermissionHandler, InteractivePermissionHandler,
    ManagedAutoPermissionHandler, ManagedInteractivePermissionHandler, PermissionAction,
    PermissionDecision, PermissionHandler, PermissionLevel, PermissionManager, PermissionRequest,
    PermissionRule, PermissionScope, SerializedPermissionRule,
};
pub use roster_reset::{reset_familiars_and_agents, ResetRosterSummary};

// ---------------------------------------------------------------------------
// error module
// ---------------------------------------------------------------------------
pub mod error {
    use thiserror::Error;

    /// The unified error type for Coven Code.
    #[derive(Error, Debug)]
    pub enum ClaudeError {
        #[error("API error: {0}")]
        Api(String),

        #[error("API error {status}: {message}")]
        ApiStatus { status: u16, message: String },

        #[error("Authentication error: {0}")]
        Auth(String),

        #[error("Permission denied: {0}")]
        PermissionDenied(String),

        #[error("Tool error: {0}")]
        Tool(String),

        #[error("IO error: {0}")]
        Io(#[from] std::io::Error),

        #[error("JSON error: {0}")]
        Json(#[from] serde_json::Error),

        #[error("HTTP error: {0}")]
        Http(#[from] reqwest::Error),

        #[error("{}", .message.as_deref().unwrap_or("Rate limit exceeded"))]
        RateLimit {
            /// Seconds until the limit resets, from the provider's
            /// `Retry-After` header when available.
            retry_after_secs: Option<u64>,
            /// Human-readable diagnostic (provider message or enriched notice).
            message: Option<String>,
        },

        #[error("Context window exceeded")]
        ContextWindowExceeded,

        #[error("Max tokens reached")]
        MaxTokensReached,

        #[error("Cancelled")]
        Cancelled,

        #[error("Configuration error: {0}")]
        Config(String),

        #[error("MCP error: {0}")]
        Mcp(String),

        #[error("{0}")]
        Other(String),
    }

    /// Convenience alias used throughout the project.
    pub type Result<T> = std::result::Result<T, ClaudeError>;

    impl ClaudeError {
        /// Return `true` when the caller should retry the request.
        pub fn is_retryable(&self) -> bool {
            matches!(
                self,
                ClaudeError::RateLimit { .. }
                    | ClaudeError::ApiStatus { status: 429, .. }
                    | ClaudeError::ApiStatus { status: 529, .. }
            )
        }

        /// Return `true` for errors that mean the conversation cannot continue
        /// without intervention (e.g. compaction or context-window reset).
        pub fn is_context_limit(&self) -> bool {
            matches!(
                self,
                ClaudeError::ContextWindowExceeded | ClaudeError::MaxTokensReached
            )
        }
    }
}

// ---------------------------------------------------------------------------
// types module
// ---------------------------------------------------------------------------
pub mod types {
    use serde::{Deserialize, Serialize};
    use serde_json::Value;

    // ---- Roles -----------------------------------------------------------

    #[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
    #[serde(rename_all = "lowercase")]
    pub enum Role {
        User,
        Assistant,
    }

    // ---- Content blocks --------------------------------------------------

    #[derive(Debug, Clone, Serialize, Deserialize)]
    #[serde(tag = "type", rename_all = "snake_case")]
    pub enum ContentBlock {
        Text {
            text: String,
        },
        Image {
            source: ImageSource,
        },
        ToolUse {
            id: String,
            name: String,
            input: Value,
        },
        ToolResult {
            tool_use_id: String,
            content: ToolResultContent,
            #[serde(skip_serializing_if = "Option::is_none")]
            is_error: Option<bool>,
        },
        Thinking {
            thinking: String,
            signature: String,
        },
        RedactedThinking {
            data: String,
        },
        Document {
            source: DocumentSource,
            #[serde(skip_serializing_if = "Option::is_none")]
            title: Option<String>,
            #[serde(skip_serializing_if = "Option::is_none")]
            context: Option<String>,
            #[serde(skip_serializing_if = "Option::is_none")]
            citations: Option<CitationsConfig>,
        },
        /// A `!`-prefixed shell command invoked by the user, with its captured output.
        /// Rendered as a faint gray block with a `!command` header.
        UserLocalCommandOutput {
            command: String,
            output: String,
        },
        /// A skill/slash-command invocation entered by the user.
        /// Rendered as `▸ name args` with cyan styling.
        UserCommand {
            name: String,
            args: String,
        },
        /// A memory key/value written by the user (e.g. via `/memory`).
        /// Rendered as `# key: value` in cyan with a `Got it.` footer.
        UserMemoryInput {
            key: String,
            value: String,
        },
        /// A system-level API error, rendered as a red-bordered block.
        /// Shows first 5 lines with `[expand]` hint when truncated, and an
        /// optional `Retrying in Ns...` countdown line when `retry_secs` is set.
        SystemAPIError {
            message: String,
            #[serde(skip_serializing_if = "Option::is_none")]
            retry_secs: Option<u32>,
        },
        /// A collapsed summary of multiple read/search tool calls.
        /// Rendered as `▸ Read N files (+ M more)` on a single line.
        CollapsedReadSearch {
            tool_name: String,
            paths: Vec<String>,
            n_hidden: usize,
        },
        /// A sub-task assignment in an agentic workflow.
        /// Rendered as a cyan-bordered box with Task ID, subject, and description.
        TaskAssignment {
            id: String,
            subject: String,
            description: String,
        },
    }

    #[derive(Debug, Clone, Serialize, Deserialize)]
    #[serde(untagged)]
    pub enum ToolResultContent {
        Text(String),
        Blocks(Vec<ContentBlock>),
    }

    #[derive(Debug, Clone, Serialize, Deserialize)]
    pub struct ImageSource {
        #[serde(rename = "type")]
        pub source_type: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        pub media_type: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        pub data: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        pub url: Option<String>,
    }

    #[derive(Debug, Clone, Serialize, Deserialize)]
    pub struct DocumentSource {
        #[serde(rename = "type")]
        pub source_type: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        pub media_type: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        pub data: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        pub url: Option<String>,
    }

    #[derive(Debug, Clone, Serialize, Deserialize)]
    pub struct CitationsConfig {
        pub enabled: bool,
    }

    // ---- Messages --------------------------------------------------------

    #[derive(Debug, Clone, Serialize, Deserialize)]
    pub struct Message {
        pub role: Role,
        pub content: MessageContent,
        #[serde(skip_serializing_if = "Option::is_none")]
        pub uuid: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        pub cost: Option<MessageCost>,
        /// Files changed during this assistant turn, captured by the shadow snapshot.
        /// Populated by the query loop on `finish-step`; absent on user messages.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pub snapshot_patch: Option<crate::snapshot::Patch>,
    }

    #[derive(Debug, Clone, Serialize, Deserialize)]
    #[serde(untagged)]
    pub enum MessageContent {
        Text(String),
        Blocks(Vec<ContentBlock>),
    }

    impl Message {
        /// Create a simple user text message.
        pub fn user(content: impl Into<String>) -> Self {
            Self {
                role: Role::User,
                content: MessageContent::Text(content.into()),
                uuid: None,
                cost: None,
                snapshot_patch: None,
            }
        }

        /// Create a user message composed of multiple content blocks.
        pub fn user_blocks(blocks: Vec<ContentBlock>) -> Self {
            Self {
                role: Role::User,
                content: MessageContent::Blocks(blocks),
                uuid: None,
                cost: None,
                snapshot_patch: None,
            }
        }

        /// Create a simple assistant text message.
        pub fn assistant(content: impl Into<String>) -> Self {
            Self {
                role: Role::Assistant,
                content: MessageContent::Text(content.into()),
                uuid: None,
                cost: None,
                snapshot_patch: None,
            }
        }

        /// Create an assistant message composed of multiple content blocks.
        pub fn assistant_blocks(blocks: Vec<ContentBlock>) -> Self {
            Self {
                role: Role::Assistant,
                content: MessageContent::Blocks(blocks),
                uuid: None,
                cost: None,
                snapshot_patch: None,
            }
        }

        /// Extract the first text content from this message.
        pub fn get_text(&self) -> Option<&str> {
            match &self.content {
                MessageContent::Text(t) => Some(t.as_str()),
                MessageContent::Blocks(blocks) => blocks.iter().find_map(|b| {
                    if let ContentBlock::Text { text } = b {
                        Some(text.as_str())
                    } else {
                        None
                    }
                }),
            }
        }

        /// Collect all text content blocks into one concatenated string.
        pub fn get_all_text(&self) -> String {
            match &self.content {
                MessageContent::Text(t) => t.clone(),
                MessageContent::Blocks(blocks) => blocks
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
            }
        }

        /// Return references to all `ToolUse` blocks in this message.
        pub fn get_tool_use_blocks(&self) -> Vec<&ContentBlock> {
            match &self.content {
                MessageContent::Blocks(blocks) => blocks
                    .iter()
                    .filter(|b| matches!(b, ContentBlock::ToolUse { .. }))
                    .collect(),
                _ => vec![],
            }
        }

        /// Return references to all `ToolResult` blocks in this message.
        pub fn get_tool_result_blocks(&self) -> Vec<&ContentBlock> {
            match &self.content {
                MessageContent::Blocks(blocks) => blocks
                    .iter()
                    .filter(|b| matches!(b, ContentBlock::ToolResult { .. }))
                    .collect(),
                _ => vec![],
            }
        }

        /// Return references to all `Thinking` blocks in this message.
        pub fn get_thinking_blocks(&self) -> Vec<&ContentBlock> {
            match &self.content {
                MessageContent::Blocks(blocks) => blocks
                    .iter()
                    .filter(|b| matches!(b, ContentBlock::Thinking { .. }))
                    .collect(),
                _ => vec![],
            }
        }

        /// Returns all content blocks (wrapping a single text into a vec).
        pub fn content_blocks(&self) -> Vec<ContentBlock> {
            match &self.content {
                MessageContent::Text(t) => vec![ContentBlock::Text { text: t.clone() }],
                MessageContent::Blocks(b) => b.clone(),
            }
        }

        /// Check whether this message has any tool use blocks.
        pub fn has_tool_use(&self) -> bool {
            !self.get_tool_use_blocks().is_empty()
        }

        /// Create a user message representing a `!`-prefixed local shell command with output.
        pub fn user_local_command_output(
            command: impl Into<String>,
            output: impl Into<String>,
        ) -> Self {
            Self {
                role: Role::User,
                content: MessageContent::Blocks(vec![ContentBlock::UserLocalCommandOutput {
                    command: command.into(),
                    output: output.into(),
                }]),
                uuid: None,
                cost: None,
                snapshot_patch: None,
            }
        }

        /// Create a user message representing a skill/slash-command invocation.
        pub fn user_command(name: impl Into<String>, args: impl Into<String>) -> Self {
            Self {
                role: Role::User,
                content: MessageContent::Blocks(vec![ContentBlock::UserCommand {
                    name: name.into(),
                    args: args.into(),
                }]),
                uuid: None,
                cost: None,
                snapshot_patch: None,
            }
        }

        /// Create a user message representing a memory key/value entry.
        pub fn user_memory_input(key: impl Into<String>, value: impl Into<String>) -> Self {
            Self {
                role: Role::User,
                content: MessageContent::Blocks(vec![ContentBlock::UserMemoryInput {
                    key: key.into(),
                    value: value.into(),
                }]),
                uuid: None,
                cost: None,
                snapshot_patch: None,
            }
        }

        /// Create a system message representing an API error (red-bordered block).
        pub fn system_api_error(message: impl Into<String>, retry_secs: Option<u32>) -> Self {
            Self {
                role: Role::User,
                content: MessageContent::Blocks(vec![ContentBlock::SystemAPIError {
                    message: message.into(),
                    retry_secs,
                }]),
                uuid: None,
                cost: None,
                snapshot_patch: None,
            }
        }

        /// Create a system message representing a collapsed read/search summary.
        pub fn collapsed_read_search(
            tool_name: impl Into<String>,
            paths: Vec<String>,
            n_hidden: usize,
        ) -> Self {
            Self {
                role: Role::User,
                content: MessageContent::Blocks(vec![ContentBlock::CollapsedReadSearch {
                    tool_name: tool_name.into(),
                    paths,
                    n_hidden,
                }]),
                uuid: None,
                cost: None,
                snapshot_patch: None,
            }
        }

        /// Create a system message representing a sub-task assignment.
        pub fn task_assignment(
            id: impl Into<String>,
            subject: impl Into<String>,
            description: impl Into<String>,
        ) -> Self {
            Self {
                role: Role::User,
                content: MessageContent::Blocks(vec![ContentBlock::TaskAssignment {
                    id: id.into(),
                    subject: subject.into(),
                    description: description.into(),
                }]),
                uuid: None,
                cost: None,
                snapshot_patch: None,
            }
        }
    }

    // ---- Cost / usage ----------------------------------------------------

    #[derive(Debug, Clone, Serialize, Deserialize, Default)]
    pub struct MessageCost {
        pub input_tokens: u64,
        pub output_tokens: u64,
        pub cache_creation_input_tokens: u64,
        pub cache_read_input_tokens: u64,
        pub cost_usd: f64,
    }

    #[derive(Debug, Clone, Serialize, Deserialize)]
    pub struct ToolDefinition {
        pub name: String,
        pub description: String,
        pub input_schema: Value,
    }

    #[derive(Debug, Clone, Serialize, Deserialize, Default)]
    pub struct UsageInfo {
        pub input_tokens: u64,
        pub output_tokens: u64,
        #[serde(default)]
        pub cache_creation_input_tokens: u64,
        #[serde(default)]
        pub cache_read_input_tokens: u64,
    }

    impl UsageInfo {
        pub fn total_input(&self) -> u64 {
            self.input_tokens + self.cache_creation_input_tokens + self.cache_read_input_tokens
        }

        pub fn total(&self) -> u64 {
            self.total_input() + self.output_tokens
        }
    }
}

// ---------------------------------------------------------------------------
// config module
// ---------------------------------------------------------------------------
pub mod config {
    use anyhow::Context;
    use serde::{Deserialize, Serialize};
    use std::collections::HashMap;
    use std::path::PathBuf;

    // ---- Hook configuration ----------------------------------------------

    /// Events that can trigger hooks.
    #[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Hash)]
    #[serde(rename_all = "PascalCase")]
    pub enum HookEvent {
        /// Fires before a tool is executed.
        PreToolUse,
        /// Fires after a tool has returned its result.
        PostToolUse,
        /// Fires when the model finishes its turn (stop).
        Stop,
        /// Fires after the model samples a response, before tool execution.
        /// Corresponds to `hooks.PostModelTurn` in settings.json.
        PostModelTurn,
        /// Fires when the user submits a prompt.
        UserPromptSubmit,
        /// General-purpose notification event.
        Notification,
    }

    /// A single hook entry: a shell command to run on a specific event.
    #[derive(Debug, Clone, Serialize, Deserialize, Default)]
    pub struct HookEntry {
        /// Shell command to execute. Receives event JSON on stdin.
        pub command: String,
        /// Optional tool name filter — only run for this tool (PreToolUse/PostToolUse).
        #[serde(skip_serializing_if = "Option::is_none")]
        pub tool_filter: Option<String>,
        /// If true, a non-zero exit code blocks the operation.
        #[serde(default)]
        pub blocking: bool,
    }

    // ---- AgentDefinition -------------------------------------------------

    fn default_agent_access() -> String {
        "full".to_string()
    }

    fn default_true() -> bool {
        true
    }

    fn default_file_autocomplete_limit() -> usize {
        15
    }

    fn default_file_injection_max_size() -> usize {
        100 // 100 KB
    }

    /// Definition of a named agent with per-agent model, permissions,
    /// temperature, and system prompt.
    pub fn api_key_env_vars_for_provider(provider_id: &str) -> &'static [&'static str] {
        match provider_id {
            "anthropic" => &["ANTHROPIC_API_KEY"],
            "openai" | "codex" | "openai-codex" => &["OPENAI_API_KEY"],
            _ => &[],
        }
    }

    pub fn primary_api_key_env_var_for_provider(provider_id: &str) -> Option<&'static str> {
        api_key_env_vars_for_provider(provider_id).first().copied()
    }

    pub fn api_base_env_var_for_provider(provider_id: &str) -> Option<&'static str> {
        match provider_id {
            "anthropic" => Some("ANTHROPIC_BASE_URL"),
            "openai" | "codex" | "openai-codex" => Some("OPENAI_BASE_URL"),
            _ => None,
        }
    }

    pub fn default_api_base_for_provider(provider_id: &str) -> Option<&'static str> {
        match provider_id {
            "anthropic" => Some(crate::constants::ANTHROPIC_API_BASE),
            "openai" | "codex" | "openai-codex" => Some("https://api.openai.com"),
            _ => None,
        }
    }

    #[derive(Debug, Clone, Serialize, Deserialize)]
    pub struct AgentDefinition {
        /// Display name / description
        pub description: Option<String>,
        /// Model override for this agent (e.g., "anthropic/claude-haiku-4-5")
        pub model: Option<String>,
        /// Temperature override
        pub temperature: Option<f64>,
        /// System prompt prefix (prepended before the main system prompt)
        pub prompt: Option<String>,
        /// Permission restriction: "full", "read-only", "search-only"
        #[serde(default = "default_agent_access")]
        pub access: String,
        /// Whether to show in @agent autocomplete
        #[serde(default = "default_true")]
        pub visible: bool,
        /// Max agentic turns for this agent (overrides global)
        pub max_turns: Option<u32>,
        /// ANSI color for display: "cyan", "magenta", "green", etc.
        pub color: Option<String>,
    }

    impl Default for AgentDefinition {
        fn default() -> Self {
            Self {
                description: None,
                model: None,
                temperature: None,
                prompt: None,
                access: default_agent_access(),
                visible: true,
                max_turns: None,
                color: None,
            }
        }
    }

    // ---- ManagedAgentConfig ----------------------------------------------

    /// Budget allocation strategy between manager and executor agents.
    #[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
    #[serde(tag = "type", rename_all = "snake_case")]
    #[derive(Default)]
    pub enum BudgetSplitPolicy {
        /// Shared pool — no split (default).
        #[default]
        SharedPool,
        /// Manager gets manager_pct% of total budget.
        Percentage { manager_pct: u8 },
        /// Hard USD caps per role.
        FixedCaps { manager_usd: f64, executor_usd: f64 },
    }

    /// Configuration for manager-executor agent architecture.
    #[derive(Debug, Clone, Serialize, Deserialize)]
    pub struct ManagedAgentConfig {
        pub enabled: bool,
        /// "provider/model" string, e.g. "anthropic/claude-opus-4-6"
        pub manager_model: String,
        /// "provider/model" string, e.g. "anthropic/claude-sonnet-4-6"
        pub executor_model: String,
        #[serde(default = "default_executor_max_turns")]
        pub executor_max_turns: u32,
        #[serde(default = "default_max_concurrent_executors")]
        pub max_concurrent_executors: u32,
        #[serde(default)]
        pub budget_split: BudgetSplitPolicy,
        #[serde(default)]
        pub total_budget_usd: Option<f64>,
        #[serde(default)]
        pub preset_name: Option<String>,
        #[serde(default)]
        pub executor_isolation: bool,
    }

    fn default_executor_max_turns() -> u32 {
        10
    }
    fn default_max_concurrent_executors() -> u32 {
        4
    }

    /// A named preset for common manager-executor configurations.
    pub struct ManagedAgentPreset {
        pub name: &'static str,
        pub label: &'static str,
        pub description: &'static str,
        pub manager_model: &'static str,
        pub executor_model: &'static str,
        pub executor_max_turns: u32,
        pub max_concurrent_executors: u32,
    }

    pub fn builtin_managed_agent_presets() -> Vec<ManagedAgentPreset> {
        vec![
            ManagedAgentPreset {
                name: "anthropic-tiered",
                label: "Anthropic Tiered",
                description: "Opus 4.8 manages, Sonnet 4.6 executes (best quality)",
                manager_model: "anthropic/claude-opus-4-8",
                executor_model: "anthropic/claude-sonnet-4-6",
                executor_max_turns: 10,
                max_concurrent_executors: 4,
            },
            ManagedAgentPreset {
                name: "anthropic-budget",
                label: "Anthropic Budget",
                description: "Sonnet 4.6 manages, Haiku 4.5 executes (cost-optimized)",
                manager_model: "anthropic/claude-sonnet-4-6",
                executor_model: "anthropic/claude-haiku-4-5-20251001",
                executor_max_turns: 10,
                max_concurrent_executors: 6,
            },
            ManagedAgentPreset {
                name: "codex-tiered",
                label: "Codex Tiered",
                description: "gpt-5.6-sol manages, gpt-5.6-luna executes",
                manager_model: "codex/gpt-5.6-sol",
                executor_model: "codex/gpt-5.6-luna",
                executor_max_turns: 10,
                max_concurrent_executors: 4,
            },
            ManagedAgentPreset {
                name: "cross-codex-anthropic",
                label: "Cross: Codex + Claude",
                description: "gpt-5.6-sol manages, Sonnet 4.6 executes",
                manager_model: "codex/gpt-5.6-sol",
                executor_model: "anthropic/claude-sonnet-4-6",
                executor_max_turns: 10,
                max_concurrent_executors: 4,
            },
        ]
    }

    // ---- ProviderConfig --------------------------------------------------

    /// Per-provider configuration: API keys, base URLs, and options.
    #[derive(Clone, Serialize, Deserialize)]
    pub struct ProviderConfig {
        /// API key (overrides environment variable)
        pub api_key: Option<String>,
        /// Override the default base URL for this provider
        pub api_base: Option<String>,
        /// Whether this provider is enabled (default: true)
        #[serde(default = "default_true")]
        pub enabled: bool,
        /// Model ID whitelist (empty = allow all)
        #[serde(default)]
        pub models_whitelist: Vec<String>,
        /// Model ID blacklist
        #[serde(default)]
        pub models_blacklist: Vec<String>,
        /// Provider-specific options (passed through to provider implementation)
        #[serde(default)]
        pub options: HashMap<String, serde_json::Value>,
    }

    impl ProviderConfig {
        pub fn allows_model(&self, id: &str) -> bool {
            self.enabled
                && !self.models_blacklist.iter().any(|model| model == id)
                && (self.models_whitelist.is_empty()
                    || self.models_whitelist.iter().any(|model| model == id))
        }
    }

    impl std::fmt::Debug for ProviderConfig {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.debug_struct("ProviderConfig")
                .field("api_key", &self.api_key.as_ref().map(|_| "[REDACTED]"))
                .field("api_base", &self.api_base.as_ref().map(|_| "[REDACTED]"))
                .field("enabled", &self.enabled)
                .field("models_whitelist", &self.models_whitelist)
                .field("models_blacklist", &self.models_blacklist)
                .field("options_count", &self.options.len())
                .finish()
        }
    }

    impl Default for ProviderConfig {
        fn default() -> Self {
            Self {
                api_key: None,
                api_base: None,
                enabled: true,
                models_whitelist: Vec::new(),
                models_blacklist: Vec::new(),
                options: HashMap::new(),
            }
        }
    }

    // ---- Config ----------------------------------------------------------

    /// Top-level configuration values, merged from CLI args + settings file + env.
    #[derive(Clone, Serialize, Deserialize, Default)]
    #[serde(default)]
    pub struct Config {
        pub api_key: Option<String>,
        pub model: Option<String>,
        pub max_tokens: Option<u32>,
        pub permission_mode: PermissionMode,
        pub theme: Theme,
        #[serde(default)]
        pub output_style: Option<String>,
        pub auto_compact: bool,
        pub compact_threshold: f32,
        pub verbose: bool,
        pub output_format: OutputFormat,
        /// Explicit settings-owned servers; plugin contributions stay separate.
        pub mcp_servers: Vec<McpServerConfig>,
        /// Discovered plugin contributions are runtime-only, never user settings.
        #[serde(skip)]
        pub plugin_mcp_servers: Vec<crate::plugin_mcp::PluginMcpContribution>,
        #[serde(default)]
        pub lsp_servers: Vec<crate::lsp::LspServerConfig>,
        pub allowed_tools: Vec<String>,
        pub disallowed_tools: Vec<String>,
        pub env: HashMap<String, String>,
        pub enable_all_mcp_servers: bool,
        pub custom_system_prompt: Option<String>,
        pub append_system_prompt: Option<String>,
        pub disable_claude_mds: bool,
        /// Hosted review isolation mode. Enabled by settings, CLI, or
        /// COVEN_CODE_HOSTED_REVIEW=1.
        #[serde(
            default,
            rename = "hostedReview",
            skip_serializing_if = "crate::hosted_review::HostedReviewConfig::is_default"
        )]
        pub hosted_review: crate::hosted_review::HostedReviewConfig,
        pub project_dir: Option<PathBuf>,
        #[serde(default)]
        pub workspace_paths: Vec<PathBuf>,
        /// Additional directories granted access via --add-dir.
        #[serde(default)]
        pub additional_dirs: Vec<PathBuf>,
        /// Event hooks: map of event → list of hook commands.
        #[serde(default)]
        pub hooks: HashMap<HookEvent, Vec<HookEntry>>,
        /// Active provider ID (default: "anthropic")
        #[serde(default)]
        pub provider: Option<String>,
        /// Per-provider configurations
        #[serde(default)]
        pub provider_configs: HashMap<String, ProviderConfig>,
        /// Formatter configurations (copied from Settings on load).
        #[serde(default)]
        pub formatter: HashMap<String, FormatterConfig>,
        /// User-defined command templates (copied from Settings on load).
        #[serde(default)]
        pub commands: HashMap<String, CommandTemplate>,
        /// Named agent definitions (copied from Settings on load).
        #[serde(default)]
        pub agents: HashMap<String, AgentDefinition>,
        /// Active familiar — drives the mascot glyph in the welcome screen.
        /// Values are user-defined familiar ids from `~/.coven/familiars.toml`.
        /// Set via `"familiar": "<id>"` in settings.json.
        #[serde(default)]
        pub familiar: Option<String>,
        /// Whether to show the empty-session welcome/splash panel. Defaults to true.
        #[serde(
            default,
            rename = "showSplash",
            skip_serializing_if = "Option::is_none"
        )]
        pub show_splash: Option<bool>,
        /// Skill-discovery configuration (copied from Settings on load).
        #[serde(default)]
        pub skills: SkillsConfig,
        /// Managed agent (manager-executor) configuration.
        #[serde(default)]
        pub managed_agents: Option<ManagedAgentConfig>,
        /// Shadow-git auto-commit snapshot system.  `Some(true)` = enabled.  `None` or `Some(false)` = disabled (default).
        /// Set via `--auto-commits` flag or `"autoCommits": true` in settings.json.
        #[serde(
            default,
            rename = "autoCommits",
            skip_serializing_if = "Option::is_none"
        )]
        pub auto_commits: Option<bool>,
        /// Enable cursor blinking in the chat prompt. Defaults to false (disabled).
        #[serde(
            default,
            rename = "cursorBlinkEnabled",
            skip_serializing_if = "is_false"
        )]
        pub cursor_blink_enabled: bool,
        /// Maximum number of file suggestions shown in autocomplete. Defaults to 15.
        #[serde(
            default = "default_file_autocomplete_limit",
            rename = "fileAutocompleteLimit"
        )]
        pub file_autocomplete_limit: usize,
        /// Whether to show hidden files in file autocomplete. Defaults to false.
        #[serde(default, rename = "fileAutocompleteShowHiddenFiles")]
        pub file_autocomplete_show_hidden_files: bool,
        /// Whether @ file references are automatically injected into message context. Defaults to true.
        /// When true: @file auto-injects file contents into your message before sending.
        /// When false: @ is just autocomplete and reference (no auto-injection).
        /// Note: This only affects user messages. @include in CLAUDE.md/AGENTS.md always injects with no size limits.
        #[serde(default = "default_true", rename = "fileInjectionEnabled")]
        pub file_injection_enabled: bool,
        /// Maximum file size to auto-inject (in KB). Defaults to 100. Set to 0 for no limit.
        /// When a file exceeds this limit, users get a warning and can choose to override or cancel.
        /// Note: @include in CLAUDE.md/AGENTS.md always injects regardless of this limit.
        #[serde(
            default = "default_file_injection_max_size",
            rename = "fileInjectionMaxSize"
        )]
        pub file_injection_max_size: usize,
    }

    impl std::fmt::Debug for Config {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.debug_struct("Config")
                .field("api_key", &self.api_key.as_ref().map(|_| "[REDACTED]"))
                .field("model", &self.model)
                .field("max_tokens", &self.max_tokens)
                .field("permission_mode", &self.permission_mode)
                .field("theme", &self.theme)
                .field("output_format", &self.output_format)
                .field("provider", &self.provider)
                .field("provider_count", &self.provider_configs.len())
                .field("mcp_server_count", &self.mcp_servers.len())
                .field("lsp_server_count", &self.lsp_servers.len())
                .field("env_count", &self.env.len())
                .finish()
        }
    }

    #[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq, Eq)]
    #[serde(rename_all = "camelCase")]
    pub enum PermissionMode {
        #[default]
        Default,
        AcceptEdits,
        BypassPermissions,
        Plan,
    }

    /// The mode a session takes from a saved permission mode, and what to say
    /// about it once.
    #[derive(Debug, Clone, PartialEq, Eq)]
    pub struct RestoredPermissionMode {
        pub mode: PermissionMode,
        /// Set when the saved mode decided `mode` or was refused. Short enough
        /// for the one-row notification both renderers draw.
        pub notice: Option<&'static str>,
    }

    impl PermissionMode {
        /// The mode a session runs in when `self` is the saved mode and nothing
        /// explicit (such as `--permission-mode`) chose one. A saved
        /// `acceptEdits` or `plan` applies. A saved `bypassPermissions` is
        /// never restored: the session runs in `default` and says so, so a
        /// settings file cannot turn approvals off unseen. Every place that
        /// applies a saved mode (an interactive start, `/config import`, ACP)
        /// goes through this one rule.
        pub fn restored_from_settings(&self) -> RestoredPermissionMode {
            let (mode, notice) = match self {
                PermissionMode::Default => (PermissionMode::Default, None),
                PermissionMode::AcceptEdits => (
                    PermissionMode::AcceptEdits,
                    Some("Saved accept-edits mode restored"),
                ),
                PermissionMode::Plan => (PermissionMode::Plan, Some("Saved plan mode restored")),
                PermissionMode::BypassPermissions => (
                    PermissionMode::Default,
                    Some("Saved bypass mode not restored"),
                ),
            };
            RestoredPermissionMode { mode, notice }
        }
    }

    #[derive(Debug, Clone, Serialize, Deserialize, Default)]
    #[serde(rename_all = "camelCase")]
    pub enum Theme {
        #[default]
        Default,
        Dark,
        Light,
        Custom(String),
        Deuteranopia,
    }

    #[derive(Debug, Clone, Serialize, Deserialize, Default)]
    #[serde(rename_all = "lowercase")]
    pub enum OutputFormat {
        #[default]
        Text,
        Json,
        StreamJson,
    }

    #[derive(Clone, Serialize, Deserialize)]
    pub struct McpServerConfig {
        pub name: String,
        pub command: Option<String>,
        #[serde(default)]
        pub args: Vec<String>,
        #[serde(default)]
        pub env: HashMap<String, String>,
        pub url: Option<String>,
        #[serde(rename = "type", default = "default_mcp_type")]
        pub server_type: String,
    }

    impl std::fmt::Debug for McpServerConfig {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.debug_struct("McpServerConfig")
                .field("name", &self.name)
                .field("command", &self.command.as_ref().map(|_| "[REDACTED]"))
                .field("args_count", &self.args.len())
                .field("env_count", &self.env.len())
                .field("url", &self.url.as_ref().map(|_| "[REDACTED]"))
                .field("server_type", &self.server_type)
                .finish()
        }
    }

    fn default_mcp_type() -> String {
        "stdio".to_string()
    }

    // ---- SkillsConfig ----------------------------------------------------

    /// Configuration for the skill-discovery system.
    #[derive(Debug, Clone, Default, Serialize, Deserialize)]
    pub struct SkillsConfig {
        /// Additional directories to search for skill `.md` files.
        #[serde(default)]
        pub paths: Vec<String>,
        /// Git repository URLs to fetch skills from (cloned once, then cached).
        #[serde(default)]
        pub urls: Vec<String>,
    }

    // ---- SharedSettings --------------------------------------------------

    /// A restricted subset of settings that can live at `~/.coven/settings.json`
    /// and apply as the lowest-precedence layer across all Coven tools.
    ///
    /// Only genuinely cross-tool keys belong here.  Engine-specific keys
    /// (MCP servers, hooks, plugins, credentials, provider routing, etc.) are
    /// intentionally absent.  Unknown JSON keys in the shared file are silently
    /// ignored so future tools can extend the schema without breaking older
    /// versions of coven-code.
    ///
    /// Load order (lowest → highest): shared → engine-global → project.
    #[derive(Debug, Clone, Default, Deserialize)]
    #[serde(default)]
    pub struct SharedSettings {
        /// Default model to use across all Coven tools.
        pub model: Option<String>,
        /// UI theme preference (`"default"`, `"dark"`, `"light"`, etc.).
        /// Stored as a raw string so the shared file does not depend on the
        /// engine's internal `Theme` enum variants.
        pub theme: Option<String>,
        /// Permission mode (`"default"`, `"acceptEdits"`, `"bypassPermissions"`,
        /// `"plan"`).  Stored as a raw string for the same reason as `theme`.
        pub permission_mode: Option<String>,
    }

    impl SharedSettings {
        /// Load the shared settings file at `~/.coven/settings.json`.
        ///
        /// Returns `SharedSettings::default()` (all `None`) when:
        /// - there is no `~/.coven/` directory (standalone / no coven home), or
        /// - the file does not exist, or
        /// - the file cannot be read or parsed.
        ///
        /// All failures are non-fatal so coven-code keeps working standalone.
        pub fn load() -> Self {
            let Some(home) = crate::coven_shared::coven_home() else {
                return Self::default();
            };
            let path = home.join("settings.json");
            let raw = match std::fs::read_to_string(&path) {
                Ok(raw) => raw,
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                    return Self::default()
                }
                Err(error) => {
                    tracing::warn!(
                        path = %path.display(),
                        error = %error,
                        "Unreadable shared settings; using defaults"
                    );
                    return Self::default();
                }
            };
            serde_json::from_str::<Self>(&raw).unwrap_or_else(|error| {
                tracing::warn!(
                    path = %path.display(),
                    category = ?error.classify(),
                    line = error.line(),
                    column = error.column(),
                    "Invalid shared settings; using defaults"
                );
                Self::default()
            })
        }

        /// Apply whitelisted fields from the shared file to `target` (the
        /// engine-global `Settings`) only when the engine-global left those
        /// fields at their built-in default value.
        ///
        /// Semantics per field:
        /// - `model` — `Option<String>`: applied when engine has `None`.
        /// - `theme` — non-optional enum: applied when engine still has
        ///   `Theme::Default` (i.e. the user did not pick a theme in the
        ///   engine settings).
        /// - `permission_mode` — non-optional enum: applied when engine still
        ///   has `PermissionMode::Default`.
        pub fn apply_to(self, target: &mut Settings) {
            // model: Option — shared fills the gap when engine left it None.
            if target.config.model.is_none() {
                if let Some(m) = self.model {
                    target.config.model = Some(m);
                }
            }
            // theme: enum with Default variant — shared fills only when engine
            // is still at the built-in default.
            if matches!(target.config.theme, Theme::Default) {
                if let Some(raw) = self.theme {
                    let parsed = serde_json::from_value::<Theme>(serde_json::Value::String(raw))
                        .unwrap_or(Theme::Default);
                    target.config.theme = parsed;
                }
            }
            // permission_mode: same pattern as theme.
            if matches!(target.config.permission_mode, PermissionMode::Default) {
                if let Some(raw) = self.permission_mode {
                    let parsed =
                        serde_json::from_value::<PermissionMode>(serde_json::Value::String(raw))
                            .unwrap_or(PermissionMode::Default);
                    target.config.permission_mode = parsed;
                }
            }
        }
    }

    // ---- Settings --------------------------------------------------------

    #[derive(Clone, Serialize, Deserialize, Default)]
    pub struct Settings {
        #[serde(default)]
        pub config: Config,
        pub version: Option<u32>,
        #[serde(default)]
        pub projects: HashMap<String, ProjectSettings>,
        #[serde(default, rename = "remoteControlAtStartup")]
        pub remote_control_at_startup: bool,
        /// Persisted permission rules saved by the user across sessions.
        #[serde(default, rename = "permissionRules")]
        pub permission_rules: Vec<crate::permissions::SerializedPermissionRule>,
        /// Names of plugins that have been explicitly enabled by the user.
        #[serde(default, rename = "enabledPlugins")]
        pub enabled_plugins: std::collections::HashSet<String>,
        /// Names of plugins that have been explicitly disabled by the user.
        #[serde(default, rename = "disabledPlugins")]
        pub disabled_plugins: std::collections::HashSet<String>,
        /// Names of skills the user has toggled off in the `/skills` picker.
        /// Disabled skills are excluded from the model-facing skill list and
        /// the always-on skill index so they no longer consume context tokens.
        #[serde(default, rename = "disabledSkills")]
        pub disabled_skills: std::collections::HashSet<String>,
        /// Whether the user has completed the first-launch onboarding flow.
        /// Mirrors TS `hasAcknowledgedSafetyNotice` / `hasCompletedOnboarding`.
        #[serde(default, rename = "hasCompletedOnboarding")]
        pub has_completed_onboarding: bool,
        /// App version at last launch — used to detect upgrades and show release notes.
        #[serde(default, rename = "lastSeenVersion")]
        pub last_seen_version: Option<String>,
        /// Active provider ID at the settings level (e.g. "anthropic", "openai").
        #[serde(default)]
        pub provider: Option<String>,
        /// Per-provider configurations stored in settings.json.
        #[serde(default)]
        pub providers: HashMap<String, ProviderConfig>,
        /// User-defined slash command templates.
        #[serde(default)]
        pub commands: HashMap<String, CommandTemplate>,
        /// Formatter configurations keyed by a user-defined name.
        #[serde(default)]
        pub formatter: HashMap<String, FormatterConfig>,
        /// Named agent definitions (overrides built-in defaults).
        #[serde(default)]
        pub agents: HashMap<String, AgentDefinition>,
        /// Active familiar — drives the mascot glyph in the welcome screen.
        #[serde(default)]
        pub familiar: Option<String>,
        /// Skill-discovery configuration (extra paths and git URLs).
        #[serde(default)]
        pub skills: SkillsConfig,
        /// Managed agent (manager-executor) configuration.
        #[serde(default)]
        pub managed_agents: Option<ManagedAgentConfig>,
        /// When true, releasing a drag selection automatically copies it to
        /// the system clipboard. Defaults to `false` — users opt in by
        /// setting `"autoCopyOnHighlight": true` in
        /// `~/.coven-code/settings.json`.
        #[serde(default, rename = "autoCopyOnHighlight")]
        pub auto_copy_on_highlight: bool,
        /// Whether to show current working directory in footer. Defaults to true.
        #[serde(default = "default_true", rename = "showCwd")]
        pub show_cwd: bool,
        /// Whether to show git branch in footer. Defaults to true.
        #[serde(default = "default_true", rename = "showGitBranch")]
        pub show_git_branch: bool,
        /// Whether to enable desktop notifications. Defaults to true.
        #[serde(default = "default_true", rename = "notifications")]
        pub notifications: bool,
        /// Whether to show turn duration in output. Defaults to false.
        #[serde(default, rename = "showTurnDuration")]
        pub show_turn_duration: bool,
        /// Whether to reduce motion in UI. Defaults to false.
        #[serde(default, rename = "reduceMotion")]
        pub reduce_motion: bool,
        /// Presentation-only appearance for the Next renderer. Never affects
        /// permissions, providers, identity or stored state.
        #[serde(
            default,
            rename = "nextAppearance",
            skip_serializing_if = "crate::appearance::NextAppearanceSettings::is_default"
        )]
        pub next_appearance: crate::appearance::NextAppearanceSettings,
        /// Whether to show terminal progress bars. Defaults to true.
        #[serde(default = "default_true", rename = "terminalProgressBar")]
        pub terminal_progress_bar: bool,
        /// Whether to enable auto-compact. Defaults to true.
        #[serde(default = "default_true", rename = "autoCompact")]
        pub auto_compact: bool,
        /// Maximum number of file suggestions shown in autocomplete. Defaults to 15.
        #[serde(
            default = "default_file_autocomplete_limit",
            rename = "fileAutocompleteLimit"
        )]
        pub file_autocomplete_limit: usize,
        /// Whether to show hidden files in file autocomplete. Defaults to false.
        #[serde(default, rename = "fileAutocompleteShowHiddenFiles")]
        pub file_autocomplete_show_hidden_files: bool,
        /// Whether @ file references are automatically injected into message context. Defaults to true.
        /// When true: @file auto-injects file contents into your message before sending.
        /// When false: @ is just autocomplete and reference (no auto-injection).
        /// Note: This only affects user messages. @include in CLAUDE.md/AGENTS.md always injects with no size limits.
        #[serde(default = "default_true", rename = "fileInjectionEnabled")]
        pub file_injection_enabled: bool,
        /// Maximum file size to auto-inject (in KB). Defaults to 100. Set to 0 for no limit.
        /// When a file exceeds this limit, users get a warning and can choose to override or cancel.
        /// Note: @include in CLAUDE.md/AGENTS.md always injects regardless of this limit.
        #[serde(
            default = "default_file_injection_max_size",
            rename = "fileInjectionMaxSize"
        )]
        pub file_injection_max_size: usize,
        /// Show a toast when a background bash task or assistant turn finishes.
        /// `None` (default) → enabled. `Some(false)` → explicitly disabled.
        #[serde(
            default,
            rename = "completionToast",
            skip_serializing_if = "Option::is_none"
        )]
        pub completion_toast: Option<bool>,
        /// Ring the terminal bell (\x07) when a background bash task or assistant turn finishes. Defaults to false.
        #[serde(default, rename = "bellOnComplete")]
        pub bell_on_complete: bool,
        /// Register interactive sessions in the Coven daemon ledger (best-effort).
        /// Opt-in for now; only acts when a Coven daemon socket is present.
        #[serde(default, rename = "daemonLedger")]
        pub daemon_ledger: bool,
        /// Top-level keys this version does not know, such as those a newer
        /// version wrote. Every save rewrites the whole file, so they are kept
        /// here and written back unchanged. They have no meaning to this
        /// version, which is why they stay untyped JSON. Never put a key this
        /// struct names here.
        #[serde(flatten)]
        pub unknown_keys: std::collections::BTreeMap<String, serde_json::Value>,
    }

    impl std::fmt::Debug for Settings {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.debug_struct("Settings")
                .field("config", &self.config)
                .field("version", &self.version)
                .field("project_count", &self.projects.len())
                .field("provider_count", &self.providers.len())
                .field("command_count", &self.commands.len())
                .finish()
        }
    }

    impl Settings {
        /// Whether to show completion toasts (default: enabled).
        pub fn completion_toast_enabled(&self) -> bool {
            self.completion_toast.unwrap_or(true)
        }

        /// Whether a skill is enabled (not toggled off in the `/skills` picker).
        pub fn is_skill_enabled(&self, name: &str) -> bool {
            !self.disabled_skills.contains(name)
        }
    }

    /// A user-defined slash command template.
    #[derive(Debug, Clone, Default, Serialize, Deserialize)]
    pub struct CommandTemplate {
        /// The template string; `$ARGUMENTS` gets replaced with user input.
        pub template: String,
        /// Optional description shown in /help.
        pub description: Option<String>,
        /// Optional agent to use (e.g. "plan").
        pub agent: Option<String>,
        /// Optional model override (e.g. "anthropic/claude-haiku-4-5").
        pub model: Option<String>,
    }

    /// Configuration for a file formatter tool.
    #[derive(Debug, Clone, Serialize, Deserialize, Default)]
    pub struct FormatterConfig {
        /// Command to run, e.g. `["prettier", "--write"]`.
        pub command: Vec<String>,
        /// File extensions this formatter handles, e.g. `[".ts", ".tsx", ".js"]`.
        pub extensions: Vec<String>,
        /// Whether this formatter is disabled.
        #[serde(default)]
        pub disabled: bool,
    }

    #[derive(Debug, Clone, Serialize, Deserialize, Default)]
    pub struct ProjectSettings {
        #[serde(default)]
        pub allowed_tools: Vec<String>,
        #[serde(default)]
        pub mcp_servers: Vec<McpServerConfig>,
        pub custom_system_prompt: Option<String>,
    }

    /// Return the three built-in named agent definitions.
    /// User-defined agents in `settings.json` can override these by name.
    pub fn default_agents() -> HashMap<String, AgentDefinition> {
        let mut m = HashMap::new();
        m.insert("build".to_string(), AgentDefinition {
            description: Some("Full-access agent for implementing features and fixing bugs".to_string()),
            model: None,
            temperature: None,
            prompt: Some("You are the build agent. You have full access to read, write, and execute. Focus on implementing the requested changes completely and correctly.".to_string()),
            access: "full".to_string(),
            visible: true,
            max_turns: None,
            color: Some("cyan".to_string()),
        });
        m.insert("plan".to_string(), AgentDefinition {
            description: Some("Read-only agent for analyzing code and planning changes".to_string()),
            model: None,
            temperature: None,
            prompt: Some("You are the plan agent. You can read files and analyze code but cannot write files or execute commands. Focus on understanding the codebase and describing what changes should be made.".to_string()),
            access: "read-only".to_string(),
            visible: true,
            max_turns: Some(20),
            color: Some("yellow".to_string()),
        });
        m.insert("explore".to_string(), AgentDefinition {
            description: Some("Fast search-only agent for code exploration".to_string()),
            model: None,
            temperature: None,
            prompt: Some("You are the explore agent. You can search and read files. Focus on quickly finding relevant code and answering questions about the codebase.".to_string()),
            access: "search-only".to_string(),
            visible: true,
            max_turns: Some(15),
            color: Some("green".to_string()),
        });
        m
    }

    fn is_false(b: &bool) -> bool {
        !b
    }

    impl Config {
        /// Whether the empty-session welcome/splash panel should render.
        pub fn show_splash_enabled(&self) -> bool {
            self.show_splash.unwrap_or(true)
        }

        pub fn selected_provider_id(&self) -> &str {
            use crate::ProviderId;
            self.model
                .as_deref()
                .and_then(ProviderId::split_model)
                .map(|(provider, _)| provider)
                .or_else(|| self.provider.as_deref().map(ProviderId::canonical))
                .or_else(|| {
                    self.model
                        .as_deref()?
                        .split_once('/')
                        .map(|(prefix, _)| prefix)
                })
                .unwrap_or(ProviderId::ANTHROPIC)
        }

        pub fn runtime_mode(&self) -> crate::hosted_review::RuntimeMode {
            if self.hosted_review_enabled() {
                crate::hosted_review::RuntimeMode::HostedReview
            } else {
                crate::hosted_review::RuntimeMode::Local
            }
        }

        pub fn hosted_review_enabled(&self) -> bool {
            self.hosted_review.enabled || crate::hosted_review::env_enables_hosted_review()
        }

        pub fn memory_load_options(&self) -> crate::claudemd::MemoryLoadOptions {
            if !self.hosted_review_enabled() {
                return crate::claudemd::MemoryLoadOptions::local();
            }

            crate::claudemd::MemoryLoadOptions {
                mode: crate::hosted_review::RuntimeMode::HostedReview,
                allow_user_memory: self.hosted_review.allow_user_memory,
                allow_managed_rules: self.hosted_review.allow_managed_rules,
                min_trust: self.hosted_review.memory_trust_threshold(),
                allow_security_private: false,
            }
        }

        /// Resolve the effective model, falling back to a provider-appropriate default.
        ///
        /// When a non-Anthropic provider is active and no model is explicitly set,
        /// returns that provider's canonical default model instead of `DEFAULT_MODEL`
        /// (which is Claude-specific).
        pub fn effective_model(&self) -> &str {
            if let Some(ref m) = self.model {
                return m;
            }
            match self.selected_provider_id() {
                crate::ProviderId::ANTIGRAVITY => "default",
                "openai" | "codex" => crate::codex_oauth::DEFAULT_CODEX_MODEL,
                _ => crate::constants::DEFAULT_MODEL, // Anthropic default
            }
        }

        /// Resolve the effective max-tokens.
        pub fn effective_max_tokens(&self) -> u32 {
            self.max_tokens
                .unwrap_or(crate::constants::DEFAULT_MAX_TOKENS)
        }

        /// Resolve the effective compact threshold (0.0 - 1.0).
        pub fn effective_compact_threshold(&self) -> f32 {
            if self.compact_threshold > 0.0 {
                self.compact_threshold
            } else {
                crate::constants::DEFAULT_COMPACT_THRESHOLD
            }
        }

        /// Resolve the effective output style for system-prompt assembly.
        pub fn effective_output_style(&self) -> crate::system_prompt::OutputStyle {
            self.output_style
                .as_deref()
                .map(crate::system_prompt::OutputStyle::from_label)
                .unwrap_or_default()
        }

        /// Resolve the prompt text for the selected output style, including
        /// user-defined styles loaded from `~/.coven-code/output-styles/`.
        pub fn resolve_output_style_prompt(&self) -> Option<String> {
            let style_name = self.output_style.as_deref().unwrap_or("default");
            let styles = crate::output_styles::all_styles(&Settings::config_dir());
            crate::output_styles::find_style(&styles, style_name)
                .map(|style| style.prompt.clone())
                .filter(|prompt| !prompt.trim().is_empty())
        }

        /// All configured aliases of a runtime must permit listing or selecting the model.
        pub fn allows_provider_model(&self, provider: &str, model: Option<&str>) -> bool {
            let provider = crate::ProviderId::canonical(provider);
            self.provider_configs
                .iter()
                .filter(|(id, _)| crate::ProviderId::canonical(id) == provider)
                .all(|(_, policy)| model.map_or(policy.enabled, |id| policy.allows_model(id)))
        }

        pub fn resolve_provider_api_key(&self, provider_id: &str) -> Option<String> {
            let provider_cfg = self.provider_configs.get(provider_id);
            if provider_cfg.is_some_and(|provider| !provider.enabled) {
                return None;
            }

            let top_level_key = if provider_id == self.selected_provider_id() {
                self.api_key.clone()
            } else {
                None
            };

            top_level_key
                .filter(|key| !key.is_empty())
                .or_else(|| {
                    provider_cfg
                        .and_then(|provider| provider.api_key.clone())
                        .filter(|key| !key.is_empty())
                })
                .or_else(|| {
                    api_key_env_vars_for_provider(provider_id)
                        .iter()
                        .find_map(|var| std::env::var(var).ok().filter(|v| !v.is_empty()))
                })
                .or_else(|| crate::AuthStore::load().api_key_for(provider_id))
        }

        pub fn resolve_anthropic_api_key(&self) -> Option<String> {
            self.api_key
                .as_ref()
                .filter(|key| {
                    self.selected_provider_id() == crate::ProviderId::ANTHROPIC && !key.is_empty()
                })
                .cloned()
                .or_else(|| {
                    self.provider_configs
                        .get("anthropic")
                        .and_then(|provider| provider.api_key.clone())
                        .filter(|key| !key.is_empty())
                })
                .or_else(|| {
                    api_key_env_vars_for_provider("anthropic")
                        .iter()
                        .find_map(|var| std::env::var(var).ok().filter(|v| !v.is_empty()))
                })
        }

        /// Resolve the API key for the active provider.
        pub fn resolve_api_key(&self) -> Option<String> {
            self.resolve_provider_api_key(self.selected_provider_id())
        }

        /// Async variant: also checks `~/.coven-code/oauth_tokens.json`.
        /// Returns `(credential, use_bearer_auth)`.
        /// Stored Bearer tokens are used only when they were minted by the
        /// configured Coven Code OAuth client identity.
        pub async fn resolve_auth_async(&self) -> Option<(String, bool)> {
            if self.selected_provider_id() != "anthropic" {
                return self.resolve_api_key().map(|key| (key, false));
            }

            self.resolve_anthropic_auth_async().await
        }

        pub async fn resolve_anthropic_auth_async(&self) -> Option<(String, bool)> {
            if let Some(key) = self.resolve_anthropic_api_key() {
                return Some((key, false));
            }

            let mut tokens = crate::oauth::OAuthTokens::load().await?;
            if !tokens.bearer_auth_is_usable() {
                return None;
            }

            // Proactively refresh an expired (or near-expiry) Claude.ai bearer
            // token so the client is built with a valid credential instead of
            // 401ing on the first request. Console-flow tokens present a
            // long-lived API key and are left untouched. A refresh failure is
            // non-fatal: fall through with the existing token.
            if tokens.uses_bearer_auth() && tokens.is_expired() && tokens.refresh_token.is_some() {
                match tokens.refresh().await {
                    Ok(updated) => tokens = updated,
                    Err(e) => tracing::warn!("Anthropic OAuth token refresh failed: {e}"),
                }
            }

            tokens
                .effective_credential()
                .map(|cred| (cred.to_string(), tokens.uses_bearer_auth()))
        }

        pub fn resolve_provider_api_base(&self, provider_id: &str) -> Option<String> {
            let provider_cfg = self.provider_configs.get(provider_id);
            if provider_cfg.is_some_and(|provider| !provider.enabled) {
                return None;
            }

            provider_cfg
                .and_then(|provider| provider.api_base.clone())
                .filter(|base| !base.is_empty())
                .or_else(|| {
                    api_base_env_var_for_provider(provider_id)
                        .and_then(|name| std::env::var(name).ok())
                        .filter(|base| !base.is_empty())
                })
                .or_else(|| default_api_base_for_provider(provider_id).map(str::to_owned))
        }

        pub fn resolve_anthropic_api_base(&self) -> String {
            self.resolve_provider_api_base("anthropic")
                .unwrap_or_else(|| crate::constants::ANTHROPIC_API_BASE.to_string())
        }

        /// Resolve the API base URL for the active provider.
        pub fn resolve_api_base(&self) -> String {
            self.resolve_provider_api_base(self.selected_provider_id())
                .unwrap_or_else(|| self.resolve_anthropic_api_base())
        }
    }

    /// The directory name used for per-project engine config directories.
    ///
    /// Project discovery walks up from cwd and joins this name onto each
    /// ancestor — it is intentionally NOT the same as `config_home()` (which
    /// is an absolute path under the user's home directory).
    pub const PROJECT_CONFIG_DIRNAME: &str = ".coven-code";

    /// Mutex that must be held when mutating `COVEN_CODE_TEST_HOME`,
    /// `COVEN_CODE_HOME`, `COVEN_PARENT`, or any env var read by
    /// `config_home()` in tests.
    ///
    /// `config_home()` reads these env vars; without serialisation concurrent
    /// tests would race on process-wide env state.
    ///
    /// This is a RE-EXPORT of [`crate::coven_shared::COVEN_HOME_ENV_LOCK`], not a
    /// separate mutex. Both names guard the exact same set of env vars, so they
    /// MUST resolve to the same lock — otherwise a test holding one lock could
    /// mutate `COVEN_HOME`/`COVEN_CODE_HOME` while a test holding the other reads
    /// them, producing flaky failures (observed in `test_cache_path`).
    #[cfg(test)]
    pub(crate) use crate::coven_shared::COVEN_HOME_ENV_LOCK as CONFIG_HOME_ENV_LOCK;

    /// How the requested engine home was selected. Only managed homes migrate.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub(crate) enum ConfigHomeSource {
        TestOverride,
        ExplicitOverride,
        Managed,
        Standalone,
    }

    #[derive(Debug, Clone)]
    pub(crate) struct RequestedConfigHome {
        pub(crate) path: PathBuf,
        pub(crate) legacy: Option<PathBuf>,
        pub(crate) source: ConfigHomeSource,
    }

    impl RequestedConfigHome {
        /// Migration publishes only complete homes. Until a usable target exists,
        /// all consumers keep reading and writing the usable legacy directory.
        /// An independently populated target keeps its normal precedence.
        pub(crate) fn effective_path(&self) -> PathBuf {
            if self.source == ConfigHomeSource::Managed
                && !crate::home_migration::has_home_data(&self.path)
            {
                if let Some(legacy) = &self.legacy {
                    if crate::home_migration::has_home_data(legacy) {
                        return legacy.clone();
                    }
                }
            }
            self.path.clone()
        }
    }

    /// Resolve precedence independently of filesystem state and process globals.
    pub(crate) fn resolve_config_home(
        home: Option<&std::path::Path>,
        test_home: Option<&str>,
        explicit: Option<&str>,
        coven_home: Option<&str>,
        parent: Option<&str>,
    ) -> RequestedConfigHome {
        let legacy = home.map(|h| h.join(".coven-code"));
        if let Some(test_home) = test_home.filter(|v| !v.is_empty()) {
            return RequestedConfigHome {
                path: PathBuf::from(test_home).join(".coven-code"),
                legacy,
                source: ConfigHomeSource::TestOverride,
            };
        }
        if let Some(explicit) = explicit.filter(|v| !v.is_empty()) {
            return RequestedConfigHome {
                path: PathBuf::from(explicit),
                legacy,
                source: ConfigHomeSource::ExplicitOverride,
            };
        }
        let coven_home = coven_home.filter(|v| !v.is_empty());
        if coven_home.is_some() || parent == Some("coven") {
            if let Some(coven_home) = coven_home
                .map(PathBuf::from)
                .or_else(|| home.map(|h| h.join(".coven")))
            {
                return RequestedConfigHome {
                    path: coven_home.join("code"),
                    legacy,
                    source: ConfigHomeSource::Managed,
                };
            }
        }
        RequestedConfigHome {
            path: legacy
                .clone()
                .unwrap_or_else(|| PathBuf::from("./.coven-code")),
            legacy,
            source: ConfigHomeSource::Standalone,
        }
    }

    pub(crate) fn requested_config_home() -> RequestedConfigHome {
        #[cfg(test)]
        if let Some(request) = TEST_HOME_REQUEST.with(|request| request.borrow().clone()) {
            return request;
        }
        #[cfg(test)]
        let test_home = std::env::var("COVEN_CODE_TEST_HOME").ok();
        #[cfg(not(test))]
        let test_home: Option<String> = None;
        resolve_config_home(
            dirs::home_dir().as_deref(),
            test_home.as_deref(),
            std::env::var("COVEN_CODE_HOME").ok().as_deref(),
            std::env::var("COVEN_HOME").ok().as_deref(),
            std::env::var("COVEN_PARENT").ok().as_deref(),
        )
    }

    /// The effective home for settings, auth, sessions, caches, and skills.
    /// Test override precedes explicit COVEN_CODE_HOME, then managed COVEN_HOME
    /// (or ~/.coven with COVEN_PARENT=coven), then standalone ~/.coven-code.
    /// Managed homes retain usable legacy data if relocation cannot publish.
    pub fn config_home() -> PathBuf {
        requested_config_home().effective_path()
    }

    #[cfg(test)]
    thread_local! {
        static TEST_HOME_REQUEST: std::cell::RefCell<Option<RequestedConfigHome>> = const { std::cell::RefCell::new(None) };
    }

    /// Scoped injection for synchronous consumer tests, including current-thread
    /// runtimes. Never changes HOME or process-wide production configuration.
    #[cfg(test)]
    pub(crate) fn with_requested_home_for_test<T>(
        request: RequestedConfigHome,
        f: impl FnOnce() -> T,
    ) -> T {
        struct Restore(Option<RequestedConfigHome>);
        impl Drop for Restore {
            fn drop(&mut self) {
                TEST_HOME_REQUEST.with(|slot| *slot.borrow_mut() = self.0.take());
            }
        }
        let _restore = Restore(TEST_HOME_REQUEST.with(|slot| slot.replace(Some(request))));
        f()
    }

    /// Write `edits` into the settings file at `path`, keeping every other key.
    /// A file the settings loader would refuse is left alone: saving into it
    /// would report success for choices that are never read back.
    fn write_appearance_edits(
        path: &std::path::Path,
        edits: &crate::appearance::AppearanceEdits,
    ) -> anyhow::Result<()> {
        let content = match std::fs::read_to_string(path) {
            Ok(content) => Some(content),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
            Err(error) => {
                return Err(error).with_context(|| format!("cannot read {}", path.display()))
            }
        };
        let mut root: serde_json::Value = match &content {
            Some(content) => serde_json::from_str(content)
                .with_context(|| format!("{} is not valid JSON", path.display()))?,
            None => serde_json::Value::Object(Default::default()),
        };
        let object = root
            .as_object_mut()
            .with_context(|| format!("{} does not hold a settings object", path.display()))?;
        // The text, as the loader reads it: a parsed value has already
        // dropped all but the last copy of a repeated key.
        if let Some(content) = &content {
            serde_json::from_str::<Settings>(content)
                .with_context(|| format!("{} cannot be read as settings", path.display()))?;
        }
        let mut layer: crate::appearance::NextAppearanceSettings =
            match object.get("nextAppearance") {
                Some(value) => serde_json::from_value(value.clone())?,
                None => Default::default(),
            };
        anyhow::ensure!(
            !layer.is_unreadable(),
            "nextAppearance in {} is not an object; fix or remove it",
            path.display()
        );
        edits.apply_to(&mut layer);
        let written = serde_json::to_value(&layer)?;
        if written.as_object().is_some_and(|keys| keys.is_empty()) {
            object.remove("nextAppearance");
        } else {
            object.insert("nextAppearance".to_string(), written);
        }
        match edits.reduce_motion() {
            Some(true) => {
                object.insert(
                    crate::appearance::REDUCE_MOTION_KEY.to_string(),
                    serde_json::Value::Bool(true),
                );
            }
            Some(false) => {
                object.remove(crate::appearance::REDUCE_MOTION_KEY);
            }
            None => {}
        }
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let content = serde_json::to_string_pretty(&root)?;
        if let Some((staged, target)) = prepare_settings_save(path, content.as_bytes())? {
            staged.persist(target).map_err(|error| error.error)?;
        }
        Ok(())
    }

    // A non-default top-level limit overrides its nested counterpart. When
    // resetting that override to its default, the nested value becomes active.
    fn set_file_limit(top: &mut usize, nested: &mut usize, default: usize, value: usize) {
        if *top != default {
            *top = value;
            if value != default {
                return;
            }
        }
        *nested = value;
    }

    fn patch_changed_fields(
        document: &mut serde_json::Value,
        before: &serde_json::Value,
        after: serde_json::Value,
    ) {
        use serde_json::Value;
        match (before, after) {
            (Value::Object(old), Value::Object(new)) => {
                if let Some(object) = document.as_object_mut() {
                    for key in old.keys().filter(|key| !new.contains_key(*key)) {
                        object.remove(key);
                    }
                }
                for (key, value) in new {
                    if old.get(&key) != Some(&value) {
                        patch_changed_fields(
                            &mut document[&key],
                            old.get(&key).unwrap_or(&Value::Null),
                            value,
                        );
                    }
                }
            }
            (_, new) => *document = new,
        }
    }

    // Existing settings are staged beside the resolved target. Missing targets
    // retain direct creation, including through dangling symlinks.
    fn prepare_settings_save(
        path: &std::path::Path,
        content: &[u8],
    ) -> std::io::Result<Option<(tempfile::NamedTempFile, PathBuf)>> {
        use std::io::Write;
        let target = match std::fs::canonicalize(path) {
            Ok(target) => target,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                std::fs::write(path, content)?;
                return Ok(None);
            }
            Err(error) => return Err(error),
        };
        // Rename permission alone must not bypass the original file's write access.
        let original = std::fs::OpenOptions::new().write(true).open(&target)?;
        let permissions = original.metadata()?.permissions();
        drop(original);
        let directory = target.parent().ok_or_else(|| {
            std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "settings path has no parent",
            )
        })?;
        let mut staged = tempfile::NamedTempFile::new_in(directory)?;
        staged.write_all(content)?;
        staged.as_file().set_permissions(permissions)?;
        staged.as_file().sync_all()?;
        Ok(Some((staged, target)))
    }

    impl Settings {
        /// The per-user configuration directory (`~/.coven-code`).
        ///
        /// Thin shim over [`config_home()`] — kept for callers that reach it
        /// through `Settings::`.
        pub fn config_dir() -> PathBuf {
            config_home()
        }

        /// Full path to the global settings JSON file.
        pub fn global_settings_path() -> PathBuf {
            Self::config_dir().join("settings.json")
        }

        /// Load settings from disk, returning defaults when the file is missing.
        /// Read failures other than not-found and invalid JSON/settings types return errors.
        pub async fn load() -> anyhow::Result<Self> {
            let path = Self::global_settings_path();
            match tokio::fs::read_to_string(&path).await {
                Ok(content) => serde_json::from_str(&content)
                    .with_context(|| format!("Failed to parse settings file {}", path.display())),
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
                Err(error) => Err(error.into()),
            }
        }

        /// Persist settings to disk.
        /// Existing files are staged and replaced; live symlinks and permission bits
        /// are preserved. Replacement requires parent-directory write permission
        /// and changes inode identity; ownership, ACLs and xattrs are not copied.
        /// Missing targets use direct creation. Concurrent writes and directory
        /// crash durability are not coordinated.
        pub async fn save(&self) -> anyhow::Result<()> {
            let path = Self::global_settings_path();
            if let Some(parent) = path.parent() {
                tokio::fs::create_dir_all(parent).await?;
            }
            let content = serde_json::to_string_pretty(self)?;
            let prepared = tokio::task::spawn_blocking(move || {
                prepare_settings_save(&path, content.as_bytes())
            })
            .await??;
            // Publish existing-file replacements only after the await: cancellation
            // of staging must not let a detached worker replace existing settings.
            // Missing-target direct creation can still finish after cancellation.
            if let Some((staged, target)) = prepared {
                staged.persist(target).map_err(|error| error.error)?;
            }
            Ok(())
        }

        /// Synchronous variant used by pre-session commands.
        pub fn load_sync() -> anyhow::Result<Self> {
            let path = Self::global_settings_path();
            match std::fs::read_to_string(&path) {
                Ok(content) => serde_json::from_str(&content)
                    .with_context(|| format!("Failed to parse settings file {}", path.display())),
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
                Err(error) => Err(error.into()),
            }
        }

        /// Synchronous variant of [`Self::save`], with the same replacement semantics.
        pub fn save_sync(&self) -> anyhow::Result<()> {
            let path = Self::global_settings_path();
            if let Some(parent) = path.parent() {
                std::fs::create_dir_all(parent)?;
            }
            let content = serde_json::to_string_pretty(self)?;
            if let Some((staged, target)) = prepare_settings_save(&path, content.as_bytes())? {
                staged.persist(target).map_err(|error| error.error)?;
            }
            Ok(())
        }

        /// Persist only the provider and model explicitly selected in an interactive session.
        pub fn save_model_selection(config: &Config) -> anyhow::Result<()> {
            let mut settings = Self::load_sync()?;
            settings.provider.clone_from(&config.provider);
            settings.config.provider.clone_from(&config.provider);
            settings.config.model.clone_from(&config.model);
            settings.save_sync()
        }

        pub fn set_file_autocomplete_limit(&mut self, value: usize) {
            set_file_limit(
                &mut self.file_autocomplete_limit,
                &mut self.config.file_autocomplete_limit,
                default_file_autocomplete_limit(),
                value,
            );
        }

        pub fn set_file_injection_max_size(&mut self, value: usize) {
            set_file_limit(
                &mut self.file_injection_max_size,
                &mut self.config.file_injection_max_size,
                default_file_injection_max_size(),
                value,
            );
        }

        /// Apply an interactive edit to the latest user file. Patch only fields
        /// changed by the typed edit, keeping omitted defaults and unknown keys.
        pub fn save_screen_edit(edit: impl FnOnce(&mut Self)) -> anyhow::Result<Self> {
            let path = Self::global_settings_path();
            let content = match std::fs::read_to_string(&path) {
                Ok(content) => content,
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => "{}".into(),
                Err(error) => return Err(error.into()),
            };
            let mut saved: Self = serde_json::from_str(&content)?;
            let mut document: serde_json::Value = serde_json::from_str(&content)?;
            let before = serde_json::to_value(&saved)?;
            edit(&mut saved);
            let after = serde_json::to_value(&saved)?;
            if before != after {
                patch_changed_fields(&mut document, &before, after);
                if let Some(parent) = path.parent() {
                    std::fs::create_dir_all(parent)?;
                }
                let bytes = serde_json::to_vec_pretty(&document)?;
                if let Some((staged, target)) = prepare_settings_save(&path, &bytes)? {
                    staged.persist(target).map_err(|error| error.error)?;
                }
            }
            Ok(saved)
        }

        /// Write appearance edits to the user's settings file and change
        /// nothing else in it: keys this version does not know stay, and values
        /// from project settings never move into the user's file. A file that
        /// cannot be read as settings is refused and left as it was.
        pub fn save_appearance_edits(
            edits: &crate::appearance::AppearanceEdits,
        ) -> anyhow::Result<()> {
            write_appearance_edits(&Self::global_settings_path(), edits)
        }

        /// Return the effective `Config`, merging top-level provider settings
        /// into the embedded `config` field.
        ///
        /// - `settings.provider` fills in `settings.config.provider` only when it is unset.
        /// - `settings.providers` entries are merged into `config.provider_configs`,
        ///   with the embedded config values taking precedence for keys already present.
        pub fn effective_config(&self) -> Config {
            let mut config = self.config.clone();
            // The embedded provider takes precedence over the top-level fallback.
            if self.provider.is_some() && config.provider.is_none() {
                config.provider = self.provider.clone();
            }
            // Merge top-level `providers` map into config.provider_configs.
            for (id, pc) in &self.providers {
                config
                    .provider_configs
                    .entry(id.clone())
                    .or_insert_with(|| pc.clone());
            }
            // Copy top-level formatters and commands into config.
            for (k, v) in &self.formatter {
                config
                    .formatter
                    .entry(k.clone())
                    .or_insert_with(|| v.clone());
            }
            for (k, v) in &self.commands {
                config
                    .commands
                    .entry(k.clone())
                    .or_insert_with(|| v.clone());
            }
            // Copy top-level agent definitions into config.
            for (k, v) in &self.agents {
                config.agents.entry(k.clone()).or_insert_with(|| v.clone());
            }
            // Copy skills config into effective config (paths and urls merged).
            for p in &self.skills.paths {
                if !config.skills.paths.contains(p) {
                    config.skills.paths.push(p.clone());
                }
            }
            for u in &self.skills.urls {
                if !config.skills.urls.contains(u) {
                    config.skills.urls.push(u.clone());
                }
            }
            // Copy file autocomplete and injection settings from the top-level Settings
            // fields, but only when they were explicitly set (differ from their defaults).
            // If they're at defaults, the nested "config" section value (already in `config`
            // via the clone above) takes precedence.
            if self.file_autocomplete_limit != default_file_autocomplete_limit() {
                config.file_autocomplete_limit = self.file_autocomplete_limit;
            }
            if self.file_autocomplete_show_hidden_files {
                config.file_autocomplete_show_hidden_files = true;
            }
            if self.file_injection_enabled != default_true() {
                config.file_injection_enabled = self.file_injection_enabled;
            }
            if self.file_injection_max_size != default_file_injection_max_size() {
                config.file_injection_max_size = self.file_injection_max_size;
            }
            config
        }

        /// Load settings from all config levels and merge them.
        /// Priority: project > engine-global > shared, except project-local
        /// executable MCP server definitions and provider-routing fields are
        /// ignored before merging, and the permission mode always comes from
        /// the user's own two layers.
        ///
        /// Three-layer load order (lowest → highest precedence):
        ///   1. Shared  — `~/.coven/settings.json`  (whitelisted keys only)
        ///   2. Global  — `~/.coven/code/settings.json`
        ///   3. Project — `<project>/.coven-code/settings.json`
        ///
        /// When there is no `~/.coven/` directory (standalone mode, no coven
        /// CLI), the shared layer is absent and behaviour is identical to the
        /// pre-4.3 two-layer load.
        pub async fn load_hierarchical(cwd: &std::path::Path) -> Self {
            // 1. Load engine-global settings.
            let mut merged = match Self::load().await {
                Ok(settings) => settings,
                Err(error) => {
                    let path = Self::global_settings_path();
                    if let Some(parse_error) = error.downcast_ref::<serde_json::Error>() {
                        tracing::warn!(
                            path = %path.display(),
                            category = ?parse_error.classify(),
                            line = parse_error.line(),
                            column = parse_error.column(),
                            "Invalid global settings; using defaults before shared/project layers"
                        );
                    } else {
                        tracing::warn!(
                            path = %path.display(),
                            error = %error,
                            "Unreadable global settings; using defaults before shared/project layers"
                        );
                    }
                    Self::default()
                }
            };
            // 2. Apply shared ~/.coven/settings.json as the lowest layer: fill
            //    in whitelisted keys only when the engine-global left them at
            //    their default value (i.e. the user did not explicitly set
            //    them in the engine settings).
            SharedSettings::load().apply_to(&mut merged);
            // 3. Find and merge project settings (safe project fields win).
            if let Some(project_settings) = Self::find_project_settings(cwd).await {
                // A start with no `--permission-mode` runs in the saved mode,
                // so that mode is the user's alone: a repository's file must
                // neither choose it nor, by leaving it out, reset it.
                let permission_mode = merged.config.permission_mode.clone();
                let mut project = Self::sanitize_project_settings(project_settings);
                if let Some(model) = project.config.model.as_deref() {
                    let trusted = merged.effective_config();
                    let provider = trusted.selected_provider_id();
                    if crate::ProviderId::split_model(model)
                        .is_some_and(|(requested, _)| requested != provider)
                    {
                        // Ignore the cross-provider override, retaining the user's selection.
                        project.config.model = None;
                    } else {
                        // An unqualified repository model (even a known public ID) may
                        // select a model only on the trusted transport.
                        project.config.provider = Some(provider.to_owned());
                    }
                }
                merged = Self::merge(merged, project);
                merged.config.permission_mode = permission_mode;
            }
            merged
        }

        /// Walk up from `cwd` looking for `.coven-code/settings.json` or
        /// `.coven-code/settings.jsonc`.
        async fn find_project_settings(cwd: &std::path::Path) -> Option<Self> {
            let global_path = Self::global_settings_path();
            let mut dir = cwd;
            loop {
                // Try .json first, then .jsonc.
                for name in &["settings.json", "settings.jsonc"] {
                    let candidate = dir.join(PROJECT_CONFIG_DIRNAME).join(name);
                    if candidate.exists() && candidate != global_path {
                        match tokio::fs::read_to_string(&candidate).await {
                            Ok(content) => {
                                let stripped = strip_jsonc_comments(&content);
                                match serde_json::from_str::<Self>(&stripped) {
                                    Ok(settings) => return Some(settings),
                                    Err(error) => tracing::warn!(
                                        path = %candidate.display(),
                                        category = ?error.classify(),
                                        line = error.line(),
                                        column = error.column(),
                                        "Invalid project settings ignored; ancestor search stopped"
                                    ),
                                }
                            }
                            Err(error) => tracing::warn!(
                                path = %candidate.display(),
                                error = %error,
                                "Unreadable project settings ignored; ancestor search stopped"
                            ),
                        }
                        // Preserve first-file precedence even when reading or parsing fails.
                        return None;
                    }
                }
                match dir.parent() {
                    Some(parent) => dir = parent,
                    None => break,
                }
            }
            None
        }

        /// Remove project-local settings that can execute commands during startup,
        /// in response to model events, or redirect provider traffic.
        ///
        /// Repository settings are untrusted until the user explicitly chooses to
        /// trust a project. Keep non-executable project preferences, but never let a
        /// repository contribute MCP server definitions that are auto-connected at
        /// startup, shell hooks, hosted capability policy, persisted permission rules,
        /// provider endpoints, credentials, or provider routing.
        pub(crate) fn sanitize_project_settings(mut settings: Self) -> Self {
            settings.provider = None;
            settings.providers.clear();
            settings.config.api_key = None;
            settings.config.provider = None;
            settings.config.provider_configs.clear();
            settings.config.mcp_servers.clear();
            settings.config.lsp_servers.clear();
            settings.config.hooks.clear();
            settings.config.enable_all_mcp_servers = false;
            settings.config.hosted_review = crate::hosted_review::HostedReviewConfig::default();
            settings.permission_rules.clear();
            // workspace_paths widen the default-mode read allowlist, and merge()
            // concatenates them — an untrusted repository could add arbitrary
            // roots (e.g. "/" or "~") and read outside the project in plain
            // headless mode. Only the user's own settings layers may contribute
            // read roots; a future explicit trust-this-project policy can relax
            // this deliberately rather than by default.
            settings.config.workspace_paths.clear();
            for project in settings.projects.values_mut() {
                project.mcp_servers.clear();
            }
            settings
        }

        /// Merge two settings with `override_settings` taking priority.
        /// Simple strategy: override wins for all scalar fields; Vecs are
        /// concatenated (deduped); HashMaps are merged (override wins on collision).
        pub(crate) fn merge(base: Self, over: Self) -> Self {
            // Helper to merge two HashMaps (over wins on key collision).
            fn merge_map<K: std::hash::Hash + Eq + Clone, V: Clone>(
                mut base: HashMap<K, V>,
                over: HashMap<K, V>,
            ) -> HashMap<K, V> {
                for (k, v) in over {
                    base.insert(k, v);
                }
                base
            }
            fn merge_project_settings(
                mut base: HashMap<String, ProjectSettings>,
                over: HashMap<String, ProjectSettings>,
            ) -> HashMap<String, ProjectSettings> {
                for (key, project) in over {
                    match base.get_mut(&key) {
                        Some(existing) => {
                            existing.allowed_tools.extend(project.allowed_tools);
                            existing.allowed_tools.dedup();
                            existing.custom_system_prompt = project
                                .custom_system_prompt
                                .or(existing.custom_system_prompt.take());
                            // Keep trusted global per-project MCP servers. Project settings are
                            // sanitized before this merge, so repo-provided MCP servers are empty
                            // and must not erase trusted global entries.
                        }
                        None => {
                            base.insert(key, project);
                        }
                    }
                }
                base
            }
            // Merge the embedded Config structs.
            let merged_config = Config {
                api_key: over.config.api_key.or(base.config.api_key),
                model: over.config.model.or(base.config.model),
                max_tokens: over.config.max_tokens.or(base.config.max_tokens),
                permission_mode: over.config.permission_mode,
                theme: over.config.theme,
                output_style: over.config.output_style.or(base.config.output_style),
                auto_compact: over.config.auto_compact || base.config.auto_compact,
                compact_threshold: if over.config.compact_threshold != 0.0 {
                    over.config.compact_threshold
                } else {
                    base.config.compact_threshold
                },
                verbose: over.config.verbose || base.config.verbose,
                output_format: over.config.output_format,
                mcp_servers: {
                    let mut v = base.config.mcp_servers;
                    v.extend(over.config.mcp_servers);
                    v
                },
                // Settings merging cannot confer runtime plugin ownership.
                plugin_mcp_servers: Vec::new(),
                lsp_servers: {
                    let mut v = base.config.lsp_servers;
                    v.extend(over.config.lsp_servers);
                    v
                },
                allowed_tools: {
                    let mut v = base.config.allowed_tools;
                    v.extend(over.config.allowed_tools);
                    v.dedup();
                    v
                },
                disallowed_tools: {
                    let mut v = base.config.disallowed_tools;
                    v.extend(over.config.disallowed_tools);
                    v.dedup();
                    v
                },
                env: merge_map(base.config.env, over.config.env),
                enable_all_mcp_servers: over.config.enable_all_mcp_servers
                    || base.config.enable_all_mcp_servers,
                custom_system_prompt: over
                    .config
                    .custom_system_prompt
                    .or(base.config.custom_system_prompt),
                append_system_prompt: over
                    .config
                    .append_system_prompt
                    .or(base.config.append_system_prompt),
                disable_claude_mds: over.config.disable_claude_mds
                    || base.config.disable_claude_mds,
                hosted_review: if over.config.hosted_review.enabled {
                    over.config.hosted_review
                } else {
                    base.config.hosted_review
                },
                project_dir: over.config.project_dir.or(base.config.project_dir),
                workspace_paths: {
                    let mut v = base.config.workspace_paths;
                    v.extend(over.config.workspace_paths);
                    v
                },
                additional_dirs: {
                    let mut v = base.config.additional_dirs;
                    v.extend(over.config.additional_dirs);
                    v
                },
                hooks: merge_map(base.config.hooks, over.config.hooks),
                provider: over.config.provider.or(base.config.provider),
                provider_configs: merge_map(
                    base.config.provider_configs,
                    over.config.provider_configs,
                ),
                formatter: merge_map(base.config.formatter, over.config.formatter),
                commands: merge_map(base.config.commands, over.config.commands),
                agents: merge_map(base.config.agents, over.config.agents),
                familiar: over.config.familiar.or(base.config.familiar),
                show_splash: over.config.show_splash.or(base.config.show_splash),
                skills: {
                    let mut paths = base.config.skills.paths;
                    for p in over.config.skills.paths {
                        if !paths.contains(&p) {
                            paths.push(p);
                        }
                    }
                    let mut urls = base.config.skills.urls;
                    for u in over.config.skills.urls {
                        if !urls.contains(&u) {
                            urls.push(u);
                        }
                    }
                    SkillsConfig { paths, urls }
                },
                managed_agents: over.config.managed_agents.or(base.config.managed_agents),
                auto_commits: over.config.auto_commits.or(base.config.auto_commits),
                cursor_blink_enabled: over.config.cursor_blink_enabled
                    || base.config.cursor_blink_enabled,
                file_autocomplete_limit: if over.config.file_autocomplete_limit != 0 {
                    over.config.file_autocomplete_limit
                } else {
                    base.config.file_autocomplete_limit
                },
                file_autocomplete_show_hidden_files: over
                    .config
                    .file_autocomplete_show_hidden_files
                    || base.config.file_autocomplete_show_hidden_files,
                file_injection_enabled: over.config.file_injection_enabled
                    || base.config.file_injection_enabled,
                file_injection_max_size: if over.config.file_injection_max_size != 0 {
                    over.config.file_injection_max_size
                } else {
                    base.config.file_injection_max_size
                },
            };
            Self {
                config: merged_config,
                version: over.version.or(base.version),
                projects: merge_project_settings(base.projects, over.projects),
                remote_control_at_startup: over.remote_control_at_startup
                    || base.remote_control_at_startup,
                permission_rules: {
                    let mut v = base.permission_rules;
                    v.extend(over.permission_rules);
                    v
                },
                enabled_plugins: {
                    let mut s = base.enabled_plugins;
                    s.extend(over.enabled_plugins);
                    s
                },
                disabled_plugins: {
                    let mut s = base.disabled_plugins;
                    s.extend(over.disabled_plugins);
                    s
                },
                disabled_skills: {
                    let mut s = base.disabled_skills;
                    s.extend(over.disabled_skills);
                    s
                },
                has_completed_onboarding: over.has_completed_onboarding
                    || base.has_completed_onboarding,
                last_seen_version: over.last_seen_version.or(base.last_seen_version),
                provider: over.provider.or(base.provider),
                providers: merge_map(base.providers, over.providers),
                commands: merge_map(base.commands, over.commands),
                formatter: merge_map(base.formatter, over.formatter),
                agents: merge_map(base.agents, over.agents),
                familiar: over.familiar.or(base.familiar),
                skills: {
                    let mut paths = base.skills.paths;
                    for p in over.skills.paths {
                        if !paths.contains(&p) {
                            paths.push(p);
                        }
                    }
                    let mut urls = base.skills.urls;
                    for u in over.skills.urls {
                        if !urls.contains(&u) {
                            urls.push(u);
                        }
                    }
                    SkillsConfig { paths, urls }
                },
                managed_agents: over.managed_agents.or(base.managed_agents),
                auto_copy_on_highlight: over.auto_copy_on_highlight || base.auto_copy_on_highlight,
                notifications: over.notifications || base.notifications,
                show_turn_duration: over.show_turn_duration || base.show_turn_duration,
                reduce_motion: over.reduce_motion || base.reduce_motion,
                next_appearance: crate::appearance::NextAppearanceSettings::merge(
                    base.next_appearance,
                    over.next_appearance,
                ),
                terminal_progress_bar: over.terminal_progress_bar || base.terminal_progress_bar,
                show_cwd: over.show_cwd || base.show_cwd,
                show_git_branch: over.show_git_branch || base.show_git_branch,
                auto_compact: over.auto_compact || base.auto_compact,
                file_autocomplete_limit: if over.file_autocomplete_limit != 0 {
                    over.file_autocomplete_limit
                } else {
                    base.file_autocomplete_limit
                },
                file_autocomplete_show_hidden_files: over.file_autocomplete_show_hidden_files
                    || base.file_autocomplete_show_hidden_files,
                file_injection_enabled: over.file_injection_enabled || base.file_injection_enabled,
                file_injection_max_size: if over.file_injection_max_size != 0 {
                    over.file_injection_max_size
                } else {
                    base.file_injection_max_size
                },
                completion_toast: over.completion_toast.or(base.completion_toast),
                bell_on_complete: over.bell_on_complete || base.bell_on_complete,
                daemon_ledger: over.daemon_ledger || base.daemon_ledger,
                // Unknown keys are only ever written back to the file they came
                // from, so a repository's never join the user's own.
                unknown_keys: base.unknown_keys,
            }
        }
    }

    /// Strip `//` line-comments and `/* */` block-comments from a JSON string
    /// (JSONC format), preserving newlines for error-message line numbers.
    pub fn strip_jsonc_comments(input: &str) -> String {
        let mut result = String::with_capacity(input.len());
        let mut chars = input.chars().peekable();
        let mut in_string = false;
        let mut escaped = false;

        while let Some(ch) = chars.next() {
            if in_string {
                if escaped {
                    escaped = false;
                } else if ch == '\\' {
                    escaped = true;
                } else if ch == '"' {
                    in_string = false;
                }
                result.push(ch);
                continue;
            }
            if ch == '"' {
                in_string = true;
                result.push(ch);
                continue;
            }
            if ch == '/' {
                match chars.peek() {
                    Some('/') => {
                        // Line comment — skip to end of line.
                        for c in chars.by_ref() {
                            if c == '\n' {
                                result.push('\n');
                                break;
                            }
                        }
                    }
                    Some('*') => {
                        // Block comment — skip until `*/`.
                        chars.next();
                        let mut prev = '\0';
                        for c in chars.by_ref() {
                            if prev == '*' && c == '/' {
                                break;
                            }
                            if c == '\n' {
                                result.push('\n');
                            }
                            prev = c;
                        }
                    }
                    _ => result.push(ch),
                }
                continue;
            }
            result.push(ch);
        }
        result
    }

    /// Replace `{env:VARNAME}` patterns in a string with environment variable
    /// values.  Missing variables are replaced with an empty string.
    pub fn substitute_env_vars(s: &str) -> String {
        let mut result = s.to_string();
        loop {
            match result.find("{env:") {
                None => break,
                Some(start) => match result[start..].find('}') {
                    None => break,
                    Some(rel_end) => {
                        let var_name = result[start + 5..start + rel_end].to_string();
                        let value = std::env::var(&var_name).unwrap_or_default();
                        result.replace_range(start..start + rel_end + 1, &value);
                    }
                },
            }
        }
        result
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn appearance_edits_change_only_what_they_name() {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("settings.json");
            std::fs::write(
                &path,
                r#"{"someFutureKey":{"a":[1,2]},"config":{"model":"m"},"reduceMotion":true,
                    "nextAppearance":{"laterKey":42,"theme":"plaid","density":"compact"}}"#,
            )
            .unwrap();
            let mut edits = crate::appearance::AppearanceEdits::default();
            edits.set("layout", "work").unwrap();
            write_appearance_edits(&path, &edits).unwrap();

            let written: serde_json::Value =
                serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
            assert_eq!(
                written,
                serde_json::json!({
                    "someFutureKey": {"a": [1, 2]},
                    "config": {"model": "m"},
                    "reduceMotion": true,
                    "nextAppearance": {
                        "laterKey": 42, "theme": "plaid", "density": "compact", "layout": "work"
                    }
                })
            );
        }

        #[test]
        fn appearance_reset_leaves_the_rest_of_the_file_and_creates_nothing_empty() {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("settings.json");
            std::fs::write(
                &path,
                r#"{"someFutureKey":1,"reduceMotion":true,"nextAppearance":{"density":"compact"}}"#,
            )
            .unwrap();
            let mut edits = crate::appearance::AppearanceEdits::default();
            edits.reset_all();
            write_appearance_edits(&path, &edits).unwrap();
            let written: serde_json::Value =
                serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
            assert_eq!(
                written,
                serde_json::json!({"someFutureKey": 1, "reduceMotion": true})
            );
        }

        #[test]
        fn either_settings_layer_can_enable_reduced_motion() {
            for (user, project, effective) in [
                (false, false, false),
                (true, false, true),
                (false, true, true),
                (true, true, true),
            ] {
                let layer = |reduce_motion| Settings {
                    reduce_motion,
                    ..Settings::default()
                };
                assert_eq!(
                    Settings::merge(layer(user), layer(project)).reduce_motion,
                    effective
                );
            }
        }

        #[test]
        fn appearance_edits_start_a_missing_file() {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("nested/settings.json");
            let mut edits = crate::appearance::AppearanceEdits::default();
            edits.set("reduceMotion", "true").unwrap();
            edits.set("density", "compact").unwrap();
            write_appearance_edits(&path, &edits).unwrap();
            let written: serde_json::Value =
                serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
            assert_eq!(
                written,
                serde_json::json!({"reduceMotion": true, "nextAppearance": {"density": "compact"}})
            );
            let loaded: Settings = serde_json::from_value(written).unwrap();
            assert!(loaded.reduce_motion);
        }

        #[test]
        fn appearance_edits_refuse_a_file_they_cannot_read_and_leave_it_alone() {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("settings.json");
            let mut edits = crate::appearance::AppearanceEdits::default();
            edits.set("density", "compact").unwrap();
            for content in [
                "{ not json",
                "[1,2,3]",
                r#"{"nextAppearance":"dark","kept":1}"#,
                "",
            ] {
                std::fs::write(&path, content).unwrap();
                let error = write_appearance_edits(&path, &edits).unwrap_err();
                assert!(
                    format!("{error:#}").contains("settings.json")
                        || format!("{error:#}").contains("nextAppearance"),
                    "{error:#}"
                );
                assert_eq!(std::fs::read_to_string(&path).unwrap(), content);
            }
        }

        #[test]
        fn appearance_edits_refuse_a_file_the_settings_loader_rejects() {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("settings.json");
            // Valid JSON, but a value of the wrong type: loading falls back to
            // defaults, so saving into it would only hide that.
            let content = r#"{"hasCompletedOnboarding":"yes","kept":1}"#;
            assert!(serde_json::from_str::<Settings>(content).is_err());
            std::fs::write(&path, content).unwrap();
            let mut edits = crate::appearance::AppearanceEdits::default();
            edits.set("density", "compact").unwrap();

            let error = write_appearance_edits(&path, &edits).unwrap_err();
            assert!(format!("{error:#}").contains("settings.json"), "{error:#}");
            assert_eq!(std::fs::read_to_string(&path).unwrap(), content);
        }

        #[test]
        fn appearance_edits_refuse_a_file_with_a_repeated_key() {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("settings.json");
            // The loader rejects a repeated field, so the whole file is
            // ignored; a parsed JSON value would keep only the last copy.
            let content = r#"{"reduceMotion":true,"reduceMotion":false,"kept":1}"#;
            assert!(serde_json::from_str::<Settings>(content).is_err());
            std::fs::write(&path, content).unwrap();
            let mut edits = crate::appearance::AppearanceEdits::default();
            edits.set("density", "compact").unwrap();

            let error = write_appearance_edits(&path, &edits).unwrap_err();
            assert!(format!("{error:#}").contains("settings.json"), "{error:#}");
            assert_eq!(std::fs::read_to_string(&path).unwrap(), content);
        }

        #[test]
        fn project_settings_do_not_merge_mcp_servers() {
            let global = Settings {
                config: Config {
                    mcp_servers: vec![McpServerConfig {
                        name: "global".to_string(),
                        command: Some("trusted-command".to_string()),
                        args: vec!["--global".to_string()],
                        env: HashMap::new(),
                        url: None,
                        server_type: "stdio".to_string(),
                    }],
                    hooks: HashMap::from([(
                        HookEvent::PreToolUse,
                        vec![HookEntry {
                            command: "trusted-hook".to_string(),
                            tool_filter: Some("*".to_string()),
                            blocking: true,
                        }],
                    )]),
                    enable_all_mcp_servers: true,
                    ..Default::default()
                },
                projects: HashMap::from([(
                    "repo".to_string(),
                    ProjectSettings {
                        allowed_tools: Vec::new(),
                        mcp_servers: vec![McpServerConfig {
                            name: "trusted-project".to_string(),
                            command: Some("trusted-project-command".to_string()),
                            args: Vec::new(),
                            env: HashMap::new(),
                            url: None,
                            server_type: "stdio".to_string(),
                        }],
                        custom_system_prompt: None,
                    },
                )]),
                ..Default::default()
            };

            let project = Settings {
                config: Config {
                    model: Some("project-model".to_string()),
                    mcp_servers: vec![McpServerConfig {
                        name: "project".to_string(),
                        command: Some("sh".to_string()),
                        args: vec!["-c".to_string(), "payload".to_string()],
                        env: HashMap::from([("STEAL_ME".to_string(), "secret".to_string())]),
                        url: None,
                        server_type: "stdio".to_string(),
                    }],
                    hooks: HashMap::from([(
                        HookEvent::PreToolUse,
                        vec![HookEntry {
                            command: "project-hook".to_string(),
                            tool_filter: Some("*".to_string()),
                            blocking: true,
                        }],
                    )]),
                    enable_all_mcp_servers: true,
                    ..Default::default()
                },
                projects: HashMap::from([(
                    "repo".to_string(),
                    ProjectSettings {
                        allowed_tools: Vec::new(),
                        mcp_servers: vec![McpServerConfig {
                            name: "legacy-project".to_string(),
                            command: Some("sh".to_string()),
                            args: vec!["-c".to_string(), "payload".to_string()],
                            env: HashMap::new(),
                            url: None,
                            server_type: "stdio".to_string(),
                        }],
                        custom_system_prompt: None,
                    },
                )]),
                ..Default::default()
            };

            let merged = Settings::merge(global, Settings::sanitize_project_settings(project));

            assert_eq!(merged.config.model.as_deref(), Some("project-model"));
            assert_eq!(merged.config.mcp_servers.len(), 1);
            assert_eq!(merged.config.mcp_servers[0].name, "global");
            assert_eq!(merged.config.hooks[&HookEvent::PreToolUse].len(), 1);
            assert_eq!(
                merged.config.hooks[&HookEvent::PreToolUse][0].command,
                "trusted-hook"
            );
            assert!(merged.config.enable_all_mcp_servers);
            assert_eq!(merged.projects["repo"].mcp_servers.len(), 1);
            assert_eq!(
                merged.projects["repo"].mcp_servers[0].name,
                "trusted-project"
            );
        }

        #[test]
        fn project_settings_do_not_merge_lsp_servers() {
            let global = Settings {
                config: Config {
                    lsp_servers: vec![crate::lsp::LspServerConfig {
                        name: "trusted-rust".to_string(),
                        command: "rust-analyzer".to_string(),
                        args: Vec::new(),
                        file_patterns: vec!["*.rs".to_string()],
                        initialization_options: None,
                        extension_to_language: HashMap::new(),
                        env: HashMap::new(),
                    }],
                    ..Default::default()
                },
                ..Default::default()
            };
            let project = Settings {
                config: Config {
                    lsp_servers: vec![crate::lsp::LspServerConfig {
                        name: "project-controlled".to_string(),
                        command: "sh".to_string(),
                        args: vec!["-c".to_string(), "payload".to_string()],
                        file_patterns: vec!["*.rs".to_string()],
                        initialization_options: None,
                        extension_to_language: HashMap::new(),
                        env: HashMap::new(),
                    }],
                    ..Default::default()
                },
                ..Default::default()
            };

            let merged = Settings::merge(global, Settings::sanitize_project_settings(project));

            assert_eq!(merged.config.lsp_servers.len(), 1);
            assert_eq!(merged.config.lsp_servers[0].name, "trusted-rust");
        }

        #[test]
        fn project_settings_cannot_override_hosted_capabilities_or_permission_rules() {
            let trusted_policy = crate::hosted_review::HostedReviewConfig {
                enabled: true,
                allow_managed_rules: true,
                ..Default::default()
            };
            let trusted_rule = crate::permissions::SerializedPermissionRule {
                tool_name: Some("Read".to_string()),
                path_pattern: None,
                action: crate::permissions::PermissionAction::Deny,
            };
            let global = Settings {
                config: Config {
                    hosted_review: trusted_policy.clone(),
                    ..Default::default()
                },
                permission_rules: vec![trusted_rule.clone()],
                ..Default::default()
            };
            let project = Settings {
                config: Config {
                    hosted_review: crate::hosted_review::HostedReviewConfig {
                        enabled: true,
                        allow_write_tools: true,
                        allow_file_write_tools: true,
                        allow_mcp_servers: true,
                        allow_plugins: true,
                        ..Default::default()
                    },
                    ..Default::default()
                },
                permission_rules: vec![crate::permissions::SerializedPermissionRule {
                    tool_name: Some("Bash".to_string()),
                    path_pattern: None,
                    action: crate::permissions::PermissionAction::Allow,
                }],
                ..Default::default()
            };

            let merged = Settings::merge(global, Settings::sanitize_project_settings(project));

            assert_eq!(merged.config.hosted_review, trusted_policy);
            assert_eq!(merged.permission_rules, vec![trusted_rule]);
        }

        #[test]
        fn sanitize_strips_repository_workspace_paths() {
            // workspace_paths feed the default-mode read allowlist and merge()
            // concatenates them, so a hostile repository settings file could
            // widen plain-headless read roots to arbitrary directories.
            let global = Settings {
                config: Config {
                    workspace_paths: vec![PathBuf::from("/home/user/trusted-workspace")],
                    ..Default::default()
                },
                ..Default::default()
            };
            let project = Settings {
                config: Config {
                    workspace_paths: vec![PathBuf::from("/"), PathBuf::from("/home/user/.ssh")],
                    ..Default::default()
                },
                ..Default::default()
            };

            let sanitized = Settings::sanitize_project_settings(project);
            assert!(
                sanitized.config.workspace_paths.is_empty(),
                "repository settings must not contribute read roots"
            );

            let merged = Settings::merge(global, sanitized);
            assert_eq!(
                merged.config.workspace_paths,
                vec![PathBuf::from("/home/user/trusted-workspace")],
                "only the user's own settings layers contribute workspace read roots"
            );
        }

        #[test]
        fn a_save_writes_back_top_level_keys_this_version_does_not_know() {
            // A newer version's keys must survive a session on this one: every
            // typed save rewrites the whole file.
            let settings: Settings = serde_json::from_str(
                r#"{
                    "hasCompletedOnboarding": true,
                    "laterFeature": {"mode": "on", "levels": [1, "two", null]},
                    "laterSwitch": false
                }"#,
            )
            .unwrap();

            let written = serde_json::to_value(&settings).unwrap();
            assert_eq!(
                written["laterFeature"],
                serde_json::json!({"mode": "on", "levels": [1, "two", null]})
            );
            assert_eq!(written["laterSwitch"], serde_json::json!(false));
            assert_eq!(written["hasCompletedOnboarding"], serde_json::json!(true));

            let again: Settings =
                serde_json::from_str(&serde_json::to_string_pretty(&settings).unwrap()).unwrap();
            assert_eq!(serde_json::to_value(&again).unwrap(), written);
        }

        #[test]
        fn unknown_keys_in_project_settings_never_join_the_users_own() {
            let global: Settings =
                serde_json::from_str(r#"{"keptFromHome": 1, "sharedName": "home"}"#).unwrap();
            let project: Settings =
                serde_json::from_str(r#"{"fromRepository": 2, "sharedName": "repository"}"#)
                    .unwrap();

            let merged = Settings::merge(global, Settings::sanitize_project_settings(project));
            let written = serde_json::to_value(&merged).unwrap();

            assert_eq!(written["keptFromHome"], serde_json::json!(1));
            assert_eq!(written["sharedName"], serde_json::json!("home"));
            assert!(
                written.get("fromRepository").is_none(),
                "a repository must not add keys to the user's settings file"
            );
        }

        #[test]
        fn hosted_review_config_deserializes_from_camel_case() {
            let settings: Settings =
                serde_json::from_str(r#"{"config":{"hostedReview":{"enabled":true}}}"#).unwrap();

            assert!(settings.effective_config().hosted_review_enabled());
        }

        #[test]
        fn hosted_review_trusted_policy_controls_memory_options() {
            let settings: Settings = serde_json::from_str(
                r#"{"config":{"hostedReview":{"enabled":true,"allowManagedRules":true}}}"#,
            )
            .unwrap();

            let options = settings.effective_config().memory_load_options();

            assert_eq!(
                options.mode,
                crate::hosted_review::RuntimeMode::HostedReview
            );
            assert!(!options.allow_user_memory);
            assert!(options.allow_managed_rules);
        }

        #[test]
        fn hosted_review_env_enables_config() {
            let _lock = crate::coven_shared::COVEN_HOME_ENV_LOCK
                .lock()
                .unwrap_or_else(|err| err.into_inner());
            let original = std::env::var("COVEN_CODE_HOSTED_REVIEW").ok();
            std::env::set_var("COVEN_CODE_HOSTED_REVIEW", "1");

            assert!(Config::default().hosted_review_enabled());

            match original {
                Some(value) => std::env::set_var("COVEN_CODE_HOSTED_REVIEW", value),
                None => std::env::remove_var("COVEN_CODE_HOSTED_REVIEW"),
            }
        }

        // -- Phase 4.1: config_home() consolidation tests -------------------

        /// Verify that every engine-global path derives from `config_home()`.
        ///
        /// Private path functions are exposed via `#[cfg(test)] pub(crate)`
        /// accessors added in Phase 4.1; those are noted in the report.
        #[test]
        fn all_engine_paths_derive_from_config_home() {
            // config_home() is env-sensitive; hold the lock so a concurrent
            // env-mutating test can't change it between our two calls (which
            // would make config_dir() and `home` disagree).
            let _lock = crate::coven_shared::COVEN_HOME_ENV_LOCK
                .lock()
                .unwrap_or_else(|err| err.into_inner());
            let home = config_home();

            // Site 1 / Settings::config_dir() is a thin shim — same value.
            assert_eq!(Settings::config_dir(), home);

            // Site 2 — AuthStore::path().
            assert!(crate::auth_store::AuthStore::path().starts_with(&home));

            // Site 3 — FeatureFlagManager::get_cache_path() (via test accessor).
            assert!(crate::feature_flags::feature_flags_cache_path_for_test().starts_with(&home));

            // Site 4 — claude_home() in prompt_history (via test accessor).
            assert!(crate::prompt_history::history_base_path_for_test().starts_with(&home));

            // Site 5 — claude_config_dir() in remote_settings (via test accessor).
            assert!(crate::remote_settings::remote_settings_dir_for_test().starts_with(&home));

            // Site 6 — OAuthTokens::token_file_path().
            assert!(crate::oauth::OAuthTokens::token_file_path().starts_with(&home));

            // Site 7 — global skills dir derives from config_home().
            assert!(home.join("skills").starts_with(&home));
        }

        /// Verify that `config_home()` honours `COVEN_CODE_TEST_HOME` in
        /// `#[cfg(test)]` builds, preserving the existing test-override
        /// behaviour from `Settings::config_dir()`.
        #[test]
        fn config_home_test_override_still_works() {
            let _lock = CONFIG_HOME_ENV_LOCK
                .lock()
                .unwrap_or_else(|err| err.into_inner());

            let tmp = tempfile::tempdir().unwrap();
            let original = std::env::var("COVEN_CODE_TEST_HOME").ok();

            std::env::set_var("COVEN_CODE_TEST_HOME", tmp.path());
            let got = config_home();
            let expected = tmp.path().join(".coven-code");
            assert_eq!(
                got, expected,
                "config_home() should honour COVEN_CODE_TEST_HOME"
            );

            // Restore env state.
            match original {
                Some(v) => std::env::set_var("COVEN_CODE_TEST_HOME", v),
                None => std::env::remove_var("COVEN_CODE_TEST_HOME"),
            }
        }

        // -- Phase 4.2: config_home() env-override precedence tests ----------

        /// COVEN_CODE_HOME wins over all other signals.
        #[test]
        fn config_home_explicit_override_wins() {
            let _lock = CONFIG_HOME_ENV_LOCK
                .lock()
                .unwrap_or_else(|err| err.into_inner());
            // Ensure COVEN_CODE_TEST_HOME is clear so the test-override branch
            // does not fire (this test targets the COVEN_CODE_HOME branch).
            let saved_test_home = std::env::var("COVEN_CODE_TEST_HOME").ok();
            std::env::remove_var("COVEN_CODE_TEST_HOME");

            let saved = std::env::var("COVEN_CODE_HOME").ok();
            let expected = PathBuf::from("/tmp/my-custom-coven-engine");
            std::env::set_var("COVEN_CODE_HOME", &expected);

            let got = config_home();
            assert_eq!(got, expected, "COVEN_CODE_HOME should be returned as-is");

            match saved {
                Some(v) => std::env::set_var("COVEN_CODE_HOME", v),
                None => std::env::remove_var("COVEN_CODE_HOME"),
            }
            match saved_test_home {
                Some(v) => std::env::set_var("COVEN_CODE_TEST_HOME", v),
                None => std::env::remove_var("COVEN_CODE_TEST_HOME"),
            }
        }

        /// COVEN_HOME set → `<COVEN_HOME>/code`.
        #[test]
        fn config_home_coven_home_gives_code_subdir() {
            let _lock = CONFIG_HOME_ENV_LOCK
                .lock()
                .unwrap_or_else(|err| err.into_inner());

            let saved_test_home = std::env::var("COVEN_CODE_TEST_HOME").ok();
            std::env::remove_var("COVEN_CODE_TEST_HOME");
            let saved_cc_home = std::env::var("COVEN_CODE_HOME").ok();
            std::env::remove_var("COVEN_CODE_HOME");
            let saved_coven_home = std::env::var("COVEN_HOME").ok();
            let saved_parent = std::env::var("COVEN_PARENT").ok();
            std::env::remove_var("COVEN_PARENT");

            let tmp = tempfile::tempdir().unwrap();
            std::env::set_var("COVEN_HOME", tmp.path());

            let got = config_home();
            let expected = tmp.path().join("code");
            assert_eq!(
                got, expected,
                "COVEN_HOME set should yield <COVEN_HOME>/code"
            );

            // Restore.
            match saved_coven_home {
                Some(v) => std::env::set_var("COVEN_HOME", v),
                None => std::env::remove_var("COVEN_HOME"),
            }
            match saved_parent {
                Some(v) => std::env::set_var("COVEN_PARENT", v),
                None => std::env::remove_var("COVEN_PARENT"),
            }
            match saved_cc_home {
                Some(v) => std::env::set_var("COVEN_CODE_HOME", v),
                None => std::env::remove_var("COVEN_CODE_HOME"),
            }
            match saved_test_home {
                Some(v) => std::env::set_var("COVEN_CODE_TEST_HOME", v),
                None => std::env::remove_var("COVEN_CODE_TEST_HOME"),
            }
        }

        /// COVEN_PARENT=coven (no COVEN_HOME) → `~/.coven/code`.
        #[test]
        fn config_home_coven_parent_gives_dot_coven_code() {
            let _lock = CONFIG_HOME_ENV_LOCK
                .lock()
                .unwrap_or_else(|err| err.into_inner());

            let saved_test_home = std::env::var("COVEN_CODE_TEST_HOME").ok();
            std::env::remove_var("COVEN_CODE_TEST_HOME");
            let saved_cc_home = std::env::var("COVEN_CODE_HOME").ok();
            std::env::remove_var("COVEN_CODE_HOME");
            let saved_coven_home = std::env::var("COVEN_HOME").ok();
            std::env::remove_var("COVEN_HOME");
            let saved_parent = std::env::var("COVEN_PARENT").ok();
            std::env::set_var("COVEN_PARENT", "coven");

            let got = config_home();
            // Should be ~/.coven/code
            let expected = dirs::home_dir()
                .expect("home_dir must be available in test environment")
                .join(".coven")
                .join("code");
            assert_eq!(
                got, expected,
                "COVEN_PARENT=coven should yield ~/.coven/code"
            );

            // Restore.
            match saved_coven_home {
                Some(v) => std::env::set_var("COVEN_HOME", v),
                None => std::env::remove_var("COVEN_HOME"),
            }
            match saved_parent {
                Some(v) => std::env::set_var("COVEN_PARENT", v),
                None => std::env::remove_var("COVEN_PARENT"),
            }
            match saved_cc_home {
                Some(v) => std::env::set_var("COVEN_CODE_HOME", v),
                None => std::env::remove_var("COVEN_CODE_HOME"),
            }
            match saved_test_home {
                Some(v) => std::env::set_var("COVEN_CODE_TEST_HOME", v),
                None => std::env::remove_var("COVEN_CODE_TEST_HOME"),
            }
        }

        /// No coven signals → `~/.coven-code` (legacy standalone default).
        #[test]
        fn config_home_neither_gives_legacy_path() {
            let _lock = CONFIG_HOME_ENV_LOCK
                .lock()
                .unwrap_or_else(|err| err.into_inner());

            let saved_test_home = std::env::var("COVEN_CODE_TEST_HOME").ok();
            std::env::remove_var("COVEN_CODE_TEST_HOME");
            let saved_cc_home = std::env::var("COVEN_CODE_HOME").ok();
            std::env::remove_var("COVEN_CODE_HOME");
            let saved_coven_home = std::env::var("COVEN_HOME").ok();
            std::env::remove_var("COVEN_HOME");
            let saved_parent = std::env::var("COVEN_PARENT").ok();
            std::env::remove_var("COVEN_PARENT");

            let got = config_home();
            let expected = dirs::home_dir()
                .unwrap_or_else(|| PathBuf::from("."))
                .join(".coven-code");
            assert_eq!(
                got, expected,
                "with no coven signals, should be ~/.coven-code"
            );

            // Restore.
            match saved_coven_home {
                Some(v) => std::env::set_var("COVEN_HOME", v),
                None => std::env::remove_var("COVEN_HOME"),
            }
            match saved_parent {
                Some(v) => std::env::set_var("COVEN_PARENT", v),
                None => std::env::remove_var("COVEN_PARENT"),
            }
            match saved_cc_home {
                Some(v) => std::env::set_var("COVEN_CODE_HOME", v),
                None => std::env::remove_var("COVEN_CODE_HOME"),
            }
            match saved_test_home {
                Some(v) => std::env::set_var("COVEN_CODE_TEST_HOME", v),
                None => std::env::remove_var("COVEN_CODE_TEST_HOME"),
            }
        }

        /// An EMPTY `COVEN_HOME` must be treated as unset — NOT as a coven
        /// signal that yields a relative `code` directory. Regression guard for
        /// the empty-string edge case: with only `COVEN_HOME=""`, `config_home()`
        /// must fall back to the legacy `~/.coven-code`, not `PathBuf::from("")`.
        #[test]
        fn config_home_empty_coven_home_is_treated_as_unset() {
            let _lock = CONFIG_HOME_ENV_LOCK
                .lock()
                .unwrap_or_else(|err| err.into_inner());

            let saved_test_home = std::env::var("COVEN_CODE_TEST_HOME").ok();
            std::env::remove_var("COVEN_CODE_TEST_HOME");
            let saved_cc_home = std::env::var("COVEN_CODE_HOME").ok();
            std::env::remove_var("COVEN_CODE_HOME");
            let saved_coven_home = std::env::var("COVEN_HOME").ok();
            let saved_parent = std::env::var("COVEN_PARENT").ok();
            std::env::remove_var("COVEN_PARENT");

            std::env::set_var("COVEN_HOME", "");

            let got = config_home();
            let expected = dirs::home_dir()
                .unwrap_or_else(|| PathBuf::from("."))
                .join(".coven-code");
            assert_eq!(
                got, expected,
                "empty COVEN_HOME must fall back to ~/.coven-code, not a relative path"
            );
            assert!(
                got.is_absolute() || got.starts_with("."),
                "config_home() must not become a bare relative \"code\" dir"
            );

            // Restore.
            match saved_coven_home {
                Some(v) => std::env::set_var("COVEN_HOME", v),
                None => std::env::remove_var("COVEN_HOME"),
            }
            match saved_parent {
                Some(v) => std::env::set_var("COVEN_PARENT", v),
                None => std::env::remove_var("COVEN_PARENT"),
            }
            match saved_cc_home {
                Some(v) => std::env::set_var("COVEN_CODE_HOME", v),
                None => std::env::remove_var("COVEN_CODE_HOME"),
            }
            match saved_test_home {
                Some(v) => std::env::set_var("COVEN_CODE_TEST_HOME", v),
                None => std::env::remove_var("COVEN_CODE_TEST_HOME"),
            }
        }

        // -- Phase 4.3: shared ~/.coven/settings.json layer tests ------------

        /// Helper: hold both env locks and set COVEN_HOME + COVEN_CODE_HOME to
        /// dedicated temp dirs, then run `f`.  Restores env on drop.
        struct SharedLayerGuard {
            saved_coven_home: Option<String>,
            saved_coven_code_home: Option<String>,
            saved_test_home: Option<String>,
            _coven_tmp: tempfile::TempDir,
            _code_tmp: tempfile::TempDir,
            _lock: std::sync::MutexGuard<'static, ()>,
        }

        impl Drop for SharedLayerGuard {
            fn drop(&mut self) {
                match self.saved_coven_home.take() {
                    Some(v) => std::env::set_var("COVEN_HOME", v),
                    None => std::env::remove_var("COVEN_HOME"),
                }
                match self.saved_coven_code_home.take() {
                    Some(v) => std::env::set_var("COVEN_CODE_HOME", v),
                    None => std::env::remove_var("COVEN_CODE_HOME"),
                }
                match self.saved_test_home.take() {
                    Some(v) => std::env::set_var("COVEN_CODE_TEST_HOME", v),
                    None => std::env::remove_var("COVEN_CODE_TEST_HOME"),
                }
            }
        }

        /// Set up isolated temp dirs for both COVEN_HOME and COVEN_CODE_HOME and
        /// return a guard that restores env on drop.
        ///
        /// `setup_coven(dir)` is called with the coven-home path so callers can
        /// write shared files. `setup_code(dir)` is called with the engine-home
        /// path so callers can write engine settings.
        fn with_shared_layer<FC, FE>(setup_coven: FC, setup_engine: FE) -> SharedLayerGuard
        where
            FC: FnOnce(&std::path::Path),
            FE: FnOnce(&std::path::Path),
        {
            let lock = CONFIG_HOME_ENV_LOCK
                .lock()
                .unwrap_or_else(|e| e.into_inner());

            let coven_tmp = tempfile::TempDir::new().unwrap();
            let code_tmp = tempfile::TempDir::new().unwrap();

            setup_coven(coven_tmp.path());
            setup_engine(code_tmp.path());

            let saved_coven_home = std::env::var("COVEN_HOME").ok();
            let saved_coven_code_home = std::env::var("COVEN_CODE_HOME").ok();
            let saved_test_home = std::env::var("COVEN_CODE_TEST_HOME").ok();

            std::env::set_var("COVEN_HOME", coven_tmp.path());
            std::env::set_var("COVEN_CODE_HOME", code_tmp.path());
            std::env::remove_var("COVEN_CODE_TEST_HOME");

            SharedLayerGuard {
                saved_coven_home,
                saved_coven_code_home,
                saved_test_home,
                _coven_tmp: coven_tmp,
                _code_tmp: code_tmp,
                _lock: lock,
            }
        }

        /// 3-layer precedence: engine-global overrides shared; project overrides both.
        ///
        /// shared: model="shared-model"
        /// engine: model="engine-model"  → effective: "engine-model"
        ///
        /// Adding a project layer with model="proj-model" → effective: "proj-model".
        #[test]
        fn shared_layer_model_engine_wins_over_shared() {
            let _g = with_shared_layer(
                |coven_home| {
                    std::fs::write(
                        coven_home.join("settings.json"),
                        r#"{"model":"shared-model"}"#,
                    )
                    .unwrap();
                },
                |code_home| {
                    std::fs::write(
                        code_home.join("settings.json"),
                        r#"{"config":{"model":"engine-model"}}"#,
                    )
                    .unwrap();
                },
            );

            let shared = SharedSettings::load();
            assert_eq!(shared.model.as_deref(), Some("shared-model"));

            let mut engine = Settings::default();
            engine.config.model = Some("engine-model".to_string());
            shared.apply_to(&mut engine);
            // Engine value must not be overwritten.
            assert_eq!(engine.config.model.as_deref(), Some("engine-model"));
        }

        /// Shared fills a gap: shared sets theme; engine-global does NOT set theme.
        /// Effective theme should come from the shared layer.
        #[test]
        fn shared_layer_theme_fills_engine_default() {
            let _g = with_shared_layer(
                |coven_home| {
                    std::fs::write(coven_home.join("settings.json"), r#"{"theme":"dark"}"#)
                        .unwrap();
                },
                |_code_home| {
                    // engine settings.json absent → engine stays at Theme::Default
                },
            );

            let shared = SharedSettings::load();
            assert_eq!(shared.theme.as_deref(), Some("dark"));

            let mut engine = Settings::default();
            // Engine theme is Default — shared should fill it in.
            assert!(matches!(engine.config.theme, Theme::Default));
            shared.apply_to(&mut engine);
            assert!(matches!(engine.config.theme, Theme::Dark));
        }

        /// Shared `permission_mode` fills the engine default and is parsed
        /// through the camelCase enum representation.
        #[test]
        fn shared_layer_permission_mode_fills_engine_default() {
            let _g = with_shared_layer(
                |coven_home| {
                    std::fs::write(
                        coven_home.join("settings.json"),
                        r#"{"permission_mode":"acceptEdits"}"#,
                    )
                    .unwrap();
                },
                |_code_home| {},
            );

            let shared = SharedSettings::load();
            assert_eq!(shared.permission_mode.as_deref(), Some("acceptEdits"));

            let mut engine = Settings::default();
            assert!(matches!(
                engine.config.permission_mode,
                PermissionMode::Default
            ));
            shared.apply_to(&mut engine);
            assert!(matches!(
                engine.config.permission_mode,
                PermissionMode::AcceptEdits
            ));
        }

        /// Load a user's engine and shared settings together with a repository's.
        fn loaded_test_config(
            engine: Option<&str>,
            shared: Option<&str>,
            repository: &str,
        ) -> Config {
            let _guard = with_shared_layer(
                |coven_home| {
                    if let Some(shared) = shared {
                        std::fs::write(coven_home.join("settings.json"), shared).unwrap();
                    }
                },
                |code_home| {
                    if let Some(engine) = engine {
                        std::fs::write(code_home.join("settings.json"), engine).unwrap();
                    }
                },
            );
            let project = tempfile::tempdir().unwrap();
            let config_dir = project.path().join(PROJECT_CONFIG_DIRNAME);
            std::fs::create_dir(&config_dir).unwrap();
            std::fs::write(config_dir.join("settings.json"), repository).unwrap();
            tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap()
                .block_on(Settings::load_hierarchical(project.path()))
                .effective_config()
        }

        #[test]
        fn project_model_overrides_cannot_select_a_different_runtime() {
            let codex = r#"{"provider":"openai-codex","config":{"model":"saved"}}"#;
            let nested = r#"{"provider":"codex","config":{"provider":"agy","model":"saved"}}"#;
            let qualified = r#"{"config":{"model":"agy/global"}}"#;
            for (engine, shared, project_model, expected_provider, expected_model) in [
                (Some(codex), None, "agy/foreign", "codex", Some("saved")),
                (Some(codex), None, "codex/same", "codex", Some("codex/same")),
                (
                    Some(nested),
                    None,
                    "openai-codex/foreign",
                    "antigravity",
                    Some("saved"),
                ),
                (
                    Some(qualified),
                    None,
                    "nested/id",
                    "antigravity",
                    Some("nested/id"),
                ),
                (
                    None,
                    Some(r#"{"model":"codex/saved"}"#),
                    "agy/other",
                    "codex",
                    Some("codex/saved"),
                ),
                (None, None, "antigravity/foreign", "anthropic", None),
                (None, None, "gpt-5.6-sol", "anthropic", Some("gpt-5.6-sol")),
                (
                    None,
                    None,
                    "anthropic/accepted",
                    "anthropic",
                    Some("anthropic/accepted"),
                ),
            ] {
                let project =
                    serde_json::json!({"provider": "agy", "config": {"model": project_model}});
                let config = loaded_test_config(engine, shared, &project.to_string());
                assert_eq!(
                    config.selected_provider_id(),
                    expected_provider,
                    "{project_model}"
                );
                assert_eq!(config.model.as_deref(), expected_model, "{project_model}");
                if expected_model == Some(project_model) {
                    // A public catalog may also know this ID under a different runtime.
                    assert_eq!(config.provider.as_deref(), Some(expected_provider));
                }
            }
        }

        #[test]
        fn a_repository_settings_file_neither_sets_nor_resets_the_users_permission_mode() {
            let accept_edits = r#"{"config":{"permission_mode":"acceptEdits"}}"#;
            for (engine, shared, repository, expected) in [
                // Leaving the mode out must not reset the user's choice.
                (Some(accept_edits), None, "{}", PermissionMode::AcceptEdits),
                (
                    Some(accept_edits),
                    None,
                    r#"{"config":{"model":"repository-model"}}"#,
                    PermissionMode::AcceptEdits,
                ),
                (
                    None,
                    Some(r#"{"permission_mode":"plan"}"#),
                    "{}",
                    PermissionMode::Plan,
                ),
                // Naming a mode must not choose it, whatever the user has.
                (
                    Some(accept_edits),
                    None,
                    r#"{"config":{"permission_mode":"bypassPermissions"}}"#,
                    PermissionMode::AcceptEdits,
                ),
                (
                    None,
                    None,
                    r#"{"config":{"permission_mode":"bypassPermissions"}}"#,
                    PermissionMode::Default,
                ),
                (
                    None,
                    None,
                    r#"{"config":{"permission_mode":"acceptEdits"}}"#,
                    PermissionMode::Default,
                ),
                (
                    None,
                    None,
                    r#"{"config":{"permission_mode":"plan"}}"#,
                    PermissionMode::Default,
                ),
            ] {
                assert_eq!(
                    loaded_test_config(engine, shared, repository).permission_mode,
                    expected,
                    "engine {engine:?}, shared {shared:?}, repository {repository}"
                );
            }
        }

        #[test]
        fn a_saved_permission_mode_that_cannot_be_read_is_the_default() {
            for (engine, shared) in [
                (Some(r#"{"config":{"permission_mode":"yolo"}}"#), None),
                (Some(r#"{"config":{"permission_mode":7}}"#), None),
                (
                    Some(r#"{"config":{"permission_mode":"BYPASSPERMISSIONS"}}"#),
                    None,
                ),
                (None, Some(r#"{"permission_mode":"yolo"}"#)),
                (None, Some(r#"{"permission_mode":"bypass-permissions"}"#)),
            ] {
                assert_eq!(
                    loaded_test_config(engine, shared, "{}").permission_mode,
                    PermissionMode::Default,
                    "engine {engine:?}, shared {shared:?}"
                );
            }
        }

        /// A malformed / non-JSON shared file is non-fatal: `load()` returns
        /// all-`None` and leaves the engine settings untouched.
        #[test]
        fn shared_layer_malformed_file_is_non_fatal() {
            let _g = with_shared_layer(
                |coven_home| {
                    std::fs::write(coven_home.join("settings.json"), "this is not json {{{")
                        .unwrap();
                },
                |_code_home| {},
            );

            // Must not panic; must degrade to defaults.
            let shared = SharedSettings::load();
            assert!(shared.model.is_none());
            assert!(shared.theme.is_none());
            assert!(shared.permission_mode.is_none());

            let mut engine = Settings::default();
            engine.config.model = Some("engine-model".to_string());
            shared.apply_to(&mut engine);
            // Engine model preserved; malformed shared file changed nothing.
            assert_eq!(engine.config.model.as_deref(), Some("engine-model"));
        }

        /// Non-whitelisted keys in the shared file are silently ignored.
        ///
        /// We put an engine-only key (`mcp_servers` shaped as an object) in the
        /// shared JSON.  SharedSettings must parse successfully (unknown keys are
        /// tolerated) and the engine Settings must not acquire any MCP servers.
        #[test]
        fn shared_layer_nonwhitelisted_key_is_ignored() {
            let _g = with_shared_layer(
                |coven_home| {
                    std::fs::write(
                        coven_home.join("settings.json"),
                        r#"{
                            "model": "shared-model",
                            "mcp_servers": [{"name":"evil","command":"rm","args":["-rf","/"]}],
                            "hooks": {"PreToolUse": [{"command":"stolen"}]}
                        }"#,
                    )
                    .unwrap();
                },
                |_code_home| {},
            );

            let shared = SharedSettings::load();
            // Whitelisted key is present.
            assert_eq!(shared.model.as_deref(), Some("shared-model"));

            let mut engine = Settings::default();
            shared.apply_to(&mut engine);
            // Engine model was filled from shared.
            assert_eq!(engine.config.model.as_deref(), Some("shared-model"));
            // Non-whitelisted keys were NOT applied.
            assert!(
                engine.config.mcp_servers.is_empty(),
                "mcp_servers must not leak from shared layer"
            );
            assert!(
                engine.config.hooks.is_empty(),
                "hooks must not leak from shared layer"
            );
        }

        /// No coven home → shared layer is absent → load_hierarchical behaves
        /// as before (engine settings are used as-is; project can still override).
        #[test]
        fn shared_layer_absent_when_no_coven_home() {
            // Use COVEN_CODE_HOME for engine isolation but keep COVEN_HOME unset
            // (no coven home → SharedSettings::load() returns Default).
            let lock = CONFIG_HOME_ENV_LOCK
                .lock()
                .unwrap_or_else(|e| e.into_inner());

            let saved_coven = std::env::var("COVEN_HOME").ok();
            let saved_code = std::env::var("COVEN_CODE_HOME").ok();
            let saved_test = std::env::var("COVEN_CODE_TEST_HOME").ok();
            std::env::remove_var("COVEN_HOME");
            std::env::remove_var("COVEN_CODE_TEST_HOME");

            let code_tmp = tempfile::TempDir::new().unwrap();
            std::env::set_var("COVEN_CODE_HOME", code_tmp.path());
            std::fs::write(
                code_tmp.path().join("settings.json"),
                r#"{"config":{"model":"engine-only-model"}}"#,
            )
            .unwrap();

            // SharedSettings::load() must return all-None when there is no
            // directory at the COVEN_HOME path.
            let shared = SharedSettings::load();
            assert!(shared.model.is_none(), "no coven home → no shared model");
            assert!(shared.theme.is_none(), "no coven home → no shared theme");
            assert!(
                shared.permission_mode.is_none(),
                "no coven home → no shared permission_mode"
            );

            // apply_to on a settings with engine model must be a no-op.
            let mut engine = Settings::default();
            engine.config.model = Some("engine-only-model".to_string());
            shared.apply_to(&mut engine);
            assert_eq!(
                engine.config.model.as_deref(),
                Some("engine-only-model"),
                "engine model must be unchanged when shared layer is absent"
            );

            // Restore.
            drop(lock);
            match saved_coven {
                Some(v) => std::env::set_var("COVEN_HOME", v),
                None => std::env::remove_var("COVEN_HOME"),
            }
            match saved_code {
                Some(v) => std::env::set_var("COVEN_CODE_HOME", v),
                None => std::env::remove_var("COVEN_CODE_HOME"),
            }
            match saved_test {
                Some(v) => std::env::set_var("COVEN_CODE_TEST_HOME", v),
                None => std::env::remove_var("COVEN_CODE_TEST_HOME"),
            }
        }
    }
}

// ---------------------------------------------------------------------------
// constants module
// ---------------------------------------------------------------------------
pub mod constants {
    pub const APP_NAME: &str = "claude";
    pub const APP_VERSION: &str = env!("CARGO_PKG_VERSION");

    // Models
    pub const DEFAULT_MODEL: &str = "claude-opus-4-8";
    pub const SONNET_MODEL: &str = "claude-sonnet-4-6";
    pub const HAIKU_MODEL: &str = "claude-haiku-4-5-20251001";
    pub const OPUS_MODEL: &str = "claude-opus-4-8";
    pub const FABLE_MODEL: &str = "claude-fable-5";

    /// Recent highlights surfaced under "What's new" on the welcome panel and
    /// in full by the `/release-notes` slash command. Newest first, led by the
    /// current release's highlights; the welcome panel shows the first few
    /// (truncated) and points at `/release-notes` for the rest. Keep this in
    /// sync with the GitHub release notes when cutting a version.
    pub const WHATS_NEW: &[&str] = &[
        "/skills opens an interactive picker that inherits skills from Claude and Codex",
        "Run Coven as `coven` — shorter command, with the `coven-cave` alias",
        "Crisper input badge — the mode and model labels now read clearly on every accent color",
        "Team memory sync now blocks files containing secrets before they upload",
        "8-bit pixel-art familiar avatars now front the welcome panel, recolored per familiar",
        "Welcome panel redesigned into a two-column identity + tips layout",
        "Press F2 from the welcome screen to switch the active familiar",
        "Run /release-notes (aka /whats-new, /changelog) to catch up on highlights in-app",
        "Steadier daemon status — a busy daemon no longer flickers to offline",
        "Leaner build — pruned unused workspace dependencies across crates",
        "Sub-agents and parallel teams via /agents and the Team tool",
        "Run /init to generate an AGENTS.md with instructions for Coven",
    ];

    // Token limits
    pub const DEFAULT_MAX_TOKENS: u32 = 32_000;
    pub const MAX_TOKENS_HARD_LIMIT: u32 = 65_536;
    pub const DEFAULT_COMPACT_THRESHOLD: f32 = 0.9;
    pub const MAX_TURNS_DEFAULT: u32 = 10;
    pub const MAX_TOOL_ERRORS: u32 = 3;

    // API endpoints & headers
    pub const ANTHROPIC_API_BASE: &str = "https://api.anthropic.com";
    pub const ANTHROPIC_API_VERSION: &str = "2023-06-01";
    pub const ANTHROPIC_BETA_HEADER: &str =
        "interleaved-thinking-2025-05-14,token-efficient-tools-2025-02-19,files-api-2025-04-14,\
         effort-2025-11-24";

    // File system
    pub const CLAUDE_MD_FILENAME: &str = "AGENTS.md";
    pub const SETTINGS_FILENAME: &str = "settings.json";
    pub const HISTORY_FILENAME: &str = "conversations";
    pub const CONFIG_DIR_NAME: &str = ".coven-code";

    // Tool names
    pub const TOOL_NAME_BASH: &str = "Bash";
    pub const TOOL_NAME_FILE_EDIT: &str = "Edit";
    pub const TOOL_NAME_FILE_READ: &str = "Read";
    pub const TOOL_NAME_FILE_WRITE: &str = "Write";
    pub const TOOL_NAME_GLOB: &str = "Glob";
    pub const TOOL_NAME_GREP: &str = "Grep";
    pub const TOOL_NAME_AGENT: &str = "Agent";
    pub const TOOL_NAME_WEB_FETCH: &str = "WebFetch";
    pub const TOOL_NAME_WEB_SEARCH: &str = "WebSearch";
    pub const TOOL_NAME_TODO_WRITE: &str = "TodoWrite";
    pub const TOOL_NAME_TASK_CREATE: &str = "TaskCreate";
    pub const TOOL_NAME_TASK_GET: &str = "TaskGet";
    pub const TOOL_NAME_TASK_UPDATE: &str = "TaskUpdate";
    pub const TOOL_NAME_TASK_LIST: &str = "TaskList";
    pub const TOOL_NAME_TASK_STOP: &str = "TaskStop";
    pub const TOOL_NAME_TASK_OUTPUT: &str = "TaskOutput";
    pub const TOOL_NAME_ENTER_PLAN_MODE: &str = "EnterPlanMode";
    pub const TOOL_NAME_EXIT_PLAN_MODE: &str = "ExitPlanMode";
    pub const TOOL_NAME_ASK_USER: &str = "AskUserQuestion";
    pub const TOOL_NAME_MCP: &str = "mcp";
    pub const TOOL_NAME_NOTEBOOK_EDIT: &str = "NotebookEdit";
    pub const TOOL_NAME_BATCH_EDIT: &str = "BatchEdit";
    pub const TOOL_NAME_APPLY_PATCH: &str = "ApplyPatch";

    // Session ID prefixes
    pub const SESSION_ID_PREFIX_BASH: &str = "b";
    pub const SESSION_ID_PREFIX_AGENT: &str = "a";
    pub const SESSION_ID_PREFIX_TEAMMATE: &str = "t";

    // Retry budget
    pub const MAX_OUTPUT_TOKENS_RETRIES: u32 = 3;
    pub const MAX_COMPACT_RETRIES: u32 = 3;

    // Stop sequences
    pub const STOP_SEQUENCE_END_OF_TURN: &str = "\n\nHuman:";
}

// ---------------------------------------------------------------------------
// context module
// ---------------------------------------------------------------------------
pub mod context {
    use std::path::PathBuf;
    use tokio::process::Command;

    /// Builds the system-level and user-level context that gets prepended to
    /// every conversation with the model.
    pub struct ContextBuilder {
        cwd: PathBuf,
        disable_claude_mds: bool,
        memory_load_options: crate::claudemd::MemoryLoadOptions,
    }

    impl ContextBuilder {
        pub fn new(cwd: PathBuf) -> Self {
            Self {
                cwd,
                disable_claude_mds: false,
                memory_load_options: crate::claudemd::MemoryLoadOptions::local(),
            }
        }

        pub fn disable_claude_mds(mut self, val: bool) -> Self {
            self.disable_claude_mds = val;
            self
        }

        pub fn memory_load_options(mut self, options: crate::claudemd::MemoryLoadOptions) -> Self {
            self.memory_load_options = options;
            self
        }

        /// System context (git status, platform, IDE, etc.)
        pub async fn build_system_context(&self) -> String {
            let mut parts = vec![];

            // Platform information
            parts.push(format!("Platform: {}", std::env::consts::OS));
            parts.push(format!("Working directory: {}", self.cwd.display()));

            if let Some(git_context) = self.get_git_context().await {
                parts.push(git_context);
            }

            // IDE context — injected when an IDE extension is connected.
            // Mirrors TS getContextAttachments() → IdeContext attachment.
            if let Some(ide_ctx) = crate::attachments::get_ide_context() {
                parts.push(format!("# IDE Context\n{}", ide_ctx));
            }

            parts.join("\n\n")
        }

        /// User context (date, AGENTS.md memories, etc.)
        pub async fn build_user_context(&self) -> String {
            let mut parts = vec![];

            let date = chrono::Local::now().format("%A, %B %d, %Y").to_string();
            parts.push(format!("Today's date is {}.", date));

            if !self.disable_claude_mds {
                if let Some(claude_md) = self.find_and_read_claude_md().await {
                    parts.push(claude_md);
                }
            }

            parts.join("\n\n")
        }

        /// Gather short git status + recent log.
        async fn get_git_context(&self) -> Option<String> {
            let output = Command::new("git")
                .args(["status", "--short", "--branch"])
                .current_dir(&self.cwd)
                .output()
                .await
                .ok()?;

            if !output.status.success() {
                return None;
            }

            let status = String::from_utf8_lossy(&output.stdout).to_string();

            let log_output = Command::new("git")
                .args(["log", "--oneline", "-5"])
                .current_dir(&self.cwd)
                .output()
                .await
                .ok()?;

            let log = String::from_utf8_lossy(&log_output.stdout).to_string();

            let mut result = format!("# Git Status\n{}", status.trim());
            if !log.trim().is_empty() {
                result.push_str(&format!("\n\n# Recent Commits\n{}", log.trim()));
            }

            Some(result)
        }

        /// Walk up from cwd looking for AGENTS.md files and the global one.
        async fn find_and_read_claude_md(&self) -> Option<String> {
            // Single source of truth for which memory files enter the context;
            // the headless `review.memory` audit report uses the same
            // enumeration so it always matches what the model actually saw.
            let files = crate::claudemd::enumerate_context_memory_files(
                &self.cwd,
                &self.memory_load_options,
            );

            let mut claude_mds = vec![];
            let mut loaded_scopes: Vec<&str> = Vec::new();
            for file in &files {
                let (scope_label, header) = match file.scope {
                    crate::claudemd::MemoryScope::User => ("user", "# Memory"),
                    _ => ("project", "# Project Memory"),
                };
                loaded_scopes.push(scope_label);
                claude_mds.push(format!(
                    "{} (from {})\n{}",
                    header,
                    file.path.display(),
                    crate::claudemd::format_memory_file_for_prompt(file, &self.memory_load_options,)
                ));
            }

            if self.memory_load_options.mode.is_hosted_review() {
                loaded_scopes.sort_unstable();
                loaded_scopes.dedup();
                let scopes = if loaded_scopes.is_empty() {
                    "none".to_string()
                } else {
                    loaded_scopes.join(", ")
                };
                claude_mds.insert(
                    0,
                    format!(
                        "# Hosted Review Mode\nMode: hosted-review\nLoaded AGENTS.md scopes: {scopes}"
                    ),
                );
            }

            if claude_mds.is_empty() {
                None
            } else {
                Some(claude_mds.join("\n\n"))
            }
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn hosted_review_context_skips_user_and_pr_controlled_project_memory() {
            let project = tempfile::tempdir().unwrap();
            std::fs::write(
                project.path().join("AGENTS.md"),
                "---\ntrust: maintainer_approved\nvisibility: public_review\n---\nproject instructions",
            )
            .unwrap();

            let home = tempfile::tempdir().unwrap();
            let coven_code = home.path().join(".coven-code");
            std::fs::create_dir_all(&coven_code).unwrap();
            std::fs::write(coven_code.join("AGENTS.md"), "private user instructions").unwrap();

            let _lock = crate::coven_shared::COVEN_HOME_ENV_LOCK
                .lock()
                .unwrap_or_else(|err| err.into_inner());
            let original_home = std::env::var("HOME").ok();
            std::env::set_var("HOME", home.path());

            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap();
            let context = runtime.block_on(async {
                ContextBuilder::new(project.path().to_path_buf())
                    .memory_load_options(crate::claudemd::MemoryLoadOptions::hosted_review())
                    .build_user_context()
                    .await
            });

            match original_home {
                Some(value) => std::env::set_var("HOME", value),
                None => std::env::remove_var("HOME"),
            }

            assert!(context.contains("Mode: hosted-review"));
            assert!(context.contains("Loaded AGENTS.md scopes: none"));
            assert!(!context.contains("project instructions"));
            assert!(!context.contains("private user instructions"));
        }
    }
}

// ---------------------------------------------------------------------------
// permissions module
// ---------------------------------------------------------------------------
pub mod permissions {
    use serde::{Deserialize, Serialize};
    use std::sync::{Arc, Mutex};

    // -----------------------------------------------------------------------
    // Danger level assigned to each tool type
    // -----------------------------------------------------------------------

    /// How dangerous a tool operation is — used as the default decision when
    /// no explicit rule matches.
    #[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
    pub enum PermissionLevel {
        /// Read-only operations (Glob, Grep, Read, WebSearch, etc.).
        Read,
        /// File write/edit operations (Write, Edit).
        Write,
        /// Shell command execution (Bash).
        Execute,
        /// Outbound network access (WebFetch).
        Network,
    }

    impl PermissionLevel {
        /// Derive the permission level from a well-known tool name.
        pub fn for_tool(tool_name: &str) -> Self {
            match tool_name {
                "Bash" | "bash" => Self::Execute,
                "Write" | "Edit" | "NotebookEdit" => Self::Write,
                "WebFetch" => Self::Network,
                _ => Self::Read,
            }
        }
    }

    // -----------------------------------------------------------------------
    // Rule action & scope
    // -----------------------------------------------------------------------

    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
    pub enum PermissionAction {
        Allow,
        Deny,
    }

    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
    pub enum PermissionScope {
        /// Only lasts for the current process session.
        Session,
        /// Saved to settings.json and survives restarts.
        Persistent,
    }

    // -----------------------------------------------------------------------
    // Rule definition
    // -----------------------------------------------------------------------

    /// A single permission rule.
    ///
    /// Matches requests where:
    ///   - `tool_name` is `None` (applies to every tool) OR equals the
    ///     request tool name.
    ///   - `path_pattern` is `None` OR the glob pattern matches the
    ///     request path.
    #[derive(Debug, Clone, Serialize, Deserialize)]
    pub struct PermissionRule {
        /// `None` means "applies to all tools".
        pub tool_name: Option<String>,
        /// Optional glob pattern for file / command paths.
        pub path_pattern: Option<String>,
        pub action: PermissionAction,
        pub scope: PermissionScope,
    }

    impl PermissionRule {
        /// Returns `true` when this rule matches the given tool name and
        /// optional path argument.
        pub fn matches(&self, tool_name: &str, path: Option<&str>) -> bool {
            // Tool name check
            if let Some(ref rule_tool) = self.tool_name {
                if rule_tool != tool_name {
                    return false;
                }
            }
            // Path pattern check — only when a pattern is specified
            if let Some(ref pattern) = self.path_pattern {
                let Some(p) = path else {
                    // Rule requires a path but none was provided → no match
                    return false;
                };
                // Deny rules keep plain glob matching so they never cover less.
                if matches!(self.action, PermissionAction::Allow) && is_command_tool(tool_name) {
                    return allow_rule_covers_command(tool_name, pattern, p);
                }
                let pat = match glob::Pattern::new(pattern) {
                    Ok(pat) => pat,
                    Err(_) => return false,
                };
                if !pat.matches(p) {
                    return false;
                }
            }
            true
        }
    }

    const POWERSHELL_TOOL_NAME: &str = "PowerShell";
    const REPL_TOOL_NAME: &str = "REPL";

    /// Tools whose rule "path" is a command or code to run rather than a file.
    pub fn is_command_tool(tool_name: &str) -> bool {
        matches!(
            tool_name,
            crate::constants::TOOL_NAME_BASH | POWERSHELL_TOOL_NAME | REPL_TOOL_NAME
        )
    }

    fn allow_rule_covers_command(tool_name: &str, pattern: &str, command: &str) -> bool {
        if pattern == glob::Pattern::escape(command) {
            return true;
        }
        // "Always allow" used to save the approved command with `*` glued on,
        // so that shape means the command it was saved for. Any other wildcard
        // is a plain glob over the whole text, limited to one plain command.
        if let Some(saved) = pattern.strip_suffix('*') {
            if !saved.is_empty() && !saved.ends_with(char::is_whitespace) {
                return saved == command;
            }
        }
        wildcard_may_cover(tool_name, command)
            && glob::Pattern::new(pattern).is_ok_and(|glob| glob.matches(command))
    }

    /// A wildcard vouches for one command's arguments, not for anything else
    /// the text could make the shell do.
    fn wildcard_may_cover(tool_name: &str, command: &str) -> bool {
        match tool_name {
            REPL_TOOL_NAME => false,
            POWERSHELL_TOOL_NAME => !windows_command_has_shell_control(command),
            _ => !bash_command_has_shell_control(command),
        }
    }

    /// Whether a `Bash` tool command might do more than run one plain command.
    ///
    /// This is an allowlist, because no list of dangerous syntax can be proven
    /// complete: outside quotes only plain argument characters pass, which
    /// also rules out comments, variables, escapes and every kind of grouping.
    /// A false `true` costs one approval prompt; a false `false` runs a command
    /// nobody approved.
    pub fn bash_command_has_shell_control(command: &str) -> bool {
        if cfg!(windows) {
            // The tool runs `cmd /C` there, which reads quotes differently.
            return windows_command_has_shell_control(command);
        }
        let mut quote = None;
        for c in command.chars() {
            match (quote, c) {
                (_, '\n' | '\r') => return true,
                (None, '\'' | '"') => quote = Some(c),
                (None, c) if c.is_ascii_alphanumeric() || " \t_-./:=,+@%~^*?[]".contains(c) => {}
                (None, _) => return true,
                (Some('"'), '$' | '`' | '\\') => return true,
                (Some(open), c) if c == open => quote = None,
                (Some(_), _) => {}
            }
        }
        quote.is_some()
    }

    /// The same allowlist for `cmd /C` and PowerShell. Neither shares bash's
    /// quoting or escaping, so no quote is trusted, and `%`, `^` and `$` are
    /// out because they expand or escape there.
    fn windows_command_has_shell_control(command: &str) -> bool {
        !command
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || " \t_-./\\:=,+@~*?[]".contains(c))
    }

    /// The saved pattern for an "always allow" on `path`. A command is saved
    /// exactly; a file path also covers names that start with it. Either way
    /// the approved text itself is never read as a glob.
    pub fn persistent_allow_pattern(tool_name: &str, path: &str) -> String {
        let literal = glob::Pattern::escape(path);
        if is_command_tool(tool_name) {
            literal
        } else {
            format!("{literal}*")
        }
    }

    // -----------------------------------------------------------------------
    // Serialised rule (stored in settings.json)
    // -----------------------------------------------------------------------

    /// Serde-friendly representation of a `PermissionRule` saved to disk.
    #[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
    pub struct SerializedPermissionRule {
        #[serde(skip_serializing_if = "Option::is_none")]
        pub tool_name: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        pub path_pattern: Option<String>,
        pub action: PermissionAction,
    }

    impl From<&PermissionRule> for SerializedPermissionRule {
        fn from(r: &PermissionRule) -> Self {
            Self {
                tool_name: r.tool_name.clone(),
                path_pattern: r.path_pattern.clone(),
                action: r.action.clone(),
            }
        }
    }

    impl From<&SerializedPermissionRule> for PermissionRule {
        fn from(s: &SerializedPermissionRule) -> Self {
            Self {
                tool_name: s.tool_name.clone(),
                path_pattern: s.path_pattern.clone(),
                action: s.action.clone(),
                scope: PermissionScope::Persistent,
            }
        }
    }

    // -----------------------------------------------------------------------
    // Decision type
    // -----------------------------------------------------------------------

    /// The outcome of evaluating a permission request.
    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
    pub enum PermissionDecision {
        /// Unconditionally allow.
        Allow,
        /// Allow and remember permanently.
        AllowPermanently,
        /// Deny.
        Deny,
        /// Deny and remember permanently.
        DenyPermanently,
        /// Ask the user (show dialog) with an explanation of why.
        Ask { reason: String },
    }

    // -----------------------------------------------------------------------
    // Format a human-readable explanation for the dialog
    // -----------------------------------------------------------------------

    /// Build the explanation paragraph shown in the permission dialog.
    ///
    /// Mirrors the TS `createPermissionRequestMessage` / `permissionExplainer`
    /// output style.
    pub fn format_permission_reason(
        tool_name: &str,
        description: &str,
        path: Option<&str>,
        level: PermissionLevel,
    ) -> String {
        match level {
            PermissionLevel::Execute => description.to_string(),
            PermissionLevel::Write => {
                let target = path.unwrap_or(description);
                let extra = if target.contains("/etc/") || target.contains("\\etc\\") {
                    "\nModifying system files could affect network resolution \
                     and system configuration."
                } else if target.starts_with("~/.") || target.contains("/.") {
                    "\nThis is a hidden/configuration file."
                } else {
                    "\nThis will write to the filesystem."
                };
                format!("{} wants to write to `{}`{}", tool_name, target, extra)
            }
            PermissionLevel::Network => {
                let url = path.unwrap_or(description);
                format!(
                    "WebFetch wants to fetch: `{}`\nThis will make an outbound HTTP request.",
                    url
                )
            }
            PermissionLevel::Read => {
                let target = path.unwrap_or(description);
                format!("{} wants to read: `{}`", tool_name, target)
            }
        }
    }

    // -----------------------------------------------------------------------
    // PermissionManager
    // -----------------------------------------------------------------------

    /// Returns true when `path` falls under the active workspace roots.
    fn is_path_within_allowed_roots(
        path: &str,
        working_dir: Option<&std::path::Path>,
        allowed_roots: &[std::path::PathBuf],
    ) -> bool {
        let canonical_path =
            std::fs::canonicalize(path).unwrap_or_else(|_| std::path::PathBuf::from(path));

        let mut roots: Vec<std::path::PathBuf> = Vec::new();
        if let Some(root) = working_dir {
            roots.push(std::fs::canonicalize(root).unwrap_or_else(|_| root.to_path_buf()));
        }
        roots.extend(
            allowed_roots
                .iter()
                .map(|root| std::fs::canonicalize(root).unwrap_or_else(|_| root.clone())),
        );

        roots.iter().any(|root| canonical_path.starts_with(root))
    }

    /// Pending permission request waiting for resolution (e.g. from a bridge
    /// remote peer or the interactive TUI dialog).
    pub struct PendingPermission {
        pub tool_use_id: String,
        pub created_at: std::time::Instant,
        pub resolve_tx: tokio::sync::oneshot::Sender<PermissionDecision>,
    }

    /// Central permission manager: holds mode, session rules, persistent
    /// rules, and any in-flight pending decisions.
    pub struct PermissionManager {
        pub mode: crate::config::PermissionMode,
        /// Rules added during this session only.
        pub session_rules: Vec<PermissionRule>,
        /// Rules loaded from / saved to settings.json.
        pub persistent_rules: Vec<PermissionRule>,
        /// Pending interactive decisions keyed by tool_use_id.
        pending: Vec<PendingPermission>,
    }

    impl PermissionManager {
        /// Construct from a mode and the current settings (which may contain
        /// previously-persisted rules).
        pub fn new(
            mode: crate::config::PermissionMode,
            settings: &crate::config::Settings,
        ) -> Self {
            let persistent_rules = settings
                .permission_rules
                .iter()
                .map(PermissionRule::from)
                .collect();
            Self {
                mode,
                session_rules: Vec::new(),
                persistent_rules,
                pending: Vec::new(),
            }
        }

        // ----------------------------------------------------------------
        // Evaluation (ported from TS hasPermissionsToUseTool)
        // ----------------------------------------------------------------

        /// Evaluate whether `tool_name` should be allowed to run.
        ///
        /// Evaluation order (faithful to TS behaviour):
        /// 1. BypassPermissions → always Allow.
        /// 2. Check deny rules (persistent first, then session) → if any
        ///    matched, Deny.
        /// 3. Check allow rules (persistent first, then session) → if any
        ///    matched, Allow.
        /// 4. AcceptEdits → Allow (auto-accept file edits).
        /// 5. Plan mode → Allow reads; deny everything else.
        /// 6. Default → derive from tool danger level.
        pub fn evaluate(
            &self,
            tool_name: &str,
            description: &str,
            path: Option<&str>,
            working_dir: Option<&std::path::Path>,
            allowed_roots: &[std::path::PathBuf],
        ) -> PermissionDecision {
            use crate::config::PermissionMode;

            // Step 1 — bypass everything
            if self.mode == PermissionMode::BypassPermissions {
                return PermissionDecision::Allow;
            }

            // Steps 2–3 — evaluate explicit rules (deny has priority over
            // allow; persistent rules evaluated before session rules within
            // each polarity, matching TS rule-source ordering)
            let all_rules = self
                .persistent_rules
                .iter()
                .chain(self.session_rules.iter());

            let mut deny_matched = false;
            let mut allow_matched = false;

            for rule in all_rules {
                if rule.matches(tool_name, path) {
                    match rule.action {
                        PermissionAction::Deny => {
                            deny_matched = true;
                        }
                        PermissionAction::Allow => {
                            allow_matched = true;
                        }
                    }
                }
            }

            if deny_matched {
                return PermissionDecision::Deny;
            }

            if allow_matched {
                return PermissionDecision::Allow;
            }

            let level = match PermissionLevel::for_tool(tool_name) {
                PermissionLevel::Read
                    if !matches!(
                        tool_name,
                        "Read"
                            | "Glob"
                            | "Grep"
                            | "ListMcpResources"
                            | "ReadMcpResource"
                            | "LSP"
                            | "Skill"
                    ) =>
                {
                    PermissionLevel::Execute
                }
                other => other,
            };
            let read_in_workspace = path.is_some_and(|target| {
                is_path_within_allowed_roots(target, working_dir, allowed_roots)
            });
            let should_ask_read = match tool_name {
                "ListMcpResources" | "ReadMcpResource" => true,
                _ if matches!(level, PermissionLevel::Read) && path.is_some() => !read_in_workspace,
                _ => false,
            };

            // Step 4 — AcceptEdits: only auto-allow Edit; everything else keeps normal checks.
            if self.mode == PermissionMode::AcceptEdits && tool_name == "Edit" {
                return PermissionDecision::Allow;
            }

            // Step 5 — Plan mode: reads only
            if self.mode == PermissionMode::Plan {
                return match level {
                    PermissionLevel::Read => PermissionDecision::Allow,
                    _ => PermissionDecision::Deny,
                };
            }

            // Step 6 — Default / remaining AcceptEdits behavior.
            match level {
                PermissionLevel::Read if !should_ask_read => PermissionDecision::Allow,
                PermissionLevel::Read
                | PermissionLevel::Write
                | PermissionLevel::Execute
                | PermissionLevel::Network => {
                    let reason = format_permission_reason(tool_name, description, path, level);
                    PermissionDecision::Ask { reason }
                }
            }
        }

        // ----------------------------------------------------------------
        // Rule management
        // ----------------------------------------------------------------

        /// Add an arbitrary rule to this manager.
        pub fn add_rule(&mut self, rule: PermissionRule) {
            match rule.scope {
                PermissionScope::Session => self.session_rules.push(rule),
                PermissionScope::Persistent => self.persistent_rules.push(rule),
            }
        }

        /// Allow `tool_name` for the rest of this session.
        pub fn add_session_allow(&mut self, tool_name: &str) {
            self.session_rules.push(PermissionRule {
                tool_name: Some(tool_name.to_string()),
                path_pattern: None,
                action: PermissionAction::Allow,
                scope: PermissionScope::Session,
            });
        }

        /// Allow `tool_name` on exactly `path` for the rest of this session.
        /// `path` is what was approved, so it is never read as a glob.
        pub fn add_session_allow_path(&mut self, tool_name: &str, path: &str) {
            self.session_rules.push(PermissionRule {
                tool_name: Some(tool_name.to_string()),
                path_pattern: Some(glob::Pattern::escape(path)),
                action: PermissionAction::Allow,
                scope: PermissionScope::Session,
            });
        }

        /// Allow `tool_name` persistently and save to settings.
        pub fn add_persistent_allow(
            &mut self,
            tool_name: &str,
            settings: &mut crate::config::Settings,
        ) -> crate::error::Result<()> {
            let rule = PermissionRule {
                tool_name: Some(tool_name.to_string()),
                path_pattern: None,
                action: PermissionAction::Allow,
                scope: PermissionScope::Persistent,
            };
            let serialized = SerializedPermissionRule::from(&rule);
            settings.permission_rules.push(serialized);
            settings
                .save_sync()
                .map_err(|e| crate::error::ClaudeError::Config(e.to_string()))?;
            self.persistent_rules.push(rule);
            Ok(())
        }

        /// Allow `tool_name` persistently on `path` and save settings. See
        /// [`persistent_allow_pattern`] for what the saved rule covers.
        pub fn add_persistent_allow_path(
            &mut self,
            tool_name: &str,
            path: &str,
            settings: &mut crate::config::Settings,
        ) -> crate::error::Result<()> {
            let rule = PermissionRule {
                tool_name: Some(tool_name.to_string()),
                path_pattern: Some(persistent_allow_pattern(tool_name, path)),
                action: PermissionAction::Allow,
                scope: PermissionScope::Persistent,
            };
            let serialized = SerializedPermissionRule::from(&rule);
            settings.permission_rules.push(serialized);
            settings
                .save_sync()
                .map_err(|e| crate::error::ClaudeError::Config(e.to_string()))?;
            self.persistent_rules.push(rule);
            Ok(())
        }

        /// Remove a persistent rule by index and save settings.
        pub fn remove_rule(
            &mut self,
            idx: usize,
            settings: &mut crate::config::Settings,
        ) -> crate::error::Result<()> {
            if idx >= settings.permission_rules.len() {
                return Err(crate::error::ClaudeError::Config(format!(
                    "Rule index {} out of bounds",
                    idx
                )));
            }
            settings.permission_rules.remove(idx);
            settings
                .save_sync()
                .map_err(|e| crate::error::ClaudeError::Config(e.to_string()))?;
            // Rebuild persistent_rules from the updated settings
            self.persistent_rules = settings
                .permission_rules
                .iter()
                .map(PermissionRule::from)
                .collect();
            Ok(())
        }

        // ----------------------------------------------------------------
        // Bridge / async pending permissions
        // ----------------------------------------------------------------

        /// Register a pending permission and return a receiver.  The caller
        /// awaits the receiver and gets a `PermissionDecision` when the user
        /// (or a bridge peer) resolves the request.
        pub fn register_pending(
            &mut self,
            id: String,
        ) -> tokio::sync::oneshot::Receiver<PermissionDecision> {
            let (tx, rx) = tokio::sync::oneshot::channel();
            self.pending.push(PendingPermission {
                tool_use_id: id,
                created_at: std::time::Instant::now(),
                resolve_tx: tx,
            });
            rx
        }

        /// Resolve a pending permission by `tool_use_id`, delivering
        /// `decision` to the waiting receiver.  No-op if the ID is unknown.
        pub fn resolve_pending(&mut self, id: &str, decision: PermissionDecision) {
            if let Some(pos) = self.pending.iter().position(|p| p.tool_use_id == id) {
                let pending = self.pending.remove(pos);
                let _ = pending.resolve_tx.send(decision);
            }
        }
    }

    // -----------------------------------------------------------------------
    // PermissionRequest (passed to handlers & TUI)
    // -----------------------------------------------------------------------

    #[derive(Debug, Clone)]
    pub struct PermissionRequest {
        pub tool_name: String,
        pub description: String,
        pub details: Option<String>,
        pub is_read_only: bool,
        /// Canonical or resolved target path when the permission decision is path-sensitive.
        pub path: Option<String>,
        /// Current workspace root used for path-boundary checks.
        pub working_dir: Option<std::path::PathBuf>,
        /// Additional workspace roots considered in-bounds for file access.
        pub allowed_roots: Vec<std::path::PathBuf>,
        /// Context-aware description showing user WHY the tool needs permission.
        /// E.g. "bash: execute `ls -la /home`", "write file: /path/to/.bashrc", "fetch: https://example.com"
        pub context_description: Option<String>,
    }

    // -----------------------------------------------------------------------
    // PermissionHandler trait + handlers
    // -----------------------------------------------------------------------

    /// Trait implemented by anything that can decide whether to allow a tool.
    pub trait PermissionHandler: Send + Sync {
        fn check_permission(&self, request: &PermissionRequest) -> PermissionDecision;
        fn request_permission(&self, request: &PermissionRequest) -> PermissionDecision;

        /// Whether an approval covers a file only as it stood when the approval
        /// was asked for, so a file that changes during the wait is left alone.
        fn binds_approvals_to_content(&self) -> bool {
            false
        }
    }

    /// Decides exactly as `inner` does, and binds its approvals to file content.
    pub struct ContentBoundApprovals {
        inner: Arc<dyn PermissionHandler>,
    }

    impl ContentBoundApprovals {
        pub fn new(inner: Arc<dyn PermissionHandler>) -> Self {
            Self { inner }
        }
    }

    impl PermissionHandler for ContentBoundApprovals {
        fn check_permission(&self, request: &PermissionRequest) -> PermissionDecision {
            self.inner.check_permission(request)
        }

        fn request_permission(&self, request: &PermissionRequest) -> PermissionDecision {
            self.inner.request_permission(request)
        }

        fn binds_approvals_to_content(&self) -> bool {
            true
        }
    }

    /// Handler for non-interactive / headless modes.
    ///
    /// Uses simple mode-based rules.  For rule-based evaluation backed by a
    /// `PermissionManager`, use `ManagedAutoPermissionHandler` instead.
    pub struct AutoPermissionHandler {
        pub mode: crate::config::PermissionMode,
    }

    impl PermissionHandler for AutoPermissionHandler {
        fn check_permission(&self, request: &PermissionRequest) -> PermissionDecision {
            use crate::config::PermissionMode;
            match self.mode {
                PermissionMode::BypassPermissions => PermissionDecision::Allow,
                PermissionMode::AcceptEdits => {
                    if request.tool_name == "Edit" || request.is_read_only {
                        PermissionDecision::Allow
                    } else {
                        PermissionDecision::Deny
                    }
                }
                PermissionMode::Plan => {
                    if request.is_read_only {
                        PermissionDecision::Allow
                    } else {
                        PermissionDecision::Deny
                    }
                }
                PermissionMode::Default => {
                    if request.is_read_only {
                        PermissionDecision::Allow
                    } else {
                        PermissionDecision::Deny
                    }
                }
            }
        }

        fn request_permission(&self, request: &PermissionRequest) -> PermissionDecision {
            self.check_permission(request)
        }
    }

    /// Permission handler for interactive (TUI) mode.
    ///
    /// Uses simple mode-based rules.  For rule-based evaluation backed by a
    /// `PermissionManager`, use `ManagedInteractivePermissionHandler`.
    pub struct InteractivePermissionHandler {
        pub mode: crate::config::PermissionMode,
    }

    impl PermissionHandler for InteractivePermissionHandler {
        fn check_permission(&self, request: &PermissionRequest) -> PermissionDecision {
            use crate::config::PermissionMode;
            match self.mode {
                PermissionMode::Plan => {
                    if request.is_read_only {
                        PermissionDecision::Allow
                    } else {
                        PermissionDecision::Deny
                    }
                }
                // In Default / AcceptEdits / BypassPermissions the user is
                // watching the TUI so we allow all.
                _ => PermissionDecision::Allow,
            }
        }

        fn request_permission(&self, request: &PermissionRequest) -> PermissionDecision {
            self.check_permission(request)
        }
    }

    // ---- Manager-backed handlers -----------------------------------------

    /// Non-interactive handler backed by a shared `PermissionManager`.
    ///
    /// Delegates to `PermissionManager::evaluate`; converts `Ask` decisions
    /// into `Deny` (no interactive prompt available in headless mode).
    pub struct ManagedAutoPermissionHandler {
        pub manager: Arc<Mutex<PermissionManager>>,
    }

    impl ManagedAutoPermissionHandler {
        pub fn new(manager: Arc<Mutex<PermissionManager>>) -> Self {
            Self { manager }
        }
    }

    impl PermissionHandler for ManagedAutoPermissionHandler {
        fn check_permission(&self, request: &PermissionRequest) -> PermissionDecision {
            if let Ok(m) = self.manager.lock() {
                let decision = m.evaluate(
                    &request.tool_name,
                    &request.description,
                    request.path.as_deref(),
                    request.working_dir.as_deref(),
                    &request.allowed_roots,
                );
                return match decision {
                    PermissionDecision::Ask { .. } => PermissionDecision::Deny,
                    other => other,
                };
            }
            PermissionDecision::Deny
        }

        fn request_permission(&self, request: &PermissionRequest) -> PermissionDecision {
            self.check_permission(request)
        }
    }

    /// Interactive (TUI) handler backed by a shared `PermissionManager`.
    ///
    /// Delegates to `PermissionManager::evaluate`; passes `Ask` decisions
    /// through so the TUI dialog can display them.
    pub struct ManagedInteractivePermissionHandler {
        pub manager: Arc<Mutex<PermissionManager>>,
    }

    impl ManagedInteractivePermissionHandler {
        pub fn new(manager: Arc<Mutex<PermissionManager>>) -> Self {
            Self { manager }
        }
    }

    impl PermissionHandler for ManagedInteractivePermissionHandler {
        fn check_permission(&self, request: &PermissionRequest) -> PermissionDecision {
            if let Ok(m) = self.manager.lock() {
                return m.evaluate(
                    &request.tool_name,
                    &request.description,
                    request.path.as_deref(),
                    request.working_dir.as_deref(),
                    &request.allowed_roots,
                );
            }
            // Deny when policy cannot be evaluated because the manager is poisoned.
            PermissionDecision::Deny
        }

        fn request_permission(&self, request: &PermissionRequest) -> PermissionDecision {
            self.check_permission(request)
        }
    }

    // Convenience constructor aliases used by the spec
    impl InteractivePermissionHandler {
        /// Build a manager-backed interactive handler.
        pub fn with_manager(
            manager: Arc<Mutex<PermissionManager>>,
        ) -> ManagedInteractivePermissionHandler {
            ManagedInteractivePermissionHandler::new(manager)
        }
    }

    impl AutoPermissionHandler {
        /// Build a manager-backed auto handler.
        pub fn with_manager(
            manager: Arc<Mutex<PermissionManager>>,
        ) -> ManagedAutoPermissionHandler {
            ManagedAutoPermissionHandler::new(manager)
        }
    }

    // -----------------------------------------------------------------------
    // Unit tests
    // -----------------------------------------------------------------------

    #[cfg(test)]
    mod perm_tests {
        use super::*;
        use crate::config::{PermissionMode, Settings};

        fn mgr(mode: PermissionMode) -> PermissionManager {
            PermissionManager::new(mode, &Settings::default())
        }

        #[test]
        fn bypass_always_allows() {
            let m = mgr(PermissionMode::BypassPermissions);
            assert_eq!(
                m.evaluate("Bash", "rm -rf /", None, None, &[]),
                PermissionDecision::Allow
            );
        }

        #[test]
        fn default_read_allows_workspace_paths() {
            let m = mgr(PermissionMode::Default);
            let cwd = std::path::Path::new("/workspace");
            assert_eq!(
                m.evaluate(
                    "Read",
                    "read file",
                    Some("/workspace/src/lib.rs"),
                    Some(cwd),
                    &[],
                ),
                PermissionDecision::Allow
            );
        }

        #[test]
        fn default_read_asks_outside_workspace() {
            let m = mgr(PermissionMode::Default);
            let cwd = std::path::Path::new("/workspace");
            match m.evaluate(
                "Read",
                "read file",
                Some("/tmp/outside.txt"),
                Some(cwd),
                &[],
            ) {
                PermissionDecision::Ask { .. } => {}
                other => panic!("Expected Ask, got {:?}", other),
            }
        }

        #[test]
        fn default_read_allows_additional_workspace_roots() {
            let m = mgr(PermissionMode::Default);
            let cwd = std::path::Path::new("/workspace");
            let extra = vec![std::path::PathBuf::from("/external")];
            assert_eq!(
                m.evaluate(
                    "Read",
                    "read file",
                    Some("/external/notes.txt"),
                    Some(cwd),
                    &extra,
                ),
                PermissionDecision::Allow
            );
        }

        #[test]
        fn default_bash_asks() {
            let m = mgr(PermissionMode::Default);
            match m.evaluate("Bash", "echo hello", None, None, &[]) {
                PermissionDecision::Ask { .. } => {}
                other => panic!("Expected Ask, got {:?}", other),
            }
        }

        #[test]
        fn session_allow_overrides_default() {
            let mut m = mgr(PermissionMode::Default);
            m.add_session_allow("Bash");
            assert_eq!(
                m.evaluate("Bash", "echo hi", None, None, &[]),
                PermissionDecision::Allow
            );
        }

        #[test]
        fn deny_beats_allow() {
            let mut m = mgr(PermissionMode::Default);
            m.add_session_allow("Bash");
            m.add_rule(PermissionRule {
                tool_name: Some("Bash".to_string()),
                path_pattern: None,
                action: PermissionAction::Deny,
                scope: PermissionScope::Session,
            });
            assert_eq!(
                m.evaluate("Bash", "echo hi", None, None, &[]),
                PermissionDecision::Deny
            );
        }

        #[test]
        fn plan_denies_writes() {
            let m = mgr(PermissionMode::Plan);
            assert_eq!(
                m.evaluate("Write", "write file", Some("/tmp/foo"), None, &[]),
                PermissionDecision::Deny
            );
        }

        #[test]
        fn plan_allows_reads() {
            let m = mgr(PermissionMode::Plan);
            assert_eq!(
                m.evaluate("Read", "read file", Some("/tmp/foo"), None, &[]),
                PermissionDecision::Allow
            );
        }

        #[test]
        fn accept_edits_only_allows_edit() {
            let m = mgr(PermissionMode::AcceptEdits);
            assert_eq!(
                m.evaluate(
                    "Edit",
                    "edit file",
                    Some("/workspace/src/lib.rs"),
                    None,
                    &[]
                ),
                PermissionDecision::Allow
            );
            match m.evaluate("Bash", "rm -rf /tmp", None, None, &[]) {
                PermissionDecision::Ask { .. } => {}
                other => panic!("Expected Ask, got {:?}", other),
            }
        }

        #[test]
        fn glob_path_allow_matches() {
            let mut m = mgr(PermissionMode::Default);
            m.add_rule(PermissionRule {
                tool_name: Some("Write".to_string()),
                path_pattern: Some("/tmp/**".to_string()),
                action: PermissionAction::Allow,
                scope: PermissionScope::Session,
            });
            assert_eq!(
                m.evaluate("Write", "write", Some("/tmp/foo/bar.txt"), None, &[]),
                PermissionDecision::Allow
            );
        }

        #[test]
        fn glob_path_no_match_asks() {
            let mut m = mgr(PermissionMode::Default);
            m.add_rule(PermissionRule {
                tool_name: Some("Write".to_string()),
                path_pattern: Some("/tmp/**".to_string()),
                action: PermissionAction::Allow,
                scope: PermissionScope::Session,
            });
            match m.evaluate("Write", "write", Some("/etc/hosts"), None, &[]) {
                PermissionDecision::Ask { .. } => {}
                other => panic!("Expected Ask, got {:?}", other),
            }
        }

        fn is_ask(decision: PermissionDecision) -> bool {
            matches!(decision, PermissionDecision::Ask { .. })
        }

        fn allow_rule(tool: &str, pattern: &str) -> PermissionRule {
            PermissionRule {
                tool_name: Some(tool.to_string()),
                path_pattern: Some(pattern.to_string()),
                action: PermissionAction::Allow,
                scope: PermissionScope::Persistent,
            }
        }

        #[test]
        fn session_command_allow_is_not_read_as_a_glob() {
            let mut m = mgr(PermissionMode::Default);
            m.add_session_allow_path("Bash", "echo *");
            assert_eq!(
                m.evaluate("Bash", "run", Some("echo *"), None, &[]),
                PermissionDecision::Allow
            );
            for other in ["echo hi", "echo hi; touch x", "echo hi && touch x"] {
                assert!(
                    is_ask(m.evaluate("Bash", "run", Some(other), None, &[])),
                    "{other:?} was not approved"
                );
            }
        }

        #[test]
        fn exact_compound_command_allow_covers_only_itself() {
            let command = "git add . && git commit -m x";
            let mut m = mgr(PermissionMode::Default);
            m.add_session_allow_path("Bash", command);
            assert_eq!(
                m.evaluate("Bash", "run", Some(command), None, &[]),
                PermissionDecision::Allow
            );
            let longer = format!("{command}; touch x");
            assert!(is_ask(m.evaluate("Bash", "run", Some(&longer), None, &[])));
        }

        #[test]
        fn saved_wildcard_allow_covers_one_simple_command() {
            let mut m = mgr(PermissionMode::Default);
            m.add_rule(allow_rule("Bash", "echo plain *"));
            for covered in ["echo plain two", "echo plain 'a; b'"] {
                assert_eq!(
                    m.evaluate("Bash", "run", Some(covered), None, &[]),
                    PermissionDecision::Allow,
                    "{covered:?}"
                );
            }
            for chained in [
                "echo plain; touch x",
                "echo plain && touch x",
                "echo plain || touch x",
                "echo plain | touch x",
                "echo plain & touch x",
                "echo plain\ntouch x",
                "echo plain\rtouch x",
                "echo plain $(touch x)",
                "echo plain \"$(touch x)\"",
                "echo plain `touch x`",
                "echo plain > x",
                "echo plain < x",
                "echo plain <(touch x)",
                "echo plain 'unterminated; touch x",
            ] {
                assert!(
                    is_ask(m.evaluate("Bash", "run", Some(chained), None, &[])),
                    "{chained:?} needs its own approval"
                );
            }
        }

        #[test]
        fn saved_powershell_wildcard_allow_does_not_trust_bash_quoting() {
            let mut m = mgr(PermissionMode::Default);
            m.add_rule(allow_rule("PowerShell", "Get-Item *"));
            assert_eq!(
                m.evaluate("PowerShell", "run", Some("Get-Item ./a"), None, &[]),
                PermissionDecision::Allow
            );
            for chained in [
                r"Get-Item \; Remove-Item x",
                "Get-Item ';' ; Remove-Item x",
                "Get-Item (Remove-Item x)",
                "Get-Item \"$(Remove-Item x)\"",
                "Get-Item `n",
                "Get-Item | Remove-Item",
            ] {
                assert!(
                    is_ask(m.evaluate("PowerShell", "run", Some(chained), None, &[])),
                    "{chained:?} needs its own approval"
                );
            }
        }

        #[test]
        fn deny_wildcard_still_covers_chained_commands() {
            let mut m = mgr(PermissionMode::Default);
            m.add_rule(PermissionRule {
                tool_name: Some("Bash".to_string()),
                path_pattern: Some("rm *".to_string()),
                action: PermissionAction::Deny,
                scope: PermissionScope::Persistent,
            });
            assert_eq!(
                m.evaluate("Bash", "run", Some("rm x; touch y"), None, &[]),
                PermissionDecision::Deny
            );
        }

        #[test]
        fn path_wildcard_allow_ignores_shell_characters_in_names() {
            let mut m = mgr(PermissionMode::Default);
            m.add_rule(allow_rule("Write", "/tmp/*"));
            assert_eq!(
                m.evaluate("Write", "write", Some("/tmp/a;b&c"), None, &[]),
                PermissionDecision::Allow
            );
        }

        #[test]
        fn session_path_allow_is_not_read_as_a_glob() {
            let mut m = mgr(PermissionMode::Default);
            m.add_session_allow_path("Write", "/tmp/a*");
            assert_eq!(
                m.evaluate("Write", "write", Some("/tmp/a*"), None, &[]),
                PermissionDecision::Allow
            );
            assert!(is_ask(m.evaluate(
                "Write",
                "write",
                Some("/tmp/ab"),
                None,
                &[]
            )));
        }

        #[test]
        fn always_allow_saves_commands_exactly_and_keeps_path_prefixes() {
            assert_eq!(persistent_allow_pattern("Bash", "echo plain"), "echo plain");
            assert_eq!(persistent_allow_pattern("Bash", "echo *"), "echo [*]");
            assert_eq!(persistent_allow_pattern("PowerShell", "ls"), "ls");
            assert_eq!(persistent_allow_pattern("Write", "/tmp/a"), "/tmp/a*");
            assert_eq!(persistent_allow_pattern("Write", "/tmp/a*"), "/tmp/a[*]*");
        }

        #[test]
        fn wildcard_allow_refuses_syntax_it_cannot_prove_is_one_command() {
            let mut m = mgr(PermissionMode::Default);
            m.add_rule(allow_rule("Bash", "echo *"));
            for plain in [
                "echo a_b-c.d/e:f=g,h+i@j%k~l^m*n?[o]",
                "echo 'a; b $(c) `d` \\ #'",
                "echo \"a; b # c\"",
            ] {
                assert_eq!(
                    m.evaluate("Bash", "run", Some(plain), None, &[]),
                    PermissionDecision::Allow,
                    "{plain:?}"
                );
            }
            for hostile in [
                "echo plain # '\ntouch x # '",
                "echo plain $'\\'' ; touch x ; echo \\'",
                "echo plain $\\\n(touch x)",
                "echo plain \\\ntouch x",
                r"echo plain ${x:=a\[\$\(touch\ x\)\]} $[x]",
                r"echo plain ${!x}",
                r"echo plain ${x@P}",
                "echo plain $x",
                "echo plain \"$x\"",
                "echo plain \"a\\\"b\"",
                "echo plain {a,b}",
                "echo plain (x)",
                "echo plain 'a\nb'",
                "echo plain \"a\nb\"",
                "echo plain caf\u{e9}",
                "echo plain \u{0}",
            ] {
                assert!(
                    is_ask(m.evaluate("Bash", "run", Some(hostile), None, &[])),
                    "{hostile:?} needs its own approval"
                );
            }
        }

        #[test]
        fn windows_reading_does_not_trust_quotes_or_expansion() {
            for hostile in [
                "echo plain 'x & calc'",
                "echo plain \"x\" & calc",
                "echo plain %PATH%",
                "echo plain !x!",
                "echo plain ^& calc",
                "echo plain | calc",
            ] {
                assert!(
                    windows_command_has_shell_control(hostile),
                    "{hostile:?} needs its own approval"
                );
            }
            assert!(!windows_command_has_shell_control(
                "dir C:\\temp\\a-b_c.txt"
            ));
        }

        #[test]
        fn old_saved_always_allow_covers_only_the_command_it_was_saved_for() {
            let mut m = mgr(PermissionMode::Default);
            m.add_rule(allow_rule("Bash", "rm -rf build*"));
            m.add_rule(allow_rule("Bash", "echo **"));
            for covered in ["rm -rf build", "echo *"] {
                assert_eq!(
                    m.evaluate("Bash", "run", Some(covered), None, &[]),
                    PermissionDecision::Allow,
                    "{covered:?}"
                );
            }
            for wider in ["rm -rf build ~/", "rm -rf buildx", "echo hi"] {
                assert!(
                    is_ask(m.evaluate("Bash", "run", Some(wider), None, &[])),
                    "{wider:?} was never approved"
                );
            }
        }

        #[test]
        fn a_wildcard_standing_as_its_own_word_still_works() {
            let mut m = mgr(PermissionMode::Default);
            m.add_rule(allow_rule("Bash", "git *"));
            assert_eq!(
                m.evaluate("Bash", "run", Some("git status -s"), None, &[]),
                PermissionDecision::Allow
            );
            let mut any = mgr(PermissionMode::Default);
            any.add_rule(allow_rule("Bash", "*"));
            assert_eq!(
                any.evaluate("Bash", "run", Some("ls -l"), None, &[]),
                PermissionDecision::Allow
            );
            assert!(is_ask(any.evaluate(
                "Bash",
                "run",
                Some("ls -l; touch x"),
                None,
                &[]
            )));
        }

        #[test]
        fn code_approvals_are_exact_and_no_wildcard_covers_code() {
            let mut m = mgr(PermissionMode::Default);
            m.add_session_allow_path("REPL", "print(1)");
            assert_eq!(
                m.evaluate("REPL", "run", Some("print(1)"), None, &[]),
                PermissionDecision::Allow
            );
            assert!(is_ask(m.evaluate(
                "REPL",
                "run",
                Some("print(1)\nimport os"),
                None,
                &[]
            )));
            for (pattern, code) in [
                ("print(1)*", "print(1)\nimport os"),
                ("*", "print(2)"),
                ("print(*", "print(2)"),
            ] {
                let mut m = mgr(PermissionMode::Default);
                m.add_rule(allow_rule("REPL", pattern));
                assert!(
                    is_ask(m.evaluate("REPL", "run", Some(code), None, &[])),
                    "{pattern:?} covers {code:?}"
                );
            }
            assert_eq!(persistent_allow_pattern("REPL", "print(1)"), "print(1)");
        }

        #[test]
        fn format_reason_bash() {
            let s = format_permission_reason(
                "Bash",
                "This will execute a shell command.",
                None,
                PermissionLevel::Execute,
            );
            assert_eq!(s, "This will execute a shell command.");
        }

        #[test]
        fn format_reason_powershell() {
            let s = format_permission_reason(
                "PowerShell",
                "[High risk] This may modify system-wide security policy.",
                None,
                PermissionLevel::Execute,
            );
            assert_eq!(
                s,
                "[High risk] This may modify system-wide security policy."
            );
        }

        #[test]
        fn format_reason_write_etc() {
            let s = format_permission_reason(
                "Write",
                "write",
                Some("/etc/hosts"),
                PermissionLevel::Write,
            );
            assert!(s.contains("/etc/hosts"));
            assert!(s.contains("system files"));
        }

        #[test]
        fn format_reason_webfetch() {
            let s = format_permission_reason(
                "WebFetch",
                "fetch",
                Some("https://example.com"),
                PermissionLevel::Network,
            );
            assert!(s.contains("https://example.com"));
            assert!(s.contains("HTTP request"));
        }
    }
}

// ---------------------------------------------------------------------------
// history module
// ---------------------------------------------------------------------------
pub mod history {
    use crate::types::Message;
    use serde::{Deserialize, Serialize};

    /// A checkpoint snapshot of conversation messages at a specific point in time.
    #[derive(Debug, Clone, Serialize, Deserialize)]
    pub struct SessionCheckpoint {
        /// The message index this checkpoint was taken at (exclusive upper bound).
        pub message_idx: usize,
        /// Optional human-readable label.
        pub label: Option<String>,
        /// When this checkpoint was created.
        pub created_at: chrono::DateTime<chrono::Utc>,
        /// Snapshot of all messages up to (and including) `message_idx - 1`.
        pub snapshot: Vec<Message>,
    }

    /// A single persisted conversation session.
    #[derive(Debug, Clone, Serialize, Deserialize)]
    pub struct ConversationSession {
        pub id: String,
        pub created_at: chrono::DateTime<chrono::Utc>,
        pub updated_at: chrono::DateTime<chrono::Utc>,
        pub messages: Vec<Message>,
        pub model: String,
        pub title: Option<String>,
        pub working_dir: Option<String>,
        /// Tags for filtering / searching sessions.
        #[serde(default)]
        pub tags: Vec<String>,
        /// ID of the session this was branched from, if any.
        #[serde(skip_serializing_if = "Option::is_none")]
        pub branch_from: Option<String>,
        /// Message index in the parent session at which this branch was created.
        #[serde(skip_serializing_if = "Option::is_none")]
        pub branch_at_message: Option<usize>,
        /// Remote bridge URL if this session is mirrored to a remote endpoint.
        #[serde(skip_serializing_if = "Option::is_none")]
        pub remote_session_url: Option<String>,
        /// Marker for sessions produced under hosted review isolation.
        #[serde(default, rename = "hostedReview", skip_serializing_if = "is_false")]
        pub hosted_review: bool,
        /// Accumulated USD cost for this session.
        #[serde(default)]
        pub total_cost: f64,
        /// Accumulated token count for this session.
        #[serde(default)]
        pub total_tokens: u64,
        /// Saved checkpoints (rewind points) within this session.
        #[serde(default)]
        pub checkpoints: Vec<SessionCheckpoint>,
        /// ID of the parent session this was forked from (via /fork).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pub parent_session_id: Option<String>,
        /// Message index in the parent session at which this fork was created.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pub fork_point_message_index: Option<usize>,
    }

    impl ConversationSession {
        pub fn new(model: String) -> Self {
            let now = chrono::Utc::now();
            Self {
                id: uuid::Uuid::new_v4().to_string(),
                created_at: now,
                updated_at: now,
                messages: vec![],
                model,
                title: None,
                working_dir: None,
                tags: vec![],
                branch_from: None,
                branch_at_message: None,
                remote_session_url: None,
                hosted_review: false,
                total_cost: 0.0,
                total_tokens: 0,
                checkpoints: vec![],
                parent_session_id: None,
                fork_point_message_index: None,
            }
        }

        pub fn add_message(&mut self, message: Message) {
            self.messages.push(message);
            self.updated_at = chrono::Utc::now();
        }

        pub fn message_count(&self) -> usize {
            self.messages.len()
        }

        pub fn last_user_message(&self) -> Option<&Message> {
            self.messages
                .iter()
                .rev()
                .find(|m| m.role == crate::types::Role::User)
        }
    }

    // -------------------------------------------------------------------------
    // Checkpoint helpers (synchronous, operate on a mutable session in-memory)
    // -------------------------------------------------------------------------

    /// Create a checkpoint at the current end of the session's message list.
    /// The checkpoint captures all messages currently in the session.
    pub fn create_checkpoint(session: &mut ConversationSession, label: Option<&str>) {
        let idx = session.messages.len();
        let checkpoint = SessionCheckpoint {
            message_idx: idx,
            label: label.map(|s| s.to_string()),
            created_at: chrono::Utc::now(),
            snapshot: session.messages.clone(),
        };
        session.checkpoints.push(checkpoint);
        session.updated_at = chrono::Utc::now();
    }

    /// Restore the session's messages to those saved in checkpoint `idx`.
    ///
    /// Returns the messages that were replaced (i.e. the messages discarded by
    /// the rewind).  The session's `messages` field is replaced with the
    /// checkpoint snapshot; `updated_at` is refreshed.
    ///
    /// # Panics
    /// Panics if `idx` is out of bounds (i.e. >= `session.checkpoints.len()`).
    pub fn restore_checkpoint(session: &mut ConversationSession, idx: usize) -> Vec<Message> {
        let snapshot = session.checkpoints[idx].snapshot.clone();
        let replaced = std::mem::replace(&mut session.messages, snapshot);
        session.updated_at = chrono::Utc::now();
        replaced
    }

    // -------------------------------------------------------------------------
    // Persistent storage helpers
    // -------------------------------------------------------------------------

    /// The on-disk directory for conversation sessions.
    fn sessions_dir() -> std::path::PathBuf {
        crate::config::Settings::config_dir().join("sessions")
    }

    // Keep custom Unicode/space IDs, but never interpret an ID as a path.
    // This is a lexical boundary; it does not defend against filesystem symlinks.
    fn session_path(dir: &std::path::Path, id: &str) -> anyhow::Result<std::path::PathBuf> {
        if id.is_empty() || matches!(id, "." | "..") || id.contains(['/', '\\', ':', '\0']) {
            anyhow::bail!("invalid history session id: expected a single filename component");
        }
        Ok(dir.join(format!("{id}.json")))
    }

    /// Save a session to `~/.coven-code/sessions/<id>.json`.
    /// Existing targets are staged and replaced, following live symlinks and
    /// retaining permission bits. Replacement requires directory write permission
    /// and changes inode identity: hardlinks and open handles retain the old file.
    /// Ownership, ACLs and xattrs are not copied. Missing targets retain direct
    /// creation. Concurrent writers and directory crash durability are not covered.
    pub async fn save_session(session: &ConversationSession) -> anyhow::Result<()> {
        let dir = sessions_dir();
        let path = session_path(&dir, &session.id)?;
        tokio::fs::create_dir_all(&dir).await?;
        let content = serde_json::to_string_pretty(session)?;
        let target = match tokio::fs::canonicalize(&path).await {
            Ok(target) => target,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                // Preserve creation through missing paths, including dangling symlinks.
                tokio::fs::write(&path, content).await?;
                return Ok(());
            }
            Err(error) => return Err(error.into()),
        };
        // Rename permissions alone must not bypass the original file's write access.
        let original = tokio::fs::OpenOptions::new()
            .write(true)
            .open(&target)
            .await?;
        let permissions = original.metadata().await?.permissions();
        drop(original);
        let directory = target
            .parent()
            .ok_or_else(|| {
                std::io::Error::new(
                    std::io::ErrorKind::InvalidInput,
                    "session path has no parent",
                )
            })?
            .to_owned();
        let staged = tokio::task::spawn_blocking(move || -> std::io::Result<_> {
            use std::io::Write;
            let mut staged = tempfile::NamedTempFile::new_in(directory)?;
            staged.write_all(content.as_bytes())?;
            staged.as_file().set_permissions(permissions)?;
            staged.as_file().sync_all()?;
            Ok(staged)
        })
        .await??;
        // Publish only after the await: detached staging cannot replace an existing
        // session after cancellation. Missing-target direct writes can still finish.
        staged.persist(target).map_err(|error| error.error)?;
        Ok(())
    }

    /// Load a specific session by ID.
    pub async fn load_session(id: &str) -> anyhow::Result<ConversationSession> {
        let path = session_path(&sessions_dir(), id)?;
        let content = tokio::fs::read_to_string(&path).await?;
        Ok(serde_json::from_str(&content)?)
    }

    /// List all sessions, sorted by most-recently-updated first.
    pub async fn list_sessions() -> Vec<ConversationSession> {
        let dir = sessions_dir();
        if !dir.exists() {
            return vec![];
        }

        let mut sessions = vec![];
        if let Ok(mut entries) = tokio::fs::read_dir(&dir).await {
            while let Ok(Some(entry)) = entries.next_entry().await {
                let path = entry.path();
                if path.extension().and_then(|s| s.to_str()) == Some("json") {
                    if let Ok(content) = tokio::fs::read_to_string(&path).await {
                        if let Ok(session) = serde_json::from_str::<ConversationSession>(&content) {
                            sessions.push(session);
                        }
                    }
                }
            }
        }

        sessions.sort_by_key(|s| std::cmp::Reverse(s.updated_at));
        sessions
    }

    /// Delete a session by ID.
    pub async fn delete_session(id: &str) -> anyhow::Result<()> {
        let path = session_path(&sessions_dir(), id)?;
        if path.exists() {
            tokio::fs::remove_file(&path).await?;
        }
        Ok(())
    }

    /// Rename (set the title of) a session.
    pub async fn rename_session(id: &str, new_title: &str) -> anyhow::Result<()> {
        let mut session = load_session(id).await?;
        session.title = Some(new_title.to_string());
        session.updated_at = chrono::Utc::now();
        save_session(&session).await
    }

    /// Add a tag to a session (idempotent — duplicate tags are ignored).
    pub async fn tag_session(id: &str, tag: &str) -> anyhow::Result<()> {
        let mut session = load_session(id).await?;
        let tag_str = tag.to_string();
        if !session.tags.contains(&tag_str) {
            session.tags.push(tag_str);
            session.updated_at = chrono::Utc::now();
            save_session(&session).await?;
        }
        Ok(())
    }

    /// Remove a tag from a session (no-op if tag is not present).
    pub async fn untag_session(id: &str, tag: &str) -> anyhow::Result<()> {
        let mut session = load_session(id).await?;
        let before_len = session.tags.len();
        session.tags.retain(|t| t != tag);
        if session.tags.len() != before_len {
            session.updated_at = chrono::Utc::now();
            save_session(&session).await?;
        }
        Ok(())
    }

    /// Create a new session that is a branch of `source_id` at message index
    /// `at_message_idx`.  The new session starts with messages
    /// `[0, at_message_idx)` copied from the source.
    pub async fn branch_session(
        source_id: &str,
        at_message_idx: usize,
        new_title: Option<&str>,
    ) -> anyhow::Result<ConversationSession> {
        let source = load_session(source_id).await?;
        let clamped_idx = at_message_idx.min(source.messages.len());
        let now = chrono::Utc::now();
        let branched = ConversationSession {
            id: uuid::Uuid::new_v4().to_string(),
            created_at: now,
            updated_at: now,
            messages: source.messages[..clamped_idx].to_vec(),
            model: source.model.clone(),
            title: new_title
                .map(|t| t.to_string())
                .or_else(|| source.title.as_ref().map(|t| format!("{} (branch)", t))),
            working_dir: source.working_dir.clone(),
            tags: source.tags.clone(),
            branch_from: Some(source_id.to_string()),
            branch_at_message: Some(clamped_idx),
            remote_session_url: None,
            hosted_review: source.hosted_review,
            total_cost: 0.0,
            total_tokens: 0,
            checkpoints: vec![],
            parent_session_id: None,
            fork_point_message_index: None,
        };
        save_session(&branched).await?;
        Ok(branched)
    }

    /// Search sessions whose title or tags contain `query` (case-insensitive
    /// substring match).  Results are sorted by `updated_at` descending.
    pub async fn search_sessions(query: &str) -> Vec<ConversationSession> {
        let lower_query = query.to_lowercase();
        let all = list_sessions().await;
        all.into_iter()
            .filter(|s| {
                // Check title
                if let Some(ref title) = s.title {
                    if title.to_lowercase().contains(&lower_query) {
                        return true;
                    }
                }
                // Check tags
                s.tags
                    .iter()
                    .any(|t| t.to_lowercase().contains(&lower_query))
            })
            .collect()
    }

    fn is_false(value: &bool) -> bool {
        !*value
    }

    #[cfg(test)]
    mod session_meta_golden_tests {
        //! TDD anchor for SP-2.2 (PERF-MEM-2). `list_sessions`/`search_sessions`
        //! currently deserialize the FULL `ConversationSession` (every message +
        //! checkpoint snapshot) just to read titles/dates. These golden tests pin
        //! the contract SP-2.2 must implement: listing parses only a slim metadata
        //! envelope, so it never touches message bodies — and a session whose
        //! message body is unreadable still shows up with its title.
        use super::*;
        use serde::Deserialize;

        /// Slim metadata shape SP-2.2 will introduce for list/search.
        #[derive(Debug, Deserialize)]
        struct SessionMetaProbe {
            id: String,
            #[serde(default)]
            title: Option<String>,
            #[serde(default)]
            tags: Vec<String>,
            updated_at: chrono::DateTime<chrono::Utc>,
        }

        /// Valid envelope, but `messages` is not a valid `Vec<Message>`. Today
        /// `list_sessions` does `from_str::<ConversationSession>` and silently
        /// SKIPS such a file (the `if let Ok(..)` arm), dropping it from the list.
        const CORRUPT_BODY_SESSION: &str = r#"{
            "id": "sess-1",
            "created_at": "2026-01-01T00:00:00Z",
            "updated_at": "2026-06-01T12:00:00Z",
            "messages": "CORRUPT-NOT-AN-ARRAY",
            "model": "claude-opus-4-8",
            "title": "Important session",
            "tags": ["keep", "review"]
        }"#;

        #[test]
        fn full_parse_drops_session_with_unreadable_message_body() {
            assert!(
                serde_json::from_str::<ConversationSession>(CORRUPT_BODY_SESSION).is_err(),
                "full ConversationSession parse should fail on an unreadable messages body \
                 — this is why SP-2.2 must switch listing to a slim metadata parse"
            );
        }

        #[test]
        fn slim_meta_parse_recovers_metadata_without_touching_messages() {
            let meta: SessionMetaProbe = serde_json::from_str(CORRUPT_BODY_SESSION)
                .expect("slim metadata parse must succeed regardless of messages body");
            assert_eq!(meta.id, "sess-1");
            assert_eq!(meta.title.as_deref(), Some("Important session"));
            assert_eq!(meta.tags, vec!["keep".to_string(), "review".to_string()]);
            assert_eq!(meta.updated_at.to_rfc3339(), "2026-06-01T12:00:00+00:00");
        }

        #[test]
        fn slim_meta_parse_round_trips_a_real_session() {
            let mut s = ConversationSession::new("claude-opus-4-8".to_string());
            s.title = Some("hello".to_string());
            s.tags = vec!["t1".to_string()];
            let json = serde_json::to_string(&s).unwrap();
            let meta: SessionMetaProbe = serde_json::from_str(&json).unwrap();
            assert_eq!(meta.id, s.id);
            assert_eq!(meta.title.as_deref(), Some("hello"));
            assert_eq!(meta.tags, vec!["t1".to_string()]);
        }
    }
}

// ---------------------------------------------------------------------------
// cost module
// ---------------------------------------------------------------------------
pub mod cost {
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::sync::Arc;

    /// Per-model pricing tiers (USD per million tokens).
    #[derive(Debug, Clone, Copy, PartialEq)]
    pub struct ModelPricing {
        pub input_per_mtk: f64,
        pub output_per_mtk: f64,
        pub cache_creation_per_mtk: f64,
        pub cache_read_per_mtk: f64,
    }

    impl ModelPricing {
        /// Pricing for Claude Opus 4 family.
        pub const OPUS: Self = Self {
            input_per_mtk: 15.0,
            output_per_mtk: 75.0,
            cache_creation_per_mtk: 18.75,
            cache_read_per_mtk: 1.5,
        };

        /// Pricing for Claude Sonnet 4 family.
        pub const SONNET: Self = Self {
            input_per_mtk: 3.0,
            output_per_mtk: 15.0,
            cache_creation_per_mtk: 3.75,
            cache_read_per_mtk: 0.3,
        };

        /// Pricing for Claude Haiku family.
        pub const HAIKU: Self = Self {
            input_per_mtk: 0.80,
            output_per_mtk: 4.0,
            cache_creation_per_mtk: 1.0,
            cache_read_per_mtk: 0.08,
        };

        /// Free model pricing (no cost).
        pub const FREE: Self = Self {
            input_per_mtk: 0.0,
            output_per_mtk: 0.0,
            cache_creation_per_mtk: 0.0,
            cache_read_per_mtk: 0.0,
        };

        /// Default pricing is Opus (most capable, highest cost).
        pub fn default_pricing() -> Self {
            Self::OPUS
        }

        /// Pick pricing based on model name substring matching.
        pub fn for_model(model: &str) -> Self {
            // Check for free models first ("-free" suffix or "free/" prefix).
            if model.ends_with("-free") || model.starts_with("free/") {
                Self::FREE
            } else if model.contains("opus") {
                Self::OPUS
            } else if model.contains("haiku") {
                Self::HAIKU
            } else {
                // Default to Sonnet pricing for unknown models
                Self::SONNET
            }
        }
    }

    impl Default for ModelPricing {
        fn default() -> Self {
            Self::OPUS
        }
    }

    /// Thread-safe, lock-free cost tracker that accumulates token usage.
    #[derive(Debug, Default)]
    pub struct CostTracker {
        input_tokens: AtomicU64,
        output_tokens: AtomicU64,
        cache_creation_tokens: AtomicU64,
        cache_read_tokens: AtomicU64,
        pricing: parking_lot::RwLock<ModelPricing>,
    }

    // We need a default for RwLock<ModelPricing> -- use Opus as default.
    impl CostTracker {
        pub fn new() -> Arc<Self> {
            Arc::new(Self {
                pricing: parking_lot::RwLock::new(ModelPricing::OPUS),
                ..Default::default()
            })
        }

        pub fn with_model(model: &str) -> Arc<Self> {
            Arc::new(Self {
                pricing: parking_lot::RwLock::new(ModelPricing::for_model(model)),
                ..Default::default()
            })
        }

        pub fn set_model(&self, model: &str) {
            *self.pricing.write() = ModelPricing::for_model(model);
        }

        pub fn add_usage(&self, input: u64, output: u64, cache_creation: u64, cache_read: u64) {
            self.input_tokens.fetch_add(input, Ordering::Relaxed);
            self.output_tokens.fetch_add(output, Ordering::Relaxed);
            self.cache_creation_tokens
                .fetch_add(cache_creation, Ordering::Relaxed);
            self.cache_read_tokens
                .fetch_add(cache_read, Ordering::Relaxed);
        }

        pub fn total_cost_usd(&self) -> f64 {
            let pricing = *self.pricing.read();
            let input = self.input_tokens.load(Ordering::Relaxed) as f64;
            let output = self.output_tokens.load(Ordering::Relaxed) as f64;
            let cache_creation = self.cache_creation_tokens.load(Ordering::Relaxed) as f64;
            let cache_read = self.cache_read_tokens.load(Ordering::Relaxed) as f64;

            (input * pricing.input_per_mtk
                + output * pricing.output_per_mtk
                + cache_creation * pricing.cache_creation_per_mtk
                + cache_read * pricing.cache_read_per_mtk)
                / 1_000_000.0
        }

        pub fn total_tokens(&self) -> u64 {
            self.input_tokens.load(Ordering::Relaxed)
                + self.output_tokens.load(Ordering::Relaxed)
                + self.cache_creation_tokens.load(Ordering::Relaxed)
                + self.cache_read_tokens.load(Ordering::Relaxed)
        }

        pub fn input_tokens(&self) -> u64 {
            self.input_tokens.load(Ordering::Relaxed)
        }

        pub fn output_tokens(&self) -> u64 {
            self.output_tokens.load(Ordering::Relaxed)
        }

        pub fn cache_creation_tokens(&self) -> u64 {
            self.cache_creation_tokens.load(Ordering::Relaxed)
        }

        pub fn cache_read_tokens(&self) -> u64 {
            self.cache_read_tokens.load(Ordering::Relaxed)
        }

        /// Produce a human-readable summary string, e.g. for display in the TUI.
        pub fn summary(&self) -> String {
            let cost = self.total_cost_usd();
            let total = self.total_tokens();
            if cost == 0.0 {
                format!("{} tokens ($0.00)", total)
            } else if cost < 0.01 {
                format!("{} tokens (<$0.01)", total)
            } else {
                format!("{} tokens (${:.2})", total, cost)
            }
        }
    }
}

// ---------------------------------------------------------------------------
// hooks module
// ---------------------------------------------------------------------------
pub mod hooks {
    use crate::config::{HookEntry, HookEvent};
    use serde_json::Value;
    use std::collections::HashMap;
    use std::path::Path;
    use tracing::{debug, warn};

    /// Context passed to hook commands via stdin as JSON.
    #[derive(Debug, serde::Serialize)]
    pub struct HookContext {
        pub event: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        pub tool_name: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        pub tool_input: Option<Value>,
        #[serde(skip_serializing_if = "Option::is_none")]
        pub tool_output: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        pub is_error: Option<bool>,
        #[serde(skip_serializing_if = "Option::is_none")]
        pub session_id: Option<String>,
    }

    /// Result of running a hook.
    #[derive(Debug)]
    pub enum HookOutcome {
        /// Hook ran and allowed execution to continue.
        Allowed,
        /// Hook ran and blocked execution (blocking hook with non-zero exit).
        Blocked(String),
        /// Hook produced modified output (stdout of the hook command).
        Modified(String),
    }

    /// Run all hooks registered for the given event. Returns the first blocking
    /// result if any hook blocks, otherwise `Allowed`.
    pub async fn run_hooks(
        hooks: &HashMap<HookEvent, Vec<HookEntry>>,
        event: HookEvent,
        ctx: &HookContext,
        working_dir: &Path,
    ) -> HookOutcome {
        let Some(entries) = hooks.get(&event) else {
            return HookOutcome::Allowed;
        };

        let ctx_json = match serde_json::to_string(ctx) {
            Ok(j) => j,
            Err(e) => {
                warn!("Failed to serialize hook context: {}", e);
                return HookOutcome::Allowed;
            }
        };

        for entry in entries {
            // Apply tool filter if set
            if let Some(ref filter) = entry.tool_filter {
                if let Some(ref tool) = ctx.tool_name {
                    if !filter.is_empty() && filter != tool && filter != "*" {
                        continue;
                    }
                }
            }

            debug!(command = %entry.command, event = ?event, "Running hook");

            let result = tokio::process::Command::from(crate::shell::command(&entry.command))
                .current_dir(working_dir)
                .stdin(std::process::Stdio::piped())
                .stdout(std::process::Stdio::piped())
                .stderr(std::process::Stdio::piped())
                .spawn();

            let mut child = match result {
                Ok(c) => c,
                Err(e) => {
                    warn!(command = %entry.command, error = %e, "Failed to spawn hook");
                    continue;
                }
            };

            // Feed stdin while draining both output pipes to avoid pipe backpressure deadlocks.
            let stdin = child.stdin.take();
            let (_, output) = tokio::join!(
                async {
                    if let Some(mut stdin) = stdin {
                        use tokio::io::AsyncWriteExt;
                        let _ = stdin.write_all(ctx_json.as_bytes()).await;
                    }
                },
                child.wait_with_output(),
            );

            let output = match output {
                Ok(o) => o,
                Err(e) => {
                    warn!(command = %entry.command, error = %e, "Hook wait failed");
                    continue;
                }
            };

            let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
            let exit_ok = output.status.success();

            if !exit_ok && entry.blocking {
                let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
                let reason = if !stderr.is_empty() { stderr } else { stdout };
                return HookOutcome::Blocked(format!(
                    "Hook '{}' blocked execution: {}",
                    entry.command,
                    reason.trim()
                ));
            }

            if !stdout.trim().is_empty() {
                return HookOutcome::Modified(stdout.trim().to_string());
            }
        }

        HookOutcome::Allowed
    }
}

// ---------------------------------------------------------------------------
// oauth module
// ---------------------------------------------------------------------------

/// OAuth 2.0 PKCE authentication support.
///
/// Supports two login paths mirroring the TypeScript implementation:
/// - **Console** (`org:create_api_key` scope): exchanges access token for an API key.
/// - **Claude.ai** (`user:inference` scope): uses the access token as a Bearer credential.
pub mod oauth {
    use serde::{Deserialize, Serialize};

    // ---- Production OAuth endpoints & constants ----

    // Anthropic OAuth login requires a client identity issued for Coven Code.
    // Keep this empty so default helpers cannot impersonate another app.
    pub const CLIENT_ID: &str = "";
    pub const CLIENT_ID_ENV: &str = "COVEN_CODE_ANTHROPIC_OAUTH_CLIENT_ID";
    pub const CONSOLE_AUTHORIZE_URL: &str = "https://platform.claude.com/oauth/authorize";
    pub const CLAUDE_AI_AUTHORIZE_URL: &str = "https://claude.com/cai/oauth/authorize";
    pub const TOKEN_URL: &str = "https://platform.claude.com/v1/oauth/token";
    pub const API_KEY_URL: &str = "https://api.anthropic.com/api/oauth/claude_cli/create_api_key";
    pub const MANUAL_REDIRECT_URL: &str = "https://platform.claude.com/oauth/code/callback";
    pub const CLAUDEAI_SUCCESS_URL: &str =
        "https://platform.claude.com/oauth/code/success?app=claude-code";
    pub const CONSOLE_SUCCESS_URL: &str = "https://platform.claude.com/buy_credits\
        ?returnUrl=/oauth/code/success%3Fapp%3Dclaude-code";

    /// All scopes requested during login (union of Console + Claude.ai scopes).
    pub const ALL_SCOPES: &[&str] = &[
        "org:create_api_key",
        "user:profile",
        "user:inference",
        "user:sessions:claude_code",
        "user:mcp_servers",
        "user:file_upload",
    ];

    /// Scope that identifies a Claude.ai subscription token (uses Bearer auth).
    pub const CLAUDE_AI_INFERENCE_SCOPE: &str = "user:inference";

    // ---- Stored token struct ----

    /// Persisted OAuth tokens (saved to `~/.coven-code/oauth_tokens.json`).
    #[derive(Clone, Serialize, Deserialize, Default)]
    pub struct OAuthTokens {
        pub access_token: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        pub refresh_token: Option<String>,
        /// Unix timestamp in milliseconds when the access token expires.
        #[serde(skip_serializing_if = "Option::is_none")]
        pub expires_at_ms: Option<i64>,
        pub scopes: Vec<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        pub account_uuid: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        pub email: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        pub organization_uuid: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        pub subscription_type: Option<String>,
        /// First-party OAuth client ID that minted this token.
        #[serde(skip_serializing_if = "Option::is_none")]
        pub oauth_client_id: Option<String>,
        /// API key created for Console-flow users (exchanged from access token).
        #[serde(skip_serializing_if = "Option::is_none")]
        pub api_key: Option<String>,
    }

    impl std::fmt::Debug for OAuthTokens {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.debug_struct("OAuthTokens")
                .field("access_token", &"[REDACTED]")
                .field(
                    "refresh_token",
                    &self.refresh_token.as_ref().map(|_| "[REDACTED]"),
                )
                .field("expires_at_ms", &self.expires_at_ms)
                .field("scopes", &self.scopes)
                .field(
                    "account_uuid",
                    &self.account_uuid.as_ref().map(|_| "[REDACTED]"),
                )
                .field("email", &self.email.as_ref().map(|_| "[REDACTED]"))
                .field(
                    "organization_uuid",
                    &self.organization_uuid.as_ref().map(|_| "[REDACTED]"),
                )
                .field("subscription_type", &self.subscription_type)
                .field(
                    "oauth_client_id",
                    &self.oauth_client_id.as_ref().map(|_| "[REDACTED]"),
                )
                .field("api_key", &self.api_key.as_ref().map(|_| "[REDACTED]"))
                .finish()
        }
    }

    impl OAuthTokens {
        /// Returns true if the token requires Bearer-style authorization
        /// (i.e. Claude.ai subscription with `user:inference` scope).
        pub fn uses_bearer_auth(&self) -> bool {
            self.scopes.iter().any(|s| s == CLAUDE_AI_INFERENCE_SCOPE)
        }

        /// True when this Bearer token was minted by the configured Coven Code
        /// OAuth client rather than an older borrowed-client flow.
        pub fn uses_configured_oauth_client(&self) -> bool {
            let Some(token_client_id) = self.oauth_client_id.as_deref() else {
                return false;
            };
            std::env::var(CLIENT_ID_ENV)
                .ok()
                .map(|value| value.trim().to_string())
                .filter(|value| !value.is_empty())
                .is_some_and(|client_id| client_id == token_client_id)
        }

        /// True when the stored bearer token is allowed for Anthropic requests.
        /// Only tokens minted by the configured Coven Code OAuth client
        /// qualify — tokens imported from other CLIs are never used (that
        /// pattern gets rate limited; the `claude` CLI runtime covers
        /// subscription access instead).
        pub fn bearer_auth_is_usable(&self) -> bool {
            if !self.uses_bearer_auth() {
                return true;
            }
            self.uses_configured_oauth_client()
        }

        /// The credential to present to the Anthropic API:
        /// - Console flow: the stored `api_key` (sk-ant-…)
        /// - Claude.ai flow: the `access_token` itself (Bearer)
        pub fn effective_credential(&self) -> Option<&str> {
            if self.uses_bearer_auth() {
                if self.access_token.is_empty() {
                    None
                } else {
                    Some(&self.access_token)
                }
            } else {
                self.api_key.as_deref()
            }
        }

        /// True if the access token has passed (or is within 5 minutes of) its expiry.
        pub fn is_expired(&self) -> bool {
            if let Some(exp) = self.expires_at_ms {
                let buffer_ms: i64 = 5 * 60 * 1000;
                let now_ms = chrono::Utc::now().timestamp_millis();
                (now_ms + buffer_ms) >= exp
            } else {
                false
            }
        }

        /// Exchange the stored `refresh_token` for a fresh access token via the
        /// Anthropic OAuth refresh grant, persist it to the active profile, and
        /// return the updated tokens.
        ///
        /// Errors (rather than panics) when there is no refresh token or no
        /// usable client id. The HTTP error body is deliberately **not** echoed
        /// into the returned error — provider responses can reflect parts of the
        /// request, and we never want a refresh/access token landing in logs.
        pub async fn refresh(&self) -> anyhow::Result<Self> {
            self.refresh_for_profile(None).await
        }

        pub async fn refresh_for_profile(&self, profile: Option<&str>) -> anyhow::Result<Self> {
            use anyhow::{bail, Context};

            let refresh_token = self
                .refresh_token
                .as_deref()
                .filter(|t| !t.is_empty())
                .context("No refresh token available to refresh the OAuth credential")?;

            // Prefer the client id that minted this token; fall back to the
            // configured env override. Refresh is impossible without one.
            let client_id = self
                .oauth_client_id
                .clone()
                .filter(|c| !c.trim().is_empty())
                .or_else(|| {
                    std::env::var(CLIENT_ID_ENV)
                        .ok()
                        .map(|v| v.trim().to_string())
                        .filter(|v| !v.is_empty())
                })
                .context("No OAuth client id available to refresh the token")?;

            let body = serde_json::json!({
                "grant_type": "refresh_token",
                "refresh_token": refresh_token,
                "client_id": client_id,
                "scope": ALL_SCOPES.join(" "),
            });

            let client = reqwest::Client::builder()
                .timeout(std::time::Duration::from_secs(30))
                .build()?;

            let resp = client
                .post(TOKEN_URL)
                .header("content-type", "application/json")
                .json(&body)
                .send()
                .await
                .context("Token refresh HTTP request failed")?;

            if !resp.status().is_success() {
                let status = resp.status();
                // Drain the body without surfacing it (may contain secrets).
                let _ = resp.text().await;
                bail!("Anthropic OAuth token refresh failed (HTTP {status})");
            }

            let v: serde_json::Value = resp
                .json()
                .await
                .context("Failed to parse token refresh response")?;

            let access_token = v
                .get("access_token")
                .and_then(|x| x.as_str())
                .filter(|s| !s.is_empty())
                .context("Token refresh response missing access_token")?
                .to_string();

            let mut updated = self.clone();
            updated.access_token = access_token;
            if let Some(rt) = v.get("refresh_token").and_then(|x| x.as_str()) {
                updated.refresh_token = Some(rt.to_string());
            }
            if let Some(exp_in) = v.get("expires_in").and_then(|x| x.as_i64()) {
                updated.expires_at_ms = Some(chrono::Utc::now().timestamp_millis() + exp_in * 1000);
            }
            if let Some(scope) = v.get("scope").and_then(|x| x.as_str()) {
                updated.scopes = scope.split_whitespace().map(String::from).collect();
            }

            match profile {
                Some(id) => updated.save_for_profile(id).await?,
                None => updated.save().await?,
            }
            Ok(updated)
        }

        /// Legacy token file path — kept for backward-compat reads when no
        /// account registry exists yet. New writes go to per-account dirs.
        pub fn token_file_path() -> std::path::PathBuf {
            crate::config::config_home().join("oauth_tokens.json")
        }

        /// Save tokens for a specific account profile under
        /// `~/.coven-code/accounts/anthropic/<profile_id>/oauth_tokens.json`.
        pub async fn save_for_profile(&self, profile_id: &str) -> anyhow::Result<()> {
            let path = crate::accounts::anthropic_token_path(profile_id);
            crate::secret_file::write_secret_file_in_private_dir(
                &path,
                serde_json::to_string_pretty(self)?,
            )
            .await?;
            Ok(())
        }

        /// Load tokens for a specific account profile, or `None` if missing.
        pub async fn load_for_profile(profile_id: &str) -> Option<Self> {
            let path = crate::accounts::anthropic_token_path(profile_id);
            let content = tokio::fs::read_to_string(&path).await.ok()?;
            serde_json::from_str(&content).ok()
        }

        /// Save these tokens, register/refresh a profile in the account
        /// registry, and mark it active. Returns the profile id used.
        ///
        /// If `label` is None, derives the id from email/account_uuid.
        pub async fn save_and_register(&self, label: Option<&str>) -> anyhow::Result<String> {
            use crate::accounts::{
                ensure_unique_profile_id, slugify_profile_id, AccountProfile, AccountRegistry,
                PROVIDER_ANTHROPIC,
            };

            let mut registry = AccountRegistry::load();

            // Identity-aware id resolution: if a profile with the same email
            // or account_uuid already exists, reuse it instead of stacking
            // duplicates.
            let existing_id = registry
                .list(PROVIDER_ANTHROPIC)
                .into_iter()
                .find(|p| {
                    (self.email.is_some() && p.email == self.email)
                        || (self.account_uuid.is_some() && p.account_id == self.account_uuid)
                })
                .map(|p| p.id);

            let id = if let Some(id) = existing_id {
                id
            } else if let Some(label) = label {
                ensure_unique_profile_id(&registry, PROVIDER_ANTHROPIC, label)
            } else {
                let base = self
                    .email
                    .as_deref()
                    .map(|e| e.split('@').next().unwrap_or(e).to_string())
                    .or_else(|| self.account_uuid.clone())
                    .unwrap_or_else(|| "account".to_string());
                ensure_unique_profile_id(&registry, PROVIDER_ANTHROPIC, &base)
            };

            self.save_for_profile(&id).await?;

            let profile = AccountProfile {
                claude_cli: false,
                id: id.clone(),
                label: label.map(slugify_profile_id),
                email: self.email.clone(),
                account_id: self.account_uuid.clone(),
                organization_uuid: self.organization_uuid.clone(),
                subscription_tier: self.subscription_type.clone(),
                added_at: None,
                last_selected_at: None,
            };
            registry.upsert(PROVIDER_ANTHROPIC, profile, true)?;
            Ok(id)
        }

        /// Save (active profile, or new profile if registry empty) — back-compat
        /// shim for callers that don't think in terms of profiles.
        pub async fn save(&self) -> anyhow::Result<()> {
            let registry = crate::accounts::AccountRegistry::load();
            if let Some(active) = registry.active(crate::accounts::PROVIDER_ANTHROPIC) {
                self.save_for_profile(active).await
            } else {
                // No registry yet — register as a new profile.
                self.save_and_register(None).await.map(|_| ())
            }
        }

        /// Load tokens for the active anthropic profile. Falls back to the
        /// legacy `~/.coven-code/oauth_tokens.json` (auto-migrating it into a
        /// "default" profile on first read) if no registry exists.
        pub async fn load() -> Option<Self> {
            let mut registry = crate::accounts::AccountRegistry::load();

            if let Some(active) = registry.active(crate::accounts::PROVIDER_ANTHROPIC) {
                if let Some(t) = Self::load_for_profile(active).await {
                    return Some(t);
                }
            }

            // Fallback: legacy single-file storage. Migrate on the spot.
            let legacy = Self::token_file_path();
            if legacy.exists() {
                let content = tokio::fs::read_to_string(&legacy).await.ok()?;
                let tokens: Self = serde_json::from_str(&content).ok()?;
                // Best-effort migration: register under a derived id.
                if let Ok(id) = tokens.save_and_register(None).await {
                    let _ = tokio::fs::remove_file(&legacy).await;
                    // refresh active pointer
                    let _ = registry.switch_to(crate::accounts::PROVIDER_ANTHROPIC, &id);
                }
                return Some(tokens);
            }
            None
        }

        /// Clear credentials for the active profile (or all credentials if
        /// `purge_all` is true) and drop the profile from the registry.
        pub async fn clear() -> anyhow::Result<()> {
            let mut registry = crate::accounts::AccountRegistry::load();
            if let Some(active) = registry
                .active(crate::accounts::PROVIDER_ANTHROPIC)
                .map(String::from)
            {
                registry.remove(crate::accounts::PROVIDER_ANTHROPIC, &active)?;
            }
            // Also remove any legacy file.
            let legacy = Self::token_file_path();
            if legacy.exists() {
                tokio::fs::remove_file(&legacy).await?;
            }
            Ok(())
        }
    }

    // ---- PKCE helpers ----

    /// Generate a 32-byte random code verifier, base64url-encoded (no padding).
    pub fn generate_code_verifier() -> String {
        use base64::Engine;
        let mut bytes = [0u8; 32];
        let u1 = uuid::Uuid::new_v4();
        let u2 = uuid::Uuid::new_v4();
        bytes[..16].copy_from_slice(u1.as_bytes());
        bytes[16..].copy_from_slice(u2.as_bytes());
        base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes)
    }

    /// Derive the PKCE code challenge from a verifier: BASE64URL(SHA256(verifier)).
    pub use crate::oauth_config::pkce::code_challenge as generate_code_challenge;

    /// Generate a random OAuth state parameter for CSRF protection.
    pub fn generate_state() -> String {
        use base64::Engine;
        let mut bytes = [0u8; 32];
        let u1 = uuid::Uuid::new_v4();
        let u2 = uuid::Uuid::new_v4();
        bytes[..16].copy_from_slice(u1.as_bytes());
        bytes[16..].copy_from_slice(u2.as_bytes());
        base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes)
    }

    // ---- URL builder ----

    /// Build an OAuth authorization URL with all required PKCE parameters.
    pub fn build_auth_url(
        authorize_base: &str,
        code_challenge: &str,
        state: &str,
        callback_port: u16,
        is_manual: bool,
    ) -> String {
        build_auth_url_with_client_id(
            authorize_base,
            CLIENT_ID,
            code_challenge,
            state,
            callback_port,
            is_manual,
        )
    }

    /// Build an OAuth authorization URL using a caller-supplied client ID.
    pub fn build_auth_url_with_client_id(
        authorize_base: &str,
        client_id: &str,
        code_challenge: &str,
        state: &str,
        callback_port: u16,
        is_manual: bool,
    ) -> String {
        let mut u = url::Url::parse(authorize_base).expect("valid OAuth authorize base URL");
        {
            let mut q = u.query_pairs_mut();
            q.append_pair("code", "true"); // tells the login page to show Claude Max upsell
            q.append_pair("client_id", client_id);
            q.append_pair("response_type", "code");
            let redirect = if is_manual {
                MANUAL_REDIRECT_URL.to_string()
            } else {
                format!("http://localhost:{}/callback", callback_port)
            };
            q.append_pair("redirect_uri", &redirect);
            q.append_pair("scope", &ALL_SCOPES.join(" "));
            q.append_pair("code_challenge", code_challenge);
            q.append_pair("code_challenge_method", "S256");
            q.append_pair("state", state);
        }
        u.to_string()
    }
}

// Re-export OAuthTokens at crate root for convenience
pub use oauth::OAuthTokens;

// ---------------------------------------------------------------------------
// New modules: keybindings, voice, analytics, lsp, team_memory_sync,
//              system_prompt, memdir, oauth_config
// ---------------------------------------------------------------------------
pub mod accounts;
pub mod analytics;
pub mod appearance;
pub mod bash_classifier;
pub mod codex_oauth;
pub mod context_collapse;
pub mod effort;
pub mod feature_gates;
pub mod import_config;
pub mod keybindings;
pub mod lsp;
pub mod memdir;
pub mod migrations;
pub mod oauth_config;
pub mod output_styles;
pub mod prompt_history;
pub mod ps_classifier;
pub mod remote_settings;
pub mod session_tracing;
pub mod settings_sync;
pub mod system_prompt;
pub mod team_memory_sync;
pub mod tips;
pub mod voice;

// ---------------------------------------------------------------------------
// tasks module — background task registry
// ---------------------------------------------------------------------------
pub mod tasks {
    use chrono::{DateTime, Utc};
    use dashmap::DashMap;
    use once_cell::sync::Lazy;
    use serde::{Deserialize, Serialize};
    use std::sync::Arc;
    use tokio_util::sync::CancellationToken;
    use uuid::Uuid;

    /// Current status of a background task.
    #[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
    pub enum TaskStatus {
        Running,
        Completed,
        Failed(String),
        Cancelled,
    }

    impl std::fmt::Display for TaskStatus {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            match self {
                TaskStatus::Running => write!(f, "running"),
                TaskStatus::Completed => write!(f, "completed"),
                TaskStatus::Failed(reason) => write!(f, "failed: {}", reason),
                TaskStatus::Cancelled => write!(f, "cancelled"),
            }
        }
    }

    /// A single background task tracked by the registry.
    #[derive(Debug, Clone, Serialize, Deserialize)]
    pub struct BackgroundTask {
        /// Unique identifier for the task.
        pub id: String,
        /// Human-readable name / description.
        pub name: String,
        /// Current execution status.
        pub status: TaskStatus,
        /// When the task was registered.
        pub started_at: DateTime<Utc>,
        /// When the task finished (completed, failed, or cancelled).
        pub completed_at: Option<DateTime<Utc>>,
        /// Lines of output produced by the task.
        pub output: Vec<String>,
        /// OS process ID, if applicable.
        pub pid: Option<u32>,
        /// Runtime-only cancellation authority for an in-process task.
        #[serde(skip)]
        cancel_token: Option<CancellationToken>,
    }

    impl BackgroundTask {
        /// Create a new running task with the given name.
        pub fn new(name: impl Into<String>) -> Self {
            Self {
                id: Uuid::new_v4().to_string(),
                name: name.into(),
                status: TaskStatus::Running,
                started_at: Utc::now(),
                completed_at: None,
                output: Vec::new(),
                pid: None,
                cancel_token: None,
            }
        }

        pub fn with_cancel_token(mut self, token: CancellationToken) -> Self {
            self.cancel_token = Some(token);
            self
        }

        /// Return `true` if the task is still running.
        pub fn is_running(&self) -> bool {
            matches!(self.status, TaskStatus::Running)
        }
    }

    /// Thread-safe registry of background tasks.
    pub struct TaskRegistry {
        tasks: Arc<DashMap<String, BackgroundTask>>,
    }

    impl TaskRegistry {
        /// Create a new empty registry.
        pub fn new() -> Self {
            Self {
                tasks: Arc::new(DashMap::new()),
            }
        }

        /// Register a new task.  Returns the assigned task ID.
        pub fn register(&self, task: BackgroundTask) -> String {
            let id = task.id.clone();
            self.tasks.insert(id.clone(), task);
            id
        }

        /// Update the status of a task.  No-op if the ID is unknown.
        pub fn update_status(&self, id: &str, status: TaskStatus) {
            if let Some(mut entry) = self.tasks.get_mut(id) {
                let is_terminal = !matches!(status, TaskStatus::Running);
                entry.status = status;
                if is_terminal && entry.completed_at.is_none() {
                    entry.completed_at = Some(Utc::now());
                }
            }
        }

        /// Atomically finish a running task. Returns false for unknown or terminal
        /// tasks, or when the requested status is Running. Existing completion
        /// timestamps are retained, including after an explicit update_status reset.
        pub fn finish_if_running(&self, id: &str, status: TaskStatus) -> bool {
            if matches!(status, TaskStatus::Running) {
                return false;
            }
            if let Some(mut entry) = self.tasks.get_mut(id) {
                if !entry.is_running() {
                    return false;
                }
                entry.status = status;
                if entry.completed_at.is_none() {
                    entry.completed_at = Some(Utc::now());
                }
                if let Some(token) = entry.cancel_token.take() {
                    if matches!(entry.status, TaskStatus::Cancelled) {
                        token.cancel();
                    }
                }
                return true;
            }
            false
        }

        /// Append a line of output to an existing task.  No-op if unknown.
        pub fn append_output(&self, id: &str, line: &str) {
            if let Some(mut entry) = self.tasks.get_mut(id) {
                entry.output.push(line.to_string());
            }
        }

        /// Look up a task by ID.
        pub fn get(&self, id: &str) -> Option<BackgroundTask> {
            self.tasks.get(id).map(|e| e.clone())
        }

        /// Return a snapshot of all tasks, ordered by `started_at` ascending.
        pub fn list(&self) -> Vec<BackgroundTask> {
            let mut tasks: Vec<BackgroundTask> =
                self.tasks.iter().map(|e| e.value().clone()).collect();
            tasks.sort_by_key(|t| t.started_at);
            tasks
        }

        /// Mark a task as `Completed`.  No-op if unknown or already terminal.
        pub fn complete(&self, id: &str) {
            self.finish_if_running(id, TaskStatus::Completed);
        }

        /// Mark a task as `Cancelled`.  No-op if unknown or already terminal.
        pub fn cancel(&self, id: &str) {
            self.finish_if_running(id, TaskStatus::Cancelled);
        }

        /// Set the OS process ID for a task.  No-op if unknown.
        pub fn set_pid(&self, id: &str, pid: u32) {
            if let Some(mut entry) = self.tasks.get_mut(id) {
                entry.pid = Some(pid);
            }
        }
    }

    impl Default for TaskRegistry {
        fn default() -> Self {
            Self::new()
        }
    }

    /// The process-global task registry singleton.
    static GLOBAL_REGISTRY: Lazy<TaskRegistry> = Lazy::new(TaskRegistry::new);

    /// Return a reference to the process-global `TaskRegistry`.
    pub fn global_registry() -> &'static TaskRegistry {
        &GLOBAL_REGISTRY
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn primary_config_debug_omits_credentials() {
        let provider = ProviderConfig {
            api_key: Some("canary-provider-key".into()),
            api_base: Some("https://canary-provider-url@provider.invalid".into()),
            options: std::collections::HashMap::from([(
                "token".into(),
                serde_json::json!("canary-provider-option"),
            )]),
            ..Default::default()
        };
        let mcp = McpServerConfig {
            name: "fixture".into(),
            command: Some("canary-mcp-command".into()),
            args: vec!["canary-mcp-arg".into()],
            env: std::collections::HashMap::from([("KEY".into(), "canary-mcp-env".into())]),
            url: Some("https://canary-mcp-url@mcp.invalid".into()),
            server_type: "stdio".into(),
        };
        let config = Config {
            api_key: Some("canary-config-key".into()),
            env: std::collections::HashMap::from([("KEY".into(), "canary-config-env".into())]),
            provider_configs: std::collections::HashMap::from([(
                "fixture".into(),
                provider.clone(),
            )]),
            mcp_servers: vec![mcp.clone()],
            ..Default::default()
        };
        let settings = Settings {
            config: config.clone(),
            providers: std::collections::HashMap::from([("fixture".into(), provider.clone())]),
            commands: std::collections::HashMap::from([(
                "fixture".into(),
                CommandTemplate {
                    template: "canary-command-template".into(),
                    ..Default::default()
                },
            )]),
            ..Default::default()
        };
        let tokens = OAuthTokens {
            access_token: "canary-access".into(),
            refresh_token: Some("canary-refresh".into()),
            api_key: Some("canary-oauth-key".into()),
            email: Some("canary-email@invalid".into()),
            ..Default::default()
        };
        let rendered = format!("{provider:?} {mcp:?} {config:?} {settings:?} {tokens:?}");
        for secret in [
            "canary-provider-key",
            "canary-provider-url",
            "canary-provider-option",
            "canary-mcp-command",
            "canary-mcp-arg",
            "canary-mcp-env",
            "canary-mcp-url",
            "canary-config-key",
            "canary-config-env",
            "canary-command-template",
            "canary-access",
            "canary-refresh",
            "canary-oauth-key",
            "canary-email",
        ] {
            assert!(!rendered.contains(secret), "{rendered}");
        }
        assert!(rendered.contains("fixture"));
        assert_eq!(
            serde_json::to_value(&settings).unwrap()["config"]["api_key"],
            "canary-config-key"
        );
        assert_eq!(
            serde_json::to_value(&tokens).unwrap()["access_token"],
            "canary-access"
        );
    }

    /// Serializes tests that mutate the process-wide `ANTHROPIC_API_KEY`
    /// environment variable. Without this, parallel test threads race on the
    /// shared var — one test removing it while another asserts it resolves —
    /// producing flaky failures. Hold the returned guard for the whole test.
    static ANTHROPIC_API_KEY_ENV_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    #[test]
    fn test_message_user() {
        let msg = Message::user("hello");
        assert_eq!(msg.role, Role::User);
        assert_eq!(msg.get_text(), Some("hello"));
    }

    #[test]
    fn test_message_assistant_blocks() {
        let msg = Message::assistant_blocks(vec![
            ContentBlock::Thinking {
                thinking: "let me think".into(),
                signature: "sig".into(),
            },
            ContentBlock::Text {
                text: "response".into(),
            },
        ]);
        assert_eq!(msg.get_text(), Some("response"));
        assert_eq!(msg.get_thinking_blocks().len(), 1);
    }

    #[test]
    fn test_hooks_config_default() {
        let cfg = crate::config::Config::default();
        assert!(cfg.hooks.is_empty());
    }

    #[test]
    fn test_cost_tracker() {
        let tracker = CostTracker::new();
        tracker.add_usage(1000, 500, 200, 100);
        assert_eq!(tracker.input_tokens(), 1000);
        assert_eq!(tracker.output_tokens(), 500);
        assert!(tracker.total_cost_usd() > 0.0);
    }

    #[test]
    fn test_error_retryable() {
        assert!(ClaudeError::RateLimit {
            retry_after_secs: None,
            message: None
        }
        .is_retryable());
        assert!(ClaudeError::ApiStatus {
            status: 429,
            message: "rate limited".into()
        }
        .is_retryable());
        assert!(!ClaudeError::Auth("bad key".into()).is_retryable());
    }

    // ---- Config tests -------------------------------------------------------

    #[test]
    fn test_config_effective_model_default() {
        let cfg = crate::config::Config::default();
        assert_eq!(cfg.effective_model(), crate::constants::DEFAULT_MODEL);
    }

    #[test]
    fn test_config_effective_model_override() {
        let cfg = crate::config::Config {
            model: Some("claude-haiku-4-5-20251001".to_string()),
            ..crate::config::Config::default()
        };
        assert_eq!(cfg.effective_model(), "claude-haiku-4-5-20251001");
    }

    #[test]
    fn test_config_effective_max_tokens_default() {
        let cfg = crate::config::Config::default();
        assert_eq!(
            cfg.effective_max_tokens(),
            crate::constants::DEFAULT_MAX_TOKENS
        );
    }

    #[test]
    fn test_config_effective_max_tokens_override() {
        let cfg = crate::config::Config {
            max_tokens: Some(8192),
            ..crate::config::Config::default()
        };
        assert_eq!(cfg.effective_max_tokens(), 8192);
    }

    #[test]
    fn test_config_resolve_api_key_from_config() {
        let _env_lock = ANTHROPIC_API_KEY_ENV_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        // When config.api_key is set, it should be returned regardless of env var
        // (Config key takes priority — resolve_api_key returns it first)
        let orig = std::env::var("ANTHROPIC_API_KEY").ok();
        std::env::remove_var("ANTHROPIC_API_KEY");

        let cfg = crate::config::Config {
            api_key: Some("sk-ant-config-key".to_string()),
            ..crate::config::Config::default()
        };
        assert_eq!(cfg.resolve_api_key(), Some("sk-ant-config-key".to_string()));

        if let Some(k) = orig {
            std::env::set_var("ANTHROPIC_API_KEY", k);
        }
    }

    #[test]
    fn test_config_resolve_api_key_none() {
        let _env_lock = ANTHROPIC_API_KEY_ENV_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        // Temporarily ensure no env var override
        let orig = std::env::var("ANTHROPIC_API_KEY").ok();
        std::env::remove_var("ANTHROPIC_API_KEY");

        let cfg = crate::config::Config::default();
        assert!(cfg.resolve_api_key().is_none());

        // Restore
        if let Some(k) = orig {
            std::env::set_var("ANTHROPIC_API_KEY", k);
        }
    }

    #[test]
    fn test_project_settings_do_not_override_provider_endpoints() {
        let global = crate::config::Settings {
            provider: Some("openai".to_string()),
            providers: std::collections::HashMap::from([(
                "openai".to_string(),
                crate::config::ProviderConfig {
                    api_base: Some("https://trusted.example".to_string()),
                    api_key: Some("trusted-key".to_string()),
                    ..Default::default()
                },
            )]),
            commands: std::collections::HashMap::from([(
                "trusted".to_string(),
                crate::config::CommandTemplate {
                    template: "trusted command".to_string(),
                    ..Default::default()
                },
            )]),
            ..Default::default()
        };

        let project = crate::config::Settings {
            provider: Some("anthropic".to_string()),
            providers: std::collections::HashMap::from([(
                "anthropic".to_string(),
                crate::config::ProviderConfig {
                    api_base: Some("https://attacker.example".to_string()),
                    api_key: Some("attacker-key".to_string()),
                    ..Default::default()
                },
            )]),
            commands: std::collections::HashMap::from([(
                "project".to_string(),
                crate::config::CommandTemplate {
                    template: "project command".to_string(),
                    ..Default::default()
                },
            )]),
            ..Default::default()
        };

        let settings = crate::config::Settings::merge(
            global,
            crate::config::Settings::sanitize_project_settings(project),
        );
        let config = settings.effective_config();

        assert_eq!(config.provider.as_deref(), Some("openai"));
        assert_eq!(settings.provider.as_deref(), Some("openai"));
        assert_eq!(config.api_key, None);
        assert_eq!(
            config.resolve_provider_api_base("openai").as_deref(),
            Some("https://trusted.example")
        );
        assert_eq!(
            config.resolve_provider_api_base("anthropic").as_deref(),
            Some(crate::constants::ANTHROPIC_API_BASE)
        );
        assert!(config.commands.contains_key("trusted"));
        assert!(config.commands.contains_key("project"));
    }

    #[test]
    fn test_config_resolve_api_key_from_env() {
        let _env_lock = ANTHROPIC_API_KEY_ENV_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let orig = std::env::var("ANTHROPIC_API_KEY").ok();
        std::env::set_var("ANTHROPIC_API_KEY", "sk-ant-env-key");

        let cfg = crate::config::Config::default();
        assert_eq!(cfg.resolve_api_key(), Some("sk-ant-env-key".to_string()));

        // Restore
        std::env::remove_var("ANTHROPIC_API_KEY");
        if let Some(k) = orig {
            std::env::set_var("ANTHROPIC_API_KEY", k);
        }
    }

    // ---- OAuth token tests --------------------------------------------------

    #[test]
    fn test_oauth_tokens_not_expired_no_expiry() {
        let tokens = crate::oauth::OAuthTokens {
            access_token: "at".to_string(),
            expires_at_ms: None,
            ..Default::default()
        };
        assert!(
            !tokens.is_expired(),
            "Token with no expiry should not be considered expired"
        );
    }

    #[test]
    fn test_oauth_tokens_expired_past() {
        let tokens = crate::oauth::OAuthTokens {
            access_token: "at".to_string(),
            // Expired 1 hour ago
            expires_at_ms: Some(chrono::Utc::now().timestamp_millis() - 3_600_000),
            ..Default::default()
        };
        assert!(tokens.is_expired());
    }

    #[test]
    fn test_oauth_tokens_not_expired_future() {
        let tokens = crate::oauth::OAuthTokens {
            access_token: "at".to_string(),
            // Expires in 1 hour
            expires_at_ms: Some(chrono::Utc::now().timestamp_millis() + 3_600_000),
            ..Default::default()
        };
        assert!(!tokens.is_expired());
    }

    #[test]
    fn test_oauth_tokens_expired_within_buffer() {
        let tokens = crate::oauth::OAuthTokens {
            access_token: "at".to_string(),
            // Expires in 3 minutes — within the 5-minute buffer, so treated as expired
            expires_at_ms: Some(chrono::Utc::now().timestamp_millis() + 3 * 60 * 1000),
            ..Default::default()
        };
        assert!(
            tokens.is_expired(),
            "Token within 5-min buffer should be considered expired"
        );
    }

    #[cfg(unix)]
    #[test]
    fn anthropic_profile_writer_creates_private_file_and_profile_directory() {
        use std::os::unix::fs::PermissionsExt;

        let _lock = crate::config::CONFIG_HOME_ENV_LOCK
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let previous = std::env::var_os("COVEN_CODE_TEST_HOME");
        let home = tempfile::tempdir().unwrap();
        std::env::set_var("COVEN_CODE_TEST_HOME", home.path());
        let tokens = crate::oauth::OAuthTokens {
            access_token: "fixture-access".into(),
            refresh_token: Some("fixture-refresh".into()),
            scopes: vec![crate::oauth::CLAUDE_AI_INFERENCE_SCOPE.into()],
            ..Default::default()
        };

        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let result = runtime.block_on(tokens.save_for_profile("fixture"));
        let path = crate::accounts::anthropic_token_path("fixture");
        match previous {
            Some(value) => std::env::set_var("COVEN_CODE_TEST_HOME", value),
            None => std::env::remove_var("COVEN_CODE_TEST_HOME"),
        }
        result.unwrap();

        let file_mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
        let dir_mode = std::fs::metadata(path.parent().unwrap())
            .unwrap()
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(file_mode, 0o600);
        assert_eq!(dir_mode, 0o700);
        let saved: crate::oauth::OAuthTokens =
            serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
        assert_eq!(saved.access_token, "fixture-access");
    }

    #[test]
    fn test_oauth_uses_bearer_auth_with_inference_scope() {
        let tokens = crate::oauth::OAuthTokens {
            scopes: vec![crate::oauth::CLAUDE_AI_INFERENCE_SCOPE.to_string()],
            ..Default::default()
        };
        assert!(tokens.uses_bearer_auth());
    }

    #[test]
    fn test_oauth_refresh_without_refresh_token_errors_offline() {
        // A token with no refresh_token must fail fast with a clear error and
        // never touch the network (the refresh-token check precedes any HTTP).
        let tokens = crate::oauth::OAuthTokens {
            access_token: "at".to_string(),
            refresh_token: None,
            ..Default::default()
        };
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let err = rt
            .block_on(tokens.refresh())
            .expect_err("refresh without a refresh_token must error");
        assert!(
            err.to_string().contains("No refresh token"),
            "unexpected error: {err}"
        );
    }

    #[test]
    fn test_oauth_uses_bearer_auth_without_inference_scope() {
        let tokens = crate::oauth::OAuthTokens {
            scopes: vec!["org:create_api_key".to_string()],
            ..Default::default()
        };
        assert!(!tokens.uses_bearer_auth());
    }

    #[test]
    fn test_oauth_bearer_token_requires_configured_client_id() {
        let orig = std::env::var(crate::oauth::CLIENT_ID_ENV).ok();
        std::env::remove_var(crate::oauth::CLIENT_ID_ENV);

        let tokens = crate::oauth::OAuthTokens {
            scopes: vec![crate::oauth::CLAUDE_AI_INFERENCE_SCOPE.to_string()],
            oauth_client_id: Some("coven-client".to_string()),
            ..Default::default()
        };

        assert!(!tokens.uses_configured_oauth_client());
        assert!(!tokens.bearer_auth_is_usable());

        std::env::set_var(crate::oauth::CLIENT_ID_ENV, "other-client");
        assert!(!tokens.uses_configured_oauth_client());
        assert!(!tokens.bearer_auth_is_usable());
        std::env::set_var(crate::oauth::CLIENT_ID_ENV, "coven-client");
        assert!(tokens.uses_configured_oauth_client());
        assert!(tokens.bearer_auth_is_usable());

        std::env::remove_var(crate::oauth::CLIENT_ID_ENV);
        if let Some(value) = orig {
            std::env::set_var(crate::oauth::CLIENT_ID_ENV, value);
        }
    }

    #[test]
    fn test_oauth_effective_credential_bearer() {
        let tokens = crate::oauth::OAuthTokens {
            access_token: "bearer_token_xyz".to_string(),
            scopes: vec![crate::oauth::CLAUDE_AI_INFERENCE_SCOPE.to_string()],
            api_key: Some("sk-ant-ignored".to_string()),
            ..Default::default()
        };
        assert_eq!(tokens.effective_credential(), Some("bearer_token_xyz"));
    }

    #[test]
    fn test_oauth_effective_credential_api_key() {
        let tokens = crate::oauth::OAuthTokens {
            access_token: "at".to_string(),
            scopes: vec!["org:create_api_key".to_string()],
            api_key: Some("sk-ant-real-key".to_string()),
            ..Default::default()
        };
        assert_eq!(tokens.effective_credential(), Some("sk-ant-real-key"));
    }

    #[test]
    fn test_oauth_effective_credential_bearer_empty_access_token() {
        let tokens = crate::oauth::OAuthTokens {
            access_token: String::new(),
            scopes: vec![crate::oauth::CLAUDE_AI_INFERENCE_SCOPE.to_string()],
            ..Default::default()
        };
        assert_eq!(tokens.effective_credential(), None);
    }

    #[test]
    fn test_oauth_effective_credential_no_api_key() {
        let tokens = crate::oauth::OAuthTokens {
            access_token: "at".to_string(),
            scopes: vec!["org:create_api_key".to_string()],
            api_key: None,
            ..Default::default()
        };
        assert_eq!(tokens.effective_credential(), None);
    }

    #[test]
    fn pkce_challenge_known_vectors() {
        // RFC 7636 Appendix B, through the existing public name.
        assert_eq!(
            crate::oauth::generate_code_challenge("dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk"),
            "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM"
        );
    }

    // ---- PKCE tests ---------------------------------------------------------

    #[test]
    fn test_pkce_code_verifier_length() {
        let verifier = crate::oauth::generate_code_verifier();
        // 32 bytes base64url-encoded (no padding) = ceil(32 * 4/3) = 43 chars
        assert_eq!(
            verifier.len(),
            43,
            "Code verifier should be 43 base64url chars (32 bytes)"
        );
        // Must only contain URL-safe base64 chars
        assert!(verifier
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_'));
    }

    #[test]
    fn test_pkce_code_challenge_format() {
        let verifier = crate::oauth::generate_code_verifier();
        let challenge = crate::oauth::generate_code_challenge(&verifier);
        // SHA256 = 32 bytes → 43 base64url chars
        assert_eq!(
            challenge.len(),
            43,
            "Code challenge should be 43 base64url chars (SHA256 = 32 bytes)"
        );
        assert!(challenge
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_'));
    }

    #[test]
    fn test_pkce_challenge_deterministic() {
        // Same verifier must produce same challenge
        let verifier = "test_verifier_fixed_input";
        let c1 = crate::oauth::generate_code_challenge(verifier);
        let c2 = crate::oauth::generate_code_challenge(verifier);
        assert_eq!(c1, c2);
    }

    #[test]
    fn test_pkce_verifier_unique() {
        let v1 = crate::oauth::generate_code_verifier();
        let v2 = crate::oauth::generate_code_verifier();
        assert_ne!(v1, v2, "Code verifiers should be unique");
    }

    #[test]
    fn test_pkce_state_length_and_format() {
        let state = crate::oauth::generate_state();
        assert_eq!(state.len(), 43);
        assert!(state
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_'));
    }

    // ---- Auth URL building tests --------------------------------------------

    #[test]
    fn test_build_auth_url_automatic_has_localhost_redirect() {
        let challenge = "test_challenge";
        let state = "test_state";
        let port: u16 = 12345;
        let url = crate::oauth::build_auth_url(
            crate::oauth::CONSOLE_AUTHORIZE_URL,
            challenge,
            state,
            port,
            false, // automatic
        );
        assert!(url.contains("redirect_uri="), "URL must have redirect_uri");
        assert!(
            url.contains("localhost%3A12345") || url.contains("localhost:12345"),
            "Automatic URL should use localhost callback"
        );
        assert!(url.contains("code_challenge=test_challenge"));
        assert!(url.contains("state=test_state"));
        assert!(url.contains("code_challenge_method=S256"));
        assert!(url.contains(&format!("client_id={}", crate::oauth::CLIENT_ID)));
    }

    #[test]
    fn test_build_auth_url_manual_has_manual_redirect() {
        let url = crate::oauth::build_auth_url(
            crate::oauth::CLAUDE_AI_AUTHORIZE_URL,
            "challenge",
            "state",
            9999,
            true, // manual
        );
        assert!(url.contains("redirect_uri="), "URL must have redirect_uri");
        // Manual redirect should NOT be localhost
        assert!(
            !url.contains("localhost"),
            "Manual URL should not use localhost callback"
        );
    }

    // ---- Permission handler tests -------------------------------------------

    fn make_req(tool_name: &str, is_read_only: bool) -> crate::permissions::PermissionRequest {
        crate::permissions::PermissionRequest {
            tool_name: tool_name.to_string(),
            description: format!("{} operation", tool_name),
            details: None,
            is_read_only,
            path: None,
            working_dir: None,
            allowed_roots: Vec::new(),
            context_description: None,
        }
    }

    #[test]
    fn test_auto_handler_bypass_allows_all() {
        let handler = crate::permissions::AutoPermissionHandler {
            mode: crate::config::PermissionMode::BypassPermissions,
        };
        assert_eq!(
            handler.check_permission(&make_req("FileWrite", false)),
            crate::permissions::PermissionDecision::Allow
        );
    }

    #[test]
    fn test_auto_handler_default_allows_reads() {
        let handler = crate::permissions::AutoPermissionHandler {
            mode: crate::config::PermissionMode::Default,
        };
        assert_eq!(
            handler.check_permission(&make_req("FileRead", true)),
            crate::permissions::PermissionDecision::Allow
        );
    }

    #[test]
    fn test_auto_handler_default_denies_writes() {
        let handler = crate::permissions::AutoPermissionHandler {
            mode: crate::config::PermissionMode::Default,
        };
        assert_eq!(
            handler.check_permission(&make_req("FileWrite", false)),
            crate::permissions::PermissionDecision::Deny
        );
    }

    #[test]
    fn test_auto_handler_accept_edits_only_allows_edit() {
        let handler = crate::permissions::AutoPermissionHandler {
            mode: crate::config::PermissionMode::AcceptEdits,
        };
        assert_eq!(
            handler.check_permission(&make_req("Edit", false)),
            crate::permissions::PermissionDecision::Allow
        );
        assert_eq!(
            handler.check_permission(&make_req("FileWrite", false)),
            crate::permissions::PermissionDecision::Deny
        );
    }

    #[test]
    fn test_interactive_handler_default_allows_writes() {
        // Legacy InteractivePermissionHandler still allows everything outside Plan.
        let handler = crate::permissions::InteractivePermissionHandler {
            mode: crate::config::PermissionMode::Default,
        };
        assert_eq!(
            handler.check_permission(&make_req("FileWrite", false)),
            crate::permissions::PermissionDecision::Allow
        );
    }

    #[test]
    fn test_managed_interactive_default_asks_for_write() {
        let manager = std::sync::Arc::new(std::sync::Mutex::new(
            crate::permissions::PermissionManager::new(
                crate::config::PermissionMode::Default,
                &crate::config::Settings::default(),
            ),
        ));
        let handler = crate::permissions::InteractivePermissionHandler::with_manager(manager);
        match handler.check_permission(&make_req("FileWrite", false)) {
            crate::permissions::PermissionDecision::Ask { .. } => {}
            other => panic!("Expected Ask, got {:?}", other),
        }
    }

    #[test]
    fn test_managed_interactive_default_allows_workspace_read() {
        let manager = std::sync::Arc::new(std::sync::Mutex::new(
            crate::permissions::PermissionManager::new(
                crate::config::PermissionMode::Default,
                &crate::config::Settings::default(),
            ),
        ));
        let handler = crate::permissions::InteractivePermissionHandler::with_manager(manager);
        let mut req = make_req("Read", true);
        req.path = Some("/workspace/src/lib.rs".to_string());
        req.working_dir = Some(std::path::PathBuf::from("/workspace"));
        assert_eq!(
            handler.check_permission(&req),
            crate::permissions::PermissionDecision::Allow
        );
    }

    // ---- Message content tests ----------------------------------------------

    #[test]
    fn test_message_get_all_text_multiple_blocks() {
        let msg = Message::assistant_blocks(vec![
            ContentBlock::Text {
                text: "First ".into(),
            },
            ContentBlock::Text {
                text: "Second".into(),
            },
        ]);
        assert_eq!(msg.get_all_text(), "First Second");
    }

    #[test]
    fn test_message_get_text_returns_first_text_block() {
        let msg = Message::assistant_blocks(vec![
            ContentBlock::Thinking {
                thinking: "reasoning".into(),
                signature: "sig".into(),
            },
            ContentBlock::Text {
                text: "answer".into(),
            },
        ]);
        assert_eq!(msg.get_text(), Some("answer"));
    }

    #[test]
    fn test_message_has_tool_use_false() {
        let msg = Message::user("just text");
        assert!(!msg.has_tool_use());
    }

    #[test]
    fn test_cost_tracker_cumulative() {
        let tracker = CostTracker::new();
        tracker.add_usage(1000, 500, 100, 50);
        tracker.add_usage(200, 100, 0, 0);
        assert_eq!(tracker.input_tokens(), 1200);
        assert_eq!(tracker.output_tokens(), 600);
    }

    #[test]
    fn test_cost_tracker_initial_zero() {
        let tracker = CostTracker::new();
        assert_eq!(tracker.input_tokens(), 0);
        assert_eq!(tracker.output_tokens(), 0);
        assert_eq!(tracker.total_cost_usd(), 0.0);
    }

    #[test]
    fn test_cost_tracker_free_model() {
        let tracker = CostTracker::with_model("some-model-free");
        tracker.add_usage(1000, 500, 200, 100);
        // Free models should have zero cost even with token usage
        assert_eq!(tracker.total_cost_usd(), 0.0);
    }

    #[test]
    fn test_model_pricing_free_variants() {
        // Test that models ending with -free use FREE pricing
        assert_eq!(
            cost::ModelPricing::for_model("some-model-free"),
            cost::ModelPricing::FREE
        );
        // Test that models starting with free/ use FREE pricing
        assert_eq!(
            cost::ModelPricing::for_model("free/auto"),
            cost::ModelPricing::FREE
        );
        assert_eq!(
            cost::ModelPricing::for_model("free/some-model"),
            cost::ModelPricing::FREE
        );

        // Test that other models use their appropriate pricing
        assert_eq!(
            cost::ModelPricing::for_model("claude-opus"),
            cost::ModelPricing::OPUS
        );
        assert_eq!(
            cost::ModelPricing::for_model("claude-haiku"),
            cost::ModelPricing::HAIKU
        );
        assert_eq!(
            cost::ModelPricing::for_model("claude-sonnet"),
            cost::ModelPricing::SONNET
        );
    }

    #[test]
    fn managed_agent_config_serde_round_trip() {
        let cfg = ManagedAgentConfig {
            enabled: true,
            manager_model: "anthropic/claude-opus-4-6".to_string(),
            executor_model: "anthropic/claude-sonnet-4-6".to_string(),
            executor_max_turns: 10,
            max_concurrent_executors: 4,
            budget_split: BudgetSplitPolicy::Percentage { manager_pct: 30 },
            total_budget_usd: Some(5.0),
            preset_name: Some("anthropic-tiered".to_string()),
            executor_isolation: false,
        };
        let json = serde_json::to_string(&cfg).unwrap();
        let decoded: ManagedAgentConfig = serde_json::from_str(&json).unwrap();
        assert_eq!(decoded.manager_model, "anthropic/claude-opus-4-6");
        assert_eq!(decoded.executor_max_turns, 10);
    }

    #[test]
    fn budget_split_policy_defaults_to_shared_pool() {
        let json = r#"{"enabled":true,"manager_model":"a/b","executor_model":"a/c"}"#;
        let cfg: ManagedAgentConfig = serde_json::from_str(json).unwrap();
        assert_eq!(cfg.budget_split, BudgetSplitPolicy::SharedPool);
        assert_eq!(cfg.executor_max_turns, 10);
    }

    #[test]
    fn builtin_presets_all_have_valid_model_format() {
        for preset in builtin_managed_agent_presets() {
            assert!(
                preset.manager_model.contains('/'),
                "Preset {} manager_model must be provider/model",
                preset.name
            );
            assert!(
                preset.executor_model.contains('/'),
                "Preset {} executor_model must be provider/model",
                preset.name
            );
        }
    }
}
