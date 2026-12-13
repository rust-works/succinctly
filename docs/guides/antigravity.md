# Google Antigravity Guide

[Home](../../) > [Docs](../) > [Guides](./) > Google Antigravity Guide

How this repository integrates with Google Antigravity (the `agy` CLI and desktop app), how its workspace hooks work, and how to validate them end to end.

## What Is Configured

| Surface       | Antigravity reads           | Repository file                                                                  | Notes                                                                        |
|---------------|-----------------------------|----------------------------------------------------------------------------------|------------------------------------------------------------------------------|
| Instructions  | `AGENTS.md`                 | [AGENTS.md](../../AGENTS.md)                                                     | Shared with Codex; links out to `CLAUDE.md` and `docs/`                      |
| Skills        | `.agents/skills/*/SKILL.md` | `.agents/skills` -> `../.claude/skills`                                          | Symlinked (#5956); linted for 500-line and 24,000-byte body limits           |
| Pre-push gate | `.agents/hooks.json`        | [.agents/hooks/pre-push.py](../../.agents/hooks/pre-push.py)                     | `PreToolUse` on `run_command`; delegates to `scripts/pre_push.py`            |
| Rust format   | `.agents/hooks.json`        | [.agents/hooks/format-rust.sh](../../.agents/hooks/format-rust.sh)               | `PostToolUse` on edit/write tools; delegates to `scripts/lib/agent-hooks.sh` |
| Skill casing  | `.agents/hooks.json`        | [.agents/hooks/check-skill-casing.sh](../../.agents/hooks/check-skill-casing.sh) | `Stop` hook enforcing exact `SKILL.md` naming (#189)                         |

All formatting and skill-casing logic is shared across Claude Code (`.claude/hooks/`), Codex (`.codex/hooks/`), and Antigravity (`.agents/hooks/`) via [scripts/lib/agent-hooks.sh](../../scripts/lib/agent-hooks.sh).

## Setup and Workspace Trust

1. **Workspace trust**: Antigravity discovers `.agents/hooks.json` and `.agents/skills` only for trusted workspaces. Open either the main checkout or a linked git worktree created under `$HOME/wrk/work-trees/succinctly/<branch>/` and trust the workspace when prompted.
2. **External worktrees**: Because `.agents/hooks.json` is tracked in git, every `git worktree add` created from `main` inherits the hooks and the `.agents/skills` symlink automatically.
3. **Permissions**: Antigravity stores tool allowlists at the user level (`~/.gemini/config/`), not in a tracked repo file like `.claude/settings.json`. Configure any routine command allowlists (`cargo test`, `cargo clippy`, `git status`, etc.) in your user config.
4. **Skills**: Edit skills under `.claude/skills/` only — never replace `.agents/skills` with a copied directory. `python3 scripts/skill_lint.py` checks frontmatter, relative links, the 500-line limit, and Antigravity's 24,000-byte UTF-8 body limit.

## Hook Contract and Failure Modes

Antigravity sends camelCase JSON on `stdin` and parses `stdout` strictly with protojson:

- **Workspace hook failures fail open in Antigravity**: if a workspace `PreToolUse` hook exits non-zero, times out, crashes, or emits invalid JSON, Antigravity logs the error and **allows** the tool call.
- **How `.agents/hooks/pre-push.py` stays fail-closed**: it wraps payload parsing and gate execution in a top-level handler and **always exits `0`** with explicit JSON `{"decision": "deny", "reason": "..."}` on any failing gate, unresolved worktree variable (`git -C "$WT" push`), malformed stdin JSON, missing/non-string `CommandLine`, or internal error. It returns `{"decision": "allow"}` only for non-`run_command` tools or valid `run_command` calls that `scripts/pre_push.py` allows.
- **Working directory resolution**: `agy` `run_command` payloads carry the workspace directory in `cwd` (and `workspacePaths[0]`), with no separate per-command `Cwd` argument. When pushing from a worktree using `git -C <path> push` or `WT=<path>; git -C "$WT" push`, `scripts/pre_push.py` resolves the target repository from the command itself (#5850).
- **`PostToolUse` (`format-rust.sh`)**: advisory and non-blocking; always prints `{}` and exits `0`, even if `rustfmt` fails or stdin is unreadable.
- **`Stop` (`check-skill-casing.sh`)**: emits `{"decision": "continue", "reason": "..."}` with exit `0` when a misnamed `skill.md` exists, and returns `{"decision": "allow"}` when `continuationActive` is `true` or `terminationReason` is not `NO_TOOL_CALL`.

## Validation

### Hermetic tests (run in CI and by `scripts/pre-push.sh`)

Captured, scrubbed `agy` stdin fixtures live in `tests/data/antigravity-hooks/`. Run the unit tests locally with:

```bash
python3 scripts/test_pre_push.py -v
python3 scripts/test_skill_hooks.py -v
python3 scripts/test_skill_lint.py -v
python3 scripts/skill_lint.py
```

### Live end-to-end smoke check (`agy -p`)

Hermetic tests verify our adapter against captured fixtures; [scripts/antigravity-smoke.sh](../../scripts/antigravity-smoke.sh) drives a real authenticated `agy` CLI in headless print mode (`-p --output-format stream-json --dangerously-skip-permissions`) against a throwaway clone and local bare remote:

```bash
./scripts/antigravity-smoke.sh
```

It checks:

1. `AGENTS.md` instructions load (canary token check).
2. All repository skills load through the `.agents/skills` symlink.
3. A `git push` is blocked when a pre-push gate fails (remote ref stays unchanged).
4. Negative control: removing `.agents/hooks.json` lets the same failing-gate push through (proving check 3 was blocked by the hook, not permissions).
5. A passing `git push` moves the remote ref.
6. Editing a misformatted `.rs` file triggers `rustfmt --edition 2021` via `PostToolUse`.
7. A lowercase `skill.md` triggers the `Stop` hook to continue and rename it to `SKILL.md`.
8. Checks 1–3 also pass inside a linked `git worktree`.

## Known Gaps

- **No project-level permission allowlist**: Antigravity permission allowlists live in user config rather than the repository, so `.claude/settings.json`'s `permissions.allow` list is not ported here.
- **Claude-only skill frontmatter keys**: keys such as `user-invocable` and `argument-hint` in `.claude/skills/*/SKILL.md` are accepted by `skill_lint.py` for Claude Code and ignored by Antigravity.
- **Desktop app vs CLI**: `scripts/antigravity-smoke.sh` validates the `agy` CLI automatically; verifying the Antigravity desktop app remains a manual check using the same 6–7 scenarios.
- **Worktree Stop/PostToolUse root**: when an Antigravity session is rooted in the main checkout and edits a skill inside an external worktree, `check-skill-casing.sh` scans `cwd` (the main checkout), matching the behavior of `.claude/hooks/check-skill-casing.sh`. Open the worktree directly when working on skills there.
