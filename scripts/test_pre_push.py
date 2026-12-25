#!/usr/bin/env python3
"""Unit tests for scripts/pre_push.py (#5585), including the check that it cannot drift from CI.

`WorkflowDriftTests` is the one that matters: it reads every command out of
`.github/workflows/*.yml` and fails when a gate-looking one is neither mirrored by a gate in
`pre_push.GATES` nor listed in `pre_push.NOT_MIRRORED`.
"""

import glob
import io
import json
import os
import re
import shutil
import subprocess
import sys
import tempfile
import unittest
from unittest import mock

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))

import pre_push  # noqa: E402

ROOT = pre_push.ROOT
BLOCK_SCALARS = {"|", ">", "|-", ">-", "|+", ">+", ""}


def workflow_commands():
    """`{command: workflow file}` for every gate-looking command of every workflow.

    A line scan, not a YAML parse (PyYAML is not guaranteed on a runner): a `run:` or `testCmd:`
    value is either inline or an indented block scalar, whose lines are joined across `\\`
    continuations and split into one command per line.
    """
    found = {}
    for path in sorted(glob.glob(os.path.join(ROOT, ".github", "workflows", "*.yml"))):
        with open(path, encoding="utf-8") as f:
            lines = f.read().split("\n")
        i = 0
        while i < len(lines):
            m = re.match(r"^(\s*)(?:- )?(?:run|testCmd):\s*(.*)$", lines[i])
            i += 1
            if not m:
                continue
            indent, value = len(m.group(1)), m.group(2).strip()
            if value in BLOCK_SCALARS:
                body = []
                while i < len(lines) and (
                    not lines[i].strip() or len(lines[i]) - len(lines[i].lstrip()) > indent
                ):
                    body.append(lines[i].strip())
                    i += 1
                value = "\n".join(body)
            value = re.sub(r"\\\n\s*", " ", value)
            for line in value.split("\n"):
                line = re.sub(r"\s+", " ", line.strip())
                if pre_push.PREFIXES.match(line):
                    found.setdefault(line, os.path.basename(path))
    return found


class WorkflowDriftTests(unittest.TestCase):
    def test_the_scan_finds_the_gates_it_is_meant_to_police(self):
        commands = workflow_commands()
        for expected in (
            "cargo fmt --all -- --check",
            "cargo clippy --all-targets --all-features -- -D warnings",
            "python3 scripts/changelog.py check",
        ):
            self.assertIn(expected, commands)
        # A backslash continuation is one command, not two.
        self.assertTrue(
            any(c.startswith("./target/release/succinctly dev compare jq --quick --dimension") for c in commands)
        )

    def test_every_workflow_command_is_mirrored_or_deliberately_not(self):
        mirrors = [re.compile(m) for g in pre_push.GATES for m in g.mirrors]
        excluded = [re.compile(rx) for rx, _ in pre_push.NOT_MIRRORED]
        unaccounted = {
            c: wf
            for c, wf in workflow_commands().items()
            if not any(r.search(c) for r in mirrors + excluded)
        }
        self.assertEqual(
            unaccounted,
            {},
            "a CI command is neither run by scripts/pre_push.py nor listed in its NOT_MIRRORED "
            "(with a reason): add a Gate that mirrors it, or an exclusion",
        )

    def test_every_script_self_test_runs_in_a_workflow(self):
        # #5955: the push gate's `script-tests` loop runs every `scripts/test_*.py`, but CI runs
        # only those a workflow names, so a new one guarded nothing in CI until someone added a
        # step (`test_jq_grammar_fuzz.py` went unrun that way).
        commands = list(workflow_commands())
        unwired = [
            os.path.basename(t)
            for t in sorted(glob.glob(os.path.join(ROOT, "scripts", "test_*.py")))
            if not any(
                re.search(rf"\bscripts/{re.escape(os.path.basename(t))}\b", c) for c in commands
            )
        ]
        self.assertEqual(
            unwired,
            [],
            "a scripts/test_*.py is run by no workflow: add a self-tests step for it (ci.yml has "
            "the no-build ones), or run it in the workflow that owns the script it tests",
        )

    def test_every_mirror_and_exclusion_still_matches_a_workflow_command(self):
        commands = list(workflow_commands())
        for gate in pre_push.GATES:
            for rx in gate.mirrors:
                self.assertTrue(
                    any(re.search(rx, c) for c in commands),
                    f"gate {gate.name} mirrors /{rx}/, which no workflow runs any more",
                )
        for rx, why in pre_push.NOT_MIRRORED:
            self.assertTrue(why.strip())
            self.assertTrue(
                any(re.search(rx, c) for c in commands),
                f"NOT_MIRRORED /{rx}/ matches no workflow command any more",
            )


