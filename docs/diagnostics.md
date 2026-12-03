# CLI diagnostics

Interactive sessions keep a bounded 64 KiB diagnostic tail in memory by default. No diagnostic directory or file is created. Open `/status logs` to read and search recent diagnostics in either Classic or Next; Escape returns to the conversation. The reader is a snapshot of local diagnostics, separate from saved conversation messages and provider input. Earlier bytes are discarded when the tail fills, with an omission count.

To save diagnostics for one interactive session, start Coven Code with `--diagnostics`. Files are written to `logs/session-<UUID>.log` under the engine configuration directory. The terminal shows the path at startup, including when resuming a session. `COVEN_CODE_HOME` overrides the engine directory; otherwise normal Coven home resolution applies. Persistence requires this explicit opt-in on each invocation.

Files contain timestamps and no ANSI colors. Captured control characters are escaped for safe terminal display. Existing verbosity and `RUST_LOG` filters still apply. Headless, print, positional-prompt, context and `--dump-system-prompt` invocations retain stderr logging. Redirecting interactive stderr also keeps diagnostics on that caller-controlled stream while retaining the memory tail, for example:

```sh
coven-code 2>diagnostics.log
```

Each opted-in file is capped at 1 MiB. When the next event would exceed the cap, older content is discarded and a marker precedes the new output. An individual event larger than the limit, including after control-character escaping, is replaced with an omission marker. At opted-in startup, pruning keeps the ten newest completed logs. Active sessions are locked and preserved; unrecognized files are left alone. This is a completed-file retention policy, not a total directory size limit when many sessions are active.

On Unix the directory is owner-only (0700), and files are created owner-only (0600). Windows uses inherited filesystem ACLs. Treat diagnostics as private: debug messages can include paths and request details; inspect them before copying or sharing them.

Failure to open an explicitly requested log stops startup with its directory in the error, before terminal setup. A later write failure stops file logging and adds a warning with the path to the terminal. The bounded memory tail remains available through `/status logs`. The file sink never falls back to terminal stderr.

## Codex connection failures

When a Codex model request fails, the error includes the transport cause. An initial connection refusal, connect timeout, or unreachable host or network can recover automatically. The engine retries up to five times with jittered exponential backoff starting at one second. Stop cancels the pending retry. If the error persists, check the host or proxy named in your network configuration.

A connection lost after sending the request leaves delivery uncertain. The engine reports the failure without resending the prompt. If an accepted stream ends early or stays silent for 45 seconds, the turn ends with an error. The transcript retains any partial output. Review it before deciding whether to send another turn. On a Codex setup without an Anthropic client, WebFetch can still extract plain text from HTML.

## Model discovery

Run `coven-code models <provider> --refresh --json` to inspect the selected provider. Check stderr for discovery or refresh errors. The `availability` field distinguishes a model advertised by the account from a public fallback. If the refresh fails, verify the catalog URL or pin and retry. The engine keeps the previous valid public snapshot.

For Antigravity, run `agy --version` and `agy models` in the same terminal. If Google requests login, run `agy acp --login`, finish the exchange in the CLI and rerun `agy models`. When using `COVEN_CODE_AGY_BIN`, run those checks with that exact executable. Copy a selector from its list and test a small text turn with `coven-code --provider antigravity --model "<selector>" --print "Reply OK"`. [Google CLI authentication](https://antigravity.google/docs/ide/extensions/acp)
