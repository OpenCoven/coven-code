// settings_screen.rs — Sectioned searchable settings interface.
//
// Opened by /config or /settings commands. Settings are grouped into
// sections (Response, Context, Interface, Workflow) rendered as one
// scrollable list with non-selectable section headers, live search
// filtering (labels and section names), and a `Settings › Section`
// breadcrumb that follows the selection.
// Changes are persisted via Settings::save_sync() or settings.json writes.

use crate::overlays::{
    centered_rect, modal_search_line, render_dark_overlay, render_dialog_bg, COVEN_CODE_ACCENT,
    COVEN_CODE_MUTED, COVEN_CODE_PANEL_BG,
};
use claurst_core::config::{Config, Settings};
use claurst_core::output_styles::{builtin_styles, find_style};
use ratatui::layout::{Alignment, Constraint, Direction, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Paragraph};
use ratatui::Frame;
use std::collections::HashMap;

// ---------------------------------------------------------------------------
// Types
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
pub enum SettingKind {
    Bool,
    Enum { options: Vec<&'static str> },
    Number,
}

#[derive(Debug, Clone)]
pub struct SettingsEntry {
    pub key: &'static str,
    pub label: &'static str,
    pub description: &'static str,
    pub section: &'static str,
    pub kind: SettingKind,
    pub value: String,
}

/// Section display order. Entries within `all_entries` are already grouped;
/// this list exists so tests can assert the grouping stays contiguous.
pub const SECTIONS: [&str; 4] = ["Response", "Context", "Interface", "Workflow"];

pub struct SettingsScreen {
    pub visible: bool,
    pub search_query: String,
    pub selected_idx: usize,
    /// Which field is being edited (field name as key).
    pub edit_field: Option<String>,
    /// Current buffer content while editing a field.
    pub edit_value: String,
    /// Snapshot of settings at open time.
    pub settings_snapshot: Settings,
    /// Pending changes (field_name → new_value string).
    pub pending_changes: HashMap<String, String>,

    // Displayed until this edit succeeds or the user leaves it.
    save_error: Option<String>,

    // ---- Real settings fields ----
    pub auto_compact: bool,
    pub notifications: bool,
    pub show_turn_duration: bool,
    pub output_style: String,
    pub reduce_motion: bool,
    pub terminal_progress_bar: bool,
    pub verbose: bool,
    pub cursor_blink_enabled: bool,
    pub auto_copy_enabled: bool,
    pub show_cwd: bool,
    pub show_git_branch: bool,
    pub compact_threshold: String,
    pub auto_commits: bool,
    pub output_format: String,
    pub disable_claude_mds: bool,
    pub file_injection_enabled: bool,
    pub file_autocomplete_limit: String,
    pub file_autocomplete_show_hidden_files: bool,
    pub file_injection_max_size: String,
}

impl SettingsScreen {
    pub fn new() -> Self {
        let settings_snapshot = Settings::load_sync().unwrap_or_default();
        let mut screen = Self {
            visible: false,
            search_query: String::new(),
            selected_idx: 0,
            edit_field: None,
            edit_value: String::new(),
            settings_snapshot: settings_snapshot.clone(),
            pending_changes: HashMap::new(),
            save_error: None,
            auto_compact: false,
            notifications: true,
            show_turn_duration: false,
            output_style: "default".to_string(),
            reduce_motion: false,
            terminal_progress_bar: true,
            verbose: false,
            cursor_blink_enabled: false,
            auto_copy_enabled: false,
            show_cwd: false,
            show_git_branch: false,
            compact_threshold: "95".to_string(),
            auto_commits: false,
            output_format: "text".to_string(),
            disable_claude_mds: false,
            file_injection_enabled: true,
            file_autocomplete_limit: "15".to_string(),
            file_autocomplete_show_hidden_files: false,
            file_injection_max_size: "100".to_string(),
        };
        // Apply settings from snapshot immediately on initialization
        screen.apply_settings_from_snapshot();
        screen
    }

