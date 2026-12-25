#!/usr/bin/env python3
"""Run the CI gates a diff can fail before it is pushed (#5585).

    scripts/pre-push.sh [run] [--full] [--base REF]
    scripts/pre-push.sh list
    scripts/pre-push.sh hook          # Claude Code PreToolUse hook: reads the tool call on stdin

`run` maps the paths changed since the merge base with origin/main to the gates in GATES and runs
the ones that apply, cheapest first. A failing gate stops the more expensive ones: fix it first.
The default `fast` tier is what the hook runs on every agent push; `--full` adds the lints CI runs
(three clippy invocations, rustdoc with warnings denied, the `--no-default-features` build, the
Windows type check when its rustup target is installed), which take minutes. CI also runs clippy and
rustdoc on macOS (#8324), where the `target_os = "macos"` code is compiled in; those commands are
the same gates, so they cover it when run on a Mac and cannot on any other machine. The CI test matrices
are `scripts/test.sh`'s job and are not mirrored.

Every command in `.github/workflows/*.yml` that looks like a gate is either mirrored by a gate here
(`Gate.mirrors`) or listed in NOT_MIRRORED with the reason. `scripts/test_pre_push.py` fails when
one is neither, so a new CI gate cannot be added without deciding what the push gate does about it.

`PRE_PUSH_SKIP="ledger-only fmt"` skips the named gates; a skip is always printed. The hook takes it from
the push itself (`PRE_PUSH_SKIP=ledger-only git push`), the only place an agent can set it.

`hook` blocks a `git push` (exit 2, the reason on stderr) when `run` fails. It looks at the command
itself, so it also sees `git -C DIR push`, a push inside `a && b`, and a push with `--no-verify`
(which only skips git's own hooks). It lets through a delete, a dry run and any repository without
this script.
"""

import fnmatch
import json
import os
import platform
import re
import shutil
import subprocess
import sys
from dataclasses import dataclass, field

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
DEFAULT_BASE = "origin/main"

# The paths `.github/workflows/compare-jq-ledger.yml` triggers on. The workflow also runs the `fuzz`
# dimension, which `--ledger-only` does not (a ledger id holds the program, not its document), so
# `scripts/jq-grammar-fuzz.py` triggers the workflow but not this gate: a change to the grammar is
# checked in CI only.
LEDGER_PATHS = (
    "comparison/jq/*",
    "src/*",
    "Cargo.toml",
    "Cargo.lock",
    "scripts/compare-jq-build.sh",
)
# Paths whose changes can introduce an unlisted jq divergence (#7613): the jq engine, JSON
# indexing/validation, the jq CLI runner and its sub-modules, and the comparison probes/ledger.
# A subset of LEDGER_PATHS: runs the fast deterministic dimensions (~15 s on Apple Silicon) before
# `ledger-only` (~58 s) so a new divergence fails locally instead of waiting for CI's `Ledger drift`.
LEDGER_UNLISTED_PATHS = (
    "src/jq/*",
    "src/json/*",
    "src/bin/succinctly/jq_*",
    "comparison/jq/*",
)
RUST_PATHS = ("*.rs", "Cargo.toml", "Cargo.lock", "rust-toolchain*", "clippy.toml", ".cargo/*")

# What can leave `fuzz/Cargo.lock`, `bench-compare/Cargo.lock` or `jq-reader-oracle/Cargo.lock`
# behind its manifest (#7467): the first two crates depend on the main crate by path, so its
# manifest counts as theirs; jq-reader-oracle (#7970) does not.
NESTED_LOCK_PATHS = ("Cargo.toml", "fuzz/Cargo.*", "bench-compare/Cargo.*", "jq-reader-oracle/Cargo.*")

RELEASE_FEATURES = "cli,bench-runner"  # comparison/jq/manifest.toml + bench-runner

# What release.yml's `windows` leg builds (#7388): its target and its `rustflags`. `cargo check` for
# it needs only the rustup target (`rustup target add x86_64-pc-windows-msvc`), no linker.
WINDOWS_TARGET = "x86_64-pc-windows-msvc"
WINDOWS_RUSTFLAGS = "-C target-feature=+popcnt"
WINDOWS_CHECK = f"cargo check --locked --target {WINDOWS_TARGET} --features cli --lib --bins"

