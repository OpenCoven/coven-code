# @opencoven/coven-code

[![Version](https://img.shields.io/npm/v/@opencoven/coven-code?style=flat-square)](https://www.npmjs.com/package/@opencoven/coven-code)
[![License](https://img.shields.io/badge/License-GPL--3.0-blue?style=flat-square)](https://github.com/OpenCoven/coven-code/blob/main/LICENSE.md)

> **Recommended install:** `npm install -g @opencoven/cli` — the unified `coven` CLI installs and manages this engine for you.
> The direct `@opencoven/coven-code` package is deprecated and is not published for every engine release. Use `@opencoven/cli` for the managed engine path.

**Coven Code** — open-source agentic coding TUI built in Rust.  
OpenCoven fork of [Claurst](https://github.com/Kuberwastaken/claurst) by Kuber Mehta (GPL-3.0).

## Install

For a version that was published to npm:

```bash
npm install -g @opencoven/coven-code
# or
bun install -g @opencoven/coven-code
```

When the package’s native executable is missing, postinstall downloads the platform archive from GitHub Releases and verifies its SHA-256 before extraction. When the executable already exists, postinstall reuses it offline without revalidating or replacing its bytes.

## Usage

```bash
coven-code                    # interactive TUI
coven-cave                    # alias for coven-code
coven-code -p "fix this bug"  # headless one-shot
```

## Providers

Supports Anthropic (Claude) and Codex (OpenAI Codex via ChatGPT/Codex login).

```bash
coven-code --provider anthropic "refactor this"
coven-code --provider codex "explain this"
```

## Configuration

Settings: `~/.coven-code/settings.json`  
Env prefix: `COVEN_CODE_*`

## Links

- [OpenCoven](https://opencoven.ai)
- [GitHub](https://github.com/OpenCoven/coven-code)
- [Issues](https://github.com/OpenCoven/coven-code/issues)
- [Upstream (Claurst)](https://github.com/Kuberwastaken/claurst)
