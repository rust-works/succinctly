#!/usr/bin/env bash
# Shared helpers for Claude Code (.claude/hooks/), Codex (.codex/hooks/), and
# Google Antigravity (.agents/hooks/) workspace hook adapters (#8403).
#
# Each harness keeps a thin adapter that parses its own stdin payload and emits
# its own stdout/exit-code contract, while delegating the formatting and skill
# manifest checks here so the three harnesses cannot drift (#5956).

# Format a single Rust source file in place with edition 2021.
# Advisory: never fails the caller.
agent_format_rust_file() {
  local file_path="$1"
  case "$file_path" in
    *.rs)
      [ -f "$file_path" ] && rustfmt --edition 2021 "$file_path" >/dev/null 2>&1 || true
      ;;
  esac
}

# Print any skill manifest under <root> not named exactly SKILL.md (#189).
# Scans .claude/skills and (when it is a non-symlink directory, or when
# .claude/skills is absent) .agents/skills/ (trailing slash follows symlinks).
agent_find_bad_skill_manifests() {
  local root="$1"
  local found=""
  local extra=""

  if [ -d "$root/.claude/skills" ]; then
    found="$(cd "$root" && find .claude/skills -maxdepth 2 -iname 'skill.md' ! -name 'SKILL.md' 2>/dev/null)"
    if [ -d "$root/.agents/skills" ] && [ ! -L "$root/.agents/skills" ]; then
      extra="$(cd "$root" && find .agents/skills -maxdepth 2 -iname 'skill.md' ! -name 'SKILL.md' 2>/dev/null)"
      if [ -n "$extra" ]; then
        found="${found:+$found$'\n'}$extra"
      fi
    fi
  elif [ -d "$root/.agents/skills" ]; then
    found="$(cd "$root" && find .agents/skills/ -maxdepth 2 -iname 'skill.md' ! -name 'SKILL.md' 2>/dev/null)"
  fi

  printf '%s' "$found"
}

# Format the blocking message for misnamed skill manifests.
agent_skill_casing_message() {
  local bad="$1"
  printf 'Skill manifests must be named exactly SKILL.md (lowercase is not discovered on Linux CI — see #189). Rename via git mv:\n%s\n' \
    "$(printf '%s\n' "$bad" | sed 's/^/  - /')"
}
