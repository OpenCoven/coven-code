# Contributing to OpenCoven

Thank you for your interest in contributing. Coven Code is licensed under GPL-3.0 (see [LICENSE.md](./LICENSE.md)) and is community-driven. We want contributing to be easy, open, and safe for everyone.

## Developer Certificate of Origin (DCO)

OpenCoven uses the **Developer Certificate of Origin (DCO) v1.1** for all contributions. This is a lightweight mechanism — not a CLA — that asks you to certify that you have the right to submit what you're submitting.

By making a contribution to this project, you certify that:

> (a) The contribution was created in whole or in part by you and you have the right to submit it under the open source license indicated in the file; or
>
> (b) The contribution is based upon previous work that, to the best of your knowledge, is covered under an appropriate open source license and you have the right under that license to submit that work with modifications, whether created in whole or in part by you, under the same open source license (unless you are permitted to submit under a different license), as indicated in the file; or
>
> (c) The contribution was provided directly to you by some other person who certified (a), (b) or (c) and you have not modified it.
>
> (d) You understand and agree that this project and the contribution are public and that a record of the contribution (including all personal information you submit with it, including your sign-off) is maintained indefinitely and may be redistributed consistent with this project or the open source license(s) involved.

### How to Sign Off

Add a `Signed-off-by` line to your commit message:

```
git commit -s -m "Your commit message"
```

This produces:

```
Your commit message

Signed-off-by: Your Name <your.email@example.com>
```

### Patent Non-Assertion

By contributing, you additionally agree not to assert any patent claims — now held or later acquired — against this project or its users that arise from your contribution. This is in addition to the patent license that section 11 of GPL-3.0 requires from every contributor.

## What We're Looking For

- Bug fixes and reliability improvements
- Documentation and example improvements
- New skills, tools, and integrations
- Performance improvements
- Community-requested features

## What We're Not

OpenCoven is not a contribution vehicle for proprietary forks. If you are building a closed-source derivative of OpenCoven's architecture, please do not use contribution as a means to learn implementation details that are not yet public. We welcome genuine collaborators.

## Getting Started

1. Fork the repository
2. Create a feature branch: `git checkout -b feature/your-feature`
3. Make your changes with signed-off commits: `git commit -s`
4. Open a pull request with a clear description

## Questions?

Join the Discord: https://discord.gg/OpenCoven

## Repeating timing-sensitive tests

Use Python 3 and the Rust toolchain pinned in Rust CI. From the repository root, the commands below build once per suite and run each exact test in separate processes with bounded concurrency. Each row reports attempts, failures and wall time for that case. The runner prints the first failed attempt's output and exits nonzero if any attempt failed, including a filter that ran zero tests.

```sh
export RUSTUP_TOOLCHAIN=1.100.0
python3 scripts/repeat-timing-tests.py mcp --attempts 300 --workers 4
python3 scripts/repeat-timing-tests.py parity --attempts 30 --workers 2
python3 scripts/repeat-timing-tests.py stop --attempts 10 --workers 2  # native macOS
```

On native Windows, run `python scripts/repeat-timing-tests.py windows --attempts 5 --workers 2` with the pinned toolchain and Windows PowerShell available. To repeat these suites on the hosted operating systems, dispatch **Rust CI** with the **Repeat the timing-sensitive fixtures** option enabled, or run `gh workflow run rust-ci.yml --ref BRANCH -f repeat_timing_tests=true`. Keep the run URL and the tested SHA with your results.

| Case | What a passing run establishes |
|---|---|
| MCP OAuth | Revocation retires a pending callback and releases its port. A callback binds the port from its redirect URI even when multiple processes are testing at once. |
| Endpoint privacy | A refused GET and a refused discovered POST report the connection category and redact the fixture's endpoint secrets. These fixtures expect loopback port 1 to refuse connections. |
| Classic/Next parity | The two renderers agree on input-owning surfaces with elapsed turn time fixed for both draws. |
| macOS scoped Stop | The shell writes the control file, receives Stop in the run's process group, is reaped and leaves the second file absent. |
| Windows cleanup | Cancellation stops the active PowerShell ticker and its grandchild in their respective cases. Ordinary background completion preserves exit code 3 and leaves the intended detached child running. |
| Windows installer | A redirect reaches a slow body, the production download times out, and the installation fixture observes cleanup. |
| Terminal quit | The first Ctrl+C displays the confirmation. The second returns control to a shell that executes a fresh command. The separate raw-PTY checks verify keyboard restoration in Classic and Next. |

For terminal quit, build the engine with `(cd src-rust && cargo build --locked -p claurst)`, then run each size against that binary. The terminal harness prints the assertions and final counts. Its README describes the scratch settings and captured panes.

```sh
REQUIRE_TMUX=1 TUI_WIDTH=80 TUI_HEIGHT=24 bash scripts/tui-tests/run.sh 06_quit
REQUIRE_TMUX=1 TUI_WIDTH=120 TUI_HEIGHT=40 bash scripts/tui-tests/run.sh 06_quit
```
