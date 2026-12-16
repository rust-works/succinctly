#!/usr/bin/env python3
"""Unit tests for scripts/ab-cli.py (and the copy staging it shares with rss-ab.py and
perf-ab.py) that need no `succinctly` binary: the "binaries"
are small Python scripts written to a temporary directory, so these check the harness's
own gate and nothing about the tool it times. Run directly
(`python3 scripts/test_ab_cli.py`) or via `python3 -m unittest scripts/test_ab_cli.py`;
wired into CI's `perf-guard` job beside `test_perf_guard.py`.

Imported via `importlib` rather than `import ab_cli`: the script's filename has a
hyphen, which is not a valid Python module identifier.
"""

import contextlib
import importlib.util
import io
import os
import pathlib
import shutil
import stat
import subprocess
import sys
import tempfile
import time
import unittest
from unittest import mock

_SCRIPT_PATH = pathlib.Path(__file__).parent / "ab-cli.py"
_spec = importlib.util.spec_from_file_location("ab_cli", _SCRIPT_PATH)
ab_cli = importlib.util.module_from_spec(_spec)
_spec.loader.exec_module(ab_cli)

# The command line the harness builds for `--tool yq` ends `QUERY PATH`, so a fake binary
# reads its query from `sys.argv[-2]`.
GOOD = 'import sys; sys.stdout.write("ok\\n")'
BAD_QUERY_FAILS = (
    "import sys\n"
    'if sys.argv[-2] == "BAD":\n'
    '    sys.stderr.write("error: parse error near BAD\\n"); sys.exit(3)\n'
    'sys.stdout.write("ok\\n")\n'
)
# Same output as GOOD, a different exit status: the case a digest alone cannot see.
OK_BUT_EXITS_3 = 'import sys; sys.stdout.write("ok\\n"); sys.exit(3)'
DIFFERENT_OUTPUT = 'import sys; sys.stdout.write("different\\n")'


def flaky(counter_file):
    """Exits 0 the first time it is run (the gate's run) and 7 every time after."""
    return (
        "import os, sys\n"
        f"p = {str(counter_file)!r}\n"
        "n = int(open(p).read()) if os.path.exists(p) else 0\n"
        "open(p, 'w').write(str(n + 1))\n"
        "sys.stdout.write('ok\\n')\n"
        "sys.exit(0 if n == 0 else 7)\n"
    )


