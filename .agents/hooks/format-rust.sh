#!/usr/bin/env bash
# Antigravity PostToolUse hook: rustfmt the Rust source file the agent just edited.
#
# Non-blocking: always outputs {} and exits 0 so a transient fmt failure never
# interrupts editing. Delegates formatting to scripts/lib/agent-hooks.sh.
set -u

# shellcheck source=../../scripts/lib/agent-hooks.sh
source "$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)/scripts/lib/agent-hooks.sh"

input="$(cat)"

file_path="$(jq -r '
  .toolCall.args.Path
  // .toolCall.args.TargetFile
  // .toolCall.args.target_file
  // .toolCall.args.file_path
  // empty
' <<<"$input" 2>/dev/null || true)"

if [ -n "$file_path" ]; then
  cwd="$(jq -r '.cwd // (.workspacePaths[0] // empty)' <<<"$input" 2>/dev/null || true)"
  if [ -z "$cwd" ]; then
    cwd="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
  fi
  case "$file_path" in
    /*) ;;
    *) file_path="$cwd/$file_path" ;;
  esac
  agent_format_rust_file "$file_path"
fi

printf '{}\n'
exit 0