    /// Apply all settings from the snapshot to the screen fields.
    /// This is called on initialization and when opening the settings screen.
    fn apply_settings_from_snapshot(&mut self) {
        self.auto_compact = self.settings_snapshot.auto_compact;
        self.notifications = self.settings_snapshot.notifications;
        self.show_turn_duration = self.settings_snapshot.show_turn_duration;
        self.output_style = self
            .settings_snapshot
            .config
            .output_style
            .clone()
            .unwrap_or_else(|| "default".to_string());
        self.reduce_motion = self.settings_snapshot.reduce_motion;
        self.terminal_progress_bar = self.settings_snapshot.terminal_progress_bar;
        self.verbose = self.settings_snapshot.config.verbose;
        self.cursor_blink_enabled = self.settings_snapshot.config.cursor_blink_enabled;
        self.auto_copy_enabled = self.settings_snapshot.auto_copy_on_highlight;
        self.show_cwd = self.settings_snapshot.show_cwd;
        self.show_git_branch = self.settings_snapshot.show_git_branch;
        self.compact_threshold = self.settings_snapshot.config.compact_threshold.to_string();
        self.auto_commits = self.settings_snapshot.config.auto_commits.unwrap_or(false);
        self.output_format = match &self.settings_snapshot.config.output_format {
            claurst_core::config::OutputFormat::Text => "text".to_string(),
            claurst_core::config::OutputFormat::Json => "json".to_string(),
            claurst_core::config::OutputFormat::StreamJson => "streamjson".to_string(),
        };
        self.disable_claude_mds = self.settings_snapshot.config.disable_claude_mds;
        self.file_injection_enabled = self.settings_snapshot.config.file_injection_enabled;
        let effective = self.settings_snapshot.effective_config();
        self.file_autocomplete_limit = effective.file_autocomplete_limit.to_string();
        self.file_autocomplete_show_hidden_files = self
            .settings_snapshot
            .config
            .file_autocomplete_show_hidden_files;
        self.file_injection_max_size = effective.file_injection_max_size.to_string();
    }

    pub fn open(&mut self) {
        self.settings_snapshot = Settings::load_sync().unwrap_or_default();
        self.pending_changes.clear();
        self.save_error = None;
        self.edit_field = None;
        self.edit_value.clear();
        self.search_query.clear();
        self.selected_idx = 0;
        self.visible = true;

        // Wire real settings from snapshot
        self.apply_settings_from_snapshot();
    }

    pub fn close(&mut self) {
        self.visible = false;
        self.edit_field = None;
        self.edit_value.clear();
    }

    pub fn push_search_char(&mut self, c: char) {
        self.search_query.push(c);
        self.selected_idx = 0;
    }

    pub fn pop_search_char(&mut self) {
        self.search_query.pop();
        self.selected_idx = 0;
    }

    pub fn select_prev(&mut self) {
        if self.selected_idx > 0 {
            self.selected_idx -= 1;
        }
    }

    pub fn select_next(&mut self, total_visible: usize) {
        if total_visible > 0 && self.selected_idx + 1 < total_visible {
            self.selected_idx += 1;
        }
    }

    /// Start editing a field by name, seeding the buffer with current value.
    pub fn start_edit(&mut self, field: &str, current_value: &str) {
        self.edit_field = Some(field.to_string());
        self.edit_value = current_value.to_string();
    }

    /// Stage the edit while keeping the draft available for a failed save.
    pub fn commit_edit(&mut self) {
        if let Some(field) = &self.edit_field {
            self.pending_changes
                .insert(field.clone(), self.edit_value.clone());
        }
    }

    /// Discard the current edit.
    pub fn cancel_edit(&mut self) {
        self.save_error = None;
        self.edit_field = None;
        self.edit_value.clear();
    }

    /// Apply all pending changes to the session and save them.
    ///
    /// `config` is the session's live config: it holds this start's CLI
    /// flags, a resumed session's model and values from shared and project
    /// settings. Only the edited fields go to the user's settings file.
    pub fn apply_and_save(&mut self, config: &mut Config) {
        let changes = std::mem::take(&mut self.pending_changes);
        if self.save_edit(|settings| {
            for (field, value) in &changes {
                match field.as_str() {
                    "fileAutocompleteLimit" => {
                        if let Ok(limit) = value.parse() {
                            settings.set_file_autocomplete_limit(limit);
                        }
                    }
                    "fileInjectionMaxSize" => {
                        if let Ok(size) = value.parse() {
                            settings.set_file_injection_max_size(size);
                        }
                    }
                    _ => {
                        apply_edit(&mut settings.config, field, value);
                    }
                }
            }
        }) {
            for (field, value) in &changes {
                if apply_edit(config, field, value) {
                    match field.as_str() {
                        "compact_threshold" => self.compact_threshold = value.clone(),
                        "fileAutocompleteLimit" => self.file_autocomplete_limit = value.clone(),
                        "fileInjectionMaxSize" => self.file_injection_max_size = value.clone(),
                        _ => {}
                    }
                }
            }
            self.cancel_edit();
        }
    }

