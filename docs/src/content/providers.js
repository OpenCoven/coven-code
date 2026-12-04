export const meta = { title: 'Providers' };

export function render() {
  return `
    <h1>LLM Providers</h1>
    <p class="lead">Coven Code supports Claude, ChatGPT-authenticated Codex and Google Antigravity through the local agy CLI.</p>

    <h2>Selecting a Provider</h2>

    <p>Use <code>--provider</code> on any invocation to override the active provider:</p>

    <pre><code data-lang="bash">coven-code --provider anthropic "refactor this module"
coven-code --provider codex "explain this function"</code></pre>

    <p>Set <code>provider</code> in the engine-global <code>settings.json</code> to persist selection. The default home is <code>~/.coven-code</code> for standalone use or <code>~/.coven/code</code> under Coven; <code>COVEN_CODE_HOME</code> overrides it.</p>

    <pre><code data-lang="json">{
  "provider": "anthropic"
}</code></pre>

    <p>When no provider is specified, Coven Code defaults to <strong>Anthropic</strong>.</p>

    <h2>Browse Providers</h2>

    <p>Search providers by name, authentication method or model family.</p>

    <div class="demo" x-data="providerExplorer">
      <div class="demo-header">
        <span>provider explorer · <span x-text="count"></span> / <span x-text="total"></span> shown</span>
      </div>
      <div class="demo-body">
        <div class="explorer-controls">
          <input
            type="text"
            class="explorer-input"
            placeholder="Search providers — try 'Claude', 'Codex' or 'agy'…"
            x-model="query"
            aria-label="Search providers"
          />
          <span class="explorer-count">
            <span x-text="count"></span> matches
          </span>
        </div>
        <div class="explorer-chips">
          <template x-for="cat in categories" :key="cat">
            <button
              type="button"
              class="explorer-chip"
              :aria-pressed="category === cat"
              @click="pick(cat)"
            >
              <span x-text="cat"></span>
              <span class="explorer-chip-count" x-text="countIn(cat)"></span>
            </button>
          </template>
          <button
            type="button"
            class="explorer-clear"
            x-show="query || category"
            @click="clear()"
          >Clear</button>
        </div>
        <div class="explorer-results" x-show="count > 0">
          <template x-for="item in filtered" :key="item.id">
            <div class="explorer-item">
              <div class="explorer-item-head">
                <span class="explorer-item-id" x-html="mark(item.id)"></span>
                <span class="explorer-item-cat" x-html="mark(item.category)"></span>
              </div>
              <div class="explorer-item-desc" x-html="mark(item.desc)"></div>
            </div>
          </template>
        </div>
        <div class="explorer-empty" x-show="count === 0">
          No providers match. <a href="#" @click.prevent="clear()" style="color: var(--color-accent);">Clear filters</a>
        </div>
      </div>
    </div>

    <h2>Anthropic (Default)</h2>

    <p>With an Anthropic API key, requests use the Messages API. Without a key, turns run through the local <code>claude</code> CLI, which owns its authentication. Coven Code does not import or replay its OAuth tokens. Set <code>ANTHROPIC_API_KEY</code> or use <code>/account connect</code> for setup.</p>

    <p>Use <code>/account login anthropic --label work</code> for a named Claude CLI profile.</p>

    <p>Each keyless Claude child starts in the working directory of its conversation. For ACP, that is the directory passed to <code>session/new</code>. Follow-up turns in the same conversation reuse its Claude CLI session through <code>--resume</code>. Two ACP sessions keep separate histories even when they share a directory. A subagent also has its own continuation, so the parent resumes its own session when the subagent returns.</p>

    <p>If a resumed CLI exits before producing output, the engine discards that conversation’s stale ID and starts a fresh CLI session with the current prompt and the text of earlier turns. Later turns use the replacement ID. Other conversations keep their own IDs.</p>

    <p>The separate direct Anthropic OAuth flow requires a configured <code>COVEN_CODE_ANTHROPIC_OAUTH_CLIENT_ID</code>. It is not a Claude CLI credential-import path.</p>

    <h2>Codex</h2>
    <p>Sign in with ChatGPT OAuth using the engine's browser login. This provider does not use a standalone OpenAI API key.</p>
    <pre><code data-lang="bash">coven-code codex login
coven-code --provider codex</code></pre>

    <h2>Google Antigravity</h2>
    <p>Sign in inside the Google CLI with <code>agy acp --login</code>, then run <code>agy models</code>. Use a selector from the first column. Set <code>COVEN_CODE_AGY_BIN</code> when the executable is outside your PATH.</p>
    <pre><code data-lang="bash">coven-code models antigravity --json
coven-code --provider antigravity --model "&lt;listed-selector&gt;" --print "Reply OK"</code></pre>

    <h2>Model Catalog</h2>
    <p>Run <code>coven-code models &lt;provider&gt; --refresh --json</code> and reopen <code>/model</code> to discover models added after installation. Both Classic and Next use the selected transport's account listing. Entries marked <code>unverified</code> come from fallback metadata. A failed public catalog download preserves the last valid cache.</p>

    <h2>Per-Provider Configuration</h2>

    <p>Provider-specific settings live under <code>providers.&lt;id&gt;</code> in <code>settings.json</code>:</p>

    <pre><code data-lang="json">{
  "provider": "anthropic",
  "providers": {
    "anthropic": {
      "api_key": "sk-ant-...",
      "models_whitelist": ["claude-sonnet-4-6", "claude-haiku-4-5-20251001"]
    }
  }
}</code></pre>

    <p>See <a href="https://github.com/OpenCoven/coven-code/blob/main/docs/providers.md" target="_blank" rel="noopener">the full providers reference</a> for configuration fields and model catalog behavior.</p>
  `;
}
