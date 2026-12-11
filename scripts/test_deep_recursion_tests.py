#!/usr/bin/env python3
"""Unit tests for scripts/deep-recursion-tests.sh that need no cargo build: a fake `cargo`,
a small shell script first on PATH, prints canned `--list` and run output, so these check
the script's own guards and nothing about the tests it names (and can never launch the
real suite). Run directly (`python3 scripts/test_deep_recursion_tests.py`) or via
`python3 -m unittest scripts/test_deep_recursion_tests.py`.

The guards matter because libtest exits 0 with `running 0 tests` when `--exact` matches
nothing (#3698): without them a renamed test would leave the `deep-recursion` leg green
and the test running nowhere. `CiWiringTests` pins the other half: that on every platform
the tests the `cli-gated` leg skips are the ones a `deep-recursion` leg runs.
`CoverageIgnoreTests` pins that a test ignored under `cfg(coverage)` (#3750) is one of them.

It is run by the `deep-recursion` legs themselves (ci.yml), so it sits on the required
path: weakening a guard fails `Test (...)`, not just a side job.
"""

import os
import pathlib
import re
import stat
import subprocess
import tempfile
import unittest

_SCRIPTS = pathlib.Path(__file__).resolve().parent
SCRIPT = _SCRIPTS / "deep-recursion-tests.sh"
CI_YML = _SCRIPTS.parent / ".github" / "workflows" / "ci.yml"
JQ_CLI_TESTS = _SCRIPTS.parent / "tests" / "jq_cli_tests.rs"
MATRIX_JOBS = ("test-x86-matrix", "test-arm-matrix", "test-macos-arm-matrix")

# Records each invocation, then answers `--list` or a run from the environment.
FAKE_CARGO = """#!/bin/sh
printf '%s\\n' "$*" >> "$FAKE_LOG"
case " $* " in
*" --list "*) printf '%s\\n' "$FAKE_LISTING"; exit 0 ;;
esac
echo "running tests"
printf '%s\\n' "$FAKE_RESULT"
exit "${FAKE_EXIT:-0}"
"""


def skip_arg_tokens(subcommand="skip-args"):
    done = subprocess.run(
        [str(SCRIPT), subcommand], capture_output=True, text=True, check=True
    )
    return done.stdout.split()


def listed_names():
    tokens = skip_arg_tokens()
    assert tokens[0] == "--exact", tokens
    return tokens[2::2]


def all_passed():
    """What libtest prints when every listed test passed: the count follows the list."""
    return (
        f"test result: ok. {len(listed_names())} passed; 0 failed; 0 ignored; 0 measured; "
        "2321 filtered out; finished in 101.00s"
    )


class SkipArgsTests(unittest.TestCase):
    def test_is_exact_and_skips_every_name_once(self):
        tokens = skip_arg_tokens()
        names = listed_names()
        self.assertGreater(len(names), 0)
        self.assertEqual(tokens, ["--exact"] + [t for n in names for t in ("--skip", n)])
        self.assertEqual(len(names), len(set(names)))

    def test_the_two_stack_tests_are_listed_first(self):
        # The count the run leg checks follows the list, so a name dropped from it would go
        # unnoticed there; these two are the reason the leg exists (#3698).
        stack = [
            "test_recursion_refuses_before_the_native_stack_runs_out_3262",
            "test_composed_recursion_across_two_defs_errors_not_aborts_1371",
        ]
        self.assertEqual(listed_names()[:2], stack)

    def test_heavy_args_is_the_skip_list_less_the_two_stack_tests(self):
        # The `jq-cli-heavy` coverage shard runs these and `jq-cli-issues`/`jq-cli-main` skip
        # all of `skip-args`, so together they cover `jq_cli_tests` once (#5711). The stack tests
        # are `#[ignore]`d under coverage, so they are in neither shard's run.
        tokens = skip_arg_tokens("heavy-args")
        self.assertEqual(tokens[0], "--exact")
        heavy = tokens[1:]
        self.assertEqual(heavy, listed_names()[2:])
        self.assertEqual(len(heavy), len(set(heavy)))

    def test_unknown_or_missing_subcommand_is_a_usage_error(self):
        for args in ([], ["bogus"]):
            with self.subTest(args=args):
                done = subprocess.run(
                    [str(SCRIPT), *args], capture_output=True, text=True
                )
                self.assertEqual(done.returncode, 2)


