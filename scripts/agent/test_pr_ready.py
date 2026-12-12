"""Offline tests for pr-ready.sh: the verdict, and the script against a fake gh."""
import importlib.util
import json
import os
from pathlib import Path
import subprocess
import tempfile
import textwrap
import unittest

HERE = Path(__file__).resolve().parent
spec = importlib.util.spec_from_file_location("pr_ready", HERE / "pr_ready.py")
pr_ready = importlib.util.module_from_spec(spec)
spec.loader.exec_module(pr_ready)

HEAD = "a" * 40
BASE = "b" * 40


def pull(mergeable=True, merge_state="clean", **extra):
    data = {
        "number": 7,
        "title": "example",
        "state": "open",
        "draft": False,
        "merged": False,
        "head": {"sha": HEAD},
        "base": {"ref": "main", "sha": BASE},
        "mergeable": mergeable,
        "mergeable_state": merge_state,
    }
    data.update(extra)
    return data


def run(id, name, conclusion="success", status="completed", suite=1, started="2026-11-19T01:00:00Z"):
    return {
        "id": id,
        "name": name,
        "status": status,
        "conclusion": conclusion if status == "completed" else None,
        "started_at": started,
        "check_suite": {"id": suite},
    }


AHEAD = {"status": "ahead", "ahead_by": 2, "behind_by": 0}
def workflow(id, name, suite, conclusion="success", status="completed", path=None, event="pull_request"):
    return {
        "id": id,
        "name": name,
        "event": event,
        "path": path or f".github/workflows/{name.lower().replace(' ', '-')}.yml",
        "check_suite_id": suite,
        "status": status,
        "conclusion": conclusion if status == "completed" else None,
    }


WORKFLOWS = [
    workflow(101, "Rust CI", 1, "cancelled"),
    workflow(102, "Rust CI", 2),
    workflow(103, "Release marker tests", 3),
]


def verdict(p=None, compare=AHEAD, checks=(), statuses=(), tries=1, min_checks=1, workflows=WORKFLOWS, required=()):
    _, reasons = pr_ready.evaluate(
        p or pull(), compare, list(checks), list(statuses), list(workflows), tries, min_checks, required
    )
    return pr_ready.verdict_line(reasons)


