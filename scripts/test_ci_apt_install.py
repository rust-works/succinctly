#!/usr/bin/env python3
"""Unit tests for scripts/ci-apt-install.sh (#8651). A fake `apt-get` and `sudo` on PATH stand in
for the runner's, so these need no network and no root. Run directly
(`python3 scripts/test_ci_apt_install.py`); the script-tests gate runs every `scripts/test_*.py`.
"""

import os
import pathlib
import subprocess
import tempfile
import unittest

SCRIPT = pathlib.Path(__file__).parent / "ci-apt-install.sh"

# `apt-get` records each call and fails the first FAIL_FIRST calls of the named verb.
FAKE_APT = """#!/bin/sh
echo "$@" >> "$APT_LOG"
for arg in "$@"; do verb=$arg; done
case " $* " in *" update "*) verb=update ;; *" install "*) verb=install ;; esac
if [ "$verb" = "$FAIL_VERB" ]; then
    n=$(cat "$APT_COUNT" 2>/dev/null || echo 0)
    n=$((n + 1))
    echo "$n" > "$APT_COUNT"
    [ "$n" -le "$FAIL_FIRST" ] && exit 100
fi
exit 0
"""
FAKE_SUDO = '#!/bin/sh\nexec "$@"\n'


def run(*packages, fail_verb="none", fail_first=0, attempts="3"):
    with tempfile.TemporaryDirectory() as tmp:
        tmp = pathlib.Path(tmp)
        for name, body in (("apt-get", FAKE_APT), ("sudo", FAKE_SUDO)):
            (tmp / name).write_text(body)
            (tmp / name).chmod(0o755)
        env = dict(
            os.environ,
            PATH=f"{tmp}:{os.environ['PATH']}",
            APT_LOG=str(tmp / "log"),
            APT_COUNT=str(tmp / "count"),
            FAIL_VERB=fail_verb,
            FAIL_FIRST=str(fail_first),
            APT_RETRY_DELAY="0",
            APT_ATTEMPTS=attempts,
        )
        done = subprocess.run(
            ["bash", str(SCRIPT), *packages], env=env, capture_output=True, text=True, check=False
        )
        log = (tmp / "log").read_text().splitlines() if (tmp / "log").exists() else []
        return done, log


class CiAptInstall(unittest.TestCase):
    def test_a_clean_run_updates_then_installs_once(self):
        done, log = run("valgrind", "build-essential")
        self.assertEqual(done.returncode, 0, done.stderr)
        self.assertEqual(len(log), 2, log)
        self.assertIn("update", log[0])
        self.assertTrue(log[1].endswith("install -y valgrind build-essential"), log[1])
        self.assertNotIn("::warning::", done.stdout)

    def test_every_call_carries_the_retry_and_timeout_options(self):
        _, log = run("valgrind")
        for line in log:
            self.assertIn("Acquire::Retries=5", line)
            self.assertIn("Acquire::http::Timeout=30", line)

    def test_a_transient_update_failure_is_retried_as_a_pair(self):
        done, log = run("valgrind", fail_verb="update", fail_first=2)
        self.assertEqual(done.returncode, 0, done.stdout + done.stderr)
        self.assertEqual(done.stdout.count("::warning::"), 2)
        self.assertEqual([("update" in line) for line in log], [True, True, True, False], log)

    def test_a_transient_install_failure_reruns_update_first(self):
        done, log = run("valgrind", fail_verb="install", fail_first=1)
        self.assertEqual(done.returncode, 0, done.stdout + done.stderr)
        self.assertEqual([("update" in line) for line in log], [True, False, True, False], log)

    def test_giving_up_after_the_attempt_cap_exits_1_with_an_error(self):
        done, log = run("valgrind", fail_verb="update", fail_first=99, attempts="2")
        self.assertEqual(done.returncode, 1)
        self.assertEqual(len(log), 2, log)
        self.assertIn("::error::apt-get failed after 2 attempts", done.stdout)

    def test_no_workflow_calls_apt_get_outside_the_script(self):
        workflows = pathlib.Path(__file__).parent.parent / ".github" / "workflows"
        offenders = []
        for path in sorted(workflows.glob("*.yml")):
            for number, line in enumerate(path.read_text().splitlines(), 1):
                if "apt-get" in line and not line.lstrip().startswith("#"):
                    offenders.append(f"{path.name}:{number}: {line.strip()}")
        self.assertEqual(
            offenders, [], "use scripts/ci-apt-install.sh, which retries transient failures (#8651)"
        )

    def test_no_packages_is_a_usage_error(self):
        done, log = run()
        self.assertEqual(done.returncode, 2)
        self.assertEqual(log, [])


if __name__ == "__main__":
    unittest.main()