class RunTests(unittest.TestCase):
    def setUp(self):
        self._tmp = tempfile.TemporaryDirectory()
        self.addCleanup(self._tmp.cleanup)
        self.dir = pathlib.Path(self._tmp.name)
        self.cargo = self.dir / "cargo"
        self.cargo.write_text(FAKE_CARGO)
        self.cargo.chmod(self.cargo.stat().st_mode | stat.S_IXUSR)
        self.log = self.dir / "calls"
        self.names = listed_names()

    def run_script(self, listing=None, result=None, exit_code=0):
        """Returns (CompletedProcess, [one string per fake-cargo invocation])."""
        if listing is None:
            listing = [f"{n}: test" for n in ["unrelated_test", *self.names]]
        if result is None:
            result = all_passed()
        env = dict(
            os.environ,
            PATH=f"{self.dir}{os.pathsep}{os.environ['PATH']}",
            FAKE_LOG=str(self.log),
            FAKE_LISTING="\n".join(listing),
            FAKE_RESULT=result,
            FAKE_EXIT=str(exit_code),
        )
        done = subprocess.run(
            [str(SCRIPT), "run"], capture_output=True, text=True, env=env
        )
        calls = self.log.read_text().splitlines() if self.log.exists() else []
        return done, calls

    def test_passes_and_runs_exactly_the_names_skip_args_skips(self):
        done, calls = self.run_script()
        self.assertEqual(done.returncode, 0, done.stdout + done.stderr)
        self.assertEqual(len(calls), 2, calls)
        self.assertIn("--list", calls[0])
        self.assertEqual(
            calls[1],
            "test --features cli --test jq_cli_tests -- --color never --exact "
            + " ".join(self.names),
        )

    def test_a_listed_name_that_is_not_a_test_fails_before_running_anything(self):
        gone = self.names[-1]
        listing = [f"{n}: test" for n in self.names[:-1]]
        done, calls = self.run_script(listing=listing)
        self.assertEqual(done.returncode, 1, done.stdout + done.stderr)
        self.assertIn(gone, done.stdout)
        self.assertIn("::error::", done.stdout)
        self.assertEqual(len(calls), 1, calls)  # the --list probe only

    def test_a_name_is_matched_whole_not_as_a_substring(self):
        # A test moved into a module is listed as `module::name`, which `--exact name`
        # no longer matches (running zero tests, exit 0); it must not read as present.
        listing = [f"some_mod::{n}: test" for n in self.names]
        done, calls = self.run_script(listing=listing)
        self.assertEqual(done.returncode, 1, done.stdout + done.stderr)
        self.assertIn("::error::", done.stdout)
        self.assertEqual(len(calls), 1, calls)

    def test_a_listed_name_that_is_not_a_test_entry_fails(self):
        # `--list` also prints `name: benchmark`; only `: test` entries count.
        listing = [f"{n}: benchmark" for n in self.names]
        done, calls = self.run_script(listing=listing)
        self.assertEqual(done.returncode, 1, done.stdout + done.stderr)
        self.assertEqual(len(calls), 1, calls)

    def test_fewer_passes_than_names_fails(self):
        result = "test result: ok. 1 passed; 0 failed; 1 ignored; 0 measured; 2321 filtered out; finished in 1.00s"
        done, _ = self.run_script(result=result)
        self.assertEqual(done.returncode, 1, done.stdout + done.stderr)
        self.assertIn(
            f"::error::expected {len(self.names)} deep-recursion tests to pass", done.stdout
        )
        self.assertIn("reported 1", done.stdout)

    def test_zero_tests_run_fails(self):
        # What libtest prints, and exits 0 on, for an `--exact` filter matching nothing.
        result = "test result: ok. 0 passed; 0 failed; 0 ignored; 0 measured; 2323 filtered out; finished in 0.00s"
        done, _ = self.run_script(result=result)
        self.assertEqual(done.returncode, 1, done.stdout + done.stderr)
        self.assertIn(
            f"::error::expected {len(self.names)} deep-recursion tests to pass", done.stdout
        )
        self.assertIn("reported 0", done.stdout)

    def test_no_result_line_fails(self):
        done, _ = self.run_script(result="")
        self.assertEqual(done.returncode, 1, done.stdout + done.stderr)
        self.assertIn("reported none", done.stdout)

    def test_a_failing_test_fails_the_leg_with_cargo_s_status(self):
        # Failing through the pipeline, not the count check: no `::error::` line.
        result = "test result: FAILED. 1 passed; 1 failed; 0 ignored; 0 measured; 2321 filtered out; finished in 9.00s"
        done, _ = self.run_script(result=result, exit_code=101)
        self.assertEqual(done.returncode, 101, done.stdout + done.stderr)
        self.assertNotIn("::error::", done.stdout)

    def test_cargo_failing_on_a_clean_looking_result_still_fails_the_leg(self):
        done, _ = self.run_script(result=all_passed(), exit_code=101)
        self.assertEqual(done.returncode, 101, done.stdout + done.stderr)
        self.assertNotIn("::error::", done.stdout)


