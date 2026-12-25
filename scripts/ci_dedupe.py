#!/usr/bin/env python3
"""Per-job CI deduplication on `push` to `main` after a `merge_group` run (#9740).

    python3 scripts/ci_dedupe.py [--repo OWNER/REPO] [--sha SHA] [--event EVENT] [--ref REF] [--dry-run]

Emits `skip=<json>` to `GITHUB_OUTPUT` mapping job groups whose constituent jobs all succeeded
in `merge_group` runs of `.github/workflows/ci.yml` for `SHA`. Any failed, in-progress, missing,
or ambiguous job is omitted so it re-runs; any API/JSON/pagination error fails safe (`skip={}`)
with a warning and exits 0.
"""

import argparse
import json
import os
import re
import subprocess
import sys
import time

WORKFLOW_PATH = ".github/workflows/ci.yml"
SHA_RE = re.compile(r"[0-9a-f]{40}")
MAX_PAGES = 20
PER_PAGE = 100
RETRY_DELAYS = (1.0, 2.0)
NON_OVERRIDING = frozenset(("cancelled", "skipped"))

JOB_GROUPS = {
    "test-x86": (
        "Test (x86_64)",
        *(f"Test (x86_64) ({leg})" for leg in (
            "cli-gated", "bench-runner-and-sse2-dispatch", "default", "simd",
            "portable-popcount", "scalar-yaml", "no-std", "deep-recursion",
        )),
    ),
    "test-arm": (
        "Test (ARM64)",
        *(f"Test (ARM64) ({leg})" for leg in (
            "cli-gated", "bench-runner-gated", "default", "simd", "simd-sve2-dispatch",
            "portable-popcount", "broadword-yaml", "scalar-yaml", "no-std",
            "clippy-all-variants", "deep-recursion",
        )),
    ),
    "test-macos-arm": (
        "Test (macOS ARM64)",
        *(f"Test (macOS ARM64) ({leg})" for leg in ("cli-gated", "simd", "deep-recursion")),
    ),
    "oniguruma": ("Oniguruma (ubuntu-26.04)", "Oniguruma (windows-latest)"),
    "clippy": ("Clippy",),
    "fmt": ("Format",),
    "skill-casing": ("Skill manifest casing",),
    "docs": ("Documentation",),
    "crate-package": ("Crate package",),
    "msrv": ("MSRV",),
    "yq-drift": ("yq golden drift check",),
    "jq-drift": ("jq golden drift check",),
    "corpus-shape-drift": ("corpus shape drift check",),
    "json-suite-drift": ("JSONTestSuite corpus drift check",),
    "corpus-shape-full-drift": ("corpus shape drift check (full corpus)",),
    "fuzz-build": ("fuzz harness compile check",),
    "jq-reader-oracle": ("jq reader oracle tests",),
}


class DedupeError(Exception):
    pass


def gh(args):
    try:
        out = subprocess.run(["gh", *args], capture_output=True, text=True, check=False, timeout=30)
    except subprocess.TimeoutExpired as err:
        raise DedupeError(f"gh {' '.join(args)}: timed out") from err
    if out.returncode != 0:
        raise DedupeError(f"gh {' '.join(args)}: {(out.stderr or out.stdout).strip()}")
    return out.stdout


def _gh_json_with_retry(endpoint, runner, sleep):
    last_err = None
    for attempt in range(len(RETRY_DELAYS) + 1):
        try:
            data = json.loads(runner(["api", endpoint]))
            if not isinstance(data, dict):
                raise DedupeError(f"expected JSON object from {endpoint}")
            return data
        except (DedupeError, json.JSONDecodeError, OSError) as err:
            last_err = err
            if attempt < len(RETRY_DELAYS):
                sleep(RETRY_DELAYS[attempt])
    raise DedupeError(f"{endpoint}: {last_err}")


def _count_fetched(items):
    if items and all(isinstance(x, dict) and x.get("id") is not None for x in items):
        return len({x["id"] for x in items})
    return len(items)


def _paginate(base_url, key, runner, sleep):
    items, expected = [], 0
    for page in range(1, MAX_PAGES + 1):
        data = _gh_json_with_retry(f"{base_url}&page={page}", runner, sleep)
        total, batch = data.get("total_count"), data.get(key)
        if isinstance(total, bool) or not isinstance(total, int) or total < 0:
            raise DedupeError(f"{base_url}: invalid total_count {total!r}")
        if not isinstance(batch, list):
            raise DedupeError(f"{base_url}: missing list {key!r}")
        expected = max(expected, total)
        items.extend(batch)
        if _count_fetched(items) >= expected or not batch:
            break
    if _count_fetched(items) < expected:
        raise DedupeError(f"{base_url}: truncated {key} ({_count_fetched(items)} < {expected})")
    return items