class GateTests(unittest.TestCase):
    def setUp(self):
        self._tmp = tempfile.TemporaryDirectory()
        self.addCleanup(self._tmp.cleanup)
        self.dir = pathlib.Path(self._tmp.name)
        self.input = self.dir / "input.json"
        self.input.write_text("{}\n")
        # The idleness and battery checks read `top`/`pmset` and take seconds; they are
        # not what is under test.
        for name, value in (("battery_warning", None), ("machine_warnings", [])):
            patcher = mock.patch.object(ab_cli, name, return_value=value)
            patcher.start()
            self.addCleanup(patcher.stop)

    def binary(self, name, body):
        path = self.dir / name
        path.write_text(f"#!{sys.executable}\n{body}")
        path.chmod(path.stat().st_mode | stat.S_IXUSR | stat.S_IXGRP | stat.S_IXOTH)
        return str(path)

    def run_harness(self, *extra, queries=("q",)):
        """Run `main` and return `(exit, stdout)`: `exit` is the return value, or the
        message `sys.exit` was given."""
        argv = [*extra, "--files", str(self.input), "--queries", *queries, "--reps", "1",
                "--before-profile", "x", "--after-profile", "x"]
        out = io.StringIO()
        with contextlib.redirect_stdout(out):
            try:
                code = ab_cli.main(argv)
            except SystemExit as exit_:
                code = exit_.code
        return code, out.getvalue()

    def test_two_binaries_failing_the_same_way_are_refused_not_timed(self):
        # The #2626/#3479 shape: identical stderr, so identical digests, so the identity
        # gate alone passes and the table prints a delta for a parse error.
        before = self.binary("before", BAD_QUERY_FAILS)
        after = self.binary("after", BAD_QUERY_FAILS)
        code, out = self.run_harness("--before", before, "--after", after, queries=("BAD",))
        self.assertIsInstance(code, str, "a refusal is a sys.exit message, not a return")
        self.assertIn("exited non-zero", code)
        self.assertIn("FAIL", out)
        self.assertIn("input.json", out, "the failing input is named")
        self.assertIn("query='BAD'", out, "the failing query is named")
        self.assertIn("parse error near BAD", out, "the first line of the error is shown")
        self.assertIn("identity: 1 configurations, 0 differences", out)
        self.assertIn("exit status: 0 of 1 configurations exited 0", out)
        self.assertNotIn("median of medians", out, "no timing table may follow a refusal")

    def test_a_clean_run_reports_how_many_configurations_exited_zero(self):
        before = self.binary("before", GOOD)
        after = self.binary("after", GOOD)
        code, out = self.run_harness("--before", before, "--after", after, queries=("a", "b"))
        self.assertEqual(code, 0)
        self.assertIn("identity: 2 configurations, 0 differences", out)
        self.assertIn("exit status: 2 of 2 configurations exited 0", out)
        self.assertIn("median of medians", out)

    def test_one_failing_configuration_refuses_the_whole_run(self):
        # Timing the other rows alone would print a table that looks complete.
        before = self.binary("before", BAD_QUERY_FAILS)
        after = self.binary("after", BAD_QUERY_FAILS)
        code, out = self.run_harness("--before", before, "--after", after,
                                     queries=("good", "BAD"))
        self.assertIn("1 configuration(s) exited non-zero", code)
        self.assertIn("exit status: 1 of 2 configurations exited 0", out)
        self.assertNotIn("median of medians", out)

    def test_differing_exit_status_with_identical_output_is_refused(self):
        before = self.binary("before", GOOD)
        after = self.binary("after", OK_BUT_EXITS_3)
        code, out = self.run_harness("--before", before, "--after", after)
        self.assertIn("differ", code)
        self.assertIn("exit status differs: before 0, after 3", out)
        self.assertNotIn("median of medians", out)

    def test_differing_output_is_still_refused(self):
        before = self.binary("before", GOOD)
        after = self.binary("after", DIFFERENT_OUTPUT)
        code, out = self.run_harness("--before", before, "--after", after)
        self.assertIn("differ", code)
        self.assertIn("DIFF", out)
        self.assertIn("identity: 1 configurations, 1 differences", out)

    def test_allow_nonzero_times_an_error_path_and_says_so(self):
        before = self.binary("before", BAD_QUERY_FAILS)
        after = self.binary("after", BAD_QUERY_FAILS)
        code, out = self.run_harness("--before", before, "--after", after,
                                     "--allow-nonzero", queries=("BAD",))
        self.assertEqual(code, 0)
        self.assertIn("NONZERO (allowed)", out)
        self.assertIn("exit status: 0 of 1 configurations exited 0 (non-zero allowed)", out)
        self.assertIn("median of medians", out)

    def test_allow_nonzero_does_not_waive_a_difference_in_exit_status(self):
        # Two binaries that fail differently are not comparable even on purpose.
        before = self.binary("before", GOOD)
        after = self.binary("after", OK_BUT_EXITS_3)
        code, _out = self.run_harness("--before", before, "--after", after, "--allow-nonzero")
        self.assertIn("differ", code)

    def test_a_control_run_refuses_a_failing_command(self):
        # `--control` skips the identity gate and runs one binary against a copy of itself,
        # so before this the exit status was never looked at on that path.
        before = self.binary("before", BAD_QUERY_FAILS)
        code, out = self.run_harness("--before", before, "--control", queries=("BAD",))
        self.assertIn("exited non-zero", code)
        self.assertIn("exit status gate (identity skipped)", out)
        self.assertNotIn("median of medians", out)

    def test_no_identity_still_gates_the_exit_status(self):
        before = self.binary("before", BAD_QUERY_FAILS)
        after = self.binary("after", BAD_QUERY_FAILS)
        code, out = self.run_harness("--before", before, "--after", after, "--no-identity",
                                     queries=("BAD",))
        self.assertIn("exited non-zero", code)
        self.assertNotIn("identity:", out)

    def test_a_run_that_fails_while_being_timed_is_not_a_sample(self):
        # The gate's run passes; every later run exits 7 (an OOM kill, a flaky input). The
        # old harness discarded the status and put the fast failure into min-of-N.
        before = self.binary("before", flaky(self.dir / "before-count"))
        after = self.binary("after", GOOD)
        code, out = self.run_harness("--before", before, "--after", after)
        self.assertIn("exited 7 while being timed", code)
        self.assertNotIn("median of medians", out)


