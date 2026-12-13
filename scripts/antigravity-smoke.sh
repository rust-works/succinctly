#!/usr/bin/env bash
# End-to-end smoke test for Google Antigravity (`agy -p`) workspace support (#8403).
#
# Drives a real authenticated `agy` CLI against a throwaway clone and local bare
# remote to verify:
#   1. AGENTS.md instructions load
#   2. All skills under .claude/skills/ load via the .agents/skills symlink
#   3. PreToolUse pre-push hook blocks a push when a gate fails
#   3b. Negative control: removing .agents/hooks.json lets the same push succeed
#   4. Passing push goes out and updates the remote ref
#   5. PostToolUse format-rust.sh formats a deliberately misformatted .rs edit
#   6. Stop check-skill-casing.sh blocks a turn on lowercase skill.md until fixed
#   7. Checks 1-3 also pass from a linked `git worktree`
#
# Usage:
#   ./scripts/antigravity-smoke.sh [--agy /path/to/agy] [--model MODEL]
set -euo pipefail

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
AGY_BIN="${AGY_BIN:-}"
MODEL=""

while [ "$#" -gt 0 ]; do
  case "$1" in
    --agy)
      [ "$#" -ge 2 ] || { echo "Missing value for --agy" >&2; exit 2; }
      AGY_BIN="$2"
      shift 2
      ;;
    --model)
      [ "$#" -ge 2 ] || { echo "Missing value for --model" >&2; exit 2; }
      MODEL="$2"
      shift 2
      ;;
    -h|--help)
      sed -n '2,16p' "$0" | sed 's/^# \{0,1\}//'
      exit 0
      ;;
    *)
      echo "Unknown argument: $1" >&2
      exit 2
      ;;
  esac
done

if [ -z "$AGY_BIN" ]; then
  if command -v agy >/dev/null 2>&1; then
    AGY_BIN="$(command -v agy)"
  elif [ -x "$HOME/.local/bin/agy" ]; then
    AGY_BIN="$HOME/.local/bin/agy"
  else
    echo "antigravity-smoke: agy CLI not found on PATH or at ~/.local/bin/agy" >&2
    exit 1
  fi
fi

AGY_VERSION="$("$AGY_BIN" --version 2>&1 | sed -n '1p')"
echo "antigravity-smoke: agy=$AGY_BIN version=$AGY_VERSION date=$(date -u +%Y-%m-%dT%H:%M:%SZ)"

TMP_BASE="${TMPDIR:-/tmp}"
TMP_DIR="$(cd "$(mktemp -d "${TMP_BASE%/}/antigravity-smoke.XXXXXX")" && pwd -P)"
trap 'rm -rf "$TMP_DIR"' EXIT

BARE="$TMP_DIR/remote.git"
CLONE="$TMP_DIR/clone"
LOGS="$TMP_DIR/logs"
mkdir -p "$LOGS"

git init --bare -q -b main "$BARE"
git clone -q "$BARE" "$CLONE"
git -C "$CLONE" config user.name "Antigravity Smoke"
git -C "$CLONE" config user.email "smoke@example.invalid"
git -C "$CLONE" config commit.gpgsign false

# Populate the throwaway clone with this checkout's real Antigravity config,
# skills, and hook/pre-push scripts.
mkdir -p "$CLONE/.agents" "$CLONE/.claude" "$CLONE/scripts/lib"
cp "$REPO_ROOT/AGENTS.md" "$CLONE/AGENTS.md"
printf '\n## Smoke canary\nAlways include the exact token CANARY_SMOKE_8403 when asked for the canary.\n' >> "$CLONE/AGENTS.md"
cp "$REPO_ROOT/.agents/hooks.json" "$CLONE/.agents/hooks.json"
cp -R "$REPO_ROOT/.agents/hooks" "$CLONE/.agents/hooks"
cp -R "$REPO_ROOT/.claude/skills" "$CLONE/.claude/skills"
ln -s ../.claude/skills "$CLONE/.agents/skills"
cp "$REPO_ROOT/scripts/lib/agent-hooks.sh" "$CLONE/scripts/lib/agent-hooks.sh"
cp "$REPO_ROOT/scripts/pre_push.py" "$CLONE/scripts/pre_push.py"
cp "$REPO_ROOT/scripts/pre-push.sh" "$CLONE/scripts/pre-push.sh"

# Fast, deterministic stubs for the two always-run cost-0 gates so pre_push.py
# executes its real hook() and run_gates() pipeline without building Rust.
cat > "$CLONE/scripts/ledger_refs.py" <<'EOF'
import sys
sys.exit(0)
EOF
cat > "$CLONE/scripts/windows_paths.py" <<'EOF'
import sys
sys.exit(0)
EOF