# What the CLI's `bench-runner` unit tests (`--lib cli::` since #7384) read or are: the `compare` and `bench_runner` modules
# and the dispatch that gates them, the harness's data, the docs whose generated blocks they hold
# to the committed runs (#5409), and the manifest that sets the features. The rest of the bin and
# the library are left to CI: a change there reaches these tests only through what they call.
BENCH_RUNNER_BIN_PATHS = (
    "src/bin/succinctly/compare/*",
    "src/bin/succinctly/bench_runner/*",
    "src/bin/succinctly/bench_reps.rs",
    "src/bin/succinctly/corpus_stats.rs",
    "src/bin/succinctly/dsv_bench.rs",
    "src/bin/succinctly/interrupt.rs",
    "src/bin/succinctly/jq_bench.rs",
    "src/bin/succinctly/select_stats_report.rs",
    "src/bin/succinctly/utf8_bench.rs",
    "src/bin/succinctly/yq_bench.rs",
    "src/bin/succinctly/main.rs",
    "Cargo.toml",
    "Cargo.lock",
    "comparison/jq/*",
    "docs/compare/*",
    "docs/benchmarks/jq.md",
    "docs/reference/jq-language.md",
)


@dataclass(frozen=True)
class Gate:
    name: str
    tier: str  # "fast" or "full"
    steps: tuple  # shell command strings, run in order with `bash -c`
    mirrors: tuple  # regexes for the workflow commands this gate stands in for
    paths: tuple = ()  # fnmatch globs of changed files that make it apply; empty: always
    cost: int = 0  # ordering: a failure stops every gate with a higher cost
    arch: tuple = ()  # machine architectures it applies to; empty: all
    env: dict = field(default_factory=dict)