class FreshCopyTests(unittest.TestCase):
    """#7389: a binary's file age moves its startup time, so both sides run from copies
    made at the start of the run, never from the files the caller named."""

    setUp = GateTests.setUp
    binary = GateTests.binary
    run_harness = GateTests.run_harness

    def recording_binary(self, name, directory, log):
        """A binary that appends the path it was run as to `log`."""
        (self.dir / directory).mkdir(exist_ok=True)
        body = f"import sys\nopen({str(log)!r}, 'a').write(sys.argv[0] + '\\n')\n" + GOOD
        return self.binary(os.path.join(directory, name), body)

    def assert_ran_only_copies(self, log, originals, name):
        ran = set(log.read_text().splitlines())
        self.assertEqual(len(ran), 2, f"one path per side: {ran}")
        self.assertTrue(ran.isdisjoint(originals), f"an original was run: {ran}")
        self.assertEqual({os.path.basename(p) for p in ran}, {name})
        self.assertEqual(len({len(p) for p in ran}), 1, "both argv[0]s have one length")
        for path in ran:
            self.assertFalse(os.path.exists(path), "the copy is removed after the run")

    def test_binaries_of_different_names_are_timed_under_one(self):
        log = self.dir / "ran"
        before = self.recording_binary("succ-base", "old", log)
        after = self.recording_binary("succinctly-head", "new", log)
        code, _out = self.run_harness("--before", before, "--after", after)
        self.assertEqual(code, 0)
        self.assert_ran_only_copies(log, {before, after}, "succinctly")

    def test_a_bare_command_name_is_looked_up_on_path(self):
        self.recording_binary("on-path-binary", "bin", self.dir / "ran")
        with mock.patch.dict(os.environ, {"PATH": str(self.dir / "bin")}):
            code, out = self.run_harness("--before", "on-path-binary", "--control")
        self.assertEqual(code, 0)
        self.assertIn("before=on-path-binary", out)

    def test_a_failure_while_timing_names_the_callers_file_and_side(self):
        before = self.binary("before", GOOD)
        after = self.binary("after", flaky(self.dir / "after-count"))
        code, _out = self.run_harness("--before", before, "--after", after)
        self.assertIn(f"after ({after}) exited 7 while being timed", code)

    def test_a_copy_that_cannot_be_run_points_at_tmpdir(self):
        before = self.binary("before", GOOD)
        os.chmod(before, 0o644)
        code, _out = self.run_harness("--before", before, "--control")
        self.assertIn(f"cannot run before ({before})", code)
        self.assertIn("TMPDIR", code)

    def test_a_side_named_for_an_alias_keeps_its_name(self):
        log = self.dir / "ran"
        before = self.recording_binary("sjq", "old", log)
        after = self.recording_binary("sjq", "new", log)
        code, out = self.run_harness("--before", before, "--after", after)
        self.assertEqual(code, 0)
        self.assert_ran_only_copies(log, {before, after}, "sjq")
        self.assertIn(f"before={before}", out, "the report names the caller's files")
        self.assertIn(f"after ={after}", out)

    def test_a_control_run_times_two_copies_not_the_original_against_one(self):
        log = self.dir / "ran"
        before = self.recording_binary("succinctly", "old", log)
        code, out = self.run_harness("--before", before, "--control")
        self.assertEqual(code, 0)
        # The gate runs one side only under --control; timing runs both.
        self.assert_ran_only_copies(log, {before}, "succinctly")
        self.assertIn(f"after ={before}  (copy of --before: noise floor)", out)

    def test_the_copies_are_removed_when_the_run_is_refused(self):
        log = self.dir / "ran"
        before = self.recording_binary("succinctly", "old", log)
        after = self.binary("after", DIFFERENT_OUTPUT)
        code, _out = self.run_harness("--before", before, "--after", after)
        self.assertIn("differ", code)
        for path in log.read_text().splitlines():
            self.assertNotEqual(path, before)
            self.assertFalse(os.path.exists(path))

    def test_a_missing_binary_is_named(self):
        before = self.binary("before", GOOD)
        code, _out = self.run_harness("--before", before, "--after", str(self.dir / "nope"))
        self.assertIn("cannot copy", code)
        self.assertIn("nope", code)


