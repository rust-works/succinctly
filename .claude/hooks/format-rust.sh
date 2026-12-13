#!/usr/bin/env bash
# PostToolUse hook: rustfmt the Rust source file the agent just edited.
#
# Non-blocking: always exits 0 so a transient fmt failure never interrupts
# editing. Delegates formatting to scripts/lib/agent-hooks.sh.
set -u

# shellcheck source=../../scripts/lib/agent-hooks.sh
source "$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)/scripts/lib/agent-hooks.sh"

cd "${CLAUDE_PROJECT_DIR:-.}" || exit 0

file_path="$(jq -r '.tool_input.file_path // empty' 2>/dev/null || true)"
[ -n "$file_path" ] && agent_format_rust_file "$file_path"

exit 0