class GateTableTests(unittest.TestCase):
    def test_names_are_unique_and_tiers_known(self):
        names = [g.name for g in pre_push.GATES]
        self.assertEqual(len(names), len(set(names)))
        self.assertTrue(all(g.tier in ("fast", "full") for g in pre_push.GATES))

    def test_every_step_formats_and_every_script_it_runs_exists(self):
        for gate in pre_push.GATES:
            for step in gate.steps:
                cmd = step.format(base="BASE", target="TARGET")
                for script in re.findall(r"\b(scripts/[\w./-]+\.(?:py|sh))", cmd):
                    self.assertTrue(os.path.exists(os.path.join(ROOT, script)), f"{gate.name}: {script}")

    def test_the_ledger_gate_runs_on_the_paths_the_ledger_workflow_triggers_on(self):
        with open(os.path.join(ROOT, ".github/workflows/compare-jq-ledger.yml"), encoding="utf-8") as f:
            workflow = f.read()
        triggers = re.search(r"pull_request:\n(?:.*\n)*?\s+paths:\n((?:\s+- '.*'\n)+)", workflow).group(1)
        # `comparison/jq/**` in the workflow is `comparison/jq/*` here (fnmatch's `*` crosses `/`).
        listed = {re.sub(r"\*\*", "*", p) for p in re.findall(r"- '(.*)'", triggers)}
        gate = next(g for g in pre_push.GATES if g.name == "ledger-only")
        for path in gate.paths:
            self.assertIn(path, listed)
        # #7613: every path of `ledger-unlisted` is a subset of the workflow's triggers, and every
        # dimension it runs is one CI's `Compare` step runs.
        unlisted = next(g for g in pre_push.GATES if g.name == "ledger-unlisted")
        self.assertLess(unlisted.cost, gate.cost)
        for path in unlisted.paths:
            self.assertTrue(
                any(pre_push.fnmatch.fnmatch(path, trigger) for trigger in listed),
                f"{path} is not covered by compare-jq-ledger.yml triggers {listed}",
            )
        compare_cmd = next(
            c for c in workflow_commands() if c.startswith("./target/release/succinctly dev compare jq --quick")
        )
        ci_dims = set(re.findall(r"--dimension\s+(\w+)", compare_cmd))
        local_dims = set(re.findall(r"--dimension\s+(\w+)", unlisted.steps[1]))
        self.assertTrue(local_dims, "ledger-unlisted must name dimensions")
        self.assertLessEqual(local_dims, ci_dims)
        self.assertIn("--allow-system-jq", unlisted.steps[1])

    def test_the_windows_check_is_what_the_release_builds_for_windows(self):
        # #7388: the check stands in for release.yml's `windows` leg, so its target, features and
        # flags are that leg's; a release that builds something else needs the check moved with it.
        with open(os.path.join(ROOT, ".github/workflows/release.yml"), encoding="utf-8") as f:
            release = f.read()
        leg = re.search(r"- build: windows\n((?:\s+\S.*\n)+?)(?=\s+- build:|\s*runs-on:)", release).group(1)
        self.assertIn(f"target: {pre_push.WINDOWS_TARGET}\n", leg)
        self.assertIn(f"rustflags: {pre_push.WINDOWS_RUSTFLAGS}\n", leg)
        self.assertIn("run: cargo build --verbose --release --features cli --target ${{ matrix.target }}\n", release)
        self.assertIn(" --features cli --lib --bins", pre_push.WINDOWS_CHECK)
        # CI's step and the gate run one command under one RUSTFLAGS, warnings denied. The step is
        # in the `Clippy` job, a required check, so a Windows break blocks a merge and ejects from
        # the merge queue without a repository setting: that job has no `if` on the event, its code
        # steps run when the gate says `code`, and no second copy runs as a job of its own.
        with open(os.path.join(ROOT, ".github/workflows/ci.yml"), encoding="utf-8") as f:
            workflow = f.read()
        ci = re.search(r"^  clippy:\n(.*?)(?=^  [A-Za-z0-9_-]+:\n|\Z)", workflow, re.M | re.S).group(1)
        self.assertEqual(workflow.count(pre_push.WINDOWS_CHECK), 1)
        self.assertNotIn("windows-check:", workflow)
        self.assertTrue(ci.startswith("    name: Clippy\n"))
        self.assertIn("\n    if: fromJSON(needs.gate.outputs.skip || '{}')['clippy'] != true\n", ci)
        step = next(s for s in re.split(r"^      - ", ci, flags=re.M) if pre_push.WINDOWS_CHECK in s)
        self.assertRegex(step, r"\n        if: .*needs\.gate\.outputs\.code == 'true'")
        self.assertNotIn("github.event_name", step)
        gate = next(g for g in pre_push.GATES if g.name == "windows-check")
        flags = gate.env["RUSTFLAGS"]
        self.assertEqual(flags, f"{pre_push.WINDOWS_RUSTFLAGS} -D warnings")
        self.assertIn(f"targets: {pre_push.WINDOWS_TARGET}\n", ci)
        self.assertRegex(ci, rf"RUSTFLAGS: {re.escape(flags)}\n\s+run: {re.escape(pre_push.WINDOWS_CHECK)}\n")
        # Without the rustup target the gate says so and passes; CI is the check then.
        self.assertIn(f"rustup target list --installed 2>/dev/null | grep -qx {pre_push.WINDOWS_TARGET}", gate.steps[0])
        self.assertIn("not run:", gate.steps[0])


