// ConfigTool: get or set Coven Code configuration settings at runtime.
//
// Reads from and persists to ~/.coven-code/settings.json.
// Writes share one permission decision and one field-preserving save path.

use crate::{PermissionLevel, Tool, ToolContext, ToolResult};
use async_trait::async_trait;
use claurst_core::config::{PermissionMode, Settings};
use claurst_core::permissions::PermissionManager;
use serde::Deserialize;
use serde_json::{json, Value};
use std::sync::MutexGuard;

pub struct ConfigTool;

#[derive(Debug, Deserialize)]
struct ConfigInput {
    setting: String,
    value: Option<Value>,
}

enum ConfigEdit<'a> {
    Model(&'a str),
    MaxTokens(u32),
    Verbose(bool),
    PermissionMode(PermissionMode),
    AutoCompact(bool),
}

impl<'a> ConfigEdit<'a> {
    fn parse(key: &str, value: &'a Value) -> Result<Self, String> {
        match key {
            "model" => value
                .as_str()
                .map(Self::Model)
                .ok_or_else(|| "'model' must be a string".into()),
            "max_tokens" => value
                .as_u64()
                .and_then(|n| u32::try_from(n).ok())
                .map(Self::MaxTokens)
                .ok_or_else(|| "'max_tokens' must be an unsigned 32-bit integer".into()),
            "verbose" => value
                .as_bool()
                .map(Self::Verbose)
                .ok_or_else(|| "'verbose' must be true or false".into()),
            "auto_compact" => value
                .as_bool()
                .map(Self::AutoCompact)
                .ok_or_else(|| "'auto_compact' must be true or false".into()),
            "permission_mode" => {
                let mode = match value.as_str() {
                    Some("default") => PermissionMode::Default,
                    Some("accept_edits" | "acceptEdits") => PermissionMode::AcceptEdits,
                    Some("bypass_permissions" | "bypassPermissions") => PermissionMode::BypassPermissions,
                    Some("plan") => PermissionMode::Plan,
                    Some(other) => return Err(format!("Unknown permission_mode '{other}'. Use: default | accept_edits | bypass_permissions | plan")),
                    None => return Err("'permission_mode' must be a string".into()),
                };
                Ok(Self::PermissionMode(mode))
            }
            _ => Err(format!(
                "Unknown setting '{key}'. Use setting='list' to see all supported settings."
            )),
        }
    }

    fn apply(self, settings: &mut Settings) {
        match self {
            Self::Model(model) => settings.config.model = Some(model.to_owned()),
            Self::MaxTokens(limit) => settings.config.max_tokens = Some(limit),
            Self::Verbose(enabled) => settings.config.verbose = enabled,
            Self::PermissionMode(mode) => settings.config.permission_mode = mode,
            Self::AutoCompact(enabled) => settings.config.auto_compact = enabled,
        }
    }
}

// The shared manager tracks live mode switches. Keep the final guard through
// publication so a switch to Plan and a global write have a definite order.
fn config_write_guard(
    ctx: &ToolContext,
) -> Result<Option<MutexGuard<'_, PermissionManager>>, &'static str> {
    let manager = ctx
        .permission_manager
        .as_ref()
        .map(|manager| manager.lock())
        .transpose()
        .map_err(|_| "Permission denied: cannot read the current permission mode")?;
    let plan = match &manager {
        Some(manager) => manager.mode == PermissionMode::Plan,
        None => {
            ctx.permission_mode == PermissionMode::Plan
                || ctx.config.permission_mode == PermissionMode::Plan
        }
    };
    if plan {
        return Err("Permission denied: Plan mode cannot change global settings");
    }
    Ok(manager)
}

static SUPPORTED_SETTINGS: &[(&str, &str)] = &[
    ("model", "LLM model to use (e.g. 'claude-opus-4-8')"),
    ("max_tokens", "Maximum output tokens per response"),
    ("verbose", "Enable verbose logging (true/false)"),
    (
        "permission_mode",
        "Permission mode: default | accept_edits | bypass_permissions | plan",
    ),
    (
        "auto_compact",
        "Auto-compact conversation when context fills (true/false)",
    ),
];

#[async_trait]
impl Tool for ConfigTool {
    fn name(&self) -> &str {
        "Config"
    }

    fn description(&self) -> &str {
        "Get or set Coven configuration settings. Omit 'value' to read the current value. \
         Supported settings: model, max_tokens, verbose, permission_mode, auto_compact. \
         Changes persist to ~/.coven-code/settings.json."
    }

    fn permission_level(&self) -> PermissionLevel {
        PermissionLevel::Write
    }

    fn input_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "setting": {
                    "type": "string",
                    "description": "Setting key (e.g. 'model', 'verbose', 'max_tokens', 'permission_mode')"
                },
                "value": {
                    "description": "New value to set. Omit to read the current value."
                }
            },
            "required": ["setting"]
        })
    }

    async fn execute(&self, input: Value, ctx: &ToolContext) -> ToolResult {
        let params: ConfigInput = match serde_json::from_value(input) {
            Ok(p) => p,
            Err(e) => return ToolResult::error(format!("Invalid input: {}", e)),
        };

        let key = params.setting.trim();

        // List all supported settings
        if key == "list" || key == "help" {
            let lines: Vec<String> = SUPPORTED_SETTINGS
                .iter()
                .map(|(k, d)| format!("  {} — {}", k, d))
                .collect();
            return ToolResult::success(format!("Supported settings:\n{}", lines.join("\n")));
        }

        if let Some(value) = params.value {
            let edit = match ConfigEdit::parse(key, &value) {
                Ok(edit) => edit,
                Err(error) => return ToolResult::error(error),
            };
            if let Err(reason) = config_write_guard(ctx) {
                return ToolResult::error(reason);
            }
            let assignment = format!("{key} = {value}");
            if let Err(error) = ctx.check_permission(
                self.name(),
                &format!("Set global setting {assignment}"),
                false,
            ) {
                return ToolResult::error(error.to_string());
            }
            // The mode and the file may both have changed during approval.
            let _mode = match config_write_guard(ctx) {
                Ok(guard) => guard,
                Err(reason) => return ToolResult::error(reason),
            };
            return match Settings::save_screen_edit(|saved| edit.apply(saved)) {
                Ok(_) => ToolResult::success(assignment),
                Err(error) => ToolResult::error(format!("Failed to save settings: {error}")),
            };
        }

        let settings = match Settings::load().await {
            Ok(settings) => settings,
            Err(error) => return ToolResult::error(format!("Failed to load settings: {error}")),
        };
        match key {
            "model" => {
                ToolResult::success(format!("model = \"{}\"", settings.config.effective_model()))
            }
            "max_tokens" => ToolResult::success(format!(
                "max_tokens = {}",
                settings.config.effective_max_tokens()
            )),
            "verbose" => ToolResult::success(format!("verbose = {}", settings.config.verbose)),
            "auto_compact" => {
                ToolResult::success(format!("auto_compact = {}", settings.config.auto_compact))
            }
            "permission_mode" => ToolResult::success(format!(
                "permission_mode = \"{}\"",
                permission_mode_str(&settings.config.permission_mode)
            )),
            _ => ToolResult::error(format!(
                "Unknown setting '{}'. Use setting='list' to see all supported settings.",
                key
            )),
        }
    }
}

fn permission_mode_str(mode: &PermissionMode) -> &'static str {
    match mode {
        PermissionMode::Default => "default",
        PermissionMode::AcceptEdits => "accept_edits",
        PermissionMode::BypassPermissions => "bypass_permissions",
        PermissionMode::Plan => "plan",
    }
}