GATES = (
    Gate(
        "ledger-refs",
        "fast",
        ("python3 scripts/ledger_refs.py check --base {base}",),
        (r"^python3 scripts/ledger_refs\.py check",),
        cost=0,
    ),
    Gate(
        "script-tests",
        "fast",
        (
            'for t in scripts/test_*.py; do out=$(python3 "$t" 2>&1) || {{ echo "$t:"; echo "$out"; exit 1; }}; done',
        ),
        (r"^python3 scripts/test_\w+\.py",),
        # The call machine's golden corpus, which `test_call_machine.py` checks against its cases,
        # and every harness's hook config/scripts exercised by `test_pre_push.py` / `test_skill_hooks.py` (#8851).
        paths=(
            "scripts/*.py",
            "scripts/*.sh",
            "scripts/lib/*",
            # `test_link_order.py` reads the committed function list itself (#8691).
            "scripts/link-order/*",
            ".agents/hooks.json",
            ".agents/hooks/*",
            ".claude/settings.json",
            ".claude/hooks/*",
            ".codex/hooks.json",
            ".codex/hooks/*",
            ".github/workflows/*",
            "tests/data/antigravity-hooks/*",
            "tests/data/call-machine-corpus-7977.json",
        ),
        cost=0,
    ),
    Gate(
        "changelog",
        "fast",
        ("python3 scripts/changelog.py check",),
        (r"^python3 scripts/changelog\.py check$",),
        paths=("changelog.d/*", "scripts/changelog.py"),
        cost=0,
    ),
    Gate(
        "doc-lines",
        "fast",
        ("python3 scripts/doc_lines.py check",),
        (r"^python3 scripts/doc_lines\.py check$",),
        paths=("docs/compliance/*",),
        cost=0,
    ),
    Gate(
        "windows-paths",
        "fast",
        ("python3 scripts/windows_paths.py check",),
        (r"^python3 scripts/windows_paths\.py check$",),
        cost=0,
    ),
    Gate(
        "skill-lint",
        "fast",
        ("python3 scripts/skill_lint.py",),
        (r"^python3 scripts/skill_lint\.py$",),
        paths=(".claude/skills/*", ".agents/skills", "scripts/skill_lint.py"),
        cost=0,
    ),
    Gate(
        "fmt",
        "fast",
        ("cargo fmt --all -- --check",),
        (r"^cargo fmt --all -- --check$",),
        paths=RUST_PATHS,
        cost=1,
    ),
    Gate(
        "fmt-per-issue",
        "fast",
        ("./scripts/fmt-per-issue.sh",),
        (r"^\./scripts/fmt-per-issue\.sh$",),
        paths=("tests/*", "Cargo.toml", "scripts/fmt-per-issue.sh"),
        cost=1,
    ),
    Gate(
        "nested-locks",
        "fast",
        (
            "cargo metadata --locked --format-version 1 --manifest-path fuzz/Cargo.toml > /dev/null",
            "cargo metadata --locked --format-version 1 --manifest-path bench-compare/Cargo.toml > /dev/null",
            "cargo metadata --locked --format-version 1 --manifest-path jq-reader-oracle/Cargo.toml > /dev/null",
        ),
        (r"^cargo metadata --locked --format-version 1 --manifest-path (fuzz|bench-compare|jq-reader-oracle)/Cargo\.toml > /dev/null$",),
        paths=NESTED_LOCK_PATHS,
        cost=1,
    ),
    Gate(
        "bench-runner-bin",
        "fast",
        ("cargo test --features cli,bench-runner --lib cli::",),
        (r"^cargo test --features cli,bench-runner --lib cli::$",),
        paths=BENCH_RUNNER_BIN_PATHS,
        cost=2,
    ),
    Gate(
        "ledger-unlisted",
        "fast",
        (
            f"cargo build --release --features {RELEASE_FEATURES}",
            "{target}/release/succinctly dev compare jq --quick --allow-system-jq "
            "--dimension smoke --dimension features --dimension cli "
            "--dimension input --dimension differential "
            "--out .ai/scratch/pre-push-ledger-unlisted",
        ),
        (
            rf"^cargo build --release --features {re.escape(RELEASE_FEATURES)}$",
            r"^\./target/release/succinctly dev compare jq --quick",
        ),
        paths=LEDGER_UNLISTED_PATHS,
        cost=3,
    ),
    Gate(
        "ledger-only",
        "fast",
        (
            f"cargo build --release --features {RELEASE_FEATURES}",
            "{target}/release/succinctly dev compare jq --ledger-only --out .ai/scratch/pre-push-ledger",
        ),
        (
            rf"^cargo build --release --features {re.escape(RELEASE_FEATURES)}$",
            r"^\./target/release/succinctly dev compare jq --quick",
        ),
        paths=LEDGER_PATHS,
        cost=4,
    ),
    Gate(
        "clippy",
        "full",
        ("cargo clippy --all-targets --all-features -- -D warnings",),
        (r"^cargo clippy --all-targets --all-features -- -D warnings$",),
        paths=RUST_PATHS,
        cost=5,
    ),
    Gate(
        "clippy-simd-backends",
        "full",
        (
            'source scripts/lib/clippy-variants.sh && cargo clippy --all-targets --features "$CLIPPY_CORE_FEATURES" -- -D warnings',
        ),
        (r'^cargo clippy --all-targets --features "\$CLIPPY_CORE_FEATURES" -- -D warnings$',),
        paths=RUST_PATHS,
        cost=5,
    ),
    Gate(
        "clippy-arm-broadword",
        "full",
        (
            'source scripts/lib/clippy-variants.sh && cargo clippy --all-targets --features "$CLIPPY_ARM_BROADWORD_FEATURES" -- -D warnings',
        ),
        (r'^cargo clippy --all-targets --features "\$CLIPPY_ARM_BROADWORD_FEATURES" -- -D warnings$',),
        paths=RUST_PATHS,
        cost=5,
        arch=("aarch64", "arm64"),
    ),
    Gate(
        "rustdoc-arm-broadword",
        "full",
        (
            'source scripts/lib/clippy-variants.sh && cargo doc --no-deps --features "$CLIPPY_ARM_BROADWORD_FEATURES"',
        ),
        (r'^cargo doc --no-deps --features "\$CLIPPY_ARM_BROADWORD_FEATURES"$',),
        paths=RUST_PATHS,
        cost=5,
        env={"RUSTDOCFLAGS": "-D warnings"},
        arch=("aarch64", "arm64"),
    ),
    Gate(
        "rustdoc",
        "full",
        ("cargo doc --no-deps --all-features",),
        (r"^cargo doc --no-deps --all-features$",),
        paths=RUST_PATHS,
        cost=5,
        env={"RUSTDOCFLAGS": "-D warnings"},
    ),
    Gate(
        "rustdoc-simd-backends",
        "full",
        (
            'source scripts/lib/clippy-variants.sh && cargo doc --no-deps --features "$CLIPPY_CORE_FEATURES"',
        ),
        (r'^cargo doc --no-deps --features "\$CLIPPY_CORE_FEATURES"$',),
        paths=RUST_PATHS,
        cost=5,
        env={"RUSTDOCFLAGS": "-D warnings"},
    ),
    # #8324: the `Test (macOS ARM64) (simd)` leg also lints and documents with the macOS cfgs on. Its
    # clippy and library rustdoc commands are the two `*-simd-backends` gates above, so on a Mac they
    # cover those cfgs themselves; this one is the binary's rustdoc, which `cargo doc --no-deps`
    # skips because the bin is named like the lib (cargo#6313). It is where `src/main.rs`'s
    # `mod large_alloc` (macOS only) has its intra-doc links checked, and it runs on every machine.
    Gate(
        "rustdoc-bin",
        "full",
        (
            'source scripts/lib/clippy-variants.sh && cargo doc --no-deps --features "$CLIPPY_CORE_FEATURES" --bin succinctly',
        ),
        (r'^cargo doc --no-deps --features "\$CLIPPY_CORE_FEATURES" --bin succinctly$',),
        paths=RUST_PATHS,
        cost=5,
        env={"RUSTDOCFLAGS": "-D warnings"},
    ),
    Gate(
        "crate-size",
        "full",
        ("python3 scripts/crate_size.py check --verify --features cli",),
        (r"^python3 scripts/crate_size\.py check --verify --features cli$",),
        paths=("src/*", "Cargo.toml", "Cargo.lock", "README.md", "LICENSE", "scripts/crate_size.py"),
        cost=5,
    ),
    Gate(
        "windows-check",
        "full",
        (
            f"if rustup target list --installed 2>/dev/null | grep -qx {WINDOWS_TARGET}; then {WINDOWS_CHECK}; "
            f'else echo "    not run: the {WINDOWS_TARGET} rustup target is not installed '
            f"(rustup target add {WINDOWS_TARGET}); CI's Clippy job runs it\"; fi",
        ),
        (rf"^{re.escape(WINDOWS_CHECK)}$",),
        paths=RUST_PATHS,
        cost=5,
        env={"RUSTFLAGS": f"{WINDOWS_RUSTFLAGS} -D warnings"},
    ),
    Gate(
        "no-default-features",
        "full",
        ("cargo test --no-default-features",),
        (r"^cargo test --no-default-features --verbose$",),
        paths=RUST_PATHS,
        cost=6,
    ),
)

