# Developer Guide

[Home](../../) > [Docs](../) > [Guides](./) > Developer Guide

This guide provides detailed information for developers working on succinctly.

## Architecture Overview

Succinctly is organized into a modular hierarchy:

```
src/
├── lib.rs              # Public API, RankSelect trait, Config
├── bits/               # Bitvector implementations
│   ├── mod.rs          # Re-exports
│   ├── bitvec.rs       # BitVec with rank/select
│   ├── rank.rs         # RankDirectory (Poppy 3-level)
│   ├── select.rs       # SelectIndex (sampled)
│   └── popcount.rs     # Population count strategies
├── trees/              # Tree encodings
│   ├── mod.rs          # Re-exports
│   └── bp.rs           # BalancedParens with RangeMin
├── util/               # Internal utilities (not public API)
│   ├── mod.rs
│   ├── broadword.rs    # Bit manipulation primitives
│   ├── table.rs        # Precomputed lookup tables
│   └── simd/           # SIMD utilities
├── binary.rs           # Binary I/O utilities
├── json/               # JSON semi-indexing
│   ├── mod.rs          # Public API
│   ├── locate.rs       # Path location (jq-locate)
│   ├── pfsm_optimized.rs  # Table-driven parser (default)
│   ├── pfsm_tables.rs     # State machine tables
│   ├── standard.rs        # Standard cursor implementation
│   ├── simple.rs          # Simple 3-state cursor
│   └── simd/              # SIMD implementations
│       ├── mod.rs         # Runtime dispatch
│       ├── avx2.rs        # AVX2 (32 bytes/iter)
│       ├── x86.rs         # SSE2 baseline
│       └── neon.rs        # ARM NEON
├── jq/                 # jq query language
│   ├── mod.rs          # Public API
│   ├── expr.rs         # AST definitions
│   ├── parser.rs       # Recursive descent parser
│   └── eval.rs         # Expression evaluator
└── bin/                # CLI tool
    └── succinctly/
        ├── main.rs
        ├── generators.rs
        ├── jq_runner.rs
        └── jq_locate.rs
```

### Public API

```rust
// Recommended imports (explicit module paths)
use succinctly::bits::BitVec;
use succinctly::trees::BalancedParens;
use succinctly::json::JsonIndex;
use succinctly::jq::{parse, eval};

// Convenience re-exports (also at crate root)
use succinctly::{BitVec, BalancedParens, RankSelect};

// Backward compatibility (deprecated)
use succinctly::bp::BalancedParens;  // Use succinctly::trees instead
```

## Core Concepts

### Succinct Data Structures

Succinct data structures use space close to the information-theoretic minimum while supporting fast queries. The key operations are:

- **rank1(i)**: Count 1-bits in positions [0, i) - O(1)
- **select1(k)**: Find position of k-th 1-bit - an O(1) jump to a sample, then a short scan

### Poppy Rank Directory

The rank directory uses a 3-level structure (L0/L1/L2) for O(1) rank queries:

```
L0: Cumulative count every 2^32 bits (64-bit counters)
L1: Cumulative count every 512 bits within L0 block (32-bit)
L2: Cumulative count every 64 bits within L1 block (9-bit, 7 packed per block)
```

L1 and the seven L2 offsets of a 512-bit block share one cache-aligned `u128`.

