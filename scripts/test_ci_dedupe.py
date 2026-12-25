#!/usr/bin/env python3
"""Self-tests and ci.yml drift check for scripts/ci_dedupe.py (#9740): fake `gh`, no network."""

import contextlib
import io
import json
import os
import re
import sys
import tempfile
import unittest

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import ci_dedupe as dedupe  # noqa: E402

REPO, SHA, REF = "rust-works/succinctly", "a" * 40, "refs/heads/main"
CI_YML = os.path.join(os.path.dirname(os.path.dirname(os.path.abspath(__file__))), ".github", "workflows", "ci.yml")
NO_SLEEP = lambda _: None  # noqa: E731


def all_jobs(overrides=None, start_id=1000):
    overrides = overrides or {}
    names = [n for grp in dedupe.JOB_GROUPS.values() for n in grp]
    return [
        {"id": start_id + i, "name": n, "status": st, "conclusion": conc}
        for i, n in enumerate(names)
        for st, conc in [overrides.get(n, ("completed", "success"))]
    ]


def mg_run(rid, created="2026-12-25T10:00:00Z", sha=SHA, event="merge_group", path=dedupe.WORKFLOW_PATH):
    return {"id": rid, "head_sha": sha, "event": event, "path": path, "created_at": created}


class FakeGh:
    def __init__(self, runs=None, jobs_by_run=None, job_pages=None, fail_map=None):
        self.runs, self.jobs_by_run = runs or [], jobs_by_run or {}
        self.job_pages = job_pages or {}
        self.fail_map = {k: list(v) for k, v in (fail_map or {}).items()}
        self.calls = []

    def __call__(self, args):
        self.calls.append(args)
        ep = args[1]
        for key, seq in self.fail_map.items():
            if key in ep and seq:
                action = seq.pop(0)
                if isinstance(action, Exception):
                    raise action
                return action
        page = int(re.search(r"[?&]page=(\d+)", ep).group(1))
        start = (page - 1) * 100
        if "/workflows/ci.yml/runs?" in ep:
            return json.dumps({"total_count": len(self.runs), "workflow_runs": self.runs[start : start + 100]})
        rid = int(re.search(r"/actions/runs/(\d+)/jobs\?", ep).group(1))
        if rid in self.job_pages:
            return json.dumps(self.job_pages[rid].get(page, {"total_count": 0, "jobs": []}))
        jobs = self.jobs_by_run.get(rid, [])
        return json.dumps({"total_count": len(jobs), "jobs": jobs[start : start + 100]})


def run_cli(fake, *argv, env=None):
    out = io.StringIO()
    with contextlib.redirect_stdout(out):
        code = dedupe.main(list(argv), runner=fake, environ=env or {}, sleep=NO_SLEEP)
    return code, out.getvalue()