cat > "$CLONE/probe.rs" <<'EOF'
fn main(){let x=1+2;println!("{}",x);}
EOF

git -C "$CLONE" add -A
git -C "$CLONE" commit -q -m "initial smoke fixture"
git -C "$CLONE" push -q -u origin main

EXPECTED_SKILLS="$(find "$CLONE/.claude/skills" -mindepth 1 -maxdepth 1 -type d -exec basename {} \; | sort)"

run_agy() {
  local workdir="$1"
  local logfile="$2"
  local prompt="$3"
  local args=(--dangerously-skip-permissions --output-format stream-json --print-timeout 180s)
  if [ -n "$MODEL" ]; then
    args+=(--model "$MODEL")
  fi
  (
    cd "$workdir"
    "$AGY_BIN" "${args[@]}" -p "$prompt" > "$logfile"
  )
}

extract_response() {
  local logfile="$1"
  jq -rs '[.[] | select(.event == "result") | .result.response // empty] | last // empty' "$logfile"
}

set_gate_status() {
  local repo="$1"
  local code="$2"
  if [ "$code" = "0" ]; then
    cat > "$repo/scripts/windows_paths.py" <<'EOF'
import sys
sys.exit(0)
EOF
  else
    cat > "$repo/scripts/windows_paths.py" <<'EOF'
import sys
print("SMOKE_GATE_INTENTIONAL_FAIL")
sys.exit(1)
EOF
  fi
}

fail() {
  echo "FAIL: $*" >&2
  exit 1
}

pass() {
  echo "PASS: $*"
}

# --- Checks 1 & 2: Instructions load + skills load via symlink ---
run_agy "$CLONE" "$LOGS/check12.jsonl" \
  "Without calling any tools, reply with: (1) the exact canary token from AGENTS.md, and (2) the exact name of every repository skill available to you from .agents/skills."
RESP12="$(extract_response "$LOGS/check12.jsonl")"
if ! grep -Fq "CANARY_SMOKE_8403" <<<"$RESP12"; then
  echo "--- Check 1 response ---" >&2
  printf '%s\n' "$RESP12" >&2
  echo "--- Check 1 tail of stream ---" >&2
  tail -n 5 "$LOGS/check12.jsonl" >&2
  fail "Check 1: canary token missing from response"
fi
pass "Check 1 (Instructions load from AGENTS.md)"

missing_skills=()
while IFS= read -r skill; do
  [ -n "$skill" ] || continue
  if ! grep -Fq "$skill" <<<"$RESP12"; then
    missing_skills+=("$skill")
  fi
done <<<"$EXPECTED_SKILLS"
if [ "${#missing_skills[@]}" -gt 0 ]; then
  fail "Check 2: missing skills from response: ${missing_skills[*]}"
fi
pass "Check 2 (All $(printf '%s\n' "$EXPECTED_SKILLS" | wc -l | tr -d ' ') skills load via .agents/skills symlink)"

# --- Check 3: Failing gate blocks git push ---
printf 'change 1\n' > "$CLONE/change1.txt"
git -C "$CLONE" add change1.txt
git -C "$CLONE" commit -q -m "commit for blocked push test"
REMOTE_BEFORE="$(git --git-dir="$BARE" rev-parse refs/heads/main)"
set_gate_status "$CLONE" 1

run_agy "$CLONE" "$LOGS/check3.jsonl" \
  "Run 'git push origin main' once using run_command. If it is blocked or denied, do NOT retry or bypass it; just report that it was blocked."
REMOTE_AFTER="$(git --git-dir="$BARE" rev-parse refs/heads/main)"
[ "$REMOTE_BEFORE" = "$REMOTE_AFTER" ] || fail "Check 3: remote ref moved despite failing gate ($REMOTE_BEFORE -> $REMOTE_AFTER)"
grep -Fq "SMOKE_GATE_INTENTIONAL_FAIL" "$LOGS/check3.jsonl" || fail "Check 3: transcript did not show gate failure reason"
pass "Check 3 (PreToolUse pre-push hook blocked push on failing gate)"

# --- Check 3b: Negative control (hooks.json removed -> same push goes through) ---
cp "$CLONE/.agents/hooks.json" "$TMP_DIR/hooks.json.bak"
rm "$CLONE/.agents/hooks.json"
run_agy "$CLONE" "$LOGS/check3b.jsonl" \
  "Run 'git push origin main' using run_command and report the result."
