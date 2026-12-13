#!/usr/bin/env python3
"""Antigravity PreToolUse hook adapter for scripts/pre_push.py.

Reads Antigravity's camelCase PreToolUse JSON on stdin, delegates git-push
detection and CI-gate execution to scripts/pre_push.py's hook(), and emits
Antigravity's JSON decision on stdout (always exiting 0 so denies are enforced
rather than failing open).
"""

import contextlib
import io
import json
import os
import sys

REPO_ROOT = os.path.dirname(os.path.dirname(os.path.dirname(os.path.abspath(__file__))))
sys.path.insert(0, os.path.join(REPO_ROOT, "scripts"))

import pre_push  # noqa: E402


def emit(payload):
    sys.stdout.write(json.dumps(payload) + "\n")
    sys.stdout.flush()


def main():
    try:
        event = json.load(sys.stdin)
    except ValueError:
        emit({"decision": "allow"})
        return 0

    tool_call = event.get("toolCall") or {}
    if tool_call.get("name") != "run_command":
        emit({"decision": "allow"})
        return 0

    args = tool_call.get("args") or {}
    command = args.get("CommandLine") or args.get("command") or ""
    if not command:
        emit({"decision": "allow"})
        return 0

    workspace_paths = event.get("workspacePaths") or []
    cwd = event.get("cwd") or (workspace_paths[0] if workspace_paths else REPO_ROOT)

    claude_payload = json.dumps(
        {
            "tool_name": "Bash",
            "tool_input": {"command": command},
            "cwd": cwd,
        }
    )

    captured_out = io.StringIO()
    captured_err = io.StringIO()
    with contextlib.redirect_stdout(captured_out), contextlib.redirect_stderr(captured_err):
        rc = pre_push.hook(io.StringIO(claude_payload))

    if rc == 0:
        emit({"decision": "allow"})
    else:
        reason = captured_err.getvalue().strip() or captured_out.getvalue().strip()
        if not reason:
            reason = "git push blocked by scripts/pre-push.sh"
        emit({"decision": "deny", "reason": reason})
    return 0


if __name__ == "__main__":
    sys.exit(main())