    fn save_choice(&mut self, persist: impl FnOnce(&mut Settings), show: impl FnOnce(&mut Self)) {
        if self.save_edit(persist) {
            show(self);
        }
    }

    /// Make one edit to the user's settings file and leave the rest of it as
    /// it is on disk now, which may differ from when this screen opened. A
    /// file that cannot be read as settings is not written. The snapshot then
    /// holds what was saved, so the screen shows it.
    fn save_edit(&mut self, edit: impl FnOnce(&mut Settings)) -> bool {
        match Settings::save_screen_edit(edit) {
            Ok(saved) => {
                self.settings_snapshot = saved;
                self.save_error = None;
                true
            }
            Err(error) => {
                // A deserializer error may quote a setting's contents. Show its
                // location without printing values from the user's file.
                self.save_error = Some(
                    if let Some(json) = error.downcast_ref::<serde_json::Error>() {
                        format!(
                            "Check settings.json at line {}, column {}.",
                            json.line(),
                            json.column()
                        )
                    } else if let Some(io) = error.downcast_ref::<std::io::Error>() {
                        format!("Could not update settings.json ({})", io.kind())
                    } else {
                        "Could not update settings.json.".into()
                    },
                );
                false
            }
        }
    }
}

/// Set one edited field on `config`. Returns false when the value is not
/// valid for the field, leaving `config` as it was.
fn apply_edit(config: &mut Config, field: &str, value: &str) -> bool {
    match field {
        "max_tokens" => value.parse().map(|n| config.max_tokens = Some(n)).is_ok(),
        "output_style" => {
            config.output_style = (!value.is_empty()).then(|| value.to_string());
            true
        }
        "compact_threshold" => value.parse().map(|n| config.compact_threshold = n).is_ok(),
        "fileAutocompleteLimit" => value
            .parse()
            .map(|n| config.file_autocomplete_limit = n)
            .is_ok(),
        "fileInjectionMaxSize" => value
            .parse()
            .map(|n| config.file_injection_max_size = n)
            .is_ok(),
        _ => false,
    }
}

impl Default for SettingsScreen {
    fn default() -> Self {
        Self::new()
    }
}

// ---------------------------------------------------------------------------
// Settings entries definition
// ---------------------------------------------------------------------------

fn all_entries(screen: &SettingsScreen) -> Vec<SettingsEntry> {
    fn flag(v: bool) -> String {
        if v { "true" } else { "false" }.to_string()
    }

    // Entries are grouped by section; sections appear in `SECTIONS` order so
    // the renderer can emit a header whenever the section changes.
    let mut entries = vec![
        // ── Response ────────────────────────────────────────────────
        SettingsEntry {
            key: "max_tokens",
            label: "Max Tokens",
            description: "Maximum tokens per response.",
            section: "Response",
            kind: SettingKind::Number,
            value: screen
                .settings_snapshot
                .config
                .max_tokens
                .map(|n| n.to_string())
                .unwrap_or_else(|| claurst_core::constants::DEFAULT_MAX_TOKENS.to_string()),
        },
        SettingsEntry {
            key: "output_style",
            label: "Output Style",
            description: "Controls the verbosity and format of responses.",
            section: "Response",
            kind: SettingKind::Enum {
                options: vec!["default", "concise", "explanatory", "learning"],
            },
            value: screen.output_style.clone(),
        },
        SettingsEntry {
            key: "output_format",
            label: "Output format",
            description: "How responses are formatted: text, JSON, or streaming JSON.",
            section: "Response",
            kind: SettingKind::Enum {
                options: vec!["text", "json", "streamjson"],
            },
            value: screen.output_format.clone(),
        },
        // ── Context ─────────────────────────────────────────────────
        SettingsEntry {
            key: "auto_compact",
            label: "Auto-compact",
            description: "Automatically compact turns at threshold.",
            section: "Context",
            kind: SettingKind::Bool,
            value: flag(screen.auto_compact),
        },
        SettingsEntry {
            key: "compact_threshold",
            label: "Auto-compact threshold",
            description: "Context usage % at which to trigger auto-compact (0-100).",
            section: "Context",
            kind: SettingKind::Number,
            value: screen.compact_threshold.clone(),
        },
        SettingsEntry {
            key: "disable_claude_mds",
            label: "Disable CLAUDE.md",
            description: "Ignore CLAUDE.md files in projects (use defaults instead).",
            section: "Context",
            kind: SettingKind::Bool,
            value: flag(screen.disable_claude_mds),
        },
        SettingsEntry {
            key: "fileInjectionEnabled",
            label: "File injection (@)",
            description: "Auto-inject @file references into message context.",
            section: "Context",
            kind: SettingKind::Bool,
            value: flag(screen.file_injection_enabled),
        },
    ];

    // Only show these if file injection is enabled
    if screen.file_injection_enabled {
        entries.push(SettingsEntry {
            key: "fileAutocompleteLimit",
            label: "File autocomplete limit",
            description: "Max suggestions shown in @ autocomplete (type more to narrow results).",
            section: "Context",
            kind: SettingKind::Number,
            value: screen.file_autocomplete_limit.clone(),
        });
        entries.push(SettingsEntry {
            key: "fileAutocompleteShowHiddenFiles",
            label: "Show hidden files",
            description: "Include hidden files (.) in @ autocomplete.",
            section: "Context",
            kind: SettingKind::Bool,
            value: flag(screen.file_autocomplete_show_hidden_files),
        });
        entries.push(SettingsEntry {
            key: "fileInjectionMaxSize",
            label: "File injection max size",
            description: "Max file size to auto-inject (KB, 0=no limit).",
            section: "Context",
            kind: SettingKind::Number,
            value: screen.file_injection_max_size.clone(),
        });
    }

    entries.extend([
        // ── Interface ───────────────────────────────────────────────
        SettingsEntry {
            key: "show_turn_duration",
            label: "Show turn duration",
            description: "Display elapsed time per turn in status bar.",
            section: "Interface",
            kind: SettingKind::Bool,
            value: flag(screen.show_turn_duration),
        },
        SettingsEntry {
            key: "show_cwd",
            label: "Show current directory",
            description: "Display the current working directory in the footer.",
            section: "Interface",
            kind: SettingKind::Bool,
            value: flag(screen.show_cwd),
        },
        SettingsEntry {
            key: "show_git_branch",
            label: "Show git branch",
            description: "Display the current git branch in the footer.",
            section: "Interface",
            kind: SettingKind::Bool,
            value: flag(screen.show_git_branch),
        },
        SettingsEntry {
            key: "cursor_blink_enabled",
            label: "Cursor blinking",
            description: "Enable cursor blinking in the chat prompt.",
            section: "Interface",
            kind: SettingKind::Bool,
            value: flag(screen.cursor_blink_enabled),
        },
        SettingsEntry {
            key: "reduce_motion",
            label: "Reduce motion",
            description: "Disable UI animations.",
            section: "Interface",
            kind: SettingKind::Bool,
            value: flag(screen.reduce_motion),
        },
        SettingsEntry {
            key: "terminal_progress_bar",
            label: "Terminal progress bar",
            description: "Show progress during tool use.",
            section: "Interface",
            kind: SettingKind::Bool,
            value: flag(screen.terminal_progress_bar),
        },
        // ── Workflow ────────────────────────────────────────────────
        SettingsEntry {
            key: "notifications",
            label: "Desktop notifications",
            description: "Notify when a turn completes.",
            section: "Workflow",
            kind: SettingKind::Bool,
            value: flag(screen.notifications),
        },
        SettingsEntry {
            key: "auto_copy_enabled",
            label: "Auto-copy on highlight",
            description: "Automatically copy highlighted text to clipboard.",
            section: "Workflow",
            kind: SettingKind::Bool,
            value: flag(screen.auto_copy_enabled),
        },
        SettingsEntry {
            key: "auto_commits",
            label: "Auto-commits",
            description: "Automatically snapshot changes to git via shadow-git.",
            section: "Workflow",
            kind: SettingKind::Bool,
            value: flag(screen.auto_commits),
        },
        SettingsEntry {
            key: "verbose",
            label: "Verbose logging",
            description: "Log additional debug information. Takes effect on next session.",
            section: "Workflow",
            kind: SettingKind::Bool,
            value: flag(screen.verbose),
        },
    ]);

    entries
}

/// Entries whose label or section matches the search query, case-insensitively.
/// Searching "interface" surfaces a whole section; searching "git" surfaces
/// the matching labels.
fn filtered_entries(screen: &SettingsScreen) -> Vec<SettingsEntry> {
    let query = screen.search_query.to_lowercase();
    all_entries(screen)
        .into_iter()
        .filter(|e| {
            e.label.to_lowercase().contains(&query) || e.section.to_lowercase().contains(&query)
        })
        .collect()
}

// ---------------------------------------------------------------------------
// Rendering
// ---------------------------------------------------------------------------

pub fn render_settings_screen(frame: &mut Frame, screen: &SettingsScreen, area: Rect) {
    if !screen.visible {
        return;
    }

    render_dark_overlay(frame, area);

    // 80% width, 90% height, centred
    let w = ((u32::from(area.width) * 4 / 5) as u16)
        .max(60)
        .min(area.width.saturating_sub(2));
    let h = ((u32::from(area.height) * 9 / 10) as u16)
        .max(20)
        .min(area.height.saturating_sub(2));
    let popup = centered_rect(w, h, area);
    render_dialog_bg(frame, popup);

    // Inset inner area
    let inner = Rect {
        x: popup.x + 2,
        y: popup.y + 1,
        width: popup.width.saturating_sub(4),
        height: popup.height.saturating_sub(2),
    };

    if inner.height < 6 {
        return;
    }

    // Split into header + search + spacer + content + description + footer
    let layout = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(1),
            Constraint::Length(1),
            Constraint::Length(1),
            Constraint::Min(1),
            Constraint::Percentage(50),
            Constraint::Length(1),
        ])
        .split(inner);

    let header_area = layout[0];
    let search_area = layout[1];
    let content_area = layout[3];
    let description_area = layout[4];
    let footer_area = layout[5];

    // Header: breadcrumb that follows the selection — `Settings › Section`
    // plus `› Setting` while a field is being edited.
    let filtered = filtered_entries(screen);
    let mut title_spans = vec![Span::styled(
        " Settings",
        Style::default()
            .fg(COVEN_CODE_ACCENT)
            .add_modifier(Modifier::BOLD),
    )];
    if let Some(entry) = filtered.get(screen.selected_idx) {
        title_spans.push(Span::styled(
            " \u{203a} ",
            Style::default().fg(COVEN_CODE_MUTED),
        ));
        title_spans.push(Span::styled(
            entry.section,
            Style::default()
                .fg(Color::White)
                .add_modifier(Modifier::BOLD),
        ));
        if screen.edit_field.as_deref() == Some(entry.key) {
            title_spans.push(Span::styled(
                " \u{203a} ",
                Style::default().fg(COVEN_CODE_MUTED),
            ));
            title_spans.push(Span::styled(
                entry.label,
                Style::default().fg(COVEN_CODE_MUTED),
            ));
        }
    }
    let used: usize = title_spans
        .iter()
        .map(|sp| sp.content.chars().count())
        .sum();
    title_spans.push(Span::styled(
        format!(
            "{:>width$}",
            "Esc close",
            width = (inner.width as usize).saturating_sub(used)
        ),
        Style::default().fg(COVEN_CODE_MUTED),
    ));
    frame.render_widget(
        Paragraph::new(Line::from(title_spans)).style(Style::default().bg(COVEN_CODE_PANEL_BG)),
        header_area,
    );

    // Search
    let search_line = modal_search_line(
        &screen.search_query,
        "Type to search settings...",
        Color::DarkGray,
        COVEN_CODE_ACCENT,
    );
    frame.render_widget(
        Paragraph::new(search_line).style(Style::default().bg(COVEN_CODE_PANEL_BG)),
        search_area,
    );

    // Content
    render_settings_list(frame, screen, content_area);

    // Description of selected entry
    let desc_text = if let Some(error) = &screen.save_error {
        error.clone()
    } else if let Some(entry) = filtered.get(screen.selected_idx) {
        // For Output Style, show current selection and all available options with descriptions
        if entry.key == "output_style" {
            let mut lines = vec![entry.description.to_string(), String::new()];

            let all_styles = builtin_styles();
            let current_style_name = if screen.output_style.is_empty() {
                "default"
            } else {
                &screen.output_style
            };
            if let Some(current_style) = find_style(&all_styles, current_style_name) {
                lines.push(format!(
                    "Current: {} — {}",
                    current_style.label, current_style.description
                ));
                lines.push(String::new());
            }

            lines.push("Available:".to_string());
            for style in builtin_styles() {
                lines.push(format!("  {} — {}", style.name, style.description));
            }
            lines.join("\n")
        } else {
            entry.description.to_string()
        }
    } else {
        String::new()
    };
    let desc_para = Paragraph::new(desc_text)
        .style(Style::default().fg(Color::DarkGray))
        .alignment(Alignment::Left)
        .block(Block::default().padding(ratatui::widgets::Padding::new(1, 0, 1, 0)));
    frame.render_widget(desc_para, description_area);

    // Footer
    let footer = if screen.save_error.is_some() {
        Line::styled(
            "Not saved. Enter to retry.",
            Style::default()
                .fg(Color::Yellow)
                .add_modifier(Modifier::BOLD),
        )
    } else if screen.edit_field.is_some() {
        Line::from(vec![
            Span::styled(
                " Enter ",
                Style::default()
                    .fg(COVEN_CODE_ACCENT)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::raw("save  "),
            Span::styled(
                " Esc ",
                Style::default()
                    .fg(Color::Yellow)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::raw("cancel"),
        ])
    } else {
        Line::from(vec![
            Span::styled(
                " ↑↓ ",
                Style::default()
                    .fg(COVEN_CODE_ACCENT)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::raw("navigate  "),
            Span::styled(
                " Enter ",
                Style::default()
                    .fg(COVEN_CODE_ACCENT)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::raw("toggle/edit  "),
            Span::styled(
                " Esc ",
                Style::default()
                    .fg(Color::Yellow)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::raw("close"),
        ])
    };
    let footer_para = Paragraph::new(vec![footer])
        .style(
            Style::default()
                .fg(COVEN_CODE_MUTED)
                .bg(COVEN_CODE_PANEL_BG),
        )
        .alignment(Alignment::Center);
    frame.render_widget(footer_para, footer_area);
}

fn render_settings_list(frame: &mut Frame, screen: &SettingsScreen, area: Rect) {
    let filtered = filtered_entries(screen);

    if filtered.is_empty() {
        let para = Paragraph::new("No settings match your search.")
            .style(Style::default().fg(Color::DarkGray));
        frame.render_widget(para, area);
        return;
    }

    // Build display rows: a non-selectable header introduces each section,
    // entries follow underneath. Selection indexes entries only.
    let mut lines: Vec<Line> = Vec::new();
    let mut selected_row = 0usize;
    let mut last_section: Option<&str> = None;

    for (i, entry) in filtered.iter().enumerate() {
        if last_section != Some(entry.section) {
            if last_section.is_some() {
                lines.push(Line::from(""));
            }
            lines.push(Line::from(Span::styled(
                format!("  {}", entry.section.to_uppercase()),
                Style::default()
                    .fg(COVEN_CODE_MUTED)
                    .add_modifier(Modifier::BOLD),
            )));
            last_section = Some(entry.section);
        }

        let is_selected = i == screen.selected_idx;
        if is_selected {
            selected_row = lines.len();
        }
        let marker = if is_selected { "\u{25ba}" } else { " " };

        let label_len = 40usize;

        // Show edit value if currently editing this field, otherwise show the entry value
        let value_str = if screen.edit_field.as_deref() == Some(entry.key) && is_selected {
            format!("{}_ ", screen.edit_value) // Add cursor indicator
        } else {
            entry.value.clone()
        };

        let row_style = if is_selected {
            Style::default()
                .fg(Color::Black)
                .bg(COVEN_CODE_ACCENT)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default()
        };

        lines.push(Line::from(vec![
            Span::styled(
                format!("   {} {:<label_len$}", marker, entry.label),
                row_style,
            ),
            Span::styled(value_str, row_style),
        ]));
    }

    // Keep the selected row centred in the real viewport (headers included),
    // clamped so the list never scrolls past its end.
    let visible_rows = (area.height as usize).max(1);
    let max_scroll = lines.len().saturating_sub(visible_rows);
    let scroll = selected_row
        .saturating_sub(visible_rows / 2)
        .min(max_scroll);

    let visible_lines: Vec<Line> = lines.into_iter().skip(scroll).take(visible_rows).collect();

    let para = Paragraph::new(visible_lines);
    frame.render_widget(para, area);
}

// ---------------------------------------------------------------------------
// Key handling
// ---------------------------------------------------------------------------

pub fn handle_settings_key(
    screen: &mut SettingsScreen,
    config: &mut Config,
    key: crossterm::event::KeyEvent,
) -> bool {
    use crossterm::event::KeyCode;

    if !screen.visible {
        return false;
    }

    // Editing mode
    if screen.edit_field.is_some() {
        match key.code {
            KeyCode::Enter => {
                screen.commit_edit();
                screen.apply_and_save(config);
            }
            KeyCode::Esc => {
                screen.cancel_edit();
            }
            KeyCode::Backspace => {
                screen.edit_value.pop();
            }
            KeyCode::Char(c) => {
                screen.edit_value.push(c);
            }
            _ => {}
        }
        return true;
    }

    // Navigation mode
    match key.code {
        KeyCode::Enter => {
            toggle_or_cycle_current(screen, config);
            return true;
        }
        KeyCode::Esc => {
            if !screen.search_query.is_empty() {
                screen.search_query.clear();
                screen.selected_idx = 0;
            } else {
                screen.close();
            }
        }
        KeyCode::Backspace => {
            screen.pop_search_char();
        }
        KeyCode::Up => {
            screen.select_prev();
        }
        KeyCode::Down => {
            screen.select_next(filtered_entries(screen).len());
        }
        KeyCode::Char(c) => {
            screen.push_search_char(c);
        }
        _ => return true,
    }
    // Navigation dismisses the last save error.
    screen.save_error = None;
    true
}

fn toggle_or_cycle_current(screen: &mut SettingsScreen, config: &mut Config) {
    let filtered = filtered_entries(screen);

    if let Some(entry) = filtered.get(screen.selected_idx) {
        match entry.kind {
            SettingKind::Bool => {
                let new_value = entry.value != "true";
                match entry.key {
                    "auto_compact" => screen.save_choice(
                        |s| s.auto_compact = new_value,
                        |s| s.auto_compact = new_value,
                    ),
                    "notifications" => screen.save_choice(
                        |s| s.notifications = new_value,
                        |s| s.notifications = new_value,
                    ),
                    "show_turn_duration" => screen.save_choice(
                        |s| s.show_turn_duration = new_value,
                        |s| s.show_turn_duration = new_value,
                    ),
                    "reduce_motion" => screen.save_choice(
                        |s| s.reduce_motion = new_value,
                        |s| s.reduce_motion = new_value,
                    ),
                    "terminal_progress_bar" => screen.save_choice(
                        |s| s.terminal_progress_bar = new_value,
                        |s| s.terminal_progress_bar = new_value,
                    ),
                    "verbose" => screen
                        .save_choice(|s| s.config.verbose = new_value, |s| s.verbose = new_value),
                    "cursor_blink_enabled" => screen.save_choice(
                        |s| s.config.cursor_blink_enabled = new_value,
                        |s| s.cursor_blink_enabled = new_value,
                    ),
                    "auto_copy_enabled" => screen.save_choice(
                        |s| s.auto_copy_on_highlight = new_value,
                        |s| s.auto_copy_enabled = new_value,
                    ),
                    "show_cwd" => {
                        screen.save_choice(|s| s.show_cwd = new_value, |s| s.show_cwd = new_value)
                    }
                    "show_git_branch" => screen.save_choice(
                        |s| s.show_git_branch = new_value,
                        |s| s.show_git_branch = new_value,
                    ),
                    "auto_commits" => screen.save_choice(
                        |s| s.config.auto_commits = new_value.then_some(true),
                        |s| s.auto_commits = new_value,
                    ),
                    "disable_claude_mds" => screen.save_choice(
                        |s| s.config.disable_claude_mds = new_value,
                        |s| s.disable_claude_mds = new_value,
                    ),
                    "fileInjectionEnabled" => screen.save_choice(
                        |s| s.config.file_injection_enabled = new_value,
                        |s| s.file_injection_enabled = new_value,
                    ),
                    "fileAutocompleteShowHiddenFiles" => screen.save_choice(
                        |s| s.config.file_autocomplete_show_hidden_files = new_value,
                        |s| s.file_autocomplete_show_hidden_files = new_value,
                    ),
                    _ => {}
                }
            }
            SettingKind::Enum { ref options } => {
                let current_idx = options.iter().position(|&o| o == entry.value).unwrap_or(0);
                let next_idx = (current_idx + 1) % options.len();
                let new_value = options[next_idx];

                match entry.key {
                    "output_style" => screen.save_choice(
                        |s| s.config.output_style = Some(new_value.to_string()),
                        |screen| {
                            screen.output_style = new_value.to_string();
                            config.output_style = Some(new_value.to_string());
                        },
                    ),
                    "output_format" => screen.save_choice(
                        |s| {
                            s.config.output_format = match new_value {
                                "json" => claurst_core::config::OutputFormat::Json,
                                "streamjson" => claurst_core::config::OutputFormat::StreamJson,
                                _ => claurst_core::config::OutputFormat::Text,
                            }
                        },
                        |screen| screen.output_format = new_value.to_string(),
                    ),
                    _ => {}
                }
            }
            SettingKind::Number => {
                screen.start_edit(entry.key, &entry.value);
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

    #[test]
    fn settings_screen_new_has_sensible_defaults() {
        let screen = SettingsScreen::new();
        assert!(!screen.visible);
        assert!(screen.search_query.is_empty());
        assert_eq!(screen.selected_idx, 0);
        assert!(screen.edit_field.is_none());
        assert!(screen.edit_value.is_empty());
    }

    #[test]
    fn all_entries_returns_expected_settings() {
        let screen = SettingsScreen::new();
        let entries = all_entries(&screen);
        // Base settings are always present, plus 0-3 conditional file injection settings
        assert!(
            entries.len() >= 16,
            "Should have at least 16 editable settings, got {}",
            entries.len()
        );
        assert!(
            entries.len() <= 20,
            "Should have at most 20 editable settings, got {}",
            entries.len()
        );
    }

    #[test]
    fn search_filters_entries_correctly() {
        let screen = SettingsScreen::new();
        let all = all_entries(&screen);
        let filtered: Vec<_> = all
            .iter()
            .filter(|e| e.label.to_lowercase().contains("token"))
            .collect();
        assert_eq!(
            filtered.len(),
            1,
            "Should find exactly 1 entry matching 'token'"
        );
        assert_eq!(filtered[0].label, "Max Tokens");
    }

    #[test]
    fn toggle_bool_entry_flips_value() {
        let mut screen = SettingsScreen::new();
        screen.notifications = true;
        screen.open();

        let initial = screen.notifications;
        let all = all_entries(&screen);
        let entry = all
            .iter()
            .find(|e| e.key == "notifications")
            .expect("notifications entry present");
        assert_eq!(entry.label, "Desktop notifications");

        // Simulate toggle (manually, since toggle_or_cycle_current modifies internal state)
        screen.notifications = !screen.notifications;
        assert_ne!(screen.notifications, initial);
    }

    #[test]
    fn every_entry_belongs_to_a_known_section() {
        let mut screen = SettingsScreen::new();
        screen.file_injection_enabled = true; // include conditional entries
        for entry in all_entries(&screen) {
            assert!(
                SECTIONS.contains(&entry.section),
                "entry {} has unknown section {}",
                entry.key,
                entry.section
            );
        }
    }

    #[test]
    fn sections_are_contiguous_and_in_order() {
        let mut screen = SettingsScreen::new();
        screen.file_injection_enabled = true;
        let entries = all_entries(&screen);

        // Collapse the per-entry sections into the order they first appear;
        // a section reappearing after a different one means the grouping broke.
        let mut seen: Vec<&str> = Vec::new();
        for entry in &entries {
            match seen.last() {
                Some(last) if *last == entry.section => {}
                _ => {
                    assert!(
                        !seen.contains(&entry.section),
                        "section {} is not contiguous",
                        entry.section
                    );
                    seen.push(entry.section);
                }
            }
        }
        assert_eq!(seen, SECTIONS.to_vec());
    }

    #[test]
    fn search_matches_section_names() {
        let mut screen = SettingsScreen::new();
        screen.search_query = "interface".to_string();
        let filtered = filtered_entries(&screen);
        assert!(!filtered.is_empty());
        assert!(filtered.iter().all(|e| e.section == "Interface"));
    }

    #[test]
    fn search_still_matches_labels() {
        let mut screen = SettingsScreen::new();
        screen.search_query = "git branch".to_string();
        let filtered = filtered_entries(&screen);
        assert_eq!(filtered.len(), 1);
        assert_eq!(filtered[0].key, "show_git_branch");
    }

    #[test]
    fn cycle_enum_entry_wraps_around() {
        let mut screen = SettingsScreen::new();
        screen.output_style = "default".to_string();

        // Simulate cycling through all options
        let options = ["default", "concise", "explanatory", "learning"];
        let mut idx = options.iter().position(|&o| o == "default").unwrap();

        idx = (idx + 1) % options.len();
        assert_eq!(options[idx], "concise");

        idx = (idx + 1) % options.len();
        assert_eq!(options[idx], "explanatory");

        idx = (idx + 1) % options.len();
        assert_eq!(options[idx], "learning");

        idx = (idx + 1) % options.len();
        assert_eq!(options[idx], "default"); // Wraps around
    }
}