class HookRegistrationTests(unittest.TestCase):
    def test_the_checked_in_settings_run_the_hook_on_bash_calls_with_room_to_build(self):
        with open(os.path.join(ROOT, ".claude", "settings.json"), encoding="utf-8") as f:
            settings = json.load(f)
        entries = [
            h
            for group in settings["hooks"]["PreToolUse"]
            if group.get("matcher") == "Bash"
            for h in group["hooks"]
            if h["command"].endswith("/scripts/pre-push.sh hook")
        ]
        self.assertEqual(len(entries), 1)
        # The ledger gate builds a release binary.
        self.assertGreaterEqual(entries[0]["timeout"], 900)

    def test_the_checked_in_antigravity_hooks_run_the_hook_on_run_command_with_room_to_build(self):
        with open(os.path.join(ROOT, ".agents", "hooks.json"), encoding="utf-8") as f:
            hooks = json.load(f)
        entries = [
            h
            for spec in hooks.values()
            for group in spec.get("PreToolUse", [])
            if group.get("matcher") == "run_command"
            for h in group["hooks"]
            if h["command"] == "./hooks/pre-push.py"
        ]
        self.assertEqual(len(entries), 1)
        self.assertGreaterEqual(entries[0]["timeout"], 900)


class PlanTests(unittest.TestCase):
    def plan(self, paths, tier="fast", arch="x86_64", skip=()):
        return {g.name: why for g, why in pre_push.plan(paths, tier, arch, set(skip))}

    def test_a_docs_only_diff_needs_no_build_gate(self):
        p = self.plan(["docs/guides/x.md"])
        self.assertIsNotNone(p["fmt"])
        self.assertIsNotNone(p["ledger-only"])

    def test_a_source_change_runs_fmt_and_the_ledger_gate(self):
        p = self.plan(["src/jq/eval.rs"])
        self.assertIsNone(p["fmt"])
        self.assertIsNone(p["ledger-unlisted"])
        self.assertIsNone(p["ledger-only"])
        self.assertNotIn("clippy", p)

    def test_the_unlisted_ledger_gate_targets_jq_json_and_comparison_paths_7613(self):
        for path in (
            "src/jq/eval.rs",
            "src/json/validate.rs",
            "src/bin/succinctly/jq_runner.rs",
            "src/bin/succinctly/jq_runner/streaming.rs",
            "src/bin/succinctly/jq_seq_reader.rs",
            "comparison/jq/probes/cli.tsv",
            "comparison/jq/divergences/cli/version.toml",
        ):
            self.assertIsNone(self.plan([path])["ledger-unlisted"], path)
        for path in (
            "src/yaml/parser.rs",
            "src/bits/bitvec.rs",
            "src/bin/succinctly/yq_runner.rs",
            "docs/guides/x.md",
        ):
            self.assertIsNotNone(self.plan([path])["ledger-unlisted"], path)
        # Cheaper than `ledger-only`, so a new divergence fails before the 58 s timeout probes run.
        names = [g.name for g, _ in pre_push.plan(["src/jq/eval.rs"], "fast", "x86_64", set())]
        self.assertLess(names.index("ledger-unlisted"), names.index("ledger-only"))

    def test_the_static_ledger_check_runs_even_when_the_ledger_file_did_not_change(self):
        # A branch that fixes a to-triage issue and forgets the entry touches only source.
        self.assertIsNone(self.plan(["src/jq/eval.rs"])["ledger-refs"])
        self.assertIsNone(self.plan(["docs/x.md"])["ledger-refs"])

    def test_a_ledger_entry_file_alone_runs_the_static_check_and_the_ledger_gate(self):
        p = self.plan(["comparison/jq/divergences/cli/version.toml"])
        self.assertIsNone(p["ledger-refs"])
        self.assertIsNone(p["ledger-only"])
        self.assertIsNotNone(p["fmt"])

    def test_a_manifest_change_checks_the_nested_lockfiles_7467(self):
        # fuzz/ and bench-compare/ depend on the main crate by path: its manifest can stale their locks.
        for path in (
            "Cargo.toml",
            "fuzz/Cargo.toml",
            "fuzz/Cargo.lock",
            "bench-compare/Cargo.lock",
            "jq-reader-oracle/Cargo.toml",
            "jq-reader-oracle/Cargo.lock",
        ):
            self.assertIsNone(self.plan([path])["nested-locks"], path)
        self.assertIsNotNone(self.plan(["src/jq/eval.rs"])["nested-locks"])
        self.assertIsNotNone(self.plan(["Cargo.lock"])["nested-locks"])

    def test_a_generated_doc_block_runs_the_bench_runner_bin_tests(self):
        # A hand edit to a block the compare tests hold to docs/compare/ fails before the push.
        self.assertIsNone(self.plan(["docs/benchmarks/jq.md"])["bench-runner-bin"])
        self.assertIsNone(self.plan(["docs/compare/jq-linux-x86_64.json"])["bench-runner-bin"])
        self.assertIsNone(self.plan(["src/bin/succinctly/compare/docs.rs"])["bench-runner-bin"])
        self.assertIsNotNone(self.plan(["docs/benchmarks/yq.md"])["bench-runner-bin"])
        self.assertIsNotNone(self.plan(["src/jq/eval.rs"])["bench-runner-bin"])

    def test_full_adds_the_lints_and_arm_only_where_it_applies(self):
        self.assertIsNone(self.plan(["src/lib.rs"], "full")["clippy"])
        self.assertIsNotNone(self.plan(["src/lib.rs"], "full", "x86_64")["clippy-arm-broadword"])
        self.assertIsNone(self.plan(["src/lib.rs"], "full", "arm64")["clippy-arm-broadword"])

    def test_skip_is_reported_not_silent(self):
        self.assertEqual(
            self.plan(["src/lib.rs"], skip=["ledger-only"])["ledger-only"],
            "skipped by PRE_PUSH_SKIP",
        )

    def test_gates_are_ordered_cheapest_first(self):
        order = [g.cost for g, _ in pre_push.plan([], "full", "x86_64", set())]
        self.assertEqual(order, sorted(order))

    def test_hook_config_and_script_edits_run_script_tests_8851(self):
        for path in (
            ".agents/hooks.json",
            ".agents/hooks/pre-push.py",
            ".agents/hooks/check-skill-casing.sh",
            ".claude/settings.json",
            ".claude/hooks/check-skill-casing.sh",
            ".codex/hooks.json",
            ".codex/hooks/check-skill-casing.sh",
            "scripts/lib/agent-hooks.sh",
            "tests/data/antigravity-hooks/pre_tool_use_run_command.json",
        ):
            self.assertIsNone(self.plan([path])["script-tests"], path)
        for path in (
            "docs/guides/x.md",
            ".claude/skills/testing/SKILL.md",
            "src/lib.rs",
        ):
            self.assertIsNotNone(self.plan([path])["script-tests"], path)

    def test_shell_script_edits_run_script_tests_8859(self):
        for path in (
            "scripts/ci-apt-install.sh",
            "scripts/gh-release-download.sh",
            "scripts/deep-recursion-tests.sh",
            "scripts/jq-assign-path-oracle-sweep.sh",
        ):
            self.assertIsNone(self.plan([path])["script-tests"], path)