# Workflow commands the push gate deliberately does not run, each with why.
NOT_MIRRORED = (
    (r"^cargo test\b", "the test matrices (per architecture and feature set) are scripts/test.sh's job"),
    (r"^cargo build\b", "builds a binary for a later step; a gate that needs one builds it itself"),
    (r"^cargo bench\b", "scheduled benchmarks"),
    (r"^cargo check --manifest-path fuzz/", "compiles the separate fuzz crate; CI-only"),
    (r"^cargo check --locked (--lib|--features cli,simd,regex,serde)$", "ci.yml's MSRV job, run with the `rust-version` toolchain, which a dev machine need not have; `rustup toolchain install <rust-version> --profile minimal`, then the same commands as `cargo +<rust-version> check ...`, reproduce it"),
    (r"^\./scripts/sync-[\w-]+\.sh", "golden and corpus drift checks need the pinned yq/jq/corpus tooling CI installs"),
    (r"^\./scripts/ci-apt-install\.sh", "installs apt packages on the CI runner with retries (#8651); scripts/test_ci_apt_install.py, run by the script-tests gate, is the local check"),
    (r"^\./scripts/gh-release-download\.sh", "fetches a pinned tool onto the CI runner (#6652); scripts/test_ci_release_downloads.py, run by the script-tests gate, is the local check"),
    (r"^python3 scripts/perf-guard\.py", "needs valgrind and a release binary on Linux"),
    (r"^python3 scripts/binary_size\.py check", "needs the fat-LTO release binary (minutes), a base binary to compare with, and a budget that is CI's own measurement (#7390); scripts/test_binary_size.py, run by the script-tests gate, is the local check"),
    (r"^python3 scripts/binary_size\.py track", "measures main's binary from a CI artifact and opens an issue with a token (scheduled.yml, #7959); scripts/test_binary_size.py, run by the script-tests gate, is the local check"),
    (r"^python3 scripts/link-order/generate\.py check", "needs valgrind and a release binary on Linux (#7260); scripts/test_link_order.py, run by the script-tests gate, is the local check"),
    (r"^python3 scripts/link-order/watch\.py", "reads main's perf-guard job log with a token and opens an issue (scheduled.yml); scripts/test_link_order.py, run by the script-tests gate, is the local check"),
    (r"^python3 scripts/link-order/generate\.py stale", "reads the link log of the fat-LTO release build on x86_64 Linux (minutes; #7894); scripts/test_link_order.py, run by the script-tests gate, is the local check"),
    (r"^python3 scripts/ci_leg_times\.py", "reads the Actions API with a token and opens an issue (scheduled.yml); scripts/test_ci_leg_times.py is the local check"),
    (r"^python3 scripts/cancel_stale_merge_group_runs\.py$", "not a gate: cancels runs of destroyed merge groups with a token (cancel-stale-merge-groups.yml, #7552); `--dry-run` lists them, and scripts/test_cancel_stale_merge_group_runs.py, run by the script-tests gate, is the local check"),
    (r"^python3 scripts/ci_dedupe\.py", "not a gate: reads Actions API with a token to skip already-passed merge_group jobs on main pushes (ci.yml, #9740); scripts/test_ci_dedupe.py, run by the script-tests gate, is the local check"),
    (r"^python3 scripts/changelog\.py check-pr","needs the PR's title, body and labels"),
    (r"^python3 scripts/coverage-(shards|fit-comment)\.py", "the instrumented coverage run and its PR comment (coverage.yml) need cargo-llvm-cov and patchcov; scripts/test_coverage_shards.py is the local check"),
    (r"^\./target/release/succinctly dev compare jq", "the full report (compare-jq.yml); the local gates are ledger-unlisted and ledger-only"),
)

