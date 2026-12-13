#!/usr/bin/env python3
"""Workspace hook tests across Claude Code, Codex, and Google Antigravity (#5956, #8403).

Verifies:
1. All three `check-skill-casing.sh` Stop hooks agree on misnamed skill manifests (#189).
2. All three `format-rust.sh` PostToolUse hooks format edited `.rs` files with `--edition 2021`,
   ignore non-Rust/missing files, and remain non-blocking on errors.
3. `.agents/hooks.json` uses only documented Antigravity event names and handler keys and points
   to tracked executable scripts.
"""

import json
import os
import shutil
import stat
import subprocess
import tempfile
import unittest

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
STOP_HOOKS = {
    "claude": os.path.join(ROOT, ".claude", "hooks", "check-skill-casing.sh"),
    "codex": os.path.join(ROOT, ".codex", "hooks", "check-skill-casing.sh"),
}
FORMAT_HOOKS = {
    "claude": os.path.join(ROOT, ".claude", "hooks", "format-rust.sh"),
    "codex": os.path.join(ROOT, ".codex", "hooks", "format-rust.sh"),
    "antigravity": os.path.join(ROOT, ".agents", "hooks", "format-rust.sh"),
}
ANTIGRAVITY_STOP_HOOK = os.path.join(ROOT, ".agents", "hooks", "check-skill-casing.sh")
ANTIGRAVITY_HOOKS_JSON = os.path.join(ROOT, ".agents", "hooks.json")
FIXTURES_DIR = os.path.join(ROOT, "tests", "data", "antigravity-hooks")
BLOCKED = 2

DOCUMENTED_GROUPED_EVENTS = {"PreToolUse", "PostToolUse"}
DOCUMENTED_FLAT_EVENTS = {"SessionStart", "PreInvocation", "PostInvocation", "Stop"}
DOCUMENTED_HOOK_SPEC_KEYS = DOCUMENTED_GROUPED_EVENTS | DOCUMENTED_FLAT_EVENTS | {"enabled"}
DOCUMENTED_HANDLER_KEYS = {"type", "command", "timeout"}
DOCUMENTED_GROUP_KEYS = {"matcher", "hooks"}


def load_fixture(name):
    with open(os.path.join(FIXTURES_DIR, name), encoding="utf-8") as f:
        return json.load(f)