class GateEnvironmentTests(unittest.TestCase):
    """A harness `PATH` without rustup's directory must not fail every cargo gate (#5901)."""

    def cargo_home(self, with_cargo=True):
        home = tempfile.TemporaryDirectory()
        self.addCleanup(home.cleanup)
        bin_dir = os.path.join(home.name, "bin")
        os.makedirs(bin_dir)
        if with_cargo:
            stub = os.path.join(bin_dir, "cargo")
            with open(stub, "w") as f:
                f.write("#!/bin/sh\nexit 0\n")
            os.chmod(stub, 0o755)
        return home.name

    def empty_path(self):
        empty = tempfile.TemporaryDirectory()
        self.addCleanup(empty.cleanup)
        return empty.name

    def test_cargo_home_is_put_on_a_path_that_lacks_cargo(self):
        home = self.cargo_home()
        env = pre_push.gate_environment({}, {"PATH": self.empty_path(), "CARGO_HOME": home})
        self.assertEqual(env["PATH"].split(os.pathsep)[0], os.path.join(home, "bin"))
        self.assertIsNotNone(shutil.which("cargo", path=env["PATH"]))

    def test_dot_cargo_in_home_is_the_fallback_without_cargo_home(self):
        home = tempfile.TemporaryDirectory()
        self.addCleanup(home.cleanup)
        os.makedirs(os.path.join(home.name, ".cargo", "bin"))
        stub = os.path.join(home.name, ".cargo", "bin", "cargo")
        open(stub, "w").close()
        os.chmod(stub, 0o755)
        env = pre_push.gate_environment({}, {"PATH": self.empty_path(), "HOME": home.name})
        self.assertEqual(env["PATH"].split(os.pathsep)[0], os.path.join(home.name, ".cargo", "bin"))

    def test_a_path_that_already_has_cargo_is_left_alone(self):
        on_path = self.cargo_home()
        elsewhere = self.cargo_home()
        path = os.path.join(on_path, "bin")
        env = pre_push.gate_environment({}, {"PATH": path, "CARGO_HOME": elsewhere})
        self.assertEqual(env["PATH"], path)

    def test_a_machine_with_no_cargo_stays_without_it_so_the_gate_fails_loudly(self):
        home = self.cargo_home(with_cargo=False)
        path = self.empty_path()
        env = pre_push.gate_environment({}, {"PATH": path, "CARGO_HOME": home})
        self.assertEqual(env["PATH"], path)
        self.assertIsNone(shutil.which("cargo", path=env["PATH"]))

    def test_the_gates_own_variables_are_kept(self):
        env = pre_push.gate_environment({"RUSTDOCFLAGS": "-D warnings"}, {"PATH": self.empty_path()})
        self.assertEqual(env["RUSTDOCFLAGS"], "-D warnings")

    def test_the_hook_run_reaches_a_gate_that_needs_cargo(self):
        """End to end: a gate step `cargo ...` runs under a PATH without cargo and finds it."""
        home = self.cargo_home()
        env = pre_push.gate_environment({}, {"PATH": "/usr/bin:/bin", "CARGO_HOME": home})
        if shutil.which("cargo", path="/usr/bin:/bin"):
            self.skipTest("a system cargo is on the minimal PATH")
        self.assertEqual(subprocess.run(["bash", "-c", "cargo --version"], env=env).returncode, 0)