PREFIXES = re.compile(
    r"^(cargo (fmt|clippy|doc|check|test|build|bench|metadata)\b|python3 scripts/|\./?scripts/|\./target/release/succinctly)"
)


def git(*args, cwd=ROOT):
    out = subprocess.run(["git", *args], cwd=cwd, capture_output=True, text=True, check=False)
    if out.returncode != 0:
        raise RuntimeError(f"git {' '.join(args)}: {out.stderr.strip()}")
    return out.stdout


def changed_paths(base, cwd=ROOT):
    return [p for p in git("diff", "--name-only", f"{base}..HEAD", cwd=cwd).splitlines() if p]


def applies(gate, paths, arch):
    if gate.arch and arch not in gate.arch:
        return False
    return not gate.paths or any(fnmatch.fnmatch(p, g) for p in paths for g in gate.paths)


def target_dir(root):
    return os.environ.get("CARGO_TARGET_DIR") or os.path.join(root, "target")


def plan(paths, tier, arch, skip):
    """`[(gate, reason or None)]`: reason is why a gate of the tier will not run."""
    out = []
    for g in sorted(GATES, key=lambda g: g.cost):
        if tier == "fast" and g.tier != "fast":
            continue
        if g.name in skip:
            out.append((g, "skipped by PRE_PUSH_SKIP"))
        elif not applies(g, paths, arch):
            out.append((g, "no changed path needs it"))
        else:
            out.append((g, None))
    return out


def gate_environment(extra, environ=None):
    """The environment a gate's commands run in: `environ` plus the gate's own variables (#5901).

    An agent harness often starts with a `PATH` that lacks rustup's directory, so `cargo` is not
    found although it is installed, and a gate would fail for a reason that is not the code. When
    `cargo` is not on `PATH`, `$CARGO_HOME/bin` and `~/.cargo/bin` are put on it if one of them holds
    one. A machine with no cargo at all is left as it is, so the gate still fails with
    `cargo: command not found`.
    """
    env = dict(os.environ if environ is None else environ, **extra)
    if shutil.which("cargo", path=env.get("PATH", os.defpath)) is None:
        home = env.get("CARGO_HOME") or os.path.join(env.get("HOME") or os.path.expanduser("~"), ".cargo")
        bin_dir = os.path.join(home, "bin")
        if os.path.isfile(os.path.join(bin_dir, "cargo")):
            env["PATH"] = os.pathsep.join(p for p in (bin_dir, env.get("PATH")) if p)
    return env


