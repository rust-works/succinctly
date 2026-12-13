#!/usr/bin/env bash
# Antigravity Stop hook: block the agent from ending its turn if any skill
# manifest is not named exactly SKILL.md (#189).
#
# Emits {"decision":"continue","reason":...} on stdout and exits 0 per
# Antigravity's Stop hook contract.
set -u

# shellcheck source=../../scripts/lib/agent-hooks.sh
source "$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)/scripts/lib/agent-hooks.sh"

input="$(cat)"

# Avoid loops: if a Stop hook already forced continuation this turn, allow stop.
if [ "$(jq -r '.continuationActive // false' <<<"$input" 2>/dev/null || echo false)" = "true" ]; then
  printf '{"decision":"allow"}\n'
  exit 0
fi

# Only gate normal completions; never fight user cancel, errors, or budget limits.
reason_code="$(jq -r '.terminationReason // empty' <<<"$input" 2>/dev/null || true)"
if [ -n "$reason_code" ] && [ "$reason_code" != "NO_TOOL_CALL" ]; then
  printf '{"decision":"allow"}\n'
  exit 0
fi

root="$(jq -r '.cwd // (.workspacePaths[0] // empty)' <<<"$input" 2>/dev/null || true)"
if [ -z "$root" ] || [ ! -d "$root" ]; then
  root="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
fi

bad="$(agent_find_bad_skill_manifests "$root")"
if [ -z "$bad" ]; then
  printf '{"decision":"allow"}\n'
  exit 0
fi

msg="$(agent_skill_casing_message "$bad")"
jq -n --arg reason "$msg" '{decision: "continue", reason: $reason}'
exit 0