class VerdictTests(unittest.TestCase):
    def test_all_green_is_ready(self):
        self.assertEqual(verdict(checks=[run(1, "Format, lint, and test"), run(2, "CodeQL")]), "READY")

    def test_cancelled_duplicate_then_later_success_counts_as_success(self):
        checks = [
            run(10, "Format, lint, and test", "cancelled", suite=1, started="2026-11-19T01:00:00Z"),
            run(11, "Format, lint, and test", "success", suite=2, started="2026-11-19T01:05:00Z"),
        ]
        self.assertEqual(verdict(checks=checks), "READY")

    def test_latest_run_wins_even_when_it_failed(self):
        checks = [
            run(10, "Format, lint, and test", "success", suite=1, started="2026-11-19T01:00:00Z"),
            run(11, "Format, lint, and test", "cancelled", suite=2, started="2026-11-19T01:05:00Z"),
        ]
        self.assertEqual(verdict(checks=checks), "NOT READY: Rust CI / Format, lint, and test: cancelled")

    def test_higher_id_is_the_newer_run(self):
        checks = [run(11, "job", "success"), run(10, "job", "failure")]
        self.assertEqual(verdict(checks=checks), "READY")

    def test_queued_rerun_without_started_at_is_the_latest(self):
        checks = [
            run(10, "job", "success", started="2026-11-19T01:00:00Z"),
            run(11, "job", status="queued", started=None),
        ]
        self.assertEqual(verdict(checks=checks), "NOT READY: Rust CI / job: queued")

    def test_workflow_run_with_no_check_runs_yet_is_not_ready(self):
        workflows = WORKFLOWS + [workflow(104, "TUI Tests", 4, status="queued")]
        result = verdict(checks=[run(1, "a")], workflows=workflows)
        self.assertEqual(result, "NOT READY: workflow TUI Tests: queued")

    def test_workflow_that_failed_without_jobs_is_not_ready(self):
        workflows = WORKFLOWS + [workflow(104, "TUI Tests", 4, "startup_failure")]
        result = verdict(checks=[run(1, "a")], workflows=workflows)
        self.assertEqual(result, "NOT READY: workflow TUI Tests: startup_failure")

    def test_rerun_workflow_supersedes_a_cancelled_one(self):
        # WORKFLOWS holds a cancelled Rust CI run (101) and a later green one (102).
        self.assertEqual(verdict(checks=[run(1, "a")]), "READY")

    def test_pending_run_is_not_ready(self):
        checks = [run(1, "Format, lint, and test"), run(2, "Analyze (rust)", status="in_progress")]
        self.assertEqual(verdict(checks=checks), "NOT READY: Rust CI / Analyze (rust): in_progress")

    def test_same_job_name_in_two_workflows_is_kept_apart(self):
        checks = [run(1, "test", "success", suite=1), run(2, "test", "failure", suite=3)]
        self.assertEqual(verdict(checks=checks), "NOT READY: Release marker tests / test: failure")

    def test_same_check_name_from_two_apps_is_kept_apart(self):
        a = dict(run(1, "Review", "success", suite=90), app={"slug": "app-one"})
        b = dict(run(2, "Review", "failure", suite=91), app={"slug": "app-two"})
        self.assertEqual(verdict(checks=[b, a]), "NOT READY: Review (app-two): failure")

    def test_skipped_and_neutral_pass(self):
        checks = [run(1, "a", "skipped"), run(2, "b", "neutral")]
        self.assertEqual(verdict(checks=checks), "READY")

    def test_null_mergeable_after_retries_is_not_ready(self):
        result = verdict(p=pull(mergeable=None, merge_state="unknown"), checks=[run(1, "a")], tries=12)
        self.assertEqual(result, "NOT READY: mergeable still unknown after 12 tries")

    def test_conflicting_pr_is_not_ready(self):
        result = verdict(p=pull(mergeable=False, merge_state="dirty"), checks=[run(1, "a")])
        self.assertEqual(result, "NOT READY: not mergeable (mergeable_state=dirty)")

    def test_blocked_state_is_not_ready(self):
        result = verdict(p=pull(merge_state="blocked"), checks=[run(1, "a")])
        self.assertEqual(result, "NOT READY: mergeable_state=blocked")

    def test_main_not_merged_in_is_not_ready(self):
        compare = {"status": "diverged", "ahead_by": 3, "behind_by": 7}
        result = verdict(compare=compare, checks=[run(1, "a")])
        self.assertEqual(result, "NOT READY: origin/main is not merged into the head (behind by 7)")

    def test_no_checks_is_not_ready_unless_allowed(self):
        self.assertEqual(
            verdict(checks=[]), "NOT READY: 0 check names on the head, expected at least 1"
        )
        self.assertEqual(verdict(checks=[], min_checks=0), "READY")

    def test_latest_commit_status_per_context(self):
        statuses = [
            {"id": 1, "context": "Vercel", "state": "pending", "created_at": "2026-11-19T01:00:00Z"},
            {"id": 2, "context": "Vercel", "state": "success", "created_at": "2026-11-19T01:01:00Z"},
        ]
        self.assertEqual(verdict(checks=[run(1, "a")], statuses=statuses), "READY")
        self.assertEqual(
            verdict(checks=[run(1, "a")], statuses=statuses[:1]), "NOT READY: status Vercel: pending"
        )

    def test_two_workflows_with_one_name_are_kept_apart(self):
        workflows = WORKFLOWS + [
            workflow(104, "Tests", 4, "failure", path=".github/workflows/a.yml"),
            workflow(105, "Tests", 5, path=".github/workflows/b.yml"),
        ]
        result = verdict(checks=[run(1, "a")], workflows=workflows)
        self.assertEqual(result, "NOT READY: workflow Tests: failure")

    def test_dispatched_run_does_not_stand_in_for_a_failed_pr_run(self):
        workflows = WORKFLOWS + [workflow(110, "Rust CI", 10, event="workflow_dispatch")]
        checks = [
            run(1, "Format, lint, and test", "failure", suite=2),
            run(5, "Format, lint, and test", "success", suite=10),
        ]
        result = verdict(checks=checks, workflows=workflows)
        self.assertEqual(result, "NOT READY: Rust CI / Format, lint, and test: failure")
        failed_pr_run = [w for w in WORKFLOWS if w["id"] != 102] + [workflow(102, "Rust CI", 2, "failure")]
        result = verdict(checks=[run(1, "a")], workflows=failed_pr_run + workflows[-1:])
        self.assertEqual(result, "NOT READY: workflow Rust CI: failure")

    def test_runs_for_another_pr_on_the_same_head_are_left_out(self):
        failing = [w for w in WORKFLOWS if w["id"] != 102] + [
            dict(workflow(102, "Rust CI", 2, "failure"), pull_requests=[{"number": 7}])
        ]
        other = dict(workflow(130, "Rust CI", 13), pull_requests=[{"number": 8}])
        checks = [
            run(1, "Format, lint, and test", "failure", suite=2),
            run(9, "Format, lint, and test", "success", suite=13),
        ]
        result = verdict(checks=checks, workflows=failing + [other])
        self.assertIn("Rust CI / Format, lint, and test: failure", result)
        self.assertIn("workflow Rust CI: failure", result)

    def test_run_shared_by_several_prs_is_not_ready(self):
        shared = [w for w in WORKFLOWS if w["id"] != 102] + [
            dict(workflow(102, "Rust CI", 2), pull_requests=[{"number": 8}, {"number": 7}])
        ]
        self.assertEqual(
            verdict(checks=[run(1, "a")], workflows=shared),
            "NOT READY: workflow Rust CI run 102 belongs to PRs #7, #8 on one head; check by hand",
        )

    def test_required_workflow_without_a_run_is_not_ready(self):
        self.assertEqual(
            verdict(checks=[run(1, "a")], required=["TUI Tests"]),
            "NOT READY: workflow TUI Tests: no run on the head yet",
        )
        self.assertEqual(verdict(checks=[run(1, "a")], required=["Rust CI"]), "READY")
        dispatched = [workflow(120, "TUI Tests", 12, event="workflow_dispatch")]
        self.assertEqual(
            verdict(checks=[run(1, "a")], workflows=WORKFLOWS + dispatched, required=["TUI Tests"]),
            "NOT READY: workflow TUI Tests: no run on the head yet",
        )

    def test_unstable_is_not_ready_and_has_hooks_is_ready(self):
        self.assertEqual(verdict(p=pull(merge_state="unstable"), checks=[run(1, "a")]), "NOT READY: mergeable_state=unstable")
        self.assertEqual(verdict(p=pull(merge_state="has_hooks"), checks=[run(1, "a")]), "READY")

    def test_error_status_is_not_ready(self):
        statuses = [{"id": 1, "context": "Vercel", "state": "error"}]
        self.assertEqual(verdict(checks=[run(1, "a")], statuses=statuses), "NOT READY: status Vercel: error")

    def test_merged_pr_reports_only_that(self):
        diverged = {"status": "diverged", "ahead_by": 3, "behind_by": 7}
        result = verdict(
            p=pull(None, "unknown", state="closed", merged=True), compare=diverged, checks=[run(1, "a")]
        )
        self.assertEqual(result, "NOT READY: already merged")

    def test_closed_draft_pr_lists_every_reason(self):
        result = verdict(p=pull(merge_state="draft", draft=True, state="closed"), checks=[run(1, "a")])
        self.assertIn("PR is closed", result)
        self.assertIn("PR is a draft", result)


