# LLM Providers

Coven Code supports Claude, ChatGPT-authenticated Codex and Google Antigravity through the local `agy` CLI. Both the model picker and the `models` command use the active account for the selected transport.

---

## Selecting a Provider

Use the `--provider` flag on any invocation to override the active provider:

```
coven-code --provider anthropic "refactor this module"
coven-code --provider codex "explain this function"
```

The provider can also be set in the engine-global `settings.json`: normally
`~/.coven-code/settings.json` for standalone use or `~/.coven/code/settings.json`
under Coven. `COVEN_CODE_HOME` can override the engine home. For example:

```json
{
  "provider": "anthropic"
}
```

When no provider is specified, Coven Code defaults to **Anthropic**.

---

## Provider Reference

### Anthropic (default)

Claude has two transports. With an Anthropic API key, the engine sends requests
to the Anthropic Messages API. Without an API key, turns run through the local
`claude` binary. That CLI owns its authentication; Coven Code does not import or
replay Claude CLI OAuth tokens.

Use `/account login anthropic --label work` to sign into a separate Claude CLI profile. Select its ID from `/account list --viable` for a familiar.

Each keyless Claude child starts in the working directory of its conversation. For ACP, that is the directory passed to `session/new`. Follow-up turns in the same conversation reuse its Claude CLI session through `--resume`. Two ACP sessions keep separate histories even when they share a directory. A subagent also has its own continuation, so the parent resumes its own session when the subagent returns.

If a resumed CLI exits before producing output, the engine discards that conversation’s stale ID and starts a fresh CLI session with the current prompt and the text of earlier turns. Later turns use the replacement ID. Other conversations keep their own IDs.

The CLI also runs its own tools under its own permission settings. Each turn's
permission mode reaches it as `--permission-mode`. Started on its own, the
engine otherwise leaves the CLI to whatever the user's and the workspace's
Claude settings files allow. When Coven starts the engine for a headless run it
sets `COVEN_CLAUDE_POLICY`, a JSON object naming Coven's settings file, the
settings files the CLI may still read, extra directories and the user's MCP
config. The engine adds those to every CLI launch. The object does not name a
permission mode, so the turn's own stays the only one. It names two settings
files: a read-only (`plan`) turn gets the one without Coven's allow rules,
because the CLI applies allow rules in plan mode too. If the engine cannot
apply the object in full (an unknown field counts), the turn fails with a
message to update Coven and the engine together; the CLI is not started
without the policy.

Set `ANTHROPIC_API_KEY` or configure an engine-owned key. Use `/account connect`
for provider setup and `/account` for account management. The separate
`coven-code auth login` flow requires a configured
`COVEN_CODE_ANTHROPIC_OAUTH_CLIENT_ID`; it is not a Claude CLI token-import path.

A turn through the `claude` binary includes its background work and reporting turns. Once the CLI reports background tasks, an intermediate result does not finish the engine turn. Completed results publish cumulative usage, including when a later report fails. A clean CLI exit between turns ends the run with what it reported; EOF during an unfinished reporting turn or an unsuccessful exit fails it. When no tasks or turn remain, the CLI gets 30 seconds to exit or start its next report. Metadata alone does not extend that grace, so a report starting later can be missed. Older CLIs without background-task snapshots retain their first-result behavior. The engine does not nudge a CLI run for apparently unfinished announcements because the CLI owns its tools.

The engine sends keepalives while the CLI is running, including when its stdout contains only internal progress. These keepalives prevent the query loop's 45-second stream-stall retry from repeating healthy CLI work. They do not reset the CLI's separate silence clock.

A running CLI that prints no stdout line for 150 minutes, from startup or since its last line, is stopped and the turn fails without repeating the prompt. Set `COVEN_CODE_CLAUDE_QUIET_LIMIT_SECS` to a whole number of seconds to change this limit; `0` waits without a silence limit. The deadline is independent of keepalive ticks and also covers a CLI that closes stdout before startup finishes. Each complete stdout line resets it. The default exceeds Claude Code's standard command ceilings, but operator overrides and MCP tools can remain silent longer and may require a higher limit. A direct CLI process that exits while a descendant keeps stdout open receives no keepalives; the existing consumer stall policy still applies in that case.

Stopping this provider stops its direct CLI process. It does not guarantee termination of every descendant or work delegated to another process. Native scoped workspace runs use a separate host-owned process-group policy.

Model availability and defaults depend on the installed catalog and account.
Inspect the engine's resolved models rather than relying on a static price or
context-window table:

```bash
coven-code models anthropic
coven-code models anthropic --json
```

The catalog describes model metadata; it does not guarantee account entitlement.
Verify current provider pricing before estimating costs.

**Configuration:**

```json
{
  "provider": "anthropic",
  "providers": {
    "anthropic": {
      "api_key": "sk-ant-...",
      "models_whitelist": ["claude-sonnet-4-6", "claude-haiku-4-5-20251001"]
    }
  }
}
```

**Base URL override:** Set `ANTHROPIC_BASE_URL` to point at a proxy or local mirror.

---

### Codex

Runs Claude-style coding sessions against OpenAI's Codex using your ChatGPT/Codex subscription. Authentication is OAuth-only — there is no standalone API key path.