def matrix_legs(job):
    """{leg name: its non-comment text} for one matrix job of ci.yml.

    Plain text, not YAML: PyYAML is not guaranteed on every runner. The job and leg
    indentation are the file's own, so a restructure fails here loudly rather than
    passing vacuously.
    """
    text = CI_YML.read_text()
    found = re.search(
        rf"^  {re.escape(job)}:\n(.*?)(?=^  [A-Za-z0-9_-]+:\n|\Z)", text, re.M | re.S
    )
    if not found:
        raise AssertionError(f"{job} is not a job in {CI_YML}")
    body = "\n".join(
        line for line in found.group(1).split("\n") if not line.lstrip().startswith("#")
    )
    parts = re.split(r"^          - name: ", body, flags=re.M)[1:]
    return {part.split("\n", 1)[0].strip(): part for part in parts}


class CiWiringTests(unittest.TestCase):
    """The names are single-sourced; this pins the platforms (#3698)."""

    def test_every_platform_skips_in_cli_gated_and_runs_in_deep_recursion(self):
        for job in MATRIX_JOBS:
            with self.subTest(job=job):
                legs = matrix_legs(job)
                self.assertIn("cli-gated", legs)
                self.assertIn("deep-recursion", legs)

                gated = legs["cli-gated"]
                self.assertEqual(
                    gated.count("skip=$(scripts/deep-recursion-tests.sh skip-args)"), 1
                )
                # The skip is only worth anything on the line that runs jq_cli_tests.
                commands = [
                    line.strip()
                    for line in gated.split("\n")
                    if line.strip().startswith("cargo test ")
                ]
                self.assertEqual(len(commands), 1, commands)
                self.assertIn(" --test jq_cli_tests ", commands[0])
                self.assertTrue(commands[0].endswith(" -- $skip"), commands[0])
                # yq_cli_tests moved to the other leg (#5705): left here it would run twice.
                self.assertNotIn(" --test yq_cli_tests ", commands[0])

                deep = legs["deep-recursion"]
                self.assertEqual(deep.count("scripts/deep-recursion-tests.sh run"), 1)
                # The guard's own self-test rides in the same (required) leg.
                self.assertEqual(
                    deep.count("python3 scripts/test_deep_recursion_tests.py"), 1
                )
                # #8700: macOS dropped the separate `Build CLI` step (`cargo test` builds
                # `CARGO_BIN_EXE_succinctly` directly); the Linux matrices still carry it.
                if job == "test-macos-arm-matrix":
                    self.assertNotIn("buildCli:", deep)
                else:
                    self.assertIn("buildCli: true", deep)

    def test_only_cli_gated_is_built_optimised_and_both_steps_say_so(self):
        # #7373: `cli-gated` is built at `opt-level=1` on x86_64 and macOS (it had doubled in ten
        # days and set the wall time there). The legs that pin where the native-stack floor falls
        # must stay unoptimised, since the floor follows the build's frame sizes; Linux ARM64's
        # `cli-gated` stays unoptimised so one required leg runs every test against the build a
        # plain `cargo test` makes; and the setting has to reach the build step as well as the run
        # step, or the binary is built twice and the first build is the wrong one.
        text = CI_YML.read_text()
        # #7375: the optimised leg also drops full debug info and incremental state, which cost it
        # a fifth of its time on macOS; the other legs get the `dev` defaults spelled out, so the
        # settings travel with `optLevel` and reach nothing else.
        passed_on = (
            "CARGO_PROFILE_DEV_OPT_LEVEL: ${{ matrix.optLevel || 0 }}\n"
            "          CARGO_PROFILE_DEV_DEBUG: ${{ matrix.optLevel && 'line-tables-only' || 2 }}\n"
            "          CARGO_INCREMENTAL: ${{ matrix.optLevel && '0' || '1' }}\n"
        )
        optimised_jobs = {"test-x86-matrix": True, "test-arm-matrix": False, "test-macos-arm-matrix": True}
        # #8700: macOS removed the separate `Build CLI` step, leaving only the `Run` cargo step.
        cargo_steps = {"test-x86-matrix": 2, "test-arm-matrix": 2, "test-macos-arm-matrix": 1}
        self.assertEqual(set(optimised_jobs), set(MATRIX_JOBS))
        self.assertEqual(set(cargo_steps), set(MATRIX_JOBS))
        for job, optimised in optimised_jobs.items():
            with self.subTest(job=job):
                legs = matrix_legs(job)
                # The matrix key, not `matrix.optLevel` in the steps the last leg's text runs on into.
                levels = {
                    name: re.findall(r"^ +optLevel: (\S+)$", leg, re.M)
                    for name, leg in legs.items()
                    if re.search(r"^ +optLevel:", leg, re.M)
                }
                self.assertEqual(levels, {"cli-gated": ["1"]} if optimised else {})
                found = re.search(
                    rf"^  {re.escape(job)}:\n(.*?)(?=^  [A-Za-z0-9_-]+:\n|\Z)", text, re.M | re.S
                )
                body = "\n".join(
                    line
                    for line in found.group(1).split("\n")
                    if not line.lstrip().startswith("#")
                )
                # Every step that can run cargo, however its `run:` is written. #8324: but for the
                # `matrix.lint` steps of the macOS leg, which run clippy and rustdoc, not a test
                # or a build of the CLI binary, so they have no profile to share with a step that
                # builds one; they are held to that below instead.
                steps = re.split(r"^      - ", body, flags=re.M)[1:]
                lint = [step for step in steps if "matrix.lint\n" in step and "matrix.testCmd" not in step]
                self.assertEqual(
                    [bool(re.search(r"cargo (clippy|doc)\b", step)) for step in lint],
                    [True] * len(lint),
                )
                self.assertEqual(len(lint), 2 if job == "test-macos-arm-matrix" else 0)
                for step in lint:
                    self.assertNotIn("matrix.testCmd", step)
                    self.assertNotRegex(step, r"cargo (test|build|run)\b")
                cargo = [
                    step
                    for step in steps
                    if step not in lint
                    and ("matrix.testCmd" in step or re.search(r"\bcargo\b", step))
                ]
                self.assertEqual(len(cargo), cargo_steps[job], [step.split("\n", 1)[0] for step in cargo])
                for step in cargo:
                    self.assertEqual(
                        step.count(passed_on), 1 if optimised else 0, step.split("\n", 1)[0]
                    )
        # Nothing else sets a profile or an optimisation level: a job-wide or workflow-wide value,
        # `RUSTFLAGS`, or a `[profile.dev]` in Cargo.toml would reach `deep-recursion` too.
        code = "\n".join(
            line for line in text.split("\n") if not line.lstrip().startswith("#")
        )
        optimised_steps = sum(cargo_steps[j] for j, opt in optimised_jobs.items() if opt)
        self.assertEqual(code.count("CARGO_PROFILE_"), 2 * optimised_steps)
        self.assertEqual(code.count("CARGO_INCREMENTAL"), optimised_steps)
        # #7388: the one `RUSTFLAGS` is a step's own, on the step of the `clippy` job that
        # type-checks the Windows build (no test runs in that job), so it reaches no test leg and
        # no other step. Only that step's `env` is set aside: the rest of the job is still held to
        # the rule below.
        clippy = re.search(r"^  clippy:\n(.*?)(?=^  [A-Za-z0-9_-]+:\n|\Z)", code, re.M | re.S)
        own = re.findall(
            r"\n        env:\n          RUSTFLAGS: .*(?=\n        run: cargo check --locked --target \S+ )",
            clippy.group(1),
        )
        self.assertEqual(len(own), 1)
        self.assertEqual(code.count("RUSTFLAGS:"), 1)
        code = code.replace(own[0], "")
        self.assertNotRegex(code, r"opt-level|RUSTFLAGS:")
        manifest = (CI_YML.parents[2] / "Cargo.toml").read_text()
        self.assertNotRegex(manifest, r"(?m)^\[profile\.(dev|test)\b")

    def test_yq_cli_tests_runs_once_per_platform_in_deep_recursion(self):
        # #5705: `cli-gated` was the macOS critical path and yq_cli_tests was ~30% of its test
        # time, so it runs in the `deep-recursion` leg, which already builds the CLI. It takes
        # no skip list (the listed names are all jq_cli_tests') and no `--exact` filter, so the
        # whole target runs.
        for job in MATRIX_JOBS:
            with self.subTest(job=job):
                legs = matrix_legs(job)
                target = re.compile(r"--test yq_cli_tests\b")
                running = [name for name, leg in legs.items() if target.search(leg)]
                self.assertEqual(running, ["deep-recursion"])
                lines = [line.strip() for line in legs["deep-recursion"].split("\n")]
                commands = [line for line in lines if target.search(line)]
                self.assertEqual(commands, ["cargo test --features cli --test yq_cli_tests"])
                # After the jq half, as ci.yml's comment says: the step's shell stops at the
                # first failing command, and the jq half is the one that counts its passes.
                self.assertLess(
                    lines.index("scripts/deep-recursion-tests.sh run"), lines.index(commands[0])
                )

    def test_no_other_leg_runs_jq_cli_tests_with_the_two_tests_twice(self):
        # A third place running `--test jq_cli_tests` unskipped would run them twice.
        for job in MATRIX_JOBS:
            with self.subTest(job=job):
                for name, leg in matrix_legs(job).items():
                    if name != "cli-gated":
                        self.assertNotIn("--test jq_cli_tests", leg, name)