class OtherHarnessTests(unittest.TestCase):
    """#8995: `rss-ab.py` and `perf-ab.py` time the same kind of binaries, so they run fresh
    copies too. Both run as scripts here: `rss-ab.py` runs its `main` on import."""

    setUp = GateTests.setUp
    binary = GateTests.binary
    recording_binary = FreshCopyTests.recording_binary
    assert_ran_only_copies = FreshCopyTests.assert_ran_only_copies

    def run_script(self, script, *args):
        path = pathlib.Path(__file__).parent / script
        done = subprocess.run([sys.executable, "-B", str(path), *args],
                              capture_output=True, text=True, check=False)
        self.assertEqual(done.returncode, 0, done.stdout + done.stderr)
        return done.stdout

    @unittest.skipUnless(os.path.exists("/usr/bin/time"), "rss-ab.py reads RSS from /usr/bin/time")
    def test_rss_ab_runs_only_copies(self):
        log = self.dir / "ran"
        base = self.recording_binary("succ-base", "old", log)
        head = self.recording_binary("succinctly-head", "new", log)
        (self.dir / "ints-200k.json").write_text("[1]\n")
        out = self.run_script("rss-ab.py", "--base", base, "--head", head, "--corpus",
                              str(self.dir), "--reps", "2", "--rows", "ints-200k .[$k]=0")
        self.assertIn("ints-200k .[$k]=0 |", out, "the row was timed, not skipped")
        self.assert_ran_only_copies(log, {base, head}, "succinctly")

    def harness(self, directory, log):
        """A `block_scalars_harness` stand-in that records the path it was run as."""
        (self.dir / directory).mkdir()
        body = (f"import sys\nopen({str(log)!r}, 'a').write(sys.argv[0] + '\\n')\n"
                "print('checksum=1')\n")
        return self.binary(os.path.join(directory, "harness"), body)

    def test_perf_ab_runs_only_copies(self):
        log = self.dir / "ran"
        before = self.harness("old", log)
        after = self.harness("new", log)
        out = self.run_script("perf-ab.py", "--before", before, "--after", after, "--tool",
                              "wallclock", "--shapes", "10x10lines", "--reps", "1", "--force")
        self.assertIn(f"after ={after}", out, "the report names the caller's files")
        self.assert_ran_only_copies(log, {before, after}, "succinctly")

    def test_a_perf_ab_failure_names_the_callers_file_and_side(self):
        before = self.harness("old", self.dir / "ran")
        after = self.binary("broken", "import sys; sys.exit(7)")
        done = subprocess.run(
            [sys.executable, "-B", str(pathlib.Path(__file__).parent / "perf-ab.py"), "--before",
             before, "--after", after, "--tool", "wallclock", "--shapes", "10x10lines", "--force"],
            capture_output=True, text=True, check=False)
        self.assertNotEqual(done.returncode, 0)
        self.assertIn(f"after ({after}) failed with exit status 7", done.stderr)

    def test_a_copy_with_no_execute_bit_names_the_side_and_tmpdir(self):
        base = self.harness("old", self.dir / "ran")
        os.chmod(base, 0o644)
        done = subprocess.run(
            [sys.executable, "-B", str(pathlib.Path(__file__).parent / "rss-ab.py"), "--base",
             base, "--head", base, "--corpus", str(self.dir)],
            capture_output=True, text=True, check=False)
        self.assertNotEqual(done.returncode, 0)
        self.assertIn(f"cannot run base ({base})", done.stderr)
        self.assertIn("TMPDIR", done.stderr)

    def test_a_perf_ab_control_run_times_two_copies(self):
        log = self.dir / "ran"
        before = self.harness("old", log)
        self.run_script("perf-ab.py", "--before", before, "--control", "--tool", "wallclock",
                        "--shapes", "10x10lines", "--reps", "1", "--force")
        self.assert_ran_only_copies(log, {before}, "succinctly")


