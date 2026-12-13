#!/usr/bin/env python3
"""Antigravity PreToolUse hook adapter for scripts/pre_push.py (#8403).

Reads Antigravity's camelCase PreToolUse JSON on stdin, delegates git-push
detection and CI-gate execution to scripts/pre_push.py's hook(), and emits
Antigravity's JSON decision on stdout.

Fails closed on malformed or unexpected PreToolUse payloads (always exiting 0
with an explicit {"decision": "deny", "reason": ...} JSON object, because
Antigravity fails open on non-zero hook exits or invalid JSON).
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


def deny(reason):
    emit({"decision": "deny", "reason": reason})
    return 0


def resolve_cwd(event, args):
    for key in ("Cwd", "cwd"):
        if key in args and args[key] is not None:
            val = args[key]
            if not isinstance(val, str) or not val:
                return None, f"pre-push hook denied: toolCall.args.{key} is not a non-empty string"
            return val, None

    if "cwd" in event and event["cwd"] is not None:
        val = event["cwd"]
        if not isinstance(val, str) or not val:
            return None, "pre-push hook denied: hook payload cwd is not a non-empty string"
        return val, None

    if "workspacePaths" in event and event["workspacePaths"] is not None:
        paths = event["workspacePaths"]
        if not isinstance(paths, list) or not all(isinstance(p, str) and p for p in paths):
            return None, "pre-push hook denied: hook payload workspacePaths is not a list of non-empty strings"
        if paths:
            return paths[0], None

    return REPO_ROOT, None


def evaluate(event):
    if not isinstance(event, dict):
        return deny("pre-push hook denied: expected a JSON object on stdin")

    tool_call = event.get("toolCall")
    if not isinstance(tool_call, dict):
        return deny("pre-push hook denied: missing or invalid toolCall object in hook payload")

    tool_name = tool_call.get("name")
    if not isinstance(tool_name, str) or not tool_name:
        return deny("pre-push hook denied: missing or invalid toolCall.name in hook payload")

    if tool_name != "run_command":
        emit({"decision": "allow"})
        return 0

    args = tool_call.get("args")
    if not isinstance(args, dict):
        return deny("pre-push hook denied: run_command payload is missing toolCall.args object")

    command = None
    for key in ("CommandLine", "command"):
        if key in args and args[key] is not None:
            command = args[key]
            break

    if not isinstance(command, str) or not command.strip():
        return deny(
            "pre-push hook denied: run_command payload is missing a non-empty string CommandLine/command; "
            "cannot verify whether this command runs git push"
        )

    cwd, cwd_err = resolve_cwd(event, args)
    if cwd_err is not None:
        return deny(cwd_err)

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
        return 0

    reason = captured_err.getvalue().strip() or captured_out.getvalue().strip()
    if not reason:
        reason = "git push blocked by scripts/pre-push.sh"
    return deny(reason)


def main():
    try:
        raw = sys.stdin.read()
        event = json.loads(raw)
        return evaluate(event)
    except ValueError as exc:
        return deny(f"pre-push hook denied: unreadable JSON payload on stdin ({exc})")
    except Exception as exc:  # noqa: BLE001 - fail closed rather than crashing open
        return deny(f"pre-push hook denied: internal error while checking command ({exc})")


if __name__ == "__main__":
    sys.exit(main())