def run_gates(root, base, tier):
    arch = platform.machine().lower()
    skip = set(os.environ.get("PRE_PUSH_SKIP", "").split())
    paths = changed_paths(base, root)
    dirty = git("status", "--porcelain", cwd=root).strip()
    print(f"pre-push: {len(paths)} file(s) changed since {base}, tier {tier}" + (" (working tree is dirty: gates see it)" if dirty else ""))
    failed = []
    for gate, reason in plan(paths, tier, arch, skip):
        if reason:
            print(f"  - {gate.name}: not run ({reason})")
            continue
        if failed and gate.cost > min(f.cost for f in failed):
            print(f"  - {gate.name}: not run (a cheaper gate failed: {', '.join(f.name for f in failed)})")
            continue
        print(f"  * {gate.name}", flush=True)
        env = gate_environment(gate.env)
        for step in gate.steps:
            cmd = step.format(base=base, target=target_dir(root))
            print(f"    $ {cmd}", flush=True)
            if subprocess.run(["bash", "-c", cmd], cwd=root, env=env).returncode != 0:
                failed.append(gate)
                print(f"  ! {gate.name} FAILED", flush=True)
                break
    if failed:
        print(f"pre-push: FAILED: {', '.join(g.name for g in failed)}")
        print('pre-push: to skip a gate on purpose, set PRE_PUSH_SKIP="<gate> ..." (see scripts/pre_push.py)')
        return 1
    print("pre-push: ok")
    return 0


# --- the hook ---------------------------------------------------------------

_ENV_ASSIGN = re.compile(r"^[A-Za-z_][A-Za-z0-9_]*=")
_WRAPPERS = ("env", "command", "time", "exec", "nice", "nohup")
_SHELLS = ("bash", "sh", "zsh", "dash")
_GLOBAL_WITH_ARG = {"-C", "-c", "--git-dir", "--work-tree", "--namespace", "--exec-path"}
_NO_PUBLISH = ("--delete", "-d", "--dry-run", "-n")
_HEREDOC = re.compile(r"<<-?\s*(?:'([^']*)'|\"([^\"]*)\"|(\\?[A-Za-z_][A-Za-z0-9_]*))")

_VARIABLE = re.compile(r"\$(?:([A-Za-z_][A-Za-z0-9_]*)|\{([A-Za-z_][A-Za-z0-9_]*)\})")
_ASSIGNING = ("export", "declare", "typeset")


class Unresolved(str):
    """A directory the hook could not work out: it names a shell variable it was not told.

    The text is the word as written. `hook()` refuses the push rather than guess (#5850): a guess
    runs the gates in the wrong repository and lets the push through ungated.
    """


def _expand(word, env):
    """`word` with `$NAME` and `${NAME}` replaced from `env` (and `$HOME`); `None` if one is left.

    A command substitution (`$(...)`), a name `env` does not hold and a variable the shell
    would set itself all leave a `$` behind, and the caller treats that as unresolved.
    """

    def value(match):
        name = match.group(1) or match.group(2)
        found = env.get(name, os.environ.get("HOME") if name == "HOME" else None)
        return match.group(0) if found is None else found

    expanded = _VARIABLE.sub(value, word)
    return None if "$" in expanded or "`" in expanded else expanded


def _split(command, detail=False):
    """The simple commands of a shell line, each a list of words; `None` if a quote is left open.

    With `detail`, each command is `(words, before, after, depth)` instead: the control operator
    that precedes it (`None` at the start; `;` for a newline too) and the one that follows it, and
    how many parentheses it sits inside (#5850).

    Quotes, backslashes and heredoc bodies are honoured, so `git push` inside a commit message or
    a here-document is text, not a command; `;`, `&`, `|`, parentheses and newlines outside quotes
    end a command. Substitutions inside double quotes are not looked into.
    """
    commands, words, buf = [], [], []
    meta = []  # (operator before, parenthesis depth) of each command
    pending, depth = None, 0
    in_word = False
    quote = None
    heredocs = []
    i, n = 0, len(command)

    def end_word():
        nonlocal in_word
        if in_word:
            words.append("".join(buf))
            buf.clear()
            in_word = False

    def end_command():
        end_word()
        if words:
            commands.append(list(words))
            meta.append((pending, depth))
            words.clear()

    while i < n:
        c = command[i]
        if quote == "'":
            if c == "'":
                quote = None
            else:
                buf.append(c)
        elif quote == '"':
            if c == "\\" and i + 1 < n:
                i += 1
                buf.append(command[i])
            elif c == '"':
                quote = None
            else:
                buf.append(c)
        elif c == "\\" and i + 1 < n:
            i += 1
            if command[i] != "\n":
                buf.append(command[i])
                in_word = True
        elif c in "'\"":
            quote, in_word = c, True
        elif c == "\n":
            end_command()
            pending = ";"
            for terminator in heredocs:
                i += 1
                while i < n:
                    eol = command.find("\n", i)
                    eol = n if eol < 0 else eol
                    line, i = command[i:eol], eol + 1
                    if line.strip() == terminator:
                        break
                i -= 1
            heredocs.clear()
        elif command.startswith("<<<", i):
            i += 2
        elif command.startswith("<<", i) and _HEREDOC.match(command, i):
            m = _HEREDOC.match(command, i)
            heredocs.append((m.group(1) or m.group(2) or m.group(3)).lstrip("\\"))
            i = m.end() - 1
        elif c in ";&|()":
            end_command()
            if c in "&|" and command.startswith(c, i + 1):
                pending, i = c * 2, i + 1
            elif c == "(":
                pending, depth = "(", depth + 1
            elif c == ")":
                pending, depth = ";", max(depth - 1, 0)
            else:
                pending = c
        elif c in " \t":
            end_word()
        else:
            buf.append(c)
            in_word = True
        i += 1
    if quote:
        return None
    end_command()
    if not detail:
        return commands
    return [
        (words, before, meta[at + 1][0] if at + 1 < len(meta) else None, depth)
        for at, (words, (before, depth)) in enumerate(zip(commands, meta))
    ]


