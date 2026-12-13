#!/usr/bin/env bash
# Antigravity Stop hook: block the agent from ending its turn if any skill
# manifest is not named exactly SKILL.md.
#
# A lowercase (or mixed-case) skill.md is not discovered by skill loaders on
# case-sensitive Linux CI — see issue #189. Emits {"decision":"continue",
# "reason":...} on stdout and exits 0 per Antigravity's Stop hook contract.
set -u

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

cd "$root" || {
  printf '{"decision":"allow"}\n'
  exit 0
}

bad="$(find .claude/skills -maxdepth 2 -iname 'skill.md' ! -name 'SKILL.md' 2>/dev/null)"
if [ -d .agents/skills ] && [ ! -L .agents/skills ]; then
  bad_agents="$(find .agents/skills -maxdepth 2 -iname 'skill.md' ! -name 'SKILL.md' 2>/dev/null)"
  if [ -n "$bad_agents" ]; then
    bad="${bad:+$bad$'\n'}$bad_agents"
  fi
fi

if [ -z "$bad" ]; then
  printf '{"decision":"allow"}\n'
  exit 0
fi

msg="Skill manifests must be named exactly SKILL.md (lowercase is not discovered on Linux CI — see #189). Rename via git mv:
$(printf '%s\n' "$bad" | sed 's/^/  - /')"

jq -n --arg reason "$msg" '{decision: "continue", reason: $reason}'
exit 0