class SkillCasingHooks(unittest.TestCase):
    def setUp(self):
        self.repo = os.path.realpath(tempfile.mkdtemp(prefix="skill-hooks-"))
        self.addCleanup(shutil.rmtree, self.repo, ignore_errors=True)
        subprocess.run(["git", "init", "-q", self.repo], check=True)
        os.makedirs(os.path.join(self.repo, ".claude", "skills", "demo"))
        os.makedirs(os.path.join(self.repo, ".agents"))
        os.symlink("../.claude/skills", os.path.join(self.repo, ".agents", "skills"))

    def run_hook(self, name):
        env = dict(os.environ, CLAUDE_PROJECT_DIR=self.repo)
        return subprocess.run(
            ["bash", STOP_HOOKS[name]],
            cwd=self.repo,
            env=env,
            input="{}",
            capture_output=True,
            text=True,
        )

    def write_manifest(self, filename):
        path = os.path.join(self.repo, ".claude", "skills", "demo", filename)
        with open(path, "w", encoding="utf-8") as f:
            f.write("---\nname: demo\ndescription: Demo.\n---\n")

    def stop_fixture(self, **overrides):
        payload = load_fixture("stop.json")
        payload["cwd"] = self.repo
        payload["workspacePaths"] = [self.repo]
        payload.update(overrides)
        return payload

    def run_antigravity_hook(self, payload):
        return subprocess.run(
            ["bash", ANTIGRAVITY_STOP_HOOK],
            cwd=self.repo,
            input=json.dumps(payload),
            capture_output=True,
            text=True,
        )

    def test_both_hooks_block_a_lowercase_manifest(self):
        self.write_manifest("skill.md")
        for name in STOP_HOOKS:
            with self.subTest(hook=name):
                result = self.run_hook(name)
                self.assertEqual(result.returncode, BLOCKED, result.stderr)
                self.assertIn("skill.md", result.stderr)

    def test_both_hooks_pass_a_correctly_named_manifest(self):
        self.write_manifest("SKILL.md")
        for name in STOP_HOOKS:
            with self.subTest(hook=name):
                result = self.run_hook(name)
                self.assertEqual(result.returncode, 0, result.stderr)

    def test_antigravity_hook_blocks_a_lowercase_manifest(self):
        self.write_manifest("skill.md")
        result = self.run_antigravity_hook(self.stop_fixture())
        self.assertEqual(result.returncode, 0, result.stderr)
        output = json.loads(result.stdout)
        self.assertEqual(output["decision"], "continue")
        self.assertIn("skill.md", output["reason"])

    def test_antigravity_hook_allows_a_correctly_named_manifest(self):
        self.write_manifest("SKILL.md")
        result = self.run_antigravity_hook(self.stop_fixture())
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(json.loads(result.stdout), {"decision": "allow"})

    def test_antigravity_hook_avoids_continuation_loops_and_non_normal_stops(self):
        self.write_manifest("skill.md")
        for overrides in (
            {"continuationActive": True},
            {"terminationReason": "USER_CANCELED"},
        ):
            with self.subTest(overrides=overrides):
                result = self.run_antigravity_hook(self.stop_fixture(**overrides))
                self.assertEqual(result.returncode, 0, result.stderr)
                self.assertEqual(json.loads(result.stdout), {"decision": "allow"})

    def test_antigravity_hooks_config_schema_and_executable_targets(self):
        with open(ANTIGRAVITY_HOOKS_JSON, encoding="utf-8") as f:
            config = json.load(f)
        self.assertIsInstance(config, dict)
        self.assertTrue(config)

        agents_dir = os.path.dirname(ANTIGRAVITY_HOOKS_JSON)
        commands = []
        for hook_name, hook_spec in config.items():
            self.assertIsInstance(hook_spec, dict, hook_name)
            self.assertTrue(
                set(hook_spec).issubset(DOCUMENTED_HOOK_SPEC_KEYS),
                f"{hook_name} has undocumented keys: {set(hook_spec) - DOCUMENTED_HOOK_SPEC_KEYS}",
            )
            if "enabled" in hook_spec:
                self.assertIsInstance(hook_spec["enabled"], bool, hook_name)
            for event, entries in hook_spec.items():
                if event == "enabled":
                    continue
                self.assertIsInstance(entries, list, f"{hook_name}.{event}")
                if event in DOCUMENTED_GROUPED_EVENTS:
                    for group in entries:
                        self.assertIsInstance(group, dict, f"{hook_name}.{event}")
                        self.assertTrue(
                            set(group).issubset(DOCUMENTED_GROUP_KEYS),
                            f"{hook_name}.{event} group has undocumented keys: {set(group) - DOCUMENTED_GROUP_KEYS}",
                        )
                        self.assertIsInstance(group.get("hooks"), list, f"{hook_name}.{event}")
                        for handler in group["hooks"]:
                            self._assert_handler(handler, f"{hook_name}.{event}")
                            commands.append(handler["command"])
                else:
                    for handler in entries:
                        self._assert_handler(handler, f"{hook_name}.{event}")
                        commands.append(handler["command"])

        self.assertTrue(commands)
        for cmd in commands:
            script = os.path.normpath(os.path.join(agents_dir, cmd))
            self.assertTrue(os.path.isfile(script), cmd)
            self.assertTrue(os.access(script, os.X_OK), cmd)

    def _assert_handler(self, handler, label):
        self.assertIsInstance(handler, dict, label)
        self.assertTrue(
            set(handler).issubset(DOCUMENTED_HANDLER_KEYS),
            f"{label} handler has undocumented keys: {set(handler) - DOCUMENTED_HANDLER_KEYS}",
        )
        self.assertIsInstance(handler.get("command"), str, label)
        if "type" in handler:
            self.assertEqual(handler["type"], "command", label)
        if "timeout" in handler:
            self.assertIsInstance(handler["timeout"], int, label)
            self.assertGreater(handler["timeout"], 0, label)


