#!/usr/bin/env bash
# Keep skill manifests discoverable on case-sensitive filesystems (#189).
set -u

# shellcheck source=../../scripts/lib/agent-hooks.sh
source "$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)/scripts/lib/agent-hooks.sh"

root="$(git rev-parse --show-toplevel 2>/dev/null)" || { printf '{}\n'; exit 0; }
input="$(cat)"

# A second Stop attempt should not create a continuation loop.
if jq -e '.stop_hook_active == true' <<<"$input" >/dev/null 2>&1; then
  printf '{}\n'
  exit 0
fi

bad="$(agent_find_bad_skill_manifests "$root")"
if [ -z "$bad" ]; then
  printf '{}\n'
  exit 0
fi

agent_skill_casing_message "$bad" >&2
exit 2