class PushDetectionTests(unittest.TestCase):
    def pushes(self, command, cwd="/work"):
        return [d for d, _ in pre_push.pushes(command, cwd)]

    def test_plain_and_compound_pushes(self):
        self.assertEqual(self.pushes("git push"), ["/work"])
        self.assertEqual(self.pushes("git push -u origin b"), ["/work"])
        self.assertEqual(self.pushes("cargo test && git push origin b"), ["/work"])
        self.assertEqual(self.pushes("git add -A; git commit -m x; git push --force-with-lease"), ["/work"])

    def test_no_verify_does_not_skip_it(self):
        self.assertEqual(self.pushes("git push --no-verify origin b"), ["/work"])

    def test_dash_c_and_cd_choose_the_repository(self):
        self.assertEqual(self.pushes("git -C /elsewhere push"), ["/elsewhere"])
        self.assertEqual(self.pushes("git -C sub -C deeper push", "/work"), ["/work/sub/deeper"])
        self.assertEqual(self.pushes("git -c user.name=x push"), ["/work"])
        self.assertEqual(self.pushes("cd /other && git push"), ["/other"])

    def test_environment_prefixes_are_skipped(self):
        self.assertEqual(self.pushes("FOO=1 git push"), ["/work"])
        self.assertEqual(self.pushes("env FOO=1 git push"), ["/work"])

    def test_things_that_are_not_a_publishing_push(self):
        for command in (
            "git status",
            "git commit -m 'run git push later'",
            'echo "git push"',
            "git push --delete origin b",
            "git push origin :b",
            "git push -d origin b",
            "git push --dry-run",
            "git stash push -m x",
            "gh pr create",
        ):
            self.assertEqual(self.pushes(command), [], command)

    def test_text_that_mentions_a_push_is_not_one(self):
        for command in (
            'echo "done; git push origin y"',
            "git commit -m \"$(cat <<'EOF'\nfix it\ngit push origin x\nEOF\n)\"",
            "cat <<EOF\ngit push\nEOF",
            "cat <<-'EOF'\n\tgit push\n\tEOF\necho ok",
            "gh pr create --body 'run: git push -u origin b'",
            "echo a\\\n b",
        ):
            self.assertEqual(self.pushes(command), [], command)

    def test_a_push_after_a_heredoc_is_still_found(self):
        self.assertEqual(self.pushes("cat <<EOF\nnot a push\nEOF\ngit push"), ["/work"])

    def test_a_mixed_delete_and_publish_is_a_push_but_a_pure_delete_is_not(self):
        self.assertEqual(self.pushes("git push origin :old main"), ["/work"])
        self.assertEqual(self.pushes("git push origin :old :older"), [])

    def test_wrappers_do_not_hide_the_push(self):
        self.assertEqual(self.pushes("(cd /x && git push)"), ["/x"])
        self.assertEqual(self.pushes('bash -c "git push origin b"'), ["/work"])
        self.assertEqual(self.pushes("sh -c 'cd /y; git push'"), ["/y"])
        self.assertEqual(self.pushes("git push & wait"), ["/work"])

    def test_a_skip_prefix_travels_with_the_push(self):
        self.assertEqual(pre_push.pushes("PRE_PUSH_SKIP=ledger-only git push", "/w"), [("/w", "ledger-only")])
        self.assertEqual(
            pre_push.pushes('PRE_PUSH_SKIP="fmt ledger-only" git push', "/w"), [("/w", "fmt ledger-only")]
        )
        self.assertEqual(pre_push.pushes("git push", "/w"), [("/w", "")])

    def test_an_unbalanced_quote_still_finds_the_push(self):
        self.assertEqual(self.pushes("echo 'unterminated; git push"), ["/work"])

    def test_a_directory_named_by_an_assignment_in_the_same_command_is_resolved_5850(self):
        for command in (
            'WT=/x/y; git -C "$WT" push -u origin b',
            'WT=/x/y; cd "$WT" && git push',
            'WT=/x/y; cd "$WT" && git -C "$WT" push',
            'export WT=/x/y && git -C "$WT" push',
            'declare -x WT=/x/y; git -C "$WT" push',
            'WT=/x/y bash -c \'git -C "$WT" push\'',
            'export WT=/x/y; bash -c \'git -C "$WT" push\'',
            'WT=/x/y; git -C ${WT} push',
            "bash -c 'WT=/x/y; git -C \"$WT\" push'",
            'true; WT=/x && WT=/x/y && git -C "$WT" push',
            'A=/x; B=$A/y; git -C "$B" push',
        ):
            self.assertEqual(self.pushes(command), ["/x/y"], command)
        self.assertEqual(self.pushes('WT=/x; git -C "$WT/sub" push'), ["/x/sub"])
        self.assertEqual(self.pushes('WT=sub; git -C "$WT" push', "/work"), ["/work/sub"])
        # The shell expands a leading `~` in an assignment.
        home = os.path.expanduser("~")
        self.assertEqual(self.pushes('WT=~/wt/a; git -C "$WT" push'), [os.path.join(home, "wt", "a")])

    def test_a_directory_that_names_an_unknown_variable_is_unresolved_5850(self):
        for command in (
            'git -C "$WT" push',
            'cd "$WT" && git push',
            "git -C '$WT' push",
            'WT=$(git rev-parse --show-toplevel); git -C "$WT" push',
            'WT=`pwd`; git -C "$WT" push',
            'WT=/x; git -C "$OTHER" push',
            'cd "$WT"; git -C sub push',
            # The shell expands a prefix assignment's neighbours first, and it ends with its command.
            'WT=/x/y git -C "$WT" push',
            'env WT=/x/y git -C "$WT" push',
            'WT=/x/y git status; git -C "$WT" push',
            # An assignment that may not have run, or ran in a subshell, leaves the variable unknown.
            '(WT=/x/y); git -C "$WT" push',
            'false && WT=/x/y; git -C "$WT" push',
            'WT=/x/y || WT=/x/z; git -C "$WT" push',
            'WT=/x/y | cat; git -C "$WT" push',
            'cargo build && WT=/x/y; git -C "$WT" push',
            # A child shell sees only what was exported.
            "WT=/x/y; bash -c 'git -C \"$WT\" push'",
        ):
            found = pre_push.pushes(command, "/work")
            self.assertEqual(len(found), 1, command)
            self.assertIsInstance(found[0][0], pre_push.Unresolved, command)
        # `$PWD` is the directory the hook was given, then wherever a resolved `cd` went.
        self.assertEqual(self.pushes('git -C "$PWD" push', "/work"), ["/work"])
        self.assertEqual(self.pushes('cd sub; git -C "$PWD" push', "/work"), ["/work/sub"])
        self.assertEqual(self.pushes('cd "$PWD/sub" && git push', "/work"), ["/work/sub"])
        # An absolute path after an unresolved one is a path again.
        self.assertEqual(self.pushes('cd "$WT"; git -C /abs push'), ["/abs"])
        self.assertNotIsInstance(pre_push.pushes('cd "$WT"; git -C /abs push', "/w")[0][0], pre_push.Unresolved)
        # A variable set to something unreadable stops being known.
        found = pre_push.pushes('WT=/x; WT=$(pwd); git -C "$WT" push', "/work")
        self.assertIsInstance(found[0][0], pre_push.Unresolved)


