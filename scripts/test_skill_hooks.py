#!/usr/bin/env python3
"""All Stop hooks that check skill manifest casing must agree (#5956).

`.claude/hooks/check-skill-casing.sh`, `.codex/hooks/check-skill-casing.sh`, and
`.agents/hooks/check-skill-casing.sh` are separate files because each reads and emits
its own harness's hook contract, but they do one job: block the turn when a skill
manifest is not named exactly `SKILL.md` (#189). `.agents/skills` is a symlink to
`.claude/skills`, so the Codex and Antigravity hooks have to work with it.
"""

import json
import os
import shutil
import subprocess
import tempfile
import unittest

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
HOOKS = {
    "claude": os.path.join(ROOT, ".claude", "hooks", "check-skill-casing.sh"),
    "codex": os.path.join(ROOT, ".codex", "hooks", "check-skill-casing.sh"),
}
ANTIGRAVITY_HOOK = os.path.join(ROOT, ".agents", "hooks", "check-skill-casing.sh")
ANTIGRAVITY_HOOKS_JSON = os.path.join(ROOT, ".agents", "hooks.json")
BLOCKED = 2


class SkillCasingHooks(unittest.TestCase):
    def setUp(self):
        self.repo = tempfile.mkdtemp(prefix="skill-hooks-")
        self.addCleanup(shutil.rmtree, self.repo, ignore_errors=True)
        subprocess.run(["git", "init", "-q", self.repo], check=True)
        os.makedirs(os.path.join(self.repo, ".claude", "skills", "demo"))
        os.makedirs(os.path.join(self.repo, ".agents"))
        os.symlink("../.claude/skills", os.path.join(self.repo, ".agents", "skills"))

    def run_hook(self, name):
        env = dict(os.environ, CLAUDE_PROJECT_DIR=self.repo)
        return subprocess.run(
            ["bash", HOOKS[name]],
            cwd=self.repo,
            env=env,
            input="{}",
            capture_output=True,
            text=True,
        )

    def write_manifest(self, filename):
        path = os.path.join(self.repo, ".claude", "skills", "demo", filename)
        with open(path, "w") as f:
            f.write("---\nname: demo\ndescription: Demo.\n---\n")

    def test_both_hooks_block_a_lowercase_manifest(self):
        self.write_manifest("skill.md")
        for name in HOOKS:
            with self.subTest(hook=name):
                result = self.run_hook(name)
                self.assertEqual(result.returncode, BLOCKED, result.stderr)
                self.assertIn("skill.md", result.stderr)

    def test_both_hooks_pass_a_correctly_named_manifest(self):
        self.write_manifest("SKILL.md")
        for name in HOOKS:
            with self.subTest(hook=name):
                result = self.run_hook(name)
                self.assertEqual(result.returncode, 0, result.stderr)

    def run_antigravity_hook(self, payload):
        return subprocess.run(
            ["bash", ANTIGRAVITY_HOOK],
            cwd=self.repo,
            input=json.dumps(payload),
            capture_output=True,
            text=True,
        )

    def test_antigravity_hook_blocks_a_lowercase_manifest(self):
        self.write_manifest("skill.md")
        result = self.run_antigravity_hook({"cwd": self.repo, "terminationReason": "NO_TOOL_CALL"})
        self.assertEqual(result.returncode, 0, result.stderr)
        output = json.loads(result.stdout)
        self.assertEqual(output["decision"], "continue")
        self.assertIn("skill.md", output["reason"])

    def test_antigravity_hook_allows_a_correctly_named_manifest(self):
        self.write_manifest("SKILL.md")
        result = self.run_antigravity_hook({"cwd": self.repo, "terminationReason": "NO_TOOL_CALL"})
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(json.loads(result.stdout), {"decision": "allow"})

    def test_antigravity_hook_avoids_continuation_loops_and_non_normal_stops(self):
        self.write_manifest("skill.md")
        for payload in (
            {"cwd": self.repo, "continuationActive": True, "terminationReason": "NO_TOOL_CALL"},
            {"cwd": self.repo, "terminationReason": "USER_CANCELED"},
        ):
            with self.subTest(payload=payload):
                result = self.run_antigravity_hook(payload)
                self.assertEqual(result.returncode, 0, result.stderr)
                self.assertEqual(json.loads(result.stdout), {"decision": "allow"})

    def test_antigravity_hooks_config_points_to_executable_scripts(self):
        with open(ANTIGRAVITY_HOOKS_JSON, encoding="utf-8") as f:
            config = json.load(f)
        agents_dir = os.path.dirname(ANTIGRAVITY_HOOKS_JSON)
        commands = []
        for hook_spec in config.values():
            for event, entries in hook_spec.items():
                if not isinstance(entries, list):
                    continue
                for entry in entries:
                    if "hooks" in entry:
                        commands.extend(h["command"] for h in entry["hooks"])
                    elif "command" in entry:
                        commands.append(entry["command"])
        self.assertTrue(commands)
        for cmd in commands:
            script = os.path.normpath(os.path.join(agents_dir, cmd))
            self.assertTrue(os.path.isfile(script), cmd)
            self.assertTrue(os.access(script, os.X_OK), cmd)


if __name__ == "__main__":
    unittest.main()