def pushes(command, cwd, env=None):
    """`[(directory, skip)]` for each `git push` in `command` that publishes refs.

    `skip` is the `PRE_PUSH_SKIP` value the push was prefixed with (`PRE_PUSH_SKIP=ledger-only git
    push`), the only way an agent can pass one to the hook. A push that only deletes, or only
    simulates, publishes nothing and is not returned. `bash -c '...'` is looked into; other
    substitutions are not.

    `directory` follows `cd` and `git -C`, with `$NAME` read the way the shell would from the
    assignments earlier in the same command (#5850): `WT=/x; git -C "$WT" push`, `export WT=/x`,
    `declare -x`, and `$PWD`. A prefix assignment (`WT=/x git -C "$WT" push`, `env WT=/x ...`) is
    not seen by that command's own words, as in the shell, and does not outlast it. An assignment
    that may not have run (after `||`, after a command that may fail and `&&`, in parentheses, in a
    pipeline) leaves the variable unknown, and a `bash -c` sees only what was exported. A directory
    that still names a variable is returned as [`Unresolved`]: the hook sees only the command text,
    never the shell's variables.
    """
    if env is None:
        env = {"PWD": cwd}
    exported = set(env)
    commands = _split(command, detail=True)
    if commands is None:  # an open quote: read it the cautious way, as if the quotes were not there
        commands = [
            (c.split(), None, None, 0) for c in re.split(r"&&|\|\||[;|&\n()]", command) if c.strip()
        ]
    found = []

    def resolve(base, word):
        """`word` joined onto `base`: [`Unresolved`] if either names a variable, unless `word` is absolute."""
        expanded = _expand(os.path.expanduser(word), env)
        if expanded is not None and os.path.isabs(expanded):
            return os.path.normpath(expanded)
        if expanded is None or isinstance(base, Unresolved):
            return Unresolved(word if expanded is None else base)
        return os.path.normpath(os.path.join(base, expanded))

    previous_assigned = False
    for tokens, before, after, depth in commands:
        skip = ""
        assigns, persist, exports = [], False, False
        while tokens and (
            _ENV_ASSIGN.match(tokens[0]) or tokens[0] in _WRAPPERS or tokens[0] in _ASSIGNING
        ):
            word = tokens[0]
            tokens = tokens[1:]
            if _ENV_ASSIGN.match(word):
                assigns.append(tuple(word.split("=", 1)))
            elif word in _ASSIGNING:
                persist, exports = True, exports or word == "export"
                while tokens and tokens[0].startswith("-"):  # declare -x, export -n, ...
                    exports = exports or "x" in tokens[0]
                    tokens = tokens[1:]
        if not tokens:
            # Only assignments: they outlast the command, if it certainly ran.
            sure = depth == 0 and after not in ("|", "&") and (
                before in (None, ";") or (before == "&&" and previous_assigned)
            )
            for name, raw in assigns:
                value = _expand(os.path.expanduser(raw), env) if sure else None
                if value is None:
                    env.pop(name, None)
                    exported.discard(name)
                else:
                    env[name] = value
                    if exports:
                        exported.add(name)
            previous_assigned = bool(assigns)
            continue
        previous_assigned = False
        # A prefix assignment is not seen by this command's own words, and ends with it.
        for name, raw in assigns:
            if name == "PRE_PUSH_SKIP":
                skip = raw
        if os.path.basename(tokens[0]) in _SHELLS and "-c" in tokens[1:]:
            at = tokens.index("-c")
            if at + 1 < len(tokens):
                inner = {name: env[name] for name in exported if name in env}
                inner["PWD"] = cwd
                for name, raw in assigns:  # the child shell does see its own prefix
                    value = _expand(os.path.expanduser(raw), env)
                    if value is not None:
                        inner[name] = value
                found.extend(pushes(tokens[at + 1], cwd, inner))
            continue
        if tokens[:1] == ["cd"] and len(tokens) > 1:
            cwd = resolve(cwd, tokens[1])
            if isinstance(cwd, Unresolved):
                env.pop("PWD", None)
            else:
                env["PWD"] = cwd
            continue
        if tokens[:1] != ["git"]:
            continue
        directory, i = cwd, 1
        while i < len(tokens) and tokens[i].startswith("-"):
            if tokens[i] == "-C" and i + 1 < len(tokens):
                directory = resolve(directory, tokens[i + 1])
            i += 2 if tokens[i] in _GLOBAL_WITH_ARG else 1
        if i >= len(tokens) or tokens[i] != "push":
            continue
        rest = tokens[i + 1 :]
        if any(t in _NO_PUBLISH for t in rest):
            continue
        refspecs = [t for t in rest if not t.startswith("-")][1:]  # the first is the remote
        if refspecs and all(t.startswith(":") for t in refspecs):
            continue
        found.append((directory, skip))
    return found