**Authentication:** Sign in with `coven-code codex login` (ChatGPT/Codex OAuth). Tokens are stored in the effective engine home; account profiles use `accounts/codex/<id>/`. See [auth.md](auth.md) for the multi-account flow.

Inspect the models available to the installed engine:

```bash
coven-code models codex
coven-code models codex --json
```

A successful account lookup lists the selectors advertised by the ChatGPT Codex service for the active profile. When discovery is unavailable, the catalog marks fallback selectors as `unverified`.

**Configuration:**

```json
{
  "provider": "codex"
}
```

Codex credentials are managed entirely through the OAuth login; you do not place a key in `settings.json`.

---

### Google Antigravity

Install Google's CLI, complete sign-in inside `agy`, then run `agy models` in the same environment as Coven Code. The first column is the selector. Set `COVEN_CODE_AGY_BIN` to the executable path if the CLI is outside your `PATH`. [Google CLI installation](https://antigravity.google/docs/install?tab=cli) · [Google model selection](https://antigravity.google/docs/models?app=antigravity)

```sh
coven-code models antigravity --json
coven-code --provider antigravity --model "<listed-selector>" --print "Reply OK"
```

The provider ID is `antigravity`, with `agy` accepted as an alias. Coven passes the selected ID to the Google CLI as a single argument. An explicit Antigravity selection stays on Google even when Claude or Codex offers the same ID. Sign-in, account selection and Google credentials remain with the CLI. [Google headless CLI](https://antigravity.google/docs/cli/headless/)

Antigravity turns accept text and stream the reply into Coven. The child starts in an empty directory and receives the conversation directory as text. Coven requests strict tool permissions and blocks native file, command, network and MCP tools. Hosted review and scoped workspace runs refuse this child transport. Use the CLI's ordinary Google sign-in profile. Coven checks the profile for executable global hooks, MCP servers, plugins and sidecars before starting discovery or a turn. It reports an error for unsupported custom profile paths or Application Default Credentials.

## Per-Provider Configuration in settings.json

The `providers` map in the engine-global `settings.json` accepts per-provider `ProviderConfig` objects:

```json
{
  "provider": "anthropic",
  "providers": {
    "anthropic": {
      "api_key": "sk-ant-...",
      "api_base": "https://api.anthropic.com",
      "enabled": true,
      "models_whitelist": [],
      "models_blacklist": [],
      "options": {}
    }
  }
}
```

**Fields:**

| Field | Type | Description |
|---|---|---|
| `api_key` | string | Override the environment variable API key |
| `api_base` | string | Override the default base URL |
| `enabled` | bool | Enable or disable the provider (default: `true`) |
| `models_whitelist` | array of strings | If non-empty, only listed model IDs are allowed |
| `models_blacklist` | array of strings | Listed model IDs are refused |
| `options` | object | Provider-specific pass-through options |

## Model Whitelist and Blacklist

When `models_whitelist` is non-empty for a provider, only the listed model IDs can be selected for that provider. Any model ID in `models_blacklist` is rejected regardless of the whitelist:

```json
{
  "providers": {
    "anthropic": {
      "models_whitelist": ["claude-opus-4-6", "claude-sonnet-4-6"],
      "models_blacklist": ["claude-haiku-4-5-20251001"]
    }
  }
}
```

The above example allows only `claude-opus-4-6` and `claude-sonnet-4-6` (whitelist minus blacklist).

## Model Registry

Run `coven-code models <provider> --refresh --json` to refresh public metadata and query the active account. Reopen `/model` in Classic or Next to refresh that picker. The same binary can list and select a model introduced after installation. Each JSON key is `provider/model`. Choosing a model in the picker or entering `/model <provider>/<selector>` saves that selection for the next session. Project-local model preferences use the provider selected in trusted settings.

| Transport | Source of account-visible selectors |
|---|---|
| Claude API | The authenticated, paginated Anthropic model list |
| Claude CLI | The signed-in CLI profile's supported model selectors |
| Codex | The active ChatGPT account's Codex model list |
| Antigravity | The signed-in Google CLI's `agy models` output |

A successful listing has `availability: "account"` and supersedes public entries for that transport, including when the list is empty. An unsuccessful lookup or traffic opt-out yields `availability: "unverified"` for entries with public metadata or curated fallback IDs. Account listing establishes that a selector was advertised. Only a successful turn verifies execution. [Anthropic Models API](https://platform.claude.com/docs/en/api/models/list)

On startup Coven refreshes stale public metadata in the background. A valid replacement is published atomically. A failed download, incomplete response or invalid catalog leaves the last usable snapshot available after restart. On a fresh offline install, Coven uses its bundled catalog.

| Variable | Effect |
|---|---|
| `COVEN_CODE_MODELS_URL` / `MODELS_DEV_URL` | Read a models.dev-format catalog from a mirror with its own cache. The Coven variable takes precedence. |
| `COVEN_CODE_MODELS_PATH` | Pin public metadata to a local file. Refresh leaves the pin in place. |
| `COVEN_CODE_DISABLE_MODELS_FETCH` | Skip public refresh and account discovery. Presence of the variable enables the opt-out. |
| `COVEN_CODE_DISABLE_NONESSENTIAL_TRAFFIC` | Apply the model opt-out and skip the startup release check. |
| `COVEN_CODE_ENABLE_EXPERIMENTAL_MODELS=1` | Include catalog entries marked alpha or deprecated in listings. |
