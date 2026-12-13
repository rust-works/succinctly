#!/usr/bin/env bash
# Stop hook: block the agent from ending its turn if any skill manifest is not
# named exactly SKILL.md (#189).
#
# exit 2 surfaces the message on stderr back to the model as a blocking error
# it must resolve (rename the file) before stopping.
set -u

# shellcheck source=../../scripts/lib/agent-hooks.sh
source "$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)/scripts/lib/agent-hooks.sh"

root="${CLAUDE_PROJECT_DIR:-.}"
input="$(cat)"

# Avoid loops: if this Stop hook already fired and is being asked again, defer.
[ "$(jq -r '.stop_hook_active // false' <<<"$input" 2>/dev/null || echo false)" = "true" ] && exit 0

bad="$(agent_find_bad_skill_manifests "$root")"
[ -z "$bad" ] && exit 0

agent_skill_casing_message "$bad" >&2
exit 2