class DedupeTests(unittest.TestCase):
    def test_clean_run_and_empty_runs_and_github_output(self):
        skip, summary = dedupe.decide_skips(REPO, SHA, "push", REF, runner=FakeGh([mg_run(1)], {1: all_jobs()}), sleep=NO_SLEEP)
        self.assertEqual(skip, {g: True for g in dedupe.JOB_GROUPS})
        self.assertIn("skipping 17/17 group(s)", summary)
        empty, reason = dedupe.decide_skips(REPO, SHA, "push", REF, runner=FakeGh([]), sleep=NO_SLEEP)
        self.assertEqual(empty, {})
        self.assertIn("no merge_group run", reason)
        with tempfile.NamedTemporaryFile("r+", encoding="utf-8") as out_f:
            code, stdout = run_cli(FakeGh([mg_run(1)], {1: all_jobs()}), env={"REPO": REPO, "SHA": SHA, "EVENT": "push", "REF": REF, "GITHUB_OUTPUT": out_f.name})
            self.assertEqual(code, 0)
            self.assertIn("::notice::ci_dedupe:", stdout)
            out_f.seek(0)
            line = out_f.read().strip()
            self.assertTrue(line.startswith("skip="))
            self.assertEqual(json.loads(line[5:]), skip)

    def test_single_job_and_matrix_leg_reruns(self):
        for overrides, rerun_group in (
            ({"Crate package": ("completed", "failure")}, "crate-package"),
            ({"MSRV": ("in_progress", None)}, "msrv"),
            ({"Test (x86_64) (simd)": ("completed", "failure")}, "test-x86"),
        ):
            with self.subTest(rerun=rerun_group):
                skip, _ = dedupe.decide_skips(REPO, SHA, "push", REF, runner=FakeGh([mg_run(1)], {1: all_jobs(overrides)}), sleep=NO_SLEEP)
                self.assertEqual(set(skip), set(dedupe.JOB_GROUPS) - {rerun_group})

    def test_pagination_over_100_jobs_and_truncation_fail_safe(self):
        extra = [{"id": 5000 + i, "name": f"Extra {i}", "status": "completed", "conclusion": "success"} for i in range(85)]
        fake = FakeGh([mg_run(1)], {1: extra + all_jobs()})
        skip, _ = dedupe.decide_skips(REPO, SHA, "push", REF, runner=fake, sleep=NO_SLEEP)
        self.assertEqual(len(skip), len(dedupe.JOB_GROUPS))
        self.assertGreaterEqual(sum("/jobs?" in c[1] for c in fake.calls), 2)
        trunc = FakeGh([mg_run(1)], job_pages={1: {1: {"total_count": 105, "jobs": all_jobs()}, 2: {"total_count": 105, "jobs": []}}})
        with self.assertRaises(dedupe.DedupeError):
            dedupe.decide_skips(REPO, SHA, "push", REF, runner=trunc, sleep=NO_SLEEP)

    def test_multiple_runs_precedence_and_duplicate_name_ambiguity(self):
        j1 = all_jobs({"Clippy": ("completed", "failure"), "Format": ("completed", "success"), "MSRV": ("completed", "success"), "Documentation": ("completed", "success")})
        j2 = all_jobs({"Clippy": ("completed", "success"), "Format": ("completed", "failure"), "MSRV": ("completed", "cancelled"), "Documentation": ("in_progress", None)}, start_id=2000)
        j2.append({"id": 9999, "name": "Crate package", "status": "completed", "conclusion": "success"})
        runs = [mg_run(20, "2026-12-25T10:10:00Z"), mg_run(10, "2026-12-25T10:00:00Z"), mg_run(30, sha="b" * 40), mg_run(31, event="push"), mg_run(32, path=".github/workflows/other.yml")]
        skip, _ = dedupe.decide_skips(REPO, SHA, "push", REF, runner=FakeGh(runs, {10: j1, 20: j2}), sleep=NO_SLEEP)
        self.assertIn("clippy", skip)
        self.assertIn("msrv", skip)
        for group in ("fmt", "docs", "crate-package"):
            self.assertNotIn(group, skip)

    def test_transient_retry_and_global_fail_safe_on_errors(self):
        ok_jobs = json.dumps({"total_count": len(all_jobs()), "jobs": all_jobs()})
        skip, _ = dedupe.decide_skips(REPO, SHA, "push", REF, runner=FakeGh([mg_run(1)], fail_map={"/jobs?": [dedupe.DedupeError("502"), ok_jobs]}), sleep=NO_SLEEP)
        self.assertEqual(len(skip), len(dedupe.JOB_GROUPS))
        for label, fake in (
            ("api_error", FakeGh([mg_run(1)], fail_map={"/jobs?": [dedupe.DedupeError("500")] * 3})),
            ("bad_json", FakeGh([mg_run(1)], fail_map={"/jobs?": ["not-json"] * 3})),
            ("second_run_fails", FakeGh([mg_run(1), mg_run(2)], {1: all_jobs()}, fail_map={"/runs/2/jobs?": [dedupe.DedupeError("503")] * 3})),
        ):
            with self.subTest(label=label), tempfile.NamedTemporaryFile("r+", encoding="utf-8") as out_f:
                code, stdout = run_cli(fake, env={"REPO": REPO, "SHA": SHA, "EVENT": "push", "REF": REF, "GITHUB_OUTPUT": out_f.name})
                self.assertEqual(code, 0)
                self.assertIn("::warning::ci_dedupe:", stdout)
                out_f.seek(0)
                self.assertEqual(out_f.read().strip(), "skip={}")

    def test_guards_and_dry_run(self):
        for event, ref, sha in (
            ("pull_request", REF, SHA),
            ("merge_group", "refs/heads/gh-readonly-queue/main/pr-1-abc", SHA),
            ("workflow_dispatch", REF, SHA),
            ("push", "refs/heads/feature", SHA),
            ("push", REF, "not-a-sha"),
            ("push", REF, ""),
        ):
            fake = FakeGh([mg_run(1)], {1: all_jobs()})
            self.assertEqual((dedupe.decide_skips(REPO, sha, event, ref, runner=fake, sleep=NO_SLEEP)[0], fake.calls), ({}, []))
        with tempfile.NamedTemporaryFile("r+", encoding="utf-8") as out_f:
            code, stdout = run_cli(FakeGh([mg_run(1)], {1: all_jobs()}), "--dry-run", env={"REPO": REPO, "SHA": SHA, "EVENT": "push", "REF": REF, "GITHUB_OUTPUT": out_f.name})
            self.assertEqual(code, 0)
            self.assertEqual(len(json.loads(stdout.strip().splitlines()[-1])), len(dedupe.JOB_GROUPS))
            out_f.seek(0)
            self.assertEqual(out_f.read(), "")