class BusyProcessTests(unittest.TestCase):
    """#3695: the idleness probe must match the build or benchmark *process*, not any
    command line that mentions a build tool. These start real processes (an idle program
    under other names) and ask the real `pgrep`, because what is under test is how the pattern
    behaves against it.

    The idle program is whichever of `sleep` and the Python interpreter stays alive under a
    different name (#5927). Observed: on Ubuntu 26.04 `sleep` is uutils coreutils, one
    multi-call binary that refuses to run under another name (`Security violation: Requested
    utility `cargo` does not match executable name`), so a `sleep` symlinked as `cargo` exits at
    once and nothing is left for `pgrep` to find; on macOS the Xcode `python3` did not stay alive
    under another name (three of these tests failed with it) and `sleep` does. If neither does,
    the set-up fails: a skip would hide that the idleness probe is untested."""

    _idle = None  # (program, args), found once for the class

    @classmethod
    def setUpClass(cls):
        cls._idle = cls._find_idle_program()

    @staticmethod
    def _find_idle_program():
        """`(program, args)` of an idle process that keeps running under another name."""
        candidates = [
            (shutil.which("sleep"), ("30",)),
            (sys.executable, ("-c", "import time; time.sleep(30)")),
        ]
        with tempfile.TemporaryDirectory() as tmp:
            probe = pathlib.Path(tmp) / "probe-idle"
            for program, args in candidates:
                if not program:
                    continue
                probe.symlink_to(program)
                proc = None
                try:
                    proc = subprocess.Popen([str(probe), *args], stdout=subprocess.DEVNULL,
                                            stderr=subprocess.DEVNULL)
                    time.sleep(0.5)  # a refusal is immediate; this is only slow on a loaded host
                    if proc.poll() is None:
                        return program, args
                except OSError:
                    pass  # cannot be started under another name: try the next
                finally:
                    if proc is not None and proc.poll() is None:
                        proc.kill()
                    if proc is not None:
                        proc.wait()
                    probe.unlink()
        raise AssertionError("no program stays alive under another name: nothing to find with pgrep")

    def setUp(self):
        self._tmp = tempfile.TemporaryDirectory()
        self.addCleanup(self._tmp.cleanup)
        self.dir = pathlib.Path(self._tmp.name)
        self._procs = []
        self.addCleanup(self._stop)
        self.idle_program, self.idle_args = self._idle

    def _stop(self):
        for proc in self._procs:
            proc.kill()
            proc.wait()

    def start(self, argv0, *args):
        # `Popen` returns once the child has exec'd, so `pgrep` can see it at once.
        proc = subprocess.Popen([str(argv0), *args], stdout=subprocess.DEVNULL,
                                stderr=subprocess.DEVNULL)
        self._procs.append(proc)
        return proc

    def link_to_idle_program(self, relative):
        path = self.dir / relative
        path.parent.mkdir(parents=True, exist_ok=True)
        path.symlink_to(self.idle_program)
        return path

    @staticmethod
    def listed(proc, lines):
        return any(ln.split(None, 1)[0] == str(proc.pid) for ln in lines if ln.strip())

    def test_a_process_under_dot_cargo_is_not_a_build(self):
        # `cargo install`ed tools (here, anything under `.cargo/bin`) matched the old
        # `pgrep -fl "cargo|rustc|criterion"` however idle they were.
        proc = self.start(self.link_to_idle_program(".cargo/bin/fake-tool"), *self.idle_args)
        old = ab_cli.run_text(["pgrep", "-fl", "cargo|rustc|criterion"]).splitlines()
        self.assertTrue(self.listed(proc, old), "premise: the old pattern flags it")
        self.assertFalse(self.listed(proc, ab_cli.busy_processes()))

    def test_a_process_named_cargo_is_a_build(self):
        proc = self.start(self.link_to_idle_program("cargo"), *self.idle_args)
        self.assertTrue(self.listed(proc, ab_cli.busy_processes()))

    def test_a_process_named_rustc_is_a_build(self):
        proc = self.start(self.link_to_idle_program("rustc"), *self.idle_args)
        self.assertTrue(self.listed(proc, ab_cli.busy_processes()))

    def test_a_bench_binary_is_a_build(self):
        # `cargo bench` runs `target/<profile>/deps/<name>-<hash> --bench`: neither word
        # of the old pattern is in that command line, so it never caught the benchmark
        # itself, only the `cargo` above it.
        script = self.dir / "target" / "release" / "deps" / "sleeper-0123abcd"
        script.parent.mkdir(parents=True)
        script.write_text(f"#!{sys.executable}\nimport time; time.sleep(30)\n")
        script.chmod(script.stat().st_mode | stat.S_IXUSR)
        proc = self.start(script, "--bench")
        self.assertTrue(self.listed(proc, ab_cli.busy_processes()))
        # The same program started without `--bench` is not a benchmark run.
        plain = self.start(script)
        self.assertFalse(self.listed(plain, ab_cli.busy_processes()))

    def test_machine_warnings_names_the_busy_processes(self):
        def fake_run_text(cmd):
            # `top` is the slow call on macOS and not what is under test; report idle.
            return "98.0% idle\n98.0% idle\n" if cmd[0] == "top" else ""

        with mock.patch.object(ab_cli, "run_text", side_effect=fake_run_text), \
                mock.patch.object(ab_cli, "busy_processes",
                                  return_value=["123 cargo", "456 rustc"]):
            warnings = ab_cli.machine_warnings()
        busy = [w for w in warnings if w.startswith("build or benchmark processes")]
        self.assertEqual(len(busy), 1, warnings)
        self.assertIn("123 cargo", busy[0])
        self.assertIn("456 rustc", busy[0])


if __name__ == "__main__":
    unittest.main()