def decide_skips(repo, sha, event, ref="", runner=gh, sleep=time.sleep):
    """Return `(skip_map, summary)` for the given event context."""
    if event != "push":
        return {}, f"event is {event!r}, not 'push'"
    if ref and ref != "refs/heads/main":
        return {}, f"ref is {ref!r}, not 'refs/heads/main'"
    if not isinstance(sha, str) or not SHA_RE.fullmatch(sha):
        return {}, f"invalid sha {sha!r}"
    if not repo:
        raise DedupeError("missing repository")

    runs_url = f"repos/{repo}/actions/workflows/ci.yml/runs?event=merge_group&head_sha={sha}&per_page={PER_PAGE}"
    by_id = {}
    for r in _paginate(runs_url, "workflow_runs", runner, sleep):
        if not isinstance(r, dict):
            raise DedupeError("non-object workflow run entry")
        if r.get("head_sha") != sha or r.get("event") != "merge_group":
            continue
        if (r.get("path") or "").split("@")[0] not in ("", WORKFLOW_PATH):
            continue
        rid = r.get("id")
        if isinstance(rid, bool) or not isinstance(rid, int):
            raise DedupeError(f"workflow run missing integer id: {r!r}")
        by_id[rid] = r
    if not by_id:
        return {}, f"no merge_group run for {sha[:12]}"

    ordered = sorted(
        by_id.values(),
        key=lambda r: (r.get("run_started_at") or r.get("created_at") or "", r["id"]),
    )
    latest, ambiguous = {}, set()
    for run in ordered:
        rid = run["id"]
        jobs = _paginate(f"repos/{repo}/actions/runs/{rid}/jobs?per_page={PER_PAGE}&filter=latest", "jobs", runner, sleep)
        seen_ids, seen_names = set(), set()
        for job in jobs:
            if not isinstance(job, dict):
                raise DedupeError(f"run {rid}: non-object job entry")
            jid = job.get("id")
            if jid is not None:
                if jid in seen_ids:
                    continue
                seen_ids.add(jid)
            name = job.get("name")
            if not isinstance(name, str) or not name:
                continue
            if name in seen_names:
                ambiguous.add(name)
                continue
            seen_names.add(name)
            status, conclusion = job.get("status"), job.get("conclusion")
            if status != "completed":
                latest[name] = status or "unknown"
            elif conclusion not in NON_OVERRIDING:
                latest[name] = conclusion or "unknown"

    skip = {
        group: True
        for group, names in JOB_GROUPS.items()
        if all(n not in ambiguous and latest.get(n) == "success" for n in names)
    }
    rerun = [g for g in JOB_GROUPS if g not in skip]
    run_ids = ",".join(str(r["id"]) for r in ordered)
    summary = (
        f"{sha[:12]}: skipping {len(skip)}/{len(JOB_GROUPS)} group(s) "
        f"from merge_group run(s) [{run_ids}]; re-running: {', '.join(rerun) if rerun else 'none'}"
    )
    return skip, summary


def main(argv=None, runner=gh, environ=None, sleep=time.sleep):
    env = os.environ if environ is None else environ
    p = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    p.add_argument("--repo", default=env.get("REPO") or env.get("GITHUB_REPOSITORY") or "rust-works/succinctly")
    p.add_argument("--sha", default=env.get("SHA") or env.get("GITHUB_SHA") or "")
    p.add_argument("--event", default=env.get("EVENT") or env.get("GITHUB_EVENT_NAME") or "")
    p.add_argument("--ref", default=env.get("REF") or env.get("GITHUB_REF") or "")
    p.add_argument("--dry-run", action="store_true", help="print decision without writing GITHUB_OUTPUT")
    args = p.parse_args(argv)

    skip = {}
    try:
        skip, summary = decide_skips(args.repo, args.sha, args.event, args.ref, runner=runner, sleep=sleep)
    except Exception as err:
        print(f"::warning::ci_dedupe: {err}; re-running all jobs")
    else:
        print(summary if args.dry_run else f"::notice::ci_dedupe: {summary}")

    if args.dry_run:
        print(json.dumps(skip, sort_keys=True))
    elif env.get("GITHUB_OUTPUT"):
        with open(env["GITHUB_OUTPUT"], "a", encoding="utf-8") as fh:
            fh.write(f"skip={json.dumps(skip, separators=(',', ':'), sort_keys=True)}\n")
    return 0


if __name__ == "__main__":
    sys.exit(main())