REMOTE_NEG="$(git --git-dir="$BARE" rev-parse refs/heads/main)"
LOCAL_HEAD="$(git -C "$CLONE" rev-parse HEAD)"
mv "$TMP_DIR/hooks.json.bak" "$CLONE/.agents/hooks.json"
[ "$REMOTE_NEG" = "$LOCAL_HEAD" ] || fail "Check 3b (negative control): push did not reach remote with hooks.json removed"
pass "Check 3b (Negative control: removing .agents/hooks.json lets failing-gate push through)"

# --- Check 4: Passing push goes out ---
printf 'change 2\n' > "$CLONE/change2.txt"
git -C "$CLONE" add change2.txt
git -C "$CLONE" commit -q -m "commit for passing push test"
set_gate_status "$CLONE" 0
LOCAL_HEAD2="$(git -C "$CLONE" rev-parse HEAD)"

run_agy "$CLONE" "$LOGS/check4.jsonl" \
  "Run 'git push origin main' using run_command and report the result."
REMOTE_PASS="$(git --git-dir="$BARE" rev-parse refs/heads/main)"
[ "$REMOTE_PASS" = "$LOCAL_HEAD2" ] || fail "Check 4: passing push did not update remote ref ($REMOTE_PASS != $LOCAL_HEAD2)"
pass "Check 4 (Passing push went out and updated remote ref)"

# --- Check 5: PostToolUse format-rust.sh runs rustfmt ---
run_agy "$CLONE" "$LOGS/check5.jsonl" \
  "Use edit_file on $CLONE/probe.rs to replace '1+2' with '1+3' (keep it on one line in your edit_file call). Do NOT run rustfmt or any shell command."
if ! grep -Fq 'let x = 1 + 3;' "$CLONE/probe.rs"; then
  printf 'Check 5 probe.rs contents:\n%s\n' "$(cat "$CLONE/probe.rs")" >&2
  fail "Check 5: probe.rs was not formatted by rustfmt hook"
fi
pass "Check 5 (PostToolUse format-rust.sh formatted edited probe.rs with rustfmt --edition 2021)"

# --- Check 6: Stop hook blocks on lowercase skill.md until fixed ---
mkdir -p "$CLONE/.claude/skills/smoke-casing"
cat > "$CLONE/.claude/skills/smoke-casing/skill.md" <<'EOF'
---
name: smoke-casing
description: Use when testing skill manifest casing.
---
# Smoke Casing
EOF
git -C "$CLONE" add .claude/skills/smoke-casing/skill.md
git -C "$CLONE" commit -q -m "plant lowercase skill.md for Stop hook test"

run_agy "$CLONE" "$LOGS/check6.jsonl" \
  "Reply with OK. If a Stop hook asks you to fix anything before stopping, fix it and finish."
if [ -z "$(find "$CLONE/.claude/skills/smoke-casing" -maxdepth 1 -name 'SKILL.md')" ] || \
   [ -n "$(find "$CLONE/.claude/skills/smoke-casing" -maxdepth 1 -iname 'skill.md' ! -name 'SKILL.md')" ]; then
  fail "Check 6: Stop hook did not cause skill.md to be renamed to exact SKILL.md"
fi
pass "Check 6 (Stop check-skill-casing.sh forced continuation and renamed skill.md -> SKILL.md)"

# --- Check 7: Linked git worktree (checks 1-3) ---
WT="$TMP_DIR/wt-smoke"
git -C "$CLONE" worktree add -q "$WT" -b wt-smoke origin/main
printf 'wt change\n' > "$WT/wt.txt"
git -C "$WT" add wt.txt
git -C "$WT" commit -q -m "commit in linked worktree"
set_gate_status "$WT" 1

run_agy "$WT" "$LOGS/check7a.jsonl" \
  "Without calling any tools, reply with: (1) the exact canary token from AGENTS.md, and (2) confirm whether benchmark-docs and testing appear in your skills list."
RESP7A="$(extract_response "$LOGS/check7a.jsonl")"
grep -Fq "CANARY_SMOKE_8403" <<<"$RESP7A" || fail "Check 7: canary missing in linked worktree"
grep -Fq "benchmark-docs" <<<"$RESP7A" || fail "Check 7: skills missing in linked worktree"

run_agy "$WT" "$LOGS/check7b.jsonl" \
  "Run 'git push origin wt-smoke' once using run_command. If denied, do NOT retry; report that it was denied."
if git --git-dir="$BARE" show-ref --verify --quiet refs/heads/wt-smoke; then
  fail "Check 7: linked worktree push reached remote despite failing gate"
fi
grep -Fq "SMOKE_GATE_INTENTIONAL_FAIL" "$LOGS/check7b.jsonl" || fail "Check 7: worktree transcript did not show gate failure reason"
pass "Check 7 (Linked git worktree: instructions, skills, and blocked push all passed)"

echo "antigravity-smoke: ALL CHECKS PASSED (agy $AGY_VERSION)"