def hook(stdin):
    try:
        call = json.load(stdin)
    except ValueError:
        return 0
    if call.get("tool_name") != "Bash":
        return 0
    command = (call.get("tool_input") or {}).get("command") or ""
    cwd = call.get("cwd") or os.getcwd()
    for directory, skip in dict.fromkeys(pushes(command, cwd)):
        if isinstance(directory, Unresolved):
            sys.stderr.write(
                f"git push blocked: the hook cannot tell which repository this push is in, because its "
                f"directory ({directory!s}) names a shell variable it was not given. The gates cannot run "
                "on a guess. Write the path out, or assign the variable earlier in the same command "
                '(`WT=/path/to/worktree; git -C "$WT" push`); a variable set in an earlier call is gone.\n'
            )
            return 2
        try:
            root = git("rev-parse", "--show-toplevel", cwd=directory).strip()
        except (RuntimeError, OSError) as e:
            sys.stderr.write(
                f"git push blocked: the hook cannot find the repository this push is in ({directory}): {e}. "
                "The gates cannot run, so the push is not let through unchecked.\n"
            )
            return 2
        script = os.path.join(root, "scripts", "pre_push.py")
        if not os.path.exists(script):
            continue
        env = dict(os.environ)
        if skip:
            env["PRE_PUSH_SKIP"] = f"{env.get('PRE_PUSH_SKIP', '')} {skip}".strip()
        result = subprocess.run(
            [sys.executable, script, "run"], cwd=root, env=env, capture_output=True, text=True, check=False
        )
        if result.returncode != 0:
            sys.stderr.write(
                f"git push blocked: scripts/pre-push.sh fails in {root}. Fix it and push again; a gate that "
                'fails for a reason that is not the code can be skipped, in the open, with PRE_PUSH_SKIP="<gate>" '
                "as a prefix of the push.\n\n" + (result.stdout + result.stderr)[-6000:]
            )
            return 2
    return 0


# --- the command line -------------------------------------------------------


def main(argv):
    cmd = argv[0] if argv and not argv[0].startswith("-") else "run"
    rest = argv[1:] if argv and not argv[0].startswith("-") else argv
    if cmd == "hook":
        return hook(sys.stdin)
    if cmd == "list":
        for g in sorted(GATES, key=lambda g: g.cost):
            where = ", ".join(g.paths) if g.paths else "always"
            print(f"{g.name:22} {g.tier:5} {where}")
        return 0
    if cmd != "run":
        print(__doc__, file=sys.stderr)
        return 2
    tier, base, i = "fast", None, 0
    while i < len(rest):
        if rest[i] == "--full":
            tier = "full"
        elif rest[i] == "--base" and i + 1 < len(rest):
            i += 1
            base = rest[i]
        else:
            print(f"pre-push: unknown argument {rest[i]!r}", file=sys.stderr)
            return 2
        i += 1
    try:
        if base is None:
            base = git("merge-base", "HEAD", DEFAULT_BASE).strip()
        return run_gates(ROOT, base, tier)
    except RuntimeError as e:
        print(f"pre-push: {e}\npre-push: `git fetch origin main` or pass --base", file=sys.stderr)
        return 2


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
