#!/usr/bin/env bash
# Antigravity PostToolUse hook: rustfmt the Rust source file the agent just edited.
#
# Non-blocking: always outputs {} and exits 0 so a transient fmt failure never
# interrupts editing. Pins --edition 2021 to match the crate (there is no
# rustfmt.toml; bare rustfmt defaults to edition 2015 and can misformat 2021
# syntax).
set -u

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
  case "$file_path" in
    *.rs) [ -f "$file_path" ] && rustfmt --edition 2021 "$file_path" >/dev/null 2>&1 || true ;;
  esac
fi

printf '{}\n'
exit 0
