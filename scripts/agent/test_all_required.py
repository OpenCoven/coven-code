"""Exercise the summary workflow with the row streams produced by gh api --jq."""
import json
import os
from pathlib import Path
import subprocess
import tempfile
import textwrap
import unittest


WORKFLOW = Path(__file__).resolve().parents[2] / ".github/workflows/all-required.yml"


def run_row(run_id, result, prs, *, branch="feature", event="pull_request", workflow=22):
    return {
        "id": run_id, "workflow_id": workflow, "event": event, "name": "CI",
        "head_branch": branch, "head_repository": {"id": 1},
        "pull_requests": [{"number": pr} for pr in prs], "check_suite_id": run_id,
        "status": "completed", "conclusion": result,
    }


def check_row(suite, result):
    return {
        "id": 1000 + suite, "check_suite": {"id": suite}, "name": "build",
        "app": {"slug": "github-actions", "id": 2}, "status": "completed", "conclusion": result,
    }


class AllRequiredTests(unittest.TestCase):
    def test_reported_conclusion(self):
        # Run the actual shell step, including both polls, without credentials or network.
        marker = "        run: |\n"
        workflow = WORKFLOW.read_text()
        self.assertEqual(workflow.count(marker), 1)
        script = textwrap.dedent(workflow.split(marker)[1])
        cases = [
            ("superseded on one PR", [run_row(1, "cancelled", [5]), run_row(2, "success", [5])],
             [check_row(1, "failure")], 0),
            ("different PRs", [run_row(1, "failure", [5]), run_row(2, "success", [7])], [], 1),
            ("ambiguous PRs", [run_row(1, "failure", [5, 7]), run_row(2, "success", [5, 7])], [], 1),
            ("unidentified PR", [run_row(1, "failure", []), run_row(2, "success", [])], [], 1),
            ("distinct CodeQL refs",
             [run_row(1, "failure", [], branch="refs/pull/5/head", event="dynamic"),
              run_row(2, "success", [], branch="refs/pull/7/head", event="dynamic")], [], 1),
            ("job listed before workflow", [], [check_row(3, "failure")], 1),
            ("summary's own job", [run_row(1, "success", [5], workflow=99)], [check_row(1, "failure")], 0),
            ("no other workflow", [], [], 0),
        ]
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            gh = root / "gh"
            gh.write_text("""#!/bin/sh
case "$*" in
  *'/actions/runs/100 '*) echo 99 ;;
  *'/actions/runs?'*) cat "$FIXTURE/runs" ;;
  *'/check-runs?'*) cat "$FIXTURE/checks" ;;
  *) exit 2 ;;
esac
""")
            gh.chmod(0o755)
            env = {
                "PATH": tmp + os.pathsep + os.environ["PATH"], "FIXTURE": tmp,
                "HEAD_SHA": "fixture", "SELF_RUN_ID": "100", "GITHUB_REPOSITORY": "owner/repo",
                "GITHUB_STEP_SUMMARY": str(root / "summary"), "SETTLE": "0", "POLL": "0",
                "CONFIRM": "0", "MAX_ERRORS": "1",
            }
            for name, workflows, jobs, expected in cases:
                with self.subTest(name=name):
                    for filename, rows in [("runs", workflows), ("checks", jobs)]:
                        (root / filename).write_text("".join(json.dumps(row) + "\n" for row in rows))
                    result = subprocess.run(["bash", "-c", script], env=env, capture_output=True,
                                            text=True, timeout=15)
                    self.assertEqual(result.returncode, expected, result.stdout + result.stderr)
                    # An API or parser error also exits 1. Require the actual decision.
                    self.assertIn("ended failure" if expected else "other workflow runs and checks",
                                  result.stdout)