Space overhead: 25% of bitvector size (128 bits per 512), a deliberate trade of space for speed. See
[bitvec.md](../architecture/bitvec.md#space-analysis).

### Select Index

Select uses a sampled index:

```
Sample: Store (word index, ones before it) for every 256th 1-bit
Query: Jump to sample k / 256 in O(1), then scan words forward to the target
```

Space overhead: 128 bits per 256 set bits, so it depends on density: 25% at 50% ones, 2.5% at 5%.

### Balanced Parentheses

Trees are encoded as balanced parentheses (1=open, 0=close). The RangeMin structure stores hierarchical min-excess values for O(1) operations:

- `find_close(i)`: Find matching close parenthesis
- `find_open(i)`: Find matching open parenthesis
- `enclose(i)`: Find enclosing parenthesis pair
- `first_child(i)`, `next_sibling(i)`, `parent(i)`: Tree navigation

Space overhead: about 58% of the bitmap (the L0 min-excess arrays are 37.5% of it, the rank
directory 18.75%), plus 6.25% with `WithCsPoppy` select. See
[balanced-parens.md](../architecture/balanced-parens.md#space-overhead).

### JSON Semi-Indexing

JSON documents are converted to two bitvectors for efficient navigation without full parsing. See [parsing/json.md](../parsing/json.md) for detailed implementation documentation covering:

- Semi-index structure (Interest Bits + Balanced Parentheses)
- PFSM table-driven parser (~880 MiB/s on x86_64 AMD Zen 4)
- SIMD character classification
- Navigation cursor API

## Development Workflow

### Building

```bash
# Debug build
cargo build

# Release build
cargo build --release

# With specific features
cargo build --features simd
cargo build --features cli
```

### Testing

```bash
# Run all tests
cargo test

# Run specific module tests
cargo test bitvec
cargo test bp
cargo test json

# Run with large bitvectors (requires ~125MB RAM)
cargo test --features large-tests

# Run property tests
cargo test --test property_tests
cargo test --test properties
```

Two `jq_cli_tests` take 100-150 s each in a debug build, because the cost is the native
stack being filled to the point where ADR-0025's guard refuses (not logic that can be
trimmed), and 18 more take 10-70 s each (#5494: the `recurse` cap tests walk million-node
documents since #5378, and the fused-slice equivalence tests build large arrays). CI runs
all of them in their own `deep-recursion` leg rather than in `cli-gated`;
`scripts/deep-recursion-tests.sh` holds the list for both sides (#3698), so to move another
slow `jq_cli_tests` test there, add its name to that script's `HEAVY_TESTS` (it handles that one
test target only). `scripts/deep-recursion-tests.sh run` runs just those tests locally, and
`scripts/test_deep_recursion_tests.py` is the script's own self-test, which the leg runs
first. That leg also runs all of `yq_cli_tests` (#5705, ~30% of `cli-gated`'s test time), but
as a separate `cargo test --features cli --test yq_cli_tests` after the script, so `run` alone
does not reproduce the leg. A plain `cargo test --features cli` still runs everything.

CI builds the x86_64 and macOS `cli-gated` legs at `opt-level=1` (`CARGO_PROFILE_DEV_OPT_LEVEL=1`,
set in `.github/workflows/ci.yml`; debug assertions and overflow checks stay on), because
`jq_cli_tests` spends 1,125 s unoptimised and 455 s that way (#7373, M5 Max). Those two legs are
also built with `CARGO_PROFILE_DEV_DEBUG=line-tables-only` and `CARGO_INCREMENTAL=0`, which cut the
optimised compile by about a quarter on a macOS runner (#7375); a backtrace there still has its file
and line. A local `cargo test`, the Linux ARM64 `cli-gated` leg and every `deep-recursion` leg are
unoptimised. So a test that passes
locally and fails only in an optimised `cli-gated` leg may depend on the build: one that pins where
the native-stack floor falls does, since the floor follows the build's frame sizes. Reproduce it
with that variable set. If the dependence is what the test is for and it is a `jq_cli_tests` test,
add it to `HEAVY_TESTS` so it runs unoptimised on every platform. Prefer a test that holds on any
build: `per_issue::i6356::a_chain_past_the_native_stack_floor_refuses_at_exit_5_6356` was listed for
this and no longer is, because it doubles its chain until the build refuses it (#7377).
The list handles that one test target only: a test in another `cli-gated` binary has to hold on
both builds, by deriving its depth from the build or by asserting only what both give.

`succinctly jq` reads a big file, a list of files or a pipe a window at a time once it holds four
windows, and a window is 256 KiB (1 MiB before #7412), so a CLI test of those routes needs a
fixture of 1 MiB or more (4 MiB before) and was the heaviest kind of test in `jq_cli_tests`. A
**debug build** of the binary reads a smaller window from `SUCCINCTLY_DEBUG_JQ_WINDOW_BYTES` (8192
to 262144; `window::window_bytes`, #7376), and every limit that is a multiple of the window
follows it. The variable is a test knob, not a feature: it is compiled out of a release build
(`cfg(debug_assertions)`), where the window is a constant, and `tests/jq_cli/i7376.rs` pins that
its name is not in a release binary. A value a debug build cannot use is refused at exit 2 instead
of ignored. A new windowed-route test should use `tests/common/small_window.rs`
(`crate::small_window` in `jq_cli_tests`): build the fixture from `scaled(...)` counts, run the
binary through `apply` or `small_window::spawn_jq`, and derive the expected lines and ids from the
scaled count. The test then runs a 64 KiB window over a fixture a sixteenth of the size it was
written for in a debug build (CI's `opt-level=1` legs included, which keep debug assertions), and
the shipped 256 KiB window over a fixture a quarter of that size in `cargo test --release`. These
tests compare the windowed route with the one that reads the input whole, so one that stops
reaching the route still passes: assert the fixture is at least `small_window::MIN_BYTES`, and
when converting an existing test compare the lines of `src/bin/succinctly/jq_runner/window.rs` and
`jq_runner.rs` it executes before and after. Eighteen legacy multi-MiB windowed-route files are
converted (`i6920`, `i7024`, `i7024_many_files`, `i7024_pipe`, `i7024_raw`, `i7024_raw_files`,
`i7024_raw_many_files`, `i7082`, `i7164`, `i7197`, `i7218`, `i7221`, `i7262`, `i7266`, `i7277`,
`i7279`, `i7322`, `i7341`). The rest are not, on purpose: `i7023`, `i7024_files`,
`i7024_inputs_files`, `i7217`, `i7223`, `i7260_streams`, `i7294`, `i7376`, `i7446`, `i7448`,
`i7449`, `i7480`, `i7522`, `i7554`, `i7750` and `i7753` among them still run the shipped window in
a debug build, so `cargo test` runs each route's shipped constants end to end.

Every loop is refused after 2^24 rounds (`MAX_LOOP_ROUNDS`: `while`/`until`, the shipped tail
loops and the call machine's round and segment caps), so a CLI test of that boundary runs 2^24
rounds, minutes in an unoptimised build, on the machine and again on the shipped evaluators. A
**debug build** reads a smaller cap from `SUCCINCTLY_DEBUG_LOOP_ROUNDS` (131072 to 16777216;
`path_mode::set_loop_rounds`, #8698), which moves all of those caps together, and the shipped
evaluators' child takes the same cap (`run_jq_shipped_at_rounds`). Like the window knob it is
compiled out of a release build and refused at exit 2 when unusable. A test of a loop cap should
derive its bounds from `TEST_LOOP_ROUNDS` (2^17 in a debug build, 2^24 in a release one) and run
the binary through `at_test_loop_rounds`, as `tests/jq_cli/i8060.rs` and the first test of
`i7977_budget.rs` do. A row that must stay below a shipped cap keeps the shipped one: the cap is
the whole process's, so a loop of four million rounds that answers at 2^24 is refused at 2^17. The
range cap (`MAX_RANGE_TOTAL`, also 2^24) does not follow it.

The windowed routes' differential fuzz, `scripts/jq-windowed-file-fuzz.py`, needs an oracle that reads the
input whole however the gates change, so `SUCCINCTLY_DEBUG_JQ_WHOLE_FILE=1` (any non-empty value but `0`) has
a run decline every windowed gate (a regular file, a `/dev/fd/N` descriptor, standard input as a file or a pipe,
a named pipe) and `SUCCINCTLY_DEBUG_JQ_ROUTE_LOG=<file>` has it append the name of each windowed route it takes
(`plain`, `seq`, `raw`, `inputs`), one per line (#7688).
Unlike the window knob both are in a release build, which is what the fuzz runs against, and neither is a
feature: the script fails when its oracle takes a windowed route or when no case took one on the side under
test, and `tests/jq_cli/i7688.rs` pins both over every source the script reads.
A new windowed route needs its gate to ask `window::whole_file_forced()` and its start to call
`window::note_route`, or the fuzz reports that no case took it.

The call machine (#7977, `src/jq/path_mode/vm.rs`) runs a jq-mode program that holds a recursive `def`, and
since #7977's step 6 it is on by default. Since step 11 `succinctly jq` keeps it on whatever
`SUCCINCTLY_CALL_MACHINE` says (`=0` turned it off from step 6 to step 11); `succinctly yq` still reads the variable
for the yq-mode machine (step 10), which `=0` turns off. The library reads no environment for it and is on by
default too since #8315; `jq::set_call_machine(false)` turns it off for the process, so the shipped evaluators run
every program, as they do in yq mode, through `eval_lenient` and the value entry, and for a program the machine
declines or gives back. A test that pins the shipped evaluators' answer to a program the machine takes runs it
with `run_jq_shipped` (`tests/jq_cli_tests.rs`), which evaluates it through the library in a child process with
the machine off. To time the shipped route against the machine, compare against a binary built before step 11
at `=0`, or a base commit's binary. `SUCCINCTLY_DEBUG_CALL_MACHINE_LOG=<file>`
has each routing decision append `taken` or `declined`.
`scripts/call_machine/check.py check <binary>` runs its 142-program corpus against the jq 1.7.1 answers in
`tests/data/call-machine-corpus-7977.json` (`tests/jq_cli/i7977.rs` runs the same file in CI), and
`scripts/call_machine/ladders.py` holds its timing ladders, for the bench boxes only.
The log also records each compilation for the machine as `compiled`: a run compiles a routed program once, as its
route is pinned, and runs that code on every document (#7977 step 5), which `check.py` and `i7977.rs` hold it to.
`scripts/call_machine/per_record.py` compares a routed program's per-record cost over NDJSON with one document
holding the same records, for the bench boxes too.

On macOS the binary's global allocator (`src/main.rs`, `src/large_alloc.rs`) maps a block of 8 MiB or more with
`mmap`, keeps up to 4 freed regions (64 MiB) for reuse and unmaps the rest, instead of leaving freed large blocks
in macOS's own cache (#8061); smaller blocks go to `malloc`/`free`/`realloc` through one out-of-line call.
`SUCCINCTLY_DEBUG_PLAIN_REALLOC=1` (any non-empty value but `0`) makes every block the system allocator's for the
run, so one binary is measured both ways; it is read once, at the first large allocation, and changes no answer
(`tests/jq_cli/i8061.rs`).
It switches the allocator's behaviour, not the binary: an A/B of the allocator against main times a main build,
since how the allocator's methods are compiled moved unrelated hot code by up to 14% on an M4 Pro
(`docs/optimizations/cache-memory.md`).
The library installs no allocator, and Linux and Windows builds compile it out.

### Differential sweeps against jq

A change to the jq evaluator, the path register above all, is judged against `/usr/bin/jq` (1.7.1) over a
generated grid, not only against the golden fixtures. `scripts/` holds 28 such sweeps, each written as the gate
for one fix and kept as the regression net for its class. 27 of them run under
`succinctly dev compare jq --dimension sweeps` (`comparison/jq/manifest.toml`'s `[[sweep]]`, #5552), with the
arguments listed there, against one build and jq alone. To judge a change, run the ones that reach it by hand
as well, with `--base` set to a `main` build where the script takes one: that is what finds a lost match, and
the full grid finds what a folded sample does not. A debug build (`cargo build --features cli`) is enough;
give the base its own checkout so it is not rebuilt. Read each script's header for its rules.

| Script (`scripts/jq-…`)                  | Gates                                                                       | Folded as                    |
|------------------------------------------|-----------------------------------------------------------------------------|------------------------------|
| `alt-passthrough-sweep.py`               | `?//` destructuring binds over a pass-through head (#3781)                  | whole grid                   |
| `alt-retry-oracle-sweep.sh`              | a `?//` bind under a short-circuiting consumer (#2180)                      | whole grid                   |
| `assign-path-oracle-sweep.sh`            | the `=`/`\|=`/`del` path walkers, jq and yq mode (#1429)                    | `--jq-only --gate`           |
| `assign-rhs-oracle-sweep.py`             | assignment's right-hand side and target order (#3448)                       | whole grid                   |
| `bind-origin-oracle-sweep.sh`            | a `$var`'s node identity in path position (#2042, #1573)                    | whole grid                   |
| `fanout-oracle-sweep.sh`                 | binary fan-out interleaving (#1481)                                         | whole grid                   |
| `fold-body-message-sweep.py`             | the fold-body grid's rows, error message included (#4933)                   | not folded (see below)       |
| `fold-body-register-grid-sweep.py`       | a fold source moving the register inside another fold (#4505), 1.2M rows    | `--jq-gate --sample 40`      |
| `fold-fresh-source-sweep.py`             | `yields_only_fresh_values` (#3489, #3745)                                   | whole grid                   |
| `fold-source-alt-chain-sweep.py`         | a `?//` chain over a fresh value in a fold source (#3651)                   | whole grid                   |
| `fold-source-register-sweep.py`          | a fold source that navigates, then computes (#2159)                         | whole grid                   |
| `fold-update-alt-bind-sweep.py`          | a `//` over a bind of an outer `$x` as a fold's UPDATE (#5157), 6.9M rows   | `--jq-gate --sample 200`     |
| `foreach-update-alt-alternate-sweep.py`  | a non-literal alternate of a `//` over a nested `foreach` UPDATE (#5156)    | `--jq-gate`                  |
| `foreach-update-if-arm-sweep.py`         | an `if` in a `foreach` UPDATE with a caught fold in one arm (#5115)         | `--jq-gate`                  |
| `foreach-update-null-marker-sweep.py`    | a `null`/boolean `$x` destructured in a nested `foreach` UPDATE (#5205)     | `--jq-gate`                  |
| `foreach-update-state-register-sweep.py` | a handler that hands the state on around a nested `foreach` (#5208)         | `--jq-gate`, subject as base |
| `libm-oracle-sweep.sh`                   | the libm-backed math builtins (#3045)                                       | whole grid                   |
| `localtime-oracle-sweep.py`              | the local-zone date builtins (#3054)                                        | `--check-fields`             |
| `m2-streaming-sweep.sh`                  | the M2 streaming route against its golden table (#1653, #2103)              | whole grid                   |
| `nested-fold-frozen-var-sweep.py`        | a nested fold over a frozen `$var` in a `try` (#3984)                       | whole grid                   |
| `nested-fold-outer-var-sweep.py`         | a `foreach` that is a fold's whole UPDATE, reading the outer `$var` (#4499) | whole grid                   |
| `nested-fold-source-sweep.py`            | a fold source destructuring a frozen `$x` inside another fold (#5030)       | `--jq-gate`, subject as base |
| `path-context-oracle-sweep.sh`           | the path-context evaluators, jq and yq mode (#2416)                         | `--jq-only`                  |
| `path-register-sweep.py`                 | jq's path register (#3456, #3289, #3428), 63.6M rows                        | `--jq-gate --sample 2000`    |
| `reduce-update-bind-sweep.py`            | a `reduce` UPDATE destructuring an outer `$x` (#4934), and its `?//` grid   | `--jq-gate`, sampled, twice  |
| `seq-door-sweep.py`                      | `--seq` over a stream with a diagnostic, program by program (#6620)         | `--cases 3000 --both`        |
| `seq-oracle-sweep.py`                    | `--seq`'s parse-error diagnostics (#1723)                                   | seeds 1, 2, 7; slurp seed 1  |
| `stream-errors-oracle-sweep.py`          | `--stream-errors` (#5474)                                                   | whole grid                   |

`--jq-gate` (and `assign-path`'s `--gate`) fails a run on a wrong answer against jq alone; without it a script
that judges a change against `--base` gates nothing when it has no base (#5552). None of the folded scripts
documents a residual for it, so a residual that becomes accepted is listed in the script first. The two
dual-mode shell sweeps fold only their jq half: `assign-path`'s yq half agrees with yq v4.53.3 on all 10,248
cases (#5998; the 904 once recorded came from a host with yq v4.52.2) and can be gated by hand with
`--gate`, but the harness has no yq oracle to fold it with. `fold-body-message` stays a manual A/B tool: its verdict is a message
that changed against `--base`, and against jq alone 273 of a 43,407-row slice differ only in wording while
`fold-body-register-grid` already gates the same rows' output and exit code. `jq-grammar-fuzz.py` is not a
sweep: it is the `fuzz` dimension. `jq-path-register-sweep.py`'s own self-tests run in `ci.yml`.

The first line of stderr has to be part of the verdict: a grid that judged stdout and exit code alone passed a
change whose message regression a pinned test then caught (#5197). The register-grid and nested-fold sweeps print a
progress line (rows done, rows/s, ETA) to stderr, so read the first one after a few thousand rows instead of
waiting for the end. A sweep cannot find a shape it does not generate: a new class of divergence gets its generator committed
here, not left in an issue comment.

The input layer (jq's 4,095- and 4,091-byte reads, NUL bytes, BOMs, invalid UTF-8, file seams) has its own oracle:
[`jq-reader-oracle/`](../../jq-reader-oracle/README.md) links jq 1.7.1's and jq 1.8.2's own readers in-process and
runs a differential harness against a `succinctly` binary, classifying each difference as a release split, as covered
by E1 or E2 (#7963), as a recorded divergence, or as a bug (#7970). It is a separate package with its own lockfile,
not part of the crate, and needs a C compiler. A fixed-seed subset of it is the `reader-oracle` sweep, which
`dev compare jq` and the Ledger drift job on pull requests both run; its `RESIDUALS` list holds the known bugs, each
with its issue (`scripts/jq-reader-oracle-sweep.py`, #7986).

### Coverage

CI line coverage uses the feature set `cli,simd,regex,serde` (see `CLAUDE.md`'s Coverage
section). To reproduce its numbers and the PR patch-coverage list locally:

```bash
cargo llvm-cov --features cli,simd,regex,serde --workspace --summary-only --fail-under-lines 0
cargo llvm-cov report --lcov --output-path target/coverage.lcov
patchcov diff --report target/coverage.lcov
```

The two stack-filling `jq_cli_tests` listed in `scripts/deep-recursion-tests.sh` are `#[ignore]`d under
`cfg(coverage)` (an attribute on each; cargo-llvm-cov sets the cfg), so `cargo llvm-cov` and the CI
`Coverage` job report them as ignored. They still run in the `deep-recursion` leg and under a plain
`cargo test`. When measured (#3750) they covered no line the rest of the suite did not: 4,605 lines on
their own, none outside the 145,475 the other tests cover. That is a point-in-time result, so repeat it
before giving another test the same attribute, or if a PR touching the native-stack guard shows
uncovered lines. Run both from one checkout (the lcov files hold absolute paths) and compare the two
line sets. (`cargo llvm-cov` does not run doctests on stable, which CI's `cargo test` does; the 52 of them
added no covered line when this was measured.)

```bash
F=cli,simd,regex,serde
A=test_composed_recursion_across_two_defs_errors_not_aborts_1371
B=test_recursion_refuses_before_the_native_stack_runs_out_3262
cargo llvm-cov --features $F --workspace --lcov --output-path rest.info   # Coverage's tests, less its doctests
cargo llvm-cov --features $F --test jq_cli_tests --lcov --output-path two.info \
  -- --ignored --exact $A $B                                              # only the two

covered() { awk '/^SF:/{f=$0} /^DA:/{split(substr($0,4),a,","); if (a[2]>0) print f":"a[1]}' "$1" | sort -u; }
comm -13 <(covered rest.info) <(covered two.info)   # lines only the two cover; empty = nothing lost
```

#### Patchcov migration verification

The shared coverage workflow (`.github/workflows/coverage.yml`) uses `patchcov-action@v2` with **patchcov 0.4.0**
(#3873 moved coverage to patchcov, #3880 moved it from the omni-dev-named action, #4324 moved it from
`patchcov-action@v1`, an interim 0.1.1 snapshot, to `@v2`). The other omni-dev
commands still use `.omni-dev/`; coverage alone reads `.patchcov/config.yaml`. Install the pinned tool with `cargo install patchcov --version 0.4.0`.
CI runs `patchcov lint-markers --include 'src/**/*.rs'` before reporting, alongside the
existing pooled-profile check. The migrated source has 361 `tolerate-line`, 21 `tolerate`
and 21 `end` markers across 17 Rust files; every Rust edit changes only the introducer.

Since 0.4.0 a nonempty report whose paths match no tracked file fails (exit 7) instead of
diffing nothing. The lcov from a CI run holds `/home/runner/work/succinctly/succinctly/...`
paths, which patchcov resolves against the working directory, so no `strip-prefix` is set;
run outside that checkout root a report needs `--strip-prefix` (or `sed` the prefix to your
checkout). Before moving the pin, run `patchcov lint-markers --include 'src/**/*.rs'` and a
`patchcov diff` of two downloaded `coverage-baseline-*` artifacts (see below) with the new version.

The omni-dev to patchcov migration was verified on 2026-10-06 with the released macOS ARM64
binaries of omni-dev 0.46.0 and patchcov 0.1.1 (the version then pinned), and unchanged x86_64 main artifacts from baseline runs
[37457872796](https://github.com/rust-works/succinctly/actions/runs/37457872796)
(`1c71942d0`) and [37458546292](https://github.com/rust-works/succinctly/actions/runs/37458546292)
(`c4a62bfbb`). Both artifacts contain `coverage-head.lcov`; no baseline conversion is needed.

To repeat, download `coverage-baseline-x86_64` from each run with `gh run download`,
and extract each revision with `git archive` into temporary Git repositories. Commit
base then head in one repository with the original markers/config, and in another with
both revisions' marker introducers and config path migrated. Keep every source line in
place. Run the old `omni-dev coverage diff` and new `patchcov diff` with the corresponding
snapshot refs and identical reports/options:

```bash
# BASE_OLD/HEAD_OLD and BASE_NEW/HEAD_NEW are snapshot refs; OLD/NEW are their roots.
# REPORTS holds base/coverage-head.lcov and head/coverage-head.lcov from the two runs.
for format in markdown json; do
  omni-dev coverage diff -C "$OLD" --base-ref "$BASE_OLD" --head-ref "$HEAD_OLD" \
    --baseline-report "$REPORTS/base/coverage-head.lcov" \
    --report "$REPORTS/head/coverage-head.lcov" \
    --strip-prefix /home/runner/work/succinctly/succinctly --all-files -o "$format"
  patchcov diff -C "$NEW" --base-ref "$BASE_NEW" --head-ref "$HEAD_NEW" \
    --baseline-report "$REPORTS/base/coverage-head.lcov" \
    --report "$REPORTS/head/coverage-head.lcov" \
    --strip-prefix /home/runner/work/succinctly/succinctly --all-files -o "$format"
done
```

Both tools reported **266/269 (98.88%) patch coverage**, project totals **94.84% → 94.86%**,
identical per-file deltas, indirect changes and uncovered lines (`src/jq/eval.rs:67206`,
`src/jq/eval.rs:67207`, `src/jq/eval_generic.rs:1063`). Zeroing all added executable `DA:`
records in a copy of the head lcov changed both to **0/269**, with identical uncovered
lists and deltas. Patchcov adds a Markdown exclusion note and a JSON `excluded_files`
object (plus its explanation field); those disclosures are the only output differences.

Mutation checks deliberately force report hit flips so stable/unreachable lines exercise
the masks. Setting `src/jq/value.rs:365` to one hit in the baseline and zero in head
keeps that file's effective delta at **0.00pp** with its `tolerate-line`; removing that
single marker suffix from both source snapshots changes the delta to **−0.02pp**.
For the config check, zero all head `DA:` counts in `src/bits/popcount.rs`, then run
with and without its ignore entry (an empty `--config-dir` is equivalent): the excluded
file reappeared and changed the total from **94.86% to 94.77%**. Keep these mutations
in temporary fixtures.

A third snapshot kept the original baseline source/config and migrated only head.
Patchcov consumed the old lcov unchanged and produced identical project totals,
per-file deltas and indirect changes: head markers drive tolerance masking. Its patch
coverage was **276/613 (45.02%)**, because replacing a marker suffix on an executable
line makes that line newly added in the Git diff. This affects the migration PR itself;
`tolerate` does not forgive newly added executable lines. The patch gate remains
report-only, and subsequent PRs compare migrated source on both sides. Baseline artifact
names, the `cargo llvm-cov` 55% floor and profile pooling stay the same.

#### `warning: N functions have mismatched data`

`cargo llvm-cov report` prints this on every run (41 on a local macOS build, 56 on x86_64
Linux, more on ARM64 Linux), and llvm-cov prints only the count. It is harmless, and
it is not a profile mix-up between baseline and head (#3672, #3649).

- **Cause.** A non-generic `#[inline(always)]` function is codegen'd as its own instrumented
  copy in each crate that inlines it, so the library and the test binaries carry copies of the
  same symbol whose coverage hashes differ. When the merged profile has a record for that
  name under another binary's hash and none under this binary's own, llvm-cov drops this
  binary's copy of the function and counts it as mismatched. A copy that has a record
  matches, so only copies this binary never executed are dropped. Measured: macOS names one
  function (`json::light::word_special_mask`, in 41 test binaries); x86_64 Linux names two
  (`yaml::scalar::could_be_null_or_bool`, 41 binaries; `yaml::end_positions` `get`, 15).
  Changing those three from `#[inline(always)]` to `#[inline]` takes the x86_64 count to 0.
- **Effect on coverage.** None found. The line counts the report shows for an affected
  function are the sum of every record in the profile (`word_special_mask`'s lines read
  2,692,884 = 2,660,434 + 32,450, its two records), so no executed copy is lost. What is
  dropped is a copy with zero executions in that binary.
- **Not fixed by removing the attribute.** `#[inline(always)]` is deliberate on those hot
  paths and a warning is not worth a perf-guard shift.

To name the functions behind the count on any platform, run a coverage pass and then the
script, with no other arguments:

```bash
cargo llvm-cov --no-report --features cli,simd,regex,serde --workspace
scripts/coverage-mismatched-functions.py
```

It reads each instrumented binary's coverage mapping against the merged profile and against a
profile that names none of its functions; per binary, the functions present only in the second
are the mismatched ones. The comparison cannot be made on the combined export, because llvm-cov
merges identical functions across binaries.

### Benchmarking

For comprehensive benchmarking instructions, see [benchmarking.md](benchmarking.md).

Quick reference:
```bash
# Generate test data
cargo run --release --features cli -- json generate-suite
cargo run --release --features cli -- yaml generate-suite

# Run all benchmarks
cargo bench

# Run specific benchmark
cargo bench --bench rank_select
```

### Profiling

For CPU profiling on macOS:

```bash
# Build with debug symbols
cargo build --release

# Profile with Instruments
xcrun xctrace record --template "Time Profiler" --launch -- ./target/release/succinctly jq '.users[]' large.json
```

For Linux with perf:

```bash
cargo build --release
perf record ./target/release/succinctly jq '.users[]' large.json
perf report
```

## SIMD Development

### Adding a New SIMD Implementation

1. Create a new file in `src/json/simd/` (e.g., `avx512.rs`)
2. Implement the character classification function
3. Add runtime detection in `src/json/simd/mod.rs`
4. Update dispatch logic to use new implementation

### Runtime Feature Detection

```rust
#[cfg(target_arch = "x86_64")]
{
    if is_x86_feature_detected!("avx2") {
        // Use AVX2 path
    } else {
        // Use SSE2 baseline
    }
}
```

### Performance Guidelines

1. **Profile before optimizing** - Measure actual bottlenecks
2. **Consider memory bandwidth** - SIMD helps compute-bound, not memory-bound
3. **Test on target hardware** - Zen 4 splits AVX-512 into 2x256-bit ops
4. **Measure end-to-end** - Micro-benchmarks can be misleading
5. **Keep scalar fallback** - Not all CPUs support all features

## Unsafe Code Guidelines

When writing unsafe code:

1. **Minimize scope** - Keep unsafe blocks as small as possible
2. **Document invariants** - Add `// SAFETY:` comments explaining why it's safe
3. **Prefer safe abstractions** - Wrap unsafe in safe APIs when possible

Example:

```rust
// SAFETY: We verified that `i < self.len` at the start of this function,
// and the buffer was allocated with at least `len` elements.
unsafe {
    *self.ptr.add(i)
}
```

## `no_std` Development

The library is `no_std` compatible:

```rust
#![cfg_attr(not(any(test, feature = "std")), no_std)]

extern crate alloc;
use alloc::vec::Vec;
```

Guidelines:
- Use `alloc` instead of `std` for `Vec`, `String`, etc.
- Gate std-only features with `#[cfg(feature = "std")]`
- Test with `--no-default-features` to verify `no_std` works

## Code Style

### Formatting

Use rustfmt with default settings:

```bash
cargo fmt
scripts/fmt-per-issue.sh --fix   # tests/{jq,yq}_cli/*.rs: `cargo fmt` cannot reach them (#5697)
```

### Linting

Use clippy with all warnings as errors. `--all-features` alone is not
enough: it enables `scalar-yaml` and `portable-popcount`, which compile out
the real YAML SIMD backends and the AVX-512 popcount path respectively, so
neither is ever linted by that invocation alone (see CLAUDE.md's Feature
Flags section for why). Run the invocation(s) matching your architecture,
or just run `scripts/build.sh`/`scripts/test.sh`, which already run all of
them (the feature lists below have one source of truth,
`scripts/lib/clippy-variants.sh` — #3354):

```bash
# Every architecture
cargo clippy --all-targets --all-features -- -D warnings
cargo clippy --all-targets --features std,simd,serde,cli,regex,bench-runner,large-tests,mmap-tests -- -D warnings

# ARM64 only, additionally (lints neon.rs/broadword.rs, which don't compile on x86_64 at all)
cargo clippy --all-targets --features std,simd,broadword-yaml,serde,cli,regex,bench-runner,large-tests,mmap-tests -- -D warnings
```

Rustdoc has the same blind spot, so CI's `Documentation` job runs it twice and the `rustdoc` and
`rustdoc-simd-backends` pre-push gates mirror both (#5740). A broken intra-doc link in the x86_64 YAML
backend is invisible to the `--all-features` run, which compiles that backend out:

```bash
RUSTDOCFLAGS="-D warnings" cargo doc --no-deps --all-features
RUSTDOCFLAGS="-D warnings" cargo doc --no-deps --features std,simd,serde,cli,regex,bench-runner,large-tests,mmap-tests
```

No CI test job builds for Windows, which only the release does, so the last step of CI's `Clippy` job and the
`windows-check` pre-push gate (`--full`) type-check the release's Windows build from any host (#7388). The step is
in `Clippy` because that job is a required check, so a Windows break blocks a merge and ejects from the merge queue. An item
that only unix code uses needs `#[cfg(unix)]` (`#[cfg(any(unix, test))]` when a unit test calls it), or this fails
on the unused-item warning:

```bash
rustup target add x86_64-pc-windows-msvc   # once; no linker or Windows SDK is needed for `cargo check`
RUSTFLAGS="-C target-feature=+popcnt -D warnings" cargo check --locked --target x86_64-pc-windows-msvc --features cli --lib --bins
```

The second run documents the SIMD backend of the machine it runs on: CI's `Documentation` job is x86_64 Linux, so
it covers `x86.rs` and the AVX-512 popcount path, and the `rustdoc-simd-backends` gate on an Apple Silicon machine
covers `neon.rs` instead. To check the x86_64 backend from there, add `--target x86_64-apple-darwin`.
`neon.rs` and `broadword.rs` are documented on ARM64 (#5908): the `clippy-all-variants` leg of CI's ARM64 matrix runs
the second command above and a third with `broadword-yaml`, which the `rustdoc-arm-broadword` gate mirrors on an ARM64 machine:

```bash
RUSTDOCFLAGS="-D warnings" cargo doc --no-deps --features std,simd,broadword-yaml,serde,cli,regex,bench-runner,large-tests,mmap-tests
```

`#[cfg(target_os = "macos")]` and `target_vendor = "apple"` code (the binary's allocator `src/large_alloc.rs`, the Apple
halves of `process_memory.rs` and `src/jq/math.rs`, the local-zone and `strftime_l` code) is compiled out on every Linux
job above, so the `simd` leg of CI's macOS matrix runs clippy and rustdoc as well (#8324), with the core list of
`scripts/lib/clippy-variants.sh`. The binary is documented by its own command, because `cargo doc --no-deps` skips a bin
named like the lib (cargo#6313); it is where the intra-doc links of `mod large_alloc` are checked. The `rustdoc-bin` gate
mirrors it, and on a Mac the `clippy-simd-backends` and `rustdoc-simd-backends` gates cover the rest:

```bash
RUSTDOCFLAGS="-D warnings" cargo doc --no-deps --features std,simd,serde,cli,regex,bench-runner,large-tests,mmap-tests --bin succinctly
```

A module's `//!` docs and an outer `///` on its `mod` line are one doc, and its links resolve from the *outer* scope: put
a note on a `mod` line in a `//` comment, or the module's links to its own items go unresolved.

### Documentation

- All public items must have doc comments
- Include examples for complex APIs
- Use `#[doc(hidden)]` for internal-but-public items

```rust
/// Counts 1-bits in positions [0, i).
///
/// # Examples
///
/// ```
/// use succinctly::{BitVec, RankSelect};
///
/// let bv = BitVec::from_words(vec![0b1111], 4);
/// assert_eq!(bv.rank1(2), 2);
/// ```
fn rank1(&self, i: usize) -> usize;
```

## Release Process

See [release.md](release.md) for detailed release instructions.

Quick summary:
1. Update version in `Cargo.toml`
2. Run `python3 scripts/changelog.py collect --version X.Y.Z` to assemble `CHANGELOG.md` from the `changelog.d/` fragments
3. Create annotated tag: `git tag -a v0.1.0 -m "Release v0.1.0"`
4. Push: `git push origin v0.1.0`
5. CI will build and publish

## Getting Help

- **Questions**: Open a GitHub issue or discussion
- **Bugs**: Open a GitHub issue with reproduction steps
- **Features**: Open a GitHub issue describing the use case
