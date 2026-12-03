# Coven Code Configuration Reference

Coven Code is configured through a layered system of JSON files, environment
variables, and command-line flags. This document describes every option.

---

## Configuration File Location

Global settings live at `<engine-home>/settings.json`. The engine home is
`~/.coven/code` when a Coven home exists, otherwise `~/.coven-code`.
`COVEN_HOME` relocates the Coven home; `COVEN_CODE_HOME` explicitly overrides
the engine home. Global settings require **plain JSON**, without comments.

Shared `<coven-home>/settings.json` supplies only `model`, `theme`, and
`permission_mode` defaults when the engine-global values remain at defaults.
Command-line overrides apply after settings loading. Which starts use the
saved permission mode is described under [Permission Modes](#permission-modes).

### Saving an interactive setting

In Classic and Next, saving a field in `/settings` updates that field in the engine-global file. Session-only credentials, CLI overrides, and values inherited from other settings layers stay in the running session.

A failed `/settings` save displays **Not saved. Enter to retry.** A text edit stays open with your input intact. A toggle or choice keeps its last saved value. Correct the JSON in the engine-global `settings.json`, or restore access to read the file and write in its directory, then press Enter on the same setting. The retry reads the current file and applies only your edit.

### Per-project settings

Coven Code walks from the current directory toward its ancestors, checking
`.coven-code/settings.json` before `.coven-code/settings.jsonc` in each directory.
Both project files accept comments. The first existing file stops the search;
an unreadable or invalid file does not fall back to another file or parent.

Project settings are sanitized before merging. Provider routing and credentials,
MCP and LSP server definitions, hooks, hosted-review policy, persisted permission
rules, and `workspace_paths` are discarded from this layer. Configure these
in trusted engine-global settings instead. `permission_mode` is not taken from
this file either: a project file neither sets the mode nor resets the one you
saved.

Merging is field-specific: some lists concatenate and maps merge. Omission does
not always preserve a global value: project defaults can replace fields such as
`theme` and `output_format`. Keep project settings minimal
and verify the effective behavior before relying on a global preference.

---

## Top-level Settings Structure

```json
{
  "version": 1,
  "provider": "anthropic",
  "config": {},
  "providers": {},
  "projects": {},
  "commands": {},
  "formatter": {},
  "agents": {},
  "skills": {},
  "permissionRules": [],
  "enabledPlugins": [],
  "disabledPlugins": [],
  "hasCompletedOnboarding": false
}
```

Most day-to-day options live inside the `config` object. Provider credentials
live in the `providers` map.

When Coven Code saves the engine-global file, it preserves the JSON values of unknown top-level keys, including keys added by a newer version. This does not guarantee preservation of unknown keys inside `config` or other nested objects. Unknown keys from project settings are ignored and never copied into the global file.

---

## Next Appearance

`nextAppearance` changes how the Next renderer (`COVEN_CODE_UI=next`) draws, and nothing else: no value here reaches permissions, providers, identity or stored state. Classic ignores it. An invalid value falls back to its default and stays in the file, and so does any key this version does not know.

| Key | Values | Default | What it does |
|-----|--------|---------|--------------|
| `theme` | `auto`, `dark`, `light` | `auto` | Light or dark colors. `auto` reads `COLORFGBG`; with no answer, Next uses the terminal's own palette. |
| `colorMode` | `auto`, `truecolor`, `256`, `16`, `none` | `auto` | Color capability. `auto` follows `NO_COLOR`, `TERM` and `COLORTERM`; an explicit value overrides `NO_COLOR`. `truecolor` and `256` need a known background: with `theme` set to `auto` and no `COLORFGBG`, Next keeps the terminal's own 16 colors, and a preview says so. |
| `glyphs` | `auto`, `unicode`, `ascii` | `auto` | `auto` uses Unicode under a UTF-8 locale, except CJK locales. |
| `density` | `comfortable`, `compact` | `comfortable` | Blank rows between transcript entries. |
| `layout` | `focus`, `work`, `inspect` | `focus` | Where the inspector sits: closed, on Work, or on Activity. It opens only while the terminal is 120x32 or larger, so a session never starts with its transcript hidden, and it follows a resize until you open, close or turn it yourself. Reverting or resetting a layout preview leaves the inspector as you left it, and previewing a layout that does not fit yet leaves an inspector you have open where it is until you preview the layout again at a size that fits. |
| `hints` | `true`, `false` | `false` | The key-hint row. |

The top-level `reduceMotion` setting makes Next's activity indicator static.

Under Next, `/config appearance` (or `/settings appearance`) previews these before anything is saved:

```text
/config appearance                  List the settings and their values
/config appearance density compact  Preview one; it shows at once and is not saved
/config appearance save             Keep the preview in your settings file
/config appearance revert           Drop the preview
/config appearance reset            Preview defaults for the six nextAppearance settings
```

A save changes only the settings you previewed. Every other setting keeps its effect, and every key this version does not know is kept with its value. The file is written back with its keys in alphabetical order. Inside `nextAppearance`, `theme`, `colorMode`, `glyphs`, `density` and `layout` are left out whenever they hold their default, including ones you did not preview, since leaving them out means the same; `hints` is written as you set it, and an empty `nextAppearance` is removed. After a reset none of these keys is written; keys this version does not know are kept. If the file cannot be read as settings, the save is refused and the file is left alone.

Project values for the six `nextAppearance` settings take precedence inside that folder. Reset preserves your current `reduceMotion` choice, including an unsaved preview. On load, reduced motion is enabled if either your user settings or the project settings enable it. A project value of `false` leaves a user value of `true` in effect. `/config theme` chooses Classic's theme and does not change Next's.

Measured contrast and its limits are in the [contrast record](tui-v2/contrast.md).

---

## The `config` Object

The `config` object holds runtime behaviour options.

### Model and token settings

| Key | Type | Default | Description |
|-----|------|---------|-------------|
| `api_key` | string \| null | null | Anthropic API key. Overrides `ANTHROPIC_API_KEY` env var. Prefer the env var in shared environments. |
| `model` | string \| null | provider default | Model ID to use. When absent, the provider's default is used (e.g. `claude-sonnet-4-6` for Anthropic). |
| `max_tokens` | integer \| null | 8192 | Maximum tokens per model response. |
| `provider` | string \| null | `"anthropic"` | Active provider. See the [Providers](#providers) section. |

### Permission mode

| Key | Type | Default | Description |
|-----|------|---------|-------------|
| `permission_mode` | string | `"default"` | The mode an interactive session starts in when `--permission-mode` is not given. One of `"default"`, `"acceptEdits"`, `"bypassPermissions"`, `"plan"`; a saved `"bypassPermissions"` is not restored. |

See [Permission Modes](#permission-modes) for a full description of each value.

### Interface and output

| Key | Type | Default | Description |
|-----|------|---------|-------------|
| `theme` | string | `"default"` | Color theme for the TUI. One of `"default"`, `"dark"`, `"light"`, `"deuteranopia"`. |
| `output_style` | string \| null | null | Named output style. Built-in values: `"default"`, `"concise"`, `"verbose"`. Custom styles can be added as Markdown files under `~/.coven-code/output-styles/`. |
| `output_format` | string | `"text"` | Output format for headless (`--print`) mode. One of `"text"`, `"json"`, `"stream-json"`. |
| `verbose` | boolean | false | Enable debug-level log output. |

### Context compaction

| Key | Type | Default | Description |
|-----|------|---------|-------------|
| `auto_compact` | boolean | true | Automatically compact the conversation context when the context window nears capacity. |
| `compact_threshold` | float | 0.85 | Fraction of the context window that triggers auto-compaction (0.0–1.0). |

With `COVEN_CODE_FEATURE_REACTIVE_COMPACT=1`, a streamed turn checks its input-token usage against the model’s context window. At 90% usage the loop can summarize messages older than the newest ten. A shorter conversation can become eligible on a later turn. At 97% usage emergency collapse takes priority, including for short conversations.

### System prompt

| Key | Type | Default | Description |
|-----|------|---------|-------------|
| `custom_system_prompt` | string \| null | null | Replace the default Coven Code system prompt entirely with this text. |
| `append_system_prompt` | string \| null | null | Append this text to the end of the assembled system prompt (after AGENTS.md content). |

### Hosted review mode

Hosted review mode is for service-hosted code review runs where the session must
not inherit the operator's personal global memory.

Enable it with any of:

```bash
coven-code --hosted-review
COVEN_CODE_HOSTED_REVIEW=1 coven-code
```

Or in `settings.json`:

```json
{
  "config": {
    "hostedReview": {
      "enabled": true
    }
  }
}
```

When hosted review mode is active, Coven Code skips user-scope memory
(`~/.coven-code/AGENTS.md` and `~/.coven-code/CLAUDE.md`) by default, marks
new session artifacts as hosted review artifacts, and requires a tenant plus
GitHub App installation id, stable repository id, and canonical repository
identity before resolving hosted durable memory paths. Hosted memory and
transcripts are also split by memory domain, such as default branch, named
branch, pull request, release, or security-private review. Local-personal mode
remains the default and continues to load user memory.

Hosted review also disables write/execute-capable tools, configured MCP
servers, and plugins by default. A trusted hosted policy can opt individual
shared surfaces back in:

```json
{
  "config": {
    "hostedReview": {
      "enabled": true,
      "allowManagedRules": true,
      "allowWriteTools": true,
      "allowMcpServers": true,
      "allowPlugins": true
    }
  }
}
```

The GitHub worker's `--hosted-repair` mode is narrower than
`allowWriteTools`: it enables only `Read`, `Grep`, `Glob`, `Edit`, `Write`,
`ApplyPatch`, `BatchEdit`, and `NotebookEdit`. It requires the complete
`--headless --context ... --output ...` invocation and still disables command,
network-tool, sub-agent, plugin, MCP, user-memory, and automatic-memory access.
Use this worker-controlled mode for automated branch repair; do not enable the
broader `allowWriteTools` setting for contributor-controlled reviews.

`allowUserMemory` also exists for explicitly trusted deployments, but hosted
review jobs should prefer tenant-approved managed rules over operator-global
user memory.

Auto-extracted memories are approval-gated in hosted review mode. By default,
hosted sessions write reviewable JSON candidates under
`.coven-code/memory-candidates/` instead of appending directly to durable
`.coven-code/AGENTS.md` memory. Each candidate records content, category,
confidence, structured provenance, source trust, proposed scope, proposed
visibility, status, and any rejection reason. Auto-extracted provenance records
the session id, source kind, creator, and best-effort repository and commit
references; it does not store secret values.

Trusted deployments can opt into direct durable writes only when the source
trust meets the configured threshold:

```json
{
  "config": {
    "hostedReview": {
      "enabled": true,
      "allowAutoMemoryPersistence": true,
      "memorySourceTrust": "maintainer-approved",
      "memoryTrustThreshold": "maintainer-approved"
    }
  }
}
```

Supported `memorySourceTrust` and `memoryTrustThreshold` values are
`system-policy`, `maintainer-approved`, `default-branch-code`,
`contributor-input`, `fork-input`, `model-inferred`, and `unknown`.
Untrusted fork or contributor contexts should leave durable persistence
disabled and promote only reviewed candidates.

### Tool access

| Key | Type | Default | Description |
|-----|------|---------|-------------|
| `allowed_tools` | array of strings | [] (all) | Restrict the tool set to this explicit list. An empty array means all tools are available. |
| `disallowed_tools` | array of strings | [] | Always deny these tools, regardless of other settings. |

Tool names match the internal names: `Bash`, `Read`, `Write`, `Edit`, `Glob`,
`Grep`, `WebSearch`, `WebFetch`, `TodoWrite`, `TodoRead`, and MCP tool names
prefixed with their server name (`myserver_toolname`).

### Directory access

| Key | Type | Default | Description |
|-----|------|---------|-------------|
| `additional_dirs` | array of strings | [] | Additional filesystem paths Coven Code is allowed to read and write. Equivalent to passing `--add-dir` on the command line. |

### MCP servers

| Key | Type | Default | Description |
|-----|------|---------|-------------|
| `mcp_servers` | array of `McpServerConfig` | [] | Model Context Protocol servers to connect at startup. |

Each `McpServerConfig` object:

```json
{
  "name": "my-server",
  "command": "/path/to/server",
  "args": ["--flag"],
  "env": { "MY_VAR": "value" },
  "type": "stdio"
}
```

`type` is `"stdio"` (default), `"sse"`, or `"http"`. For a remote server,
set `url` to the endpoint; `command` is for the stdio executable. These
settings belong in the trusted engine-global file, not project settings.

### Environment settings map

| Key | Type | Default | Description |
|-----|------|---------|-------------|
| `env` | object (string → string) | {} | Stored and merged with settings, but currently not applied to built-in tool processes. `{env:VARNAME}` references are not expanded here. |

Export variables in the parent environment before launching `coven-code` for
normal shell subprocess inheritance. For a specific MCP server, use that
server's `env` map instead; its values support `${VAR}` and `${VAR:-default}`
expansion from the process environment.

### Hooks

Hooks let you run shell commands in response to lifecycle events. They are
defined as a map from event name to an array of hook entries.

```json
"hooks": {
  "PreToolUse": [
    { "command": "echo tool=$TOOL_NAME", "blocking": false }
  ],
  "PostToolUse": [
    { "command": "/path/to/my-logger.sh", "tool_filter": "Bash", "blocking": false }
  ],
  "Stop": [
    { "command": "notify-send 'Coven Code done'", "blocking": false }
  ]
}
```

Available events:

| Event | When it fires |
|-------|--------------|
| `PreToolUse` | Before a tool executes. Receives event JSON on stdin. |
| `PostToolUse` | After a tool returns its result. |
| `Stop` | When the model finishes its turn (stop reason). |
| `PostModelTurn` | After the model samples a response, before tool execution. |
| `UserPromptSubmit` | When the user submits a prompt. |
| `Notification` | General-purpose notification event. |

Hook entry fields:

| Field | Type | Description |
|-------|------|-------------|
| `command` | string | Shell command to execute. |
| `tool_filter` | string \| null | Only run for this tool name (`PreToolUse`/`PostToolUse` only). |
| `blocking` | boolean | If true, a non-zero exit code blocks the operation. Default: false. |

---

## Permission Modes

The `permission_mode` field (and `--permission-mode` CLI flag) controls how
tool calls are approved.

### `default`

Workspace reads normally run without a prompt. Reads outside allowed roots,
MCP resource access, writes, and execution can require approval. In headless
mode, requests requiring interactive approval are denied unless an applicable
policy allows them.

### `acceptEdits`

Automatically approves the `Edit` tool after explicit permission rules have
been evaluated. Other write tools and shell commands retain their normal checks.
This is not blanket approval for automation.

### `bypassPermissions`

The permission manager returns allow before evaluating permission rules. Separate
tool availability, hosted policy, and tool-specific validation still apply.
This mode is not an operating-system sandbox and is blocked for root/sudo on Unix.

### `plan`

The permission manager allows reads and denies other levels when no explicit
rule matches. Explicit allow/deny rules are evaluated before this fallback;
do not treat the mode alone as a security boundary.

Except in bypass mode, matching deny rules take precedence over matching allow
rules. The examples above describe mode defaults, not every tool-specific guard.

Settings use camelCase mode values; CLI flags use kebab-case:

```bash
coven-code --permission-mode accept-edits "refactor the auth module"
coven-code --permission-mode bypass-permissions "..."
```

### Which mode a start uses

1. `--dangerously-skip-permissions`, then `--permission-mode`, when given. A
   run with a `--context` brief always bypasses permissions.
2. Otherwise an interactive session starts in the saved `permission_mode`:
   the one `/config set permission-mode` or `/permissions set` wrote to your
   engine-global settings, or the shared default when that is `default`. A
   notification says that a saved `acceptEdits` or `plan` was restored.
3. A saved `bypassPermissions` is never restored at startup. The session
   starts in `default` and a notification says so; pass
   `--permission-mode bypass-permissions` to use it. The notification stops
   when the saved mode is no longer `bypassPermissions`.
4. Headless runs (`--print`, `--headless` or a prompt argument, whatever the
   output format) ignore the saved mode: without the flag they run in
   `default`.

An unrecognized permission mode counts as `default`. In engine-global settings it makes the settings file invalid. The settings screen never saves the session's mode.

The model-facing `Config` tool reads settings without prompting. A write to `model`, `max_tokens`, `verbose`, `auto_compact`, or `permission_mode` asks the session's permission handler to authorize the named key and value. In the CLI, Plan always refuses these writes, including those covered by a saved allow rule or approved after the session entered Plan. Outside Plan, an applicable allow rule or explicit bypass can authorize the write. Headless mode refuses writes that need a prompt. ACP sends the decision to the connected client. Rejecting or cancelling a pending request leaves the settings file untouched.

After approval, the tool reloads the engine-global file and updates only the requested field. Other edits made while approval was pending survive, including unknown keys. With no explicit provider configured, a saved provider-qualified model such as `codex/gpt-5.4` selects that provider in a fresh process.

`/config import` reloads your engine-global settings into the open session
under the same rule. A mode chosen at launch (`--permission-mode` or
`--dangerously-skip-permissions`) stays. Otherwise a saved `acceptEdits` or
`plan` applies, as at a start, even over a mode chosen in the session (a
saved `acceptEdits` replaces a session's `plan`). A saved `default` or
`bypassPermissions` leaves the session's mode as it is, so the reload never
moves it to `default` or to bypass. A notification says when the mode changed
or a saved bypass was not restored.

`coven-code acp` takes no `--permission-mode` and reads no setting or variable
that opts in to bypass. It loads the mode saved in engine-global settings: a
saved `acceptEdits` applies, `plan` runs as `default` (ACP has no interactive
plan approval), and a saved `bypassPermissions` is never restored. ACP then
runs in `default` and logs `Saved bypass mode not restored` to stderr (at the
default `COVEN_CODE_ACP_LOG` level); the protocol stream is unchanged. The
mode decides which tool calls ask the connected client, and reaches the
keyless `claude` transport and the PowerShell risk gate.

One limit to know about:

- An engine-global `default` cannot be told apart from no saved mode, so it
  does not override an `acceptEdits`, `plan` or `bypassPermissions` in the
  shared file: `/config set permission-mode default` reports success and the
  next start still acts on the shared mode (a shared `bypassPermissions` keeps
  producing the not-restored notification). Change the shared file, or pass
  `--permission-mode default`.

---

## AGENTS.md Memory Files

AGENTS.md files are plain Markdown documents that Coven Code injects into the
system prompt at startup. They let you give the model persistent context about
your project, coding standards, or personal preferences without repeating
yourself in every session.

### File locations and priority

Coven Code loads AGENTS.md files from four locations. They are processed in the
following order (earlier = higher priority, later content is appended below):

| Scope | Path | Description |
|-------|------|-------------|
| Managed | `~/.coven-code/rules/*.md` | Global policy files. All `.md` files in this directory are loaded in alphabetical order. |
| User | `~/.coven-code/AGENTS.md` | Your personal preferences and instructions, applied to all projects. |
| Project | `<project-root>/AGENTS.md` | Project-level context: architecture notes, conventions, workflows. Typically committed to version control. |
| Local | `<project-root>/.coven-code/AGENTS.md` | Local overrides not committed to version control (add `.coven-code/` to `.gitignore`). |

Files from all four locations are concatenated (separated by blank lines) into
a single system-prompt fragment. If the same instruction appears at multiple
levels, the narrower scope (Project/Local) effectively wins because it appears
later in the prompt.

### CLAUDE.md compatibility

Files named `CLAUDE.md` in the same locations are treated identically to
`AGENTS.md`. Both names are supported for compatibility with the TypeScript
Claude Code CLI.

### YAML frontmatter

AGENTS.md files may begin with optional YAML frontmatter to control loading:

```markdown
---
memory_type: project
priority: 10
scope: repo
trust: maintainer_approved
visibility: public_review
source: github_pr
source_ref: OpenCoven/coven-code#123
expires_at: 2099-12-31
---

# My Project Notes

Always use 4-space indentation. Prefer `anyhow` for error handling.
```

Frontmatter fields:

| Field | Description |
|-------|-------------|
| `id` | Stable memory id used for hosted review citation, for example `mem_auth_policy`. If omitted, Coven Code derives a stable id from path and content. |
| `memory_type` | Memory category label such as `project`, `user`, `reference`, or `feedback`. |
| `priority` | Integer sort priority (lower numbers are prepended first within the same scope). |
| `scope` | Intended scope, such as `user`, `tenant`, `installation`, `repo`, `branch`, or `pr`. |
| `trust` | Source trust. Hosted review enforces this against `hostedReview.memoryTrustThreshold`. Supported values include `system_policy`, `maintainer_approved`, `default_branch_code`, `model_inferred`, `contributor_input`, `fork_input`, and `unknown`. |
| `visibility` | Intended review visibility: `public_review`, `private_review`, or `security_private`. Hosted public reviews exclude `security_private` memory by default. |
| `source` | Provenance source kind, for example `manual`, `github_pr`, `github_pr_review`, or `session-memory-extraction`. |
| `source_ref` | Source reference such as `owner/repo#123`, a commit SHA, or another non-secret audit handle. |
| `source_repo`, `source_commit`, `source_actor` | Optional structured provenance for repository slug, commit SHA, and source actor. Store references only, not secret values. |
| `expires_at` | Optional expiry date in `YYYY-MM-DD` format. Expired hosted memory is ignored. |
| `retention_class` | Optional lifecycle class such as `standard`, `short_lived`, `security`, or `legal_hold`. |
| `redacted_at` | Marks content as redacted. Hosted review keeps the metadata visible but replaces the body with a redaction stub. |
| `deleted_at` | Marks memory as deleted. Hosted review excludes deleted entries from prompt loading. |
| `created_at`, `created_by`, `session_id`, `transcript_ref`, `confidence` | Optional provenance fields for audit and review artifacts. |

Retention defaults apply only when `expires_at` is absent. Hosted review treats
the effective expiry as `created_at + default window`; malformed dates fail open
the same way as explicit expiry parsing, so operators should use `YYYY-MM-DD`.

| Retention class | Default window | Operator behavior |
|-----------------|----------------|-------------------|
| `standard` | No automatic expiry | Active until explicitly expired, redacted, or deleted. |
| `short_lived` | 30 days from `created_at` | Automatically excluded from hosted loads after the default window. |
| `security` | 90 days from `created_at` | Used for redaction stubs and security-sensitive audit records. |
| `legal_hold` | No automatic expiry | Never auto-expires; `memory expire` and `memory delete` require `--force`. |

Local mode tolerates missing metadata for backward compatibility. Hosted review
mode treats missing trust as `unknown`, ignores expired memory, and excludes
memory below the configured trust threshold. Tagged hosted memory is injected
with memory ids and provenance metadata; findings that rely on memory should
include those ids in `memory_refs`.

Hosted sync and persistence boundaries run high-confidence secret scanning
before writing or uploading memory. Entries with detected secret patterns are
blocked by default. Logs and review candidates include only pattern labels and
reason codes, not matched secret values. False positives should be handled by
redacting or editing the memory entry before retrying sync.

Hosted team-memory pull is conflict-aware. Local changes are preserved when
both local and remote content changed since the last known server checksum; a
conflict record is written for operator review instead of overwriting local
memory. Hosted team-memory sync also sends tenant, installation, repo, and
domain scope metadata so the server can authorize the full tuple.

### Memory lifecycle operator controls

Use `coven-code memory` to inspect and administer local and hosted memory
without exposing redacted or deleted content to the model.

| Command | Purpose |
|---------|---------|
| `coven-code memory list [--dir <path>] [--tenant <id>] [--repo <id>] [--domain <name>] [--json]` | List memory id, path, retention class, trust, created time, effective expiry, and status. With no `--dir`, scans the project auto-memory directory plus hosted scopes under the Coven Code config directory. |
| `coven-code memory expire <id-or-path> [--at YYYY-MM-DD] [--force]` | Set `expires_at` in frontmatter. Defaults to today and refuses `legal_hold` entries unless `--force` is present. |
| `coven-code memory redact <id-or-path> --reason <text>` | Replace the file with a redaction tombstone stub via `redact_memory_file`; the original body is removed. |
| `coven-code memory delete <id-or-path> --reason <text> [--force]` | Replace the file with a deletion tombstone stub. `legal_hold` entries require `--force`. |
| `coven-code memory delete --scope tenant=<t>,install=<i>,repo=<r>[,domain=<d>] --reason <text> [--force]` | Remove the hosted memory directory for a scoped tenant/installation/repo/domain. Scope deletion refuses legal-hold files unless forced. |
| `coven-code memory conflicts [--dir <team-memory-path>] [--json]` | List unresolved team-memory pull conflicts (key, kind, reason). With no `--dir`, uses the project's team-memory directory. Team memory with pending conflicts is treated as unavailable by hosted review until they are resolved. |
| `coven-code memory resolve-conflict <key> [--dir <team-memory-path>]` | Remove the persisted conflict record for `<key>`, unblocking it for the next pull. Keys are validated against path traversal. |
| `coven-code memory ledger [--dir <path>] [--json]` | Export tombstoned entries only: id, path, redacted/deleted timestamp, retention class, tombstone reason line, and provenance source. The ledger reads tombstone stubs and never includes original memory body content. |

### @include directives

AGENTS.md files support `@include` to pull in content from other files:

```markdown
# Project Guide

@include ./docs/architecture.md
@include ~/shared-notes/coding-standards.md
```

Paths may be relative to the including file, absolute, or tilde-expanded.
Circular includes are detected and skipped. Files larger than 40 KB are
skipped with a warning comment.

### Disabling AGENTS.md loading

To skip all AGENTS.md files for a session:

```bash
coven-code --no-claude-md "your prompt"
```

Or in a session, use the `--bare` flag to disable AGENTS.md, hooks, and
plugins simultaneously.

---

## Providers

Set `provider` in settings or pass `--provider` to select Claude, Codex or Google Antigravity.

### Provider IDs

| Provider ID | Authentication / transport |
|-------------|----------------------------|
| `anthropic` | API key, or the local Claude CLI with its own login |
| `codex` | ChatGPT/Codex OAuth |
| `antigravity` (alias `agy`) | Google login owned by the local `agy` CLI |

Use `coven-code models <provider> --refresh --json` and `/model` to discover models for the selected account. A row marked `unverified` comes from fallback metadata. An explicit `antigravity/<selector>` selects the Google transport.
See [authentication](auth.md) for account setup; Codex does not use an OpenAI API key.

### Per-provider configuration

Each provider can have its own entry in the `providers` map (top-level in
`settings.json`) or in `config.provider_configs`. Provider-level `api_key`
and `api_base` override the corresponding environment variables.

```json
"providers": {
  "anthropic": {
    "api_key": "sk-ant-...",
    "api_base": "https://api.anthropic.com",
    "enabled": true,
    "models_whitelist": [],
    "models_blacklist": []
  },
  "codex": {
    "enabled": true
  }
}
```

`ProviderConfig` fields:

| Field | Type | Description |
|-------|------|-------------|
| `api_key` | string \| null | API key for this provider. |
| `api_base` | string \| null | Override the default API base URL. |
| `enabled` | boolean | Whether this provider is active. Default: true. |
| `models_whitelist` | array | If non-empty, only these model IDs are offered. |
| `models_blacklist` | array | These model IDs are never offered. |
| `options` | object | Provider-specific passthrough options. |

---

## Environment Variables

| Variable | Description |
|----------|-------------|
| `ANTHROPIC_API_KEY` | Anthropic API key. Checked after the `config.api_key` setting. |
| `ANTHROPIC_BASE_URL` | Override the Anthropic API base URL. |
| `COVEN_CODE_HOME` | Explicit engine-home override. |
| `COVEN_CODE_AGY_BIN` | Executable for Antigravity discovery and turns. Defaults to `agy` on `PATH`. |
| `COVEN_CODE_MODELS_URL` / `COVEN_CODE_MODELS_PATH` | Select a catalog mirror or pin public model metadata to a local models.dev-format JSON file. A local pin takes precedence. |
| `COVEN_HOME` | Relocate the shared Coven home. |
| `COVEN_CODE_PROVIDER` | Active provider. Equivalent to `--provider`. |
| `COVEN_CODE_API_BASE` | Override the API base URL for the active provider. Equivalent to `--api-base`. |
| `COVEN_CODE_GOALS` | Set to `0` to disable the goal system (`/coven goal` command and `GoalCompleteTool`). |
| `COVEN_CODE_DISABLE_UPDATE_CHECK` | Set to skip the release check an interactive session makes at startup: a request to GitHub's releases API unless a result from the last 24 hours is cached, and the update notice that follows. The variable only has to be present, so `0` or an empty value also disables the check; unset it to restore the default. `/update` and `coven-code upgrade` still contact GitHub when you run them. The model catalog refresh at startup is separate: see `COVEN_CODE_DISABLE_MODELS_FETCH` in [providers.md](providers.md). `COVEN_CODE_DISABLE_NONESSENTIAL_TRAFFIC` turns off both. |
| `COVEN_CODE_DISABLE_NONESSENTIAL_TRAFFIC` | Set to turn off the startup release check (as `COVEN_CODE_DISABLE_UPDATE_CHECK` does) and the model catalog refresh from models.dev (as `COVEN_CODE_DISABLE_MODELS_FETCH` does, so `coven-code models --refresh` fetches nothing either). These are the two requests this build makes without being asked. Like the other two variables, it only has to be present, so `0` or an empty value counts. Other requests still run: model turns, MCP servers you configured, web tools, `/update` and `coven-code upgrade`. It does not reach the `claude` program that Claude turns run through when no API key is set; that program has its own settings. |
| `COVEN_CODE_BRIDGE_URL` | Enable the remote-control bridge by setting the server URL. |
| `COVEN_CODE_BRIDGE_TOKEN` | Bearer token for the remote-control bridge. |
| `RUST_LOG` | Tracing filter (e.g. `debug`, `claurst_core=trace`). |

---

## Custom Slash Commands

User-defined slash commands can be added to the `commands` map:

```json
"commands": {
  "review": {
    "template": "Please review the following code for bugs and style: $ARGUMENTS",
    "description": "Review code",
    "agent": "plan",
    "model": null
  }
}
```

`CommandTemplate` fields:

| Field | Description |
|-------|-------------|
| `template` | Template string. `$ARGUMENTS` is replaced with whatever the user types after the command name. |
| `description` | Short description shown in `/help`. |
| `agent` | Optional named agent to use (e.g. `"plan"`, `"build"`, `"explore"`). |
| `model` | Optional model override for this command. |

Use the command with `/review path/to/file.rs`.

---

## Named Agents

Agents are named configurations that combine a system prompt prefix, model,
permission level, and turn limit. Three are built in:

| Agent | Access | Description |
|-------|--------|-------------|
| `build` | full | Read, write, and execute. For feature implementation. |
| `plan` | read-only | Read files; no writes or commands. For analysis and planning. |
| `explore` | search-only | Search and read. For rapid codebase exploration. |

You can define custom agents in `settings.json`:

```json
"agents": {
  "review": {
    "description": "Code review agent",
    "model": "anthropic/claude-haiku-4-5",
    "temperature": 0.3,
    "prompt": "You are a senior engineer doing code review. Be thorough and direct.",
    "access": "read-only",
    "visible": true,
    "max_turns": 30,
    "color": "magenta"
  }
}
```

`AgentDefinition` fields:

| Field | Type | Description |
|-------|------|-------------|
| `description` | string \| null | Description shown in `@agent` autocomplete. |
| `model` | string \| null | Model override for this agent. |
| `temperature` | float \| null | Sampling temperature override. |
| `prompt` | string \| null | System prompt prefix (prepended before the main system prompt). |
| `access` | string | Permission level: `"full"`, `"read-only"`, or `"search-only"`. |
| `visible` | boolean | Whether to show in autocomplete. Default: true. |
| `max_turns` | integer \| null | Maximum agentic turns. |
| `color` | string \| null | ANSI display color: `"cyan"`, `"magenta"`, `"green"`, `"yellow"`, etc. |

Invoke an agent with `@agentname` in the TUI or `--agent agentname` on the CLI.

---

## Managed Agents Configuration

The `managed_agents` key stores the managed-agents architecture configuration set via `/familiar managed configure`. It is written automatically by the command and rarely needs to be edited manually.

```json
"managed_agents": {
  "enabled": true,
  "manager_model": "anthropic/claude-opus-4-6",
  "executor_model": "anthropic/claude-sonnet-4-6",
  "executor_max_turns": 20,
  "max_concurrent": 3,
  "executor_isolation": true,
  "budget_split": {
    "type": "Percentage",
    "manager_pct": 20
  },
  "total_budget_usd": 5.00
}
```

`budget_split` types:

| Type | JSON | Description |
|------|------|-------------|
| `SharedPool` | `{ "type": "SharedPool" }` | All agents draw from a single pool |
| `Percentage` | `{ "type": "Percentage", "manager_pct": 20 }` | Manager gets N% of total budget |
| `FixedCaps` | `{ "type": "FixedCaps", "manager_usd": 0.50, "executor_usd": 2.00 }` | Hard USD caps per role |

Configure via `/familiar managed configure` or `/familiar managed preset <name>`. Set `enabled: false` to disable without removing the configuration.

---

## File Formatters

Formatters run automatically after Coven Code writes a file whose extension
matches. They are defined in the `formatter` map:

```json
"formatter": {
  "prettier": {
    "command": ["prettier", "--write"],
    "extensions": [".ts", ".tsx", ".js", ".json"],
    "disabled": false
  },
  "rustfmt": {
    "command": ["rustfmt"],
    "extensions": [".rs"],
    "disabled": false
  }
}
```

| Field | Description |
|-------|-------------|
| `command` | Command array. The filename is appended as the final argument. |
| `extensions` | File extensions this formatter handles (include the leading dot). |
| `disabled` | Set to true to temporarily disable without removing the entry. |

A formatter still running after 30 seconds is stopped, with every process it
started.

---

## Example `settings.json`

This global-file example is plain JSON. See the sections above for field meanings.

```json
{
  "version": 1,

  "provider": "anthropic",

  "config": {
    "api_key": null,

    "model": null,

    "max_tokens": 8192,

    "permission_mode": "default",

    "theme": "dark",

    "auto_compact": true,
    "compact_threshold": 0.85,

    "verbose": false,

    "output_format": "text",

    "append_system_prompt": "Always explain your reasoning before making changes.",

    "disallowed_tools": ["Bash"],

    "env": {},

    "hooks": {
      "PostToolUse": [
        {
          "command": "/home/user/scripts/audit-log.sh",
          "blocking": false
        }
      ]
    },

    "mcp_servers": [
      {
        "name": "filesystem",
        "command": "mcp-server-filesystem",
        "args": ["/home/user/projects"],
        "env": {},
        "type": "stdio"
      }
    ]
  },

  "providers": {
    "anthropic": {
      "api_key": null,
      "enabled": true
    },
    "codex": {
      "enabled": true
    }
  },

  "commands": {
    "test": {
      "template": "Run the tests for $ARGUMENTS and report any failures.",
      "description": "Run and report tests"
    }
  },

  "formatter": {
    "prettier": {
      "command": ["prettier", "--write"],
      "extensions": [".ts", ".tsx", ".js", ".jsx"],
      "disabled": false
    }
  }
}
```