class WorkflowDriftTests(unittest.TestCase):
    def test_ci_yml_matches_job_groups_and_skip_wiring(self):
        with open(CI_YML, encoding="utf-8") as fh:
            text = fh.read()
        self.assertIn("skip: ${{ steps.dedupe.outputs.skip }}", text)
        self.assertNotIn("retest", text)
        blocks = re.split(r"(?m)^  ([a-z0-9-]+):\n", text.split("\njobs:\n", 1)[1])[1:]
        skip_rx = re.compile(r"fromJSON\(needs\.gate\.outputs\.skip \|\| '\{\}'\)\['([a-z0-9-]+)'\] != true")
        ci_groups, job_to_group, non_deduped = {}, {}, set()
        for i in range(0, len(blocks), 2):
            jid, body = blocks[i], blocks[i + 1]
            if_m = re.search(r"(?m)^    if:\s*(.+)$", body)
            if_expr = if_m.group(1) if if_m else ""
            sm = skip_rx.search(if_expr)
            if not sm:
                self.assertNotIn("needs.gate.outputs.skip", if_expr, jid)
                non_deduped.add(jid)
                continue
            group = sm.group(1)
            job_to_group[jid] = group
            name = re.search(r"(?m)^    name:\s*(.+)$", body).group(1).strip()
            if "${{ matrix.name }}" in name:
                legs = re.findall(r"(?m)^          - name:\s*(\S+)", body)
                expanded = {name.replace("${{ matrix.name }}", leg) for leg in legs}
            elif "${{ matrix.os }}" in name:
                os_list = re.search(r"(?m)^        os:\s*\[([^\]]+)\]", body).group(1)
                expanded = {name.replace("${{ matrix.os }}", item.strip()) for item in os_list.split(",")}
            else:
                expanded = {name}
            ci_groups.setdefault(group, set()).update(expanded)
        self.assertEqual(non_deduped, {"gate", "perf-guard", "coverage"})
        for agg, mat in (("test-x86", "test-x86-matrix"), ("test-arm", "test-arm-matrix"), ("test-macos-arm", "test-macos-arm-matrix")):
            self.assertEqual(job_to_group[agg], job_to_group[mat])
        self.assertEqual(set(ci_groups), set(dedupe.JOB_GROUPS))
        for group, names in dedupe.JOB_GROUPS.items():
            self.assertEqual((len(names), ci_groups[group]), (len(set(names)), set(names)), group)


if __name__ == "__main__":
    unittest.main()