class HookTests(unittest.TestCase):
    """The hook against a real repository whose `scripts/pre_push.py` is a stub."""

    def setUp(self):
        # `hook()` hands the gate a copy of this process's environment, and the push that runs the
        # suite (`PRE_PUSH_SKIP=fmt git push`, whose `script-tests` gate runs it) sets the variable
        # this class tests: start from a clean one (#5910).
        patched = mock.patch.dict(os.environ)
        patched.start()
        self.addCleanup(patched.stop)
        os.environ.pop("PRE_PUSH_SKIP", None)
        self.dir = tempfile.TemporaryDirectory()
        self.addCleanup(self.dir.cleanup)
        self.root = os.path.realpath(self.dir.name)
        subprocess.run(["git", "init", "-q", self.root], check=True)
        os.makedirs(os.path.join(self.root, "scripts"))

    def stub(self, exit_code):
        with open(os.path.join(self.root, "scripts", "pre_push.py"), "w", encoding="utf-8") as f:
            f.write(f"import sys\nprint('stub gate output')\nsys.exit({exit_code})\n")

    def call(self, command, tool="Bash", cwd=None):
        payload = json.dumps({"tool_name": tool, "tool_input": {"command": command}, "cwd": cwd or self.root})
        err = io.StringIO()
        old = sys.stderr
        sys.stderr = err
        try:
            code = pre_push.hook(io.StringIO(payload))
        finally:
            sys.stderr = old
        return code, err.getvalue()

    def test_a_failing_gate_blocks_a_push_even_with_no_verify(self):
        self.stub(1)
        for command, cwd in (
            ("git push", self.root),
            ("git push --no-verify", self.root),
            ("true && git push", self.root),
            (f"git -C {self.root} push", "/"),
        ):
            code, message = self.call(command, cwd=cwd)
            self.assertEqual(code, 2, command)
            self.assertIn("stub gate output", message)

    def test_a_passing_gate_lets_the_push_through(self):
        self.stub(0)
        self.assertEqual(self.call("git push")[0], 0)

    def test_commands_that_are_not_pushes_never_run_the_gate(self):
        self.stub(1)
        for command in ("git status", "cargo test", "git push --delete origin b"):
            self.assertEqual(self.call(command)[0], 0, command)
        self.assertEqual(self.call("git push", tool="Edit")[0], 0)

    def test_a_repository_without_the_script_is_not_gated(self):
        other = tempfile.TemporaryDirectory()
        self.addCleanup(other.cleanup)
        subprocess.run(["git", "init", "-q", other.name], check=True)
        self.assertEqual(self.call("git push", cwd=other.name)[0], 0)

    def test_the_skip_prefix_reaches_the_gate_through_the_environment(self):
        with open(os.path.join(self.root, "scripts", "pre_push.py"), "w", encoding="utf-8") as f:
            f.write("import os, sys\nsys.exit(0 if 'fmt' in os.environ.get('PRE_PUSH_SKIP', '').split() else 1)\n")
        self.assertEqual(self.call("git push")[0], 2)
        self.assertEqual(self.call("PRE_PUSH_SKIP=fmt git push")[0], 0)

    def test_a_push_through_a_shell_variable_runs_the_gate_5850(self):
        self.stub(1)
        # The spelling the global worktree instructions require, from the main checkout's cwd.
        for command in (
            f'WT={self.root}; git -C "$WT" push -u origin b',
            f'WT={self.root}; cd "$WT" && git -C "$WT" rev-parse --abbrev-ref HEAD && git -C "$WT" push -u origin b',
            f'export WT={self.root}; git -C "$WT" push 2>&1',
        ):
            code, message = self.call(command, cwd="/")
            self.assertEqual(code, 2, command)
            self.assertIn("stub gate output", message, command)
        self.stub(0)
        self.assertEqual(self.call(f'WT={self.root}; git -C "$WT" push', cwd="/")[0], 0)

    def test_a_push_in_a_directory_the_hook_cannot_resolve_is_refused_5850(self):
        self.stub(0)  # a passing gate: the refusal is about not knowing where to run it
        for command in ('git -C "$WT" push', 'cd "$WT" && git push', 'WT=$(pwd); git -C "$WT" push'):
            code, message = self.call(command)
            self.assertEqual(code, 2, command)
            self.assertIn("names a shell variable", message, command)
            self.assertIn("$WT", message, command)

    def test_a_push_in_a_directory_that_is_no_repository_is_refused_not_waved_through_5850(self):
        self.stub(0)
        nowhere = tempfile.TemporaryDirectory()
        self.addCleanup(nowhere.cleanup)
        code, message = self.call(f"git -C {nowhere.name} push")
        self.assertEqual(code, 2)
        self.assertIn("cannot find the repository", message)

    def test_an_inherited_skip_variable_does_not_reach_the_stub_gates_5910(self):
        with open(os.path.join(self.root, "scripts", "pre_push.py"), "w", encoding="utf-8") as f:
            f.write("import os, sys\nsys.exit(0 if 'fmt' in os.environ.get('PRE_PUSH_SKIP', '').split() else 1)\n")
        # `setUp` cleared the variable an enclosing push set; the gate sees only what the command says.
        self.assertEqual(self.call("git push")[0], 2)

    def test_unreadable_input_is_allowed(self):
        self.assertEqual(pre_push.hook(io.StringIO("not json")), 0)