def coverage_ignored_names():
    """The `fn` each `#[cfg_attr(coverage, ignore ...)]` in jq_cli_tests.rs sits on.

    The pattern is deliberately loose about the attribute's layout (rustfmt may re-wrap it),
    and a match with no `fn` close behind it is returned as `None` so the test below fails
    instead of quietly checking nothing. The window is wide enough for the attribute's
    reason string and narrow enough not to reach a later function.
    """
    text = JQ_CLI_TESTS.read_text()
    names = []
    for found in re.finditer(r"cfg_attr\(\s*coverage\s*,\s*ignore\b", text):
        after = text[found.end() : found.end() + 600]
        fn = re.search(r"\bfn\s+(\w+)\s*\(", after)
        names.append(fn.group(1) if fn else None)
    return names


class CoverageIgnoreTests(unittest.TestCase):
    """The coverage ignore (#3750, B2) is an attribute on each test, not driven by this list.

    Its reason string says the test runs in the `deep-recursion` leg, which is only true of
    the tests in DEEP_RECURSION_TESTS. The other direction is deliberately not required:
    moving a test into the list does not make it safe to skip from Coverage; that needs the
    with/without lcov comparison in docs/guides/developer.md.
    """

    def test_every_test_ignored_under_coverage_is_one_this_script_lists(self):
        names = coverage_ignored_names()
        self.assertNotIn(
            None, names, "a coverage ignore with no `fn` after it: is the attribute mangled?"
        )
        unlisted = sorted(set(names) - set(listed_names()))
        self.assertEqual(
            unlisted,
            [],
            "ignored under cfg(coverage) but not in DEEP_RECURSION_TESTS, so the attribute's "
            "reason (`runs in the deep-recursion CI leg`) is stale for them: add them to the "
            "list, or drop or reword the attribute",
        )


if __name__ == "__main__":
    unittest.main()