FAKE_GH = textwrap.dedent(
    """\
    #!/usr/bin/env python3
    import json, os, sys
    root = os.environ["FAKE_GH_DIR"]
    with open(os.path.join(root, "calls.log"), "a") as log:
        log.write(json.dumps(sys.argv[1:]) + "\\n")
    endpoint = sys.argv[2]
    def emit(name):
        with open(os.path.join(root, name)) as f:
            sys.stdout.write(f.read())
    if "/pulls/" in endpoint:
        counter = os.path.join(root, "pull-count")
        n = int(open(counter).read()) if os.path.exists(counter) else 0
        open(counter, "w").write(str(n + 1))
        pulls = json.load(open(os.path.join(root, "pulls.json")))
        print(json.dumps(pulls[min(n, len(pulls) - 1)]))
    elif "/compare/" in endpoint:
        assert sys.argv[sys.argv.index("--jq") + 1] == "{status, ahead_by, behind_by}", sys.argv
        emit("compare.json")
    elif "/check-runs" in endpoint:
        emit("check-runs.json")
    elif "/statuses" in endpoint:
        emit("statuses.json")
    elif "/actions/runs" in endpoint:
        emit("runs.json")
    else:
        sys.exit("unexpected endpoint " + endpoint)
    """
)


class ScriptTests(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.dir = Path(self.tmp.name)
        gh = self.dir / "gh"
        gh.write_text(FAKE_GH)
        gh.chmod(0o755)
        self.write("compare.json", AHEAD)
        # Two pages, as `gh api --paginate --slurp` returns them.
        self.write(
            "check-runs.json",
            [
                {"total_count": 2, "check_runs": [run(1, "Format, lint, and test")]},
                {"total_count": 2, "check_runs": [run(2, "Analyze (rust)", suite=9)]},
            ],
        )
        self.write("statuses.json", [[]])
        self.write("runs.json", [{"workflow_runs": WORKFLOWS}])

    def tearDown(self):
        self.tmp.cleanup()

    def write(self, name, data):
        (self.dir / name).write_text(json.dumps(data))

    def script(self, *args, tries="3"):
        env = dict(
            os.environ,
            PATH=f"{self.dir}{os.pathsep}{os.environ['PATH']}",
            FAKE_GH_DIR=str(self.dir),
            PR_READY_TRIES=tries,
            PR_READY_DELAY="0",
        )
        return subprocess.run(
            ["bash", str(HERE / "pr-ready.sh"), *args], env=env, capture_output=True, text=True
        )

    def calls(self):
        return [json.loads(line) for line in (self.dir / "calls.log").read_text().splitlines()]

    def test_retries_while_mergeable_is_null_then_ready(self):
        self.write("pulls.json", [pull(None, "unknown"), pull(None, "unknown"), pull()])
        result = self.script("7")
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertIn(f"head:      {HEAD}", result.stdout)
        self.assertIn("mergeable: true (clean) after 3 tries", result.stdout)
        self.assertIn("success          Rust CI / Format, lint, and test", result.stdout)
        self.assertIn("success          Analyze (rust)", result.stdout)
        self.assertIn("checks:    2 check names", result.stdout)
        self.assertTrue(result.stdout.rstrip().endswith("READY"))

    def test_null_after_every_retry_is_not_ready(self):
        self.write("pulls.json", [pull(None, "unknown")])
        result = self.script("7")
        self.assertEqual(result.returncode, 1, result.stdout + result.stderr)
        self.assertIn("NOT READY: mergeable still unknown after 3 tries", result.stdout)
        self.assertEqual(sum("/pulls/" in c[1] for c in self.calls()), 4)

    def test_only_reads_through_rest(self):
        self.write("pulls.json", [pull()])
        result = self.script("7", "--repo", "Example/repo")
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        calls = self.calls()
        self.assertEqual(len(calls), 6)
        for call in calls:
            self.assertEqual(call[0], "api")
            self.assertTrue(call[1].startswith("repos/Example/repo/"), call)
            self.assertNotIn("graphql", call[1])
            self.assertFalse({"-X", "--method", "-f", "-F", "--input"} & set(call), call)
            if any(part in call[1] for part in ("/check-runs", "/statuses", "/actions/runs")):
                self.assertIn("--paginate", call, call)
                self.assertIn("--slurp", call, call)
            if "/check-runs" in call[1]:
                # The default filter=latest would hide runs the per-workflow keys need.
                self.assertIn("filter=all", call[1])

    def test_closed_pr_is_not_retried(self):
        self.write("pulls.json", [pull(None, "unknown", state="closed")])
        result = self.script("7")
        self.assertEqual(result.returncode, 1)
        self.assertIn("NOT READY: PR is closed", result.stdout)
        # One read before the checks, one after.
        self.assertEqual(sum("/pulls/" in c[1] for c in self.calls()), 2)

    def test_head_that_moves_during_the_check_is_not_ready(self):
        moved = pull()
        moved["head"] = {"sha": "b" * 40}
        self.write("pulls.json", [pull(), moved])
        result = self.script("7")
        self.assertEqual(result.returncode, 1, result.stdout + result.stderr)
        self.assertIn(f"the head moved to {'b' * 40} during the check", result.stdout)

    def test_base_commit_that_moves_during_the_check_is_not_ready(self):
        new_base = "c" * 40
        self.write("pulls.json", [pull(), pull(base={"ref": "main", "sha": new_base})])
        result = self.script("7")
        self.assertEqual(result.returncode, 1, result.stdout + result.stderr)
        self.assertIn("base changed during the check; rerun", result.stdout)

    def test_pr_retargeted_to_a_branch_with_the_same_sha_is_not_ready(self):
        self.write("pulls.json", [pull(), pull(base={"ref": "release", "sha": BASE})])
        result = self.script("7")
        self.assertEqual(result.returncode, 1, result.stdout + result.stderr)
        self.assertIn("base changed during the check; rerun", result.stdout)

    def test_compares_the_captured_base_commit_instead_of_the_branch_name(self):
        self.write("pulls.json", [pull()])
        result = self.script("7")
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertIn(f"repos/OpenCoven/coven-code/compare/{BASE}...{HEAD}", [c[1] for c in self.calls()])

    def test_require_workflow_option(self):
        self.write("pulls.json", [pull()])
        result = self.script("7", "--require-workflow", "TUI Tests", "--require-workflow", "Rust CI")
        self.assertEqual(result.returncode, 1, result.stdout + result.stderr)
        self.assertIn("NOT READY: workflow TUI Tests: no run on the head yet", result.stdout)

    def test_api_failure_exits_2(self):
        self.write("pulls.json", [pull()])
        (self.dir / "check-runs.json").unlink()
        result = self.script("7")
        self.assertEqual(result.returncode, 2, result.stdout + result.stderr)

    def test_pull_that_is_not_an_object_exits_2(self):
        self.write("pulls.json", [["not", "a", "pull"]])
        result = self.script("7")
        self.assertEqual(result.returncode, 2, result.stdout + result.stderr)
        self.assertIn("unexpected API response", result.stderr)
        self.assertNotIn("Traceback", result.stderr)


if __name__ == "__main__":
    unittest.main()
