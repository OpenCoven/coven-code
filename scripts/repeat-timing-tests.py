#!/usr/bin/env python3
"""Repeat the timing-sensitive fixtures from #568 in independent test processes."""

import argparse
from concurrent.futures import ThreadPoolExecutor
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import time

ROOT = Path(__file__).resolve().parents[1]
# Package, Cargo target arguments and exact libtest names.
SUITES = {
    "mcp": ("claurst-mcp", ["--lib"], [
        "oauth::tests::bind_callback_listener_reuses_redirect_port",
        "oauth::plugin_session_tests::plugin_revocation_releases_pending_oauth_callback_listener",
        "rmcp_backend::endpoint_privacy_tests::get_refusal_redacts_userinfo_query_and_fragment",
        "rmcp_backend::endpoint_privacy_tests::discovered_post_refusal_redacts_userinfo_query_and_fragment",
    ]),
    "parity": ("claurst-tui", ["--test", "presentation_parity"], [
        "next_draws_permission_requests_itself_unless_another_surface_is_open",
        "next_hands_every_input_owning_surface_to_classic",
    ]),
    "stop": ("claurst", ["--test", "workspace_policy"], [
        "stopping_a_scoped_run_mid_command_prevents_its_delayed_write",
        "stopping_a_scoped_run_prevents_a_delayed_background_write",
    ]),
    "windows": ("claurst-tools", ["--test", "foreground_windows"], [
        "cancelled_powershell_stops_its_process",
        "cancelled_powershell_stops_its_grandchild",
        "bash_background_exit_keeps_its_code_and_a_detached_process",
    ]),
}


def test_binary(suite):
    package, target, _ = SUITES[suite]
    result = subprocess.run(
        ["cargo", "test", "--locked", "--no-run", "--message-format=json",
         "-p", package, *target],
        cwd=ROOT / "src-rust", stdout=subprocess.PIPE, text=True,
    )
    artifacts = [json.loads(line) for line in result.stdout.splitlines()]
    for record in artifacts:
        if record["reason"] == "compiler-message":
            print(record["message"]["rendered"], file=sys.stderr, end="")
    result.check_returncode()
    binary, = [a["executable"] for a in artifacts if a["reason"] == "compiler-artifact"
               and a["profile"]["test"] and a["executable"]]
    return binary


def repeat_case(pool, args, name, command, success_line, cwd=None):
    def attempt(number):
        # Give each process its own settings and scratch working directory.
        with tempfile.TemporaryDirectory() as scratch:
            env = dict(os.environ, HOME=scratch, COVEN_CODE_HOME=scratch,
                       COVEN_HOME=scratch, COVEN_CAVE_HOME=scratch)
            if os.name == "nt":
                # CI invokes Python from PowerShell 7. Let Windows PowerShell
                # discover its own built-in modules (including Get-FileHash).
                env.pop("PSMODULEPATH", None)
            result = subprocess.run(command, env=env, cwd=cwd or scratch,
                                    stdout=subprocess.PIPE, stderr=subprocess.STDOUT,
                                    text=True, errors="replace")
        if result.returncode or success_line not in result.stdout.splitlines():
            return f"attempt {number} (exit {result.returncode})\n{result.stdout}"
        return None

    start = time.monotonic()
    failures = 0
    for failure in pool.map(attempt, range(1, args.attempts + 1)):
        if failure is not None:
            if failures == 0:
                print(f"{name} first failing {failure}", flush=True)
            failures += 1
    print(f"{name}: attempts={args.attempts} failures={failures} "
          f"elapsed={time.monotonic() - start:.2f}s workers={args.workers}", flush=True)
    return failures


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("suite", choices=SUITES)
    parser.add_argument("--attempts", required=True, type=int, help="runs per case")
    parser.add_argument("--workers", type=int, default=2, help="maximum concurrent processes")
    args = parser.parse_args()
    if args.attempts < 1 or args.workers < 1:
        parser.error("attempts and workers must be positive")
    if args.suite == "stop" and sys.platform != "darwin":
        parser.error("the scoped Stop tests require macOS")
    if args.suite == "windows" and os.name != "nt":
        parser.error("these process and installer tests require native Windows")

    binary = test_binary(args.suite)
    failures = 0
    with ThreadPoolExecutor(max_workers=args.workers) as pool:
        for name in SUITES[args.suite][2]:
            command = [binary, name, "--exact", "--color", "never"]
            failures += repeat_case(pool, args, name, command, f"test {name} ... ok")
        if args.suite == "windows":
            command = ["powershell.exe", "-NoProfile", "-NonInteractive", "-File",
                       str(ROOT / "scripts/install-ps1-checksums.test.ps1")]
            failures += repeat_case(pool, args, "installer redirect and body timeout", command,
                                    "install.ps1 checksum and inert integration fixtures passed",
                                    cwd=ROOT)
    return int(failures != 0)


if __name__ == "__main__":
    sys.exit(main())