class AntigravityPrePushHookTests(unittest.TestCase):
    """The Antigravity PreToolUse adapter delegates to `scripts/pre_push.py` (#8403)."""

    ADAPTER = os.path.join(ROOT, ".agents", "hooks", "pre-push.py")
    FIXTURE = os.path.join(ROOT, "tests", "data", "antigravity-hooks", "pre_tool_use_run_command.json")

    def setUp(self):
        patched = mock.patch.dict(os.environ)
        patched.start()
        self.addCleanup(patched.stop)
        os.environ.pop("PRE_PUSH_SKIP", None)
        self.dir = tempfile.TemporaryDirectory()
        self.addCleanup(self.dir.cleanup)
        self.root = os.path.realpath(self.dir.name)
        subprocess.run(["git", "init", "-q", self.root], check=True)
        os.makedirs(os.path.join(self.root, "scripts"))

    def fixture(self, command="git push origin HEAD", cwd=None):
        with open(self.FIXTURE, encoding="utf-8") as f:
            payload = json.load(f)
        target_cwd = self.root if cwd is None else cwd
        payload["cwd"] = target_cwd
        payload["workspacePaths"] = [target_cwd]
        payload["toolCall"]["args"]["CommandLine"] = command
        return payload

    def stub(self, exit_code):
        with open(os.path.join(self.root, "scripts", "pre_push.py"), "w", encoding="utf-8") as f:
            f.write(f"import sys\nprint('stub gate output')\nsys.exit({exit_code})\n")

    def run_adapter(self, payload):
        proc = subprocess.run(
            [sys.executable, self.ADAPTER],
            input=payload if isinstance(payload, str) else json.dumps(payload),
            capture_output=True,
            text=True,
            check=False,
        )
        self.assertEqual(proc.returncode, 0, proc.stderr)
        return json.loads(proc.stdout)

    def test_a_failing_gate_denies_with_reason_and_exits_zero(self):
        self.stub(1)
        out = self.run_adapter(self.fixture())
        self.assertEqual(out["decision"], "deny")
        self.assertIn("stub gate output", out["reason"])

    def test_a_passing_gate_allows(self):
        self.stub(0)
        self.assertEqual(self.run_adapter(self.fixture()), {"decision": "allow"})

    def test_worktree_variable_assignment_and_unresolved_variable_match_claude_hook(self):
        self.stub(1)
        out = self.run_adapter(self.fixture(f'WT={self.root}; git -C "$WT" push -u origin b', cwd="/"))
        self.assertEqual(out["decision"], "deny")
        self.assertIn("stub gate output", out["reason"])

        self.stub(0)
        self.assertEqual(
            self.run_adapter(self.fixture(f'WT={self.root}; git -C "$WT" push -u origin b', cwd="/")),
            {"decision": "allow"},
        )

        # Unresolved shell variable fails closed even when the gate would pass.
        unresolved = self.run_adapter(self.fixture('git -C "$WT" push'))
        self.assertEqual(unresolved["decision"], "deny")
        self.assertIn("names a shell variable", unresolved["reason"])

    def test_pre_push_skip_prefix_reaches_gate(self):
        with open(os.path.join(self.root, "scripts", "pre_push.py"), "w", encoding="utf-8") as f:
            f.write("import os, sys\nsys.exit(0 if 'fmt' in os.environ.get('PRE_PUSH_SKIP', '').split() else 1)\n")
        self.assertEqual(self.run_adapter(self.fixture("git push"))["decision"], "deny")
        self.assertEqual(self.run_adapter(self.fixture("PRE_PUSH_SKIP=fmt git push")), {"decision": "allow"})

    def test_workspace_paths_fallback_and_args_cwd_override(self):
        self.stub(1)
        payload = self.fixture()
        payload.pop("cwd")
        payload["toolCall"]["args"] = {"command": "git push"}
        out = self.run_adapter(payload)
        self.assertEqual(out["decision"], "deny")
        self.assertIn("stub gate output", out["reason"])

        override = self.fixture("git push", cwd="/")
        override["toolCall"]["args"]["Cwd"] = self.root
        out_override = self.run_adapter(override)
        self.assertEqual(out_override["decision"], "deny")
        self.assertIn("stub gate output", out_override["reason"])

    def test_non_push_commands_and_other_tools_are_allowed(self):
        self.stub(1)
        for payload in (
            self.fixture("git status"),
            self.fixture("git push --delete origin b"),
            self.fixture("git push --dry-run"),
            {"toolCall": {"name": "edit_file", "args": {"Path": "/tmp/x.rs"}}, "cwd": self.root},
        ):
            with self.subTest(payload=payload):
                self.assertEqual(self.run_adapter(payload), {"decision": "allow"})

    def test_malformed_or_unexpected_payloads_fail_closed(self):
        self.stub(0)
        for payload in (
            "not json",
            "",
            "null",
            "[]",
            "123",
            '"git push"',
            {},
            {"toolCall": None},
            {"toolCall": "run_command"},
            {"toolCall": {}},
            {"toolCall": {"name": 42}},
            {"toolCall": {"name": "run_command"}},
            {"toolCall": {"name": "run_command", "args": None}},
            {"toolCall": {"name": "run_command", "args": "git push"}},
            {"toolCall": {"name": "run_command", "args": {}}},
            {"toolCall": {"name": "run_command", "args": {"cmd": "git push"}}},
            {"toolCall": {"name": "run_command", "args": {"CommandLine": ""}}},
            {"toolCall": {"name": "run_command", "args": {"CommandLine": "   "}}},
            {"toolCall": {"name": "run_command", "args": {"CommandLine": ["git", "push"]}}},
            {"toolCall": {"name": "run_command", "args": {"CommandLine": "git status", "Cwd": ""}}},
            {"toolCall": {"name": "run_command", "args": {"CommandLine": "git status"}}, "cwd": ""},
            {"toolCall": {"name": "run_command", "args": {"CommandLine": "git status"}}, "cwd": 123},
            {"toolCall": {"name": "run_command", "args": {"CommandLine": "git status"}}, "workspacePaths": "/tmp"},
            {"toolCall": {"name": "run_command", "args": {"CommandLine": "git status"}}, "workspacePaths": [""]},
        ):
            with self.subTest(payload=payload):
                out = self.run_adapter(payload)
                self.assertEqual(out["decision"], "deny")
                self.assertTrue(out.get("reason"))


if __name__ == "__main__":
    unittest.main()