class FormatRustHooks(unittest.TestCase):
    """All three PostToolUse rustfmt hooks share behavior through scripts/lib/agent-hooks.sh (#8403)."""

    def setUp(self):
        self.repo = os.path.realpath(tempfile.mkdtemp(prefix="format-hooks-"))
        self.addCleanup(shutil.rmtree, self.repo, ignore_errors=True)
        subprocess.run(["git", "init", "-q", self.repo], check=True)

        self.bin_dir = os.path.join(self.repo, "_fake_bin")
        os.makedirs(self.bin_dir)
        self.log_file = os.path.join(self.repo, "_rustfmt.log")
        self.install_fake_rustfmt(exit_code=0)

        self.rs_file = os.path.join(self.repo, "sample.rs")
        with open(self.rs_file, "w", encoding="utf-8") as f:
            f.write("fn main(){}\n")
        self.md_file = os.path.join(self.repo, "notes.md")
        with open(self.md_file, "w", encoding="utf-8") as f:
            f.write("# notes\n")

    def install_fake_rustfmt(self, exit_code=0):
        stub = os.path.join(self.bin_dir, "rustfmt")
        with open(stub, "w", encoding="utf-8") as f:
            f.write(f"#!/usr/bin/env bash\nprintf '%s\\n' \"$*\" >> {self.log_file!r}\nexit {exit_code}\n")
        os.chmod(stub, os.stat(stub).st_mode | stat.S_IXUSR | stat.S_IXGRP | stat.S_IXOTH)

    def logged_calls(self):
        if not os.path.exists(self.log_file):
            return []
        with open(self.log_file, encoding="utf-8") as f:
            return [line.strip() for line in f if line.strip()]

    def clear_log(self):
        if os.path.exists(self.log_file):
            os.remove(self.log_file)

    def run_hook(self, harness, payload):
        env = dict(os.environ, CLAUDE_PROJECT_DIR=self.repo)
        env["PATH"] = f"{self.bin_dir}{os.pathsep}{env.get('PATH', '')}"
        return subprocess.run(
            ["bash", FORMAT_HOOKS[harness]],
            cwd=self.repo,
            env=env,
            input=payload if isinstance(payload, str) else json.dumps(payload),
            capture_output=True,
            text=True,
        )

    def antigravity_fixture(self, path):
        payload = load_fixture("post_tool_use_edit_file.json")
        payload["cwd"] = self.repo
        payload["workspacePaths"] = [self.repo]
        payload["toolCall"]["args"]["Path"] = path
        return payload

    def test_claude_hook_formats_rs_and_skips_non_rs(self):
        res = self.run_hook("claude", {"tool_input": {"file_path": self.rs_file}})
        self.assertEqual(res.returncode, 0, res.stderr)
        self.assertEqual(self.logged_calls(), [f"--edition 2021 {self.rs_file}"])

        self.clear_log()
        res = self.run_hook("claude", {"tool_input": {"file_path": self.md_file}})
        self.assertEqual(res.returncode, 0, res.stderr)
        self.assertEqual(self.logged_calls(), [])

    def test_codex_hook_formats_patch_files_and_enforces_repo_containment(self):
        outside = os.path.realpath(tempfile.mkdtemp(prefix="outside-rs-"))
        self.addCleanup(shutil.rmtree, outside, ignore_errors=True)
        outside_rs = os.path.join(outside, "escape.rs")
        with open(outside_rs, "w", encoding="utf-8") as f:
            f.write("fn main(){}\n")

        payload = {
            "tool_input": {
                "command": f"*** Update File: sample.rs\n*** Add File: {outside_rs}\n*** Update File: notes.md\n"
            }
        }
        res = self.run_hook("codex", payload)
        self.assertEqual(res.returncode, 0, res.stderr)
        self.assertEqual(self.logged_calls(), [f"--edition 2021 {self.rs_file}"])

    def test_antigravity_hook_formats_from_captured_fixture_and_fallbacks(self):
        res = self.run_hook("antigravity", self.antigravity_fixture(self.rs_file))
        self.assertEqual(res.returncode, 0, res.stderr)
        self.assertEqual(json.loads(res.stdout), {})
        self.assertEqual(self.logged_calls(), [f"--edition 2021 {self.rs_file}"])

        # Relative path resolved via workspacePaths when cwd is absent.
        self.clear_log()
        payload = self.antigravity_fixture("sample.rs")
        payload.pop("cwd")
        payload["toolCall"]["args"] = {"TargetFile": "sample.rs"}
        res = self.run_hook("antigravity", payload)
        self.assertEqual(res.returncode, 0, res.stderr)
        self.assertEqual(json.loads(res.stdout), {})
        self.assertEqual(self.logged_calls(), [f"--edition 2021 {self.rs_file}"])

        # Non-Rust and nonexistent files do not invoke rustfmt.
        self.clear_log()
        for path in (self.md_file, os.path.join(self.repo, "missing.rs")):
            res = self.run_hook("antigravity", self.antigravity_fixture(path))
            self.assertEqual(res.returncode, 0, res.stderr)
            self.assertEqual(json.loads(res.stdout), {})
        self.assertEqual(self.logged_calls(), [])

    def test_all_hooks_are_advisory_on_rustfmt_failure_and_malformed_json(self):
        self.install_fake_rustfmt(exit_code=1)
        for harness, payload in (
            ("claude", {"tool_input": {"file_path": self.rs_file}}),
            ("codex", {"tool_input": {"file_path": self.rs_file}}),
            ("antigravity", self.antigravity_fixture(self.rs_file)),
        ):
            with self.subTest(harness=harness, case="rustfmt_fail"):
                res = self.run_hook(harness, payload)
                self.assertEqual(res.returncode, 0, res.stderr)
                if harness == "antigravity":
                    self.assertEqual(json.loads(res.stdout), {})
            with self.subTest(harness=harness, case="bad_json"):
                res = self.run_hook(harness, "not json")
                self.assertEqual(res.returncode, 0, res.stderr)
                if harness == "antigravity":
                    self.assertEqual(json.loads(res.stdout), {})


if __name__ == "__main__":
    unittest.main()
