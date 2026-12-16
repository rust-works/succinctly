# Benchmarking Guide

[Home](../../) > [Docs](../) > [Guides](./) > Benchmarking

This guide provides complete information for running, interpreting, and documenting benchmarks in the succinctly project.

## Table of Contents

- [Overview](#overview)
- [Benchmark Inventory](#benchmark-inventory)
- [Types of Benchmarks](#types-of-benchmarks)
- [When to Run Benchmarks](#when-to-run-benchmarks)
- [How to Run Benchmarks](#how-to-run-benchmarks)
- [Distributed Benchmark Orchestration](#distributed-benchmark-orchestration-issue-98)
- [A/B Benchmarking Method](#ab-benchmarking-method)
- [Data Generation](#data-generation)
- [Platforms and Hardware](#platforms-and-hardware)
- [CI/CD Integration](#cicd-integration)
- [Interpreting Results](#interpreting-results)
- [Updating Documentation](#updating-documentation)
- [Troubleshooting](#troubleshooting)

---

## Overview

Succinctly uses multiple types of benchmarks to measure performance:

1. **Micro-benchmarks**: Fine-grained measurements of specific operations (rank, select, parsing)
2. **End-to-end benchmarks**: Full pipeline measurements (CLI tool vs competitors)
3. **Cross-parser benchmarks**: Comparison with other Rust JSON parsers
4. **Optimization benchmarks**: Before/after measurements for specific optimizations

All benchmarks use **Criterion.rs** for statistical accuracy with warm cache conditions.

### Benchmark Philosophy

- **Measure first, optimize later**: Always profile before optimizing
- **Micro ≠ macro**: Micro-benchmark wins don't always translate to end-to-end improvements
- **Test on target hardware**: Performance varies significantly across architectures
- **Document everything**: Keep detailed records in `docs/benchmarks/` and `docs/parsing/`

---

## Benchmark Inventory

For a complete index of all benchmark reports by file and section, see:

**[docs/benchmarks/inventory.md](../benchmarks/inventory.md)** - Complete inventory of ~110+ benchmark report sections across 6 files

---

## Types of Benchmarks

### 1. Core Data Structure Benchmarks

Located in `benches/`:

| Benchmark             | Purpose                                     | Data Source      |
|-----------------------|---------------------------------------------|------------------|
| `rank_select`         | BitVec rank/select operations               | Generated inline |
| `balanced_parens`     | Tree navigation operations                  | Generated inline |
| `elias_fano`          | Elias-Fano encoding for monotone sequences  | Generated inline |
| `line_index`          | `to_line_column` vs pre-#228 dense `BitVec` | Generated inline |
| `popcount_strategies` | Popcount implementations                    | Generated inline |

### 2. JSON Benchmarks

| Benchmark               | Purpose                                    | Data Source      |
|-------------------------|--------------------------------------------|------------------|
| `json_simd`             | SIMD implementations comparison            | Generated files  |
| `pfsm_vs_simd`          | Table-based vs SIMD parsing                | Generated files  |
| `pfsm_vs_scalar`        | Table-based vs scalar parsing              | Generated files  |
| `json_pipeline`         | Full pipeline (index + navigate + print)   | Generated files  |
| `jq_comparison`         | succinctly jq vs system jq (CLI)           | Generated files  |

### 3. YAML Benchmarks

| Benchmark               | Purpose                                    | Data Source      |
|-------------------------|--------------------------------------------|------------------|
| `yaml_bench`            | YAML parsing throughput                    | Generated inline |
| `yaml_type_stack_micro` | YAML type stack operations                 | Generated inline |
| `yaml_anchor_micro`     | YAML anchor parsing                        | Generated inline |
| `yaml_transcode_micro`  | YAML→JSON transcoding                      | Generated inline |
| `yq_comparison`         | succinctly yq vs system yq (CLI)           | Generated files  |
| `yq_select`             | Partial selection queries (lazy eval)      | Generated files  |
| `bp_select_micro`       | BP select1 performance                     | Generated inline |

### 4. DSV Benchmarks

| Benchmark               | Purpose                                    | Data Source      |
|-------------------------|--------------------------------------------|------------------|
| `dsv_bench`             | DSV/CSV parsing and access                 | Generated files  |

### 5. Cross-Parser Benchmarks

Located in `bench-compare/benches/`:

| Benchmark               | Purpose                                    | Parsers Compared                           |
|-------------------------|--------------------------------------------|--------------------------------------------|
| `json_parsers`          | Compare against other Rust JSON parsers    | serde_json, simd-json, sonic-rs, succinctly|

**Why separate?** Avoids adding competitor dependencies to the main crate.

### 6. ARM-Specific Benchmarks

| Benchmark               | Purpose                                    | Data Source      |
|-------------------------|--------------------------------------------|------------------|
| `neon_movemask`         | NEON movemask implementations              | Generated inline |

### 7. Micro-benchmarks and probes outside the suites

These targets are not part of `bench run`, a report or CI. Each stays because it is the only way to
measure what it was written for (#5953); a target whose subject gains a guard elsewhere (a perf-guard
row, a counted-allocation test) can go.

| Target                                 | Measures                                                                                                  | Why it stays                                                                                                                                                          | Run                                                                       |
|----------------------------------------|-----------------------------------------------------------------------------------------------------------|-----------------------------------------------------------------------------------------------------------------------------------------------------------------------|---------------------------------------------------------------------------|
| `benches/bp_rank_micro.rs`             | `BalancedParens::rank1` at three tree shapes and four sizes                                               | Kept as the standing `rank1` micro after #596 (drop `rank_l2`) was measured and rejected: [lessons.md](../optimizations/lessons.md).                                  | `cargo bench --bench bp_rank_micro`                                       |
| `benches/json_escape_micro.rs`         | `find_json_escape` (SIMD) against a scalar loop, per escape position and string length (#87)              | `find_json_escape` still ships (jq's string escaping in `src/jq/escape.rs`, JSON text output), and no other bench times it alone.                                     | `cargo bench --bench json_escape_micro`                                   |
| `benches/jq_leaf_paths_clone_bench.rs` | Depth scaling of `collect_leaf_paths` on `{"k":{"k":...}}` (#1657)                                        | The guard that the prefix rebuild stays linear in depth: no test or perf-guard row measures it.                                                                       | `cargo bench --bench jq_leaf_paths_clone_bench`                           |
| `examples/alloc_probe_3692.rs`         | Allocator calls of one *streaming* evaluation (`eval_each_with_cursor`), the route the CLI drives (#3692) | `alloc_probe_3022` counts the collecting route, which the owned pipe drivers are not reached through, and no counted-allocation test in `tests/` is for #3692's rows. | `cargo run --release --example alloc_probe_3692 -- <file.json> '<query>'` |

The older probes `alloc_probe_3022`, `alloc_sites_3728` (see [section 11](#11-attribute-an-allocation-count-to-call-sites--and-keep-the-sampler-honest)),
`keyhashes_rss`, `yaml_profile` and `jq_format_shape` ([ADR-0016](../adrs/adr-0016.md)) are
documented where they are used and follow the same rule.

---

## When to Run Benchmarks

### Required: Pre-Release

**Before every release**, run full benchmark suite on all platforms:

```bash
# On x86_64 (Zen 4 or similar)
./scripts/run-full-benchmarks.sh

# On ARM64 (Graviton or Apple Silicon)
./scripts/run-full-benchmarks.sh
```

Update `docs/benchmarks/*.md` with new results if significant changes.

### Recommended: After Optimizations

After implementing a performance optimization:

1. **Run relevant micro-benchmarks** to verify the optimization works
2. **Run end-to-end benchmarks** to verify real-world impact
3. **Document results** in `docs/parsing/yaml.md` or `docs/optimizations/`

Example: After SIMD optimization for YAML:
```bash
# Micro-benchmark
cargo bench --bench yaml_bench

# End-to-end
cargo bench --bench yq_comparison
```

### Optional: During Development

Run targeted benchmarks when:
- Modifying hot paths (parsing, rank/select)
- Investigating performance regressions
- Exploring new optimization ideas

### CI/CD: Automated

GitHub Actions runs `rank_select` benchmarks on every PR/push for smoke testing:
- x86_64 (ubuntu-24.04)
- ARM64-Linux (ubuntu-24.04-arm)
- ARM64-macOS (macos-latest)

**Note**: CI does not run full benchmark suite (too time-consuming).

**Perf Regression Guard** (issue #1523): a separate CI job measures `succinctly
jq`/`yq` instruction counts via `valgrind --tool=cachegrind` (`scripts/perf-guard.py`)
for a fixed query/shape matrix, and fails if any drifts more than 5% from a baseline.
Deterministic instruction counts, not wall-clock time, are what make a tight threshold
viable on a shared, noisy CI runner — this exists because #1385's 2-3x regression
shipped through `rank_select`-only smoke testing unnoticed. Runs on x86_64 and
ARM64-Linux only (valgrind has no Apple Silicon support); currently a non-required
check while it builds a track record.

On `pull_request` runs, the baseline is a binary built fresh from the PR's own
`git merge-base` in the same CI run (`--baseline-binary`), not the committed file —
see #1582 below for why. On `push` runs (every commit the merge queue lands on
`main`), the baseline is likewise a binary built fresh from `github.event.before`
(the commit `main` pointed to immediately before that push, #2117) — the checked-in
`tests/data/perf-guard-baseline.json` is now only a fallback for the rare case
neither can supply a binary (a branch's first push, or a `before` SHA the checkout
doesn't have), and a seed for running the script locally with no comparison binary
of your own.

**The path a binary is started from moves its instruction count.** On the ubuntu-26.04 runner
(glibc 2.43, valgrind 3.26) `arrays_map_iterate` counts 900.79M when the executable's path is 35
characters or fewer or 52 or more, and 956.33M for 36 to 51, for the same bytes: a fresh build and a
reused artifact agree at every length, and 21 of the 22 rows do not move at all (#6153). The guard
started the current binary from `target/release/succinctly` and a baseline reused from `main`'s push
run from `/tmp/perf-guard-baseline-bin/succinctly`, so every such run read a 5.8% "improvement" no
commit had made. `measure_all` now starts both from a symlink `/tmp/tmpXXXXXXXX/bin/succinctly` (31 characters, outside the window, and the same wherever `$TMPDIR` points). Any other
valgrind A/B of two binaries should start both from paths of one length too; a counting run that
differs only in where the binary lives is not a result.

**What the rows cover.** `QUERIES` in `scripts/perf-guard.py` lists every row with the regression
that made it necessary. Until #7798 each row read one file and, apart from the `-R` and `--seq`
rows, evaluated one program over one large document, so a cost paid once per record, per file
boundary, per backslash or per fold step read +0.0% however large it was. #7798 added rows of those
shapes, over fixtures the script writes itself (`write_synthetic_fixtures`, so both binaries of a
`--baseline-binary` run read the same bytes, and a merge-base build measures every row):

| Shape                                          | Rows                                                                                         | Fixture                                                          | Cost it would have caught (cachegrind, 7950X)                |
|------------------------------------------------|----------------------------------------------------------------------------------------------|------------------------------------------------------------------|--------------------------------------------------------------|
| One evaluation per small NDJSON record         | `nd_id`, `nd_select_name`, `nd_pipe30`, `nd_two_defs`                                        | 4,500 five-member records, one per line (~290 KB)                | #7719's per-document route check: +2.3% to +2.7%             |
| One document split across files                | `split2_length`, `split16_length`, `split2_compact`, `split16_compact`                       | the records as one array, cut inside a record into 2 or 16 files | #7750's per-boundary rescan: +18% to +222%                   |
| Escape-heavy `-n inputs`; `-e`                 | `esc_reduce_inputs`, `esc_inputs_id`; `nd_e_iterate` and its twin `nd_iterate`               | NDJSON with a backslash every 8 bytes (~300 KB); the records     | #7758's per-backslash search: +14%; #7757's `-e` route: -11% |
| Per-element `and`/`or`, objects, interpolation | `nd_select_and_or`, `nd_obj_interp`, `nd_obj_interp_def`, `doc_select_and_or`, `doc_and_def` | the records, per line and as `{"users":[...]}`                   | #7787's settle check per operator: +2.2% to +5.1%            |
| Fold steps                                     | `fold_append`, `fold_def_update`, `fold_foreach`, `fold_bound_getpath`                       | none (`-n`, a few hundred steps)                                 | #7451, #7702, #7721 made quadratic folds linear: -94%        |

`argjson_objects` (#7881) is the one row whose input is an argument: `-n --argjson v <text>` with a
52 KB array of 1,000 small objects as the text, so reading the value is nearly all of the run.
No row passed a named argument of any size before it, and #7743's second parse of every
`--argjson` text (about twice the count of this row) passed the guard at +0.0%.

The inputs are small on purpose: an instruction count needs no large file, only enough records,
files or steps to reach the route (both NDJSON files are past the 256 KiB below which a file is read
whole instead of a window at a time) and to make the per-unit cost a large share of the run. Each
of these rows is measured once (`SYNTHETIC_REPS`), not three times: their counts are the same on
every rep, and most of what a row costs the job is valgrind starting the binary, which three reps
would pay three times over.
The per-record and per-element rows carry a 2.0% threshold, because the costs they were added for
are 2.2% to 5.1%; their noise between `main` commits two days apart is at most 0.22%. `nd_id`,
`nd_select_name` and `nd_obj_interp` read 1.0% to 1.6% on #7719's first branch, under any threshold
the noise allows; they watch for a larger cost per record.

The checked-in fallback baseline has no entries for these rows (nor for the three `seq_*_bad_last`
rows), so a `--check` against the file alone stops at its "missing entries" error, as it already
did; every CI run compares against a binary instead.

To deliberately update that file after a real, understood cost change:

```bash
cargo build --release --features cli
scripts/perf-guard.py --binary target/release/succinctly --arch x86_64 --update-baseline
```

(run once per arch you can reach; state the reason in the commit message).

**Why the file isn't the primary comparison (#1582).** At this project's merge
cadence, the checked-in baseline drifts on its own: rebuilding at the baseline's own
source commit vs. `main` three days / 147 commits later (55 touching
`eval.rs`/`json`/`yaml`) showed **+1.0% to +3.2% drift on every one of the six
queries**, with zero PR involved — ordinary accumulated small changes eating most of
the 5% budget before any single PR is measured. The obvious first guess — that this is
the same `codegen-units=16` cross-module placement artifact #1587 found and fixed by
pinning `codegen-units=1` (see rule 9 below) — does not hold here: rebuilding both
sides of that same three-day comparison at `codegen-units=1` left the drift the same
size or larger, not collapsed the way #1587's wall-clock/icache case did. So the fix is
structural, not a build flag: compare each PR against a binary built from its own
merge-base in the same run, which cancels staleness (of any cause) instead of trying to
keep a single checked-in file fresh against a fast-moving `main`.

---

## How to Run Benchmarks

### Unified Benchmark Runner (Recommended)

The project includes a unified benchmark runner that provides discovery, listing, and running all benchmarks with automatic metadata tracking.

```bash
# Build with bench-runner feature
cargo build --release --features bench-runner

# List all available benchmarks
./target/release/succinctly bench list

# List by category
./target/release/succinctly bench list --category core
./target/release/succinctly bench list --category json

# Run specific benchmarks
./target/release/succinctly bench run rank_select yaml_bench

# Run all benchmarks in a category
./target/release/succinctly bench run --category core

# Run all benchmarks
./target/release/succinctly bench run --all

# Dry run (see what would execute)
./target/release/succinctly bench run --dry-run --all
```

**Output Location**: Results are saved to `data/bench/results/<timestamp>_<commit>/` with:
- `metadata.json` - Git, system, and toolchain information
- `summary.json` - Run summary with pass/fail status
- `stdout/` - Raw output from each benchmark

### Quick Start (Traditional)

```bash
# 1. Build release binary
cargo build --release --features cli

# 2. Generate test data
cargo run --release --features cli -- json generate-suite
cargo run --release --features cli -- yaml generate-suite
cargo run --release --features cli -- dsv generate-suite

# 3. Run all benchmarks
cargo bench

# 4. Run cross-parser comparison
cd bench-compare
cargo bench
```

### Running Specific Benchmarks

#### Core Data Structures
```bash
cargo bench --bench rank_select        # BitVec operations
cargo bench --bench balanced_parens    # Tree navigation
cargo bench --bench popcount_strategies # Popcount implementations
```

#### JSON Benchmarks
```bash
cargo bench --bench json_simd          # SIMD comparison
cargo bench --bench pfsm_vs_simd       # PFSM vs SIMD
cargo bench --bench pfsm_vs_scalar     # PFSM vs scalar
cargo bench --bench json_pipeline      # Full pipeline
cargo bench --bench jq_comparison      # vs system jq
```

#### YAML Benchmarks
```bash
cargo bench --bench yaml_bench         # Parsing throughput
cargo bench --bench yq_comparison      # vs system yq
cargo bench --bench yq_select          # Lazy evaluation
cargo bench --bench bp_select_micro    # BP select1
```

#### DSV Benchmarks
```bash
cargo bench --bench dsv_bench          # CSV/TSV parsing
```

#### Cross-Parser Comparison
```bash
cd bench-compare

# All benchmarks
cargo bench --bench json_parsers

# Specific groups
cargo bench --bench json_parsers -- "parse_only"
cargo bench --bench json_parsers -- "parse_traverse"
cargo bench --bench json_parsers -- "traverse_only"
cargo bench --bench json_parsers -- "peak_memory"
```

### Running with Specific Features

```bash
# Default (hardware popcount)
cargo bench --bench rank_select

# Explicit SIMD
cargo bench --bench rank_select --features simd

# Portable popcount (broadword)
cargo bench --bench rank_select --features portable-popcount
```

### Running with Native CPU Optimizations

For best performance on your CPU:

```bash
# x86_64 with AVX2/BMI2
RUSTFLAGS="-C target-cpu=native" cargo bench

# Verify features detected
RUSTFLAGS="-C target-cpu=native" cargo rustc -- --print=cfg | grep target_feature
```

### Filtering Benchmarks

```bash
# Run only benchmarks matching pattern
cargo bench -- "rank1"                 # Only rank1 benchmarks
cargo bench -- "10mb"                  # Only 10MB file benchmarks
cargo bench --bench yaml_bench -- "simple_kv"  # Only simple_kv pattern

# Save baseline for comparison
cargo bench -- --save-baseline main

# Compare against baseline
cargo bench -- --baseline main
```

### Controlling Sample Size

```bash
# Quick run (fewer samples)
cargo bench -- --quick

# Specific sample size
cargo bench -- --sample-size 10

# Warm-up iterations
cargo bench -- --warm-up-time 1
```

---

## Distributed Benchmark Orchestration (issue #98)

The unified benchmark runner (above) runs benchmarks on one machine. `succinctly bench orchestrate` and its companion commands (`nodes`, `sync`, `report`) automate the manual multi-machine workflow this guide otherwise describes by hand (§ "Building both halves on a remote box", § Platforms and Hardware): define your machines once in `nodes.yaml`, then fan the same `bench run` invocations out across all of them over SSH and compare the results.

Requires the `bench-runner` feature (which now also pulls in `serde_yaml` for config parsing):

```bash
cargo build --release --features bench-runner
```

### Setup

```bash
cp nodes.yaml.example nodes.yaml   # gitignored — encodes your machine-specific hosts/keys
$EDITOR nodes.yaml                 # fill in real hostnames
succinctly bench nodes --config nodes.yaml --status
```

A node's `host` is whatever `ssh` accepts as a destination; only EC2-backed nodes need `ec2_instance_id`/`ec2_region` (for `bench nodes --start/--stop`) and typically an explicit `ssh_key`. `host: localhost` (or `127.0.0.1`) runs commands directly with no `ssh` wrapper at all — useful both as the always-available "local" node and for a network-free dry run of the whole pipeline.

**Always spell out the username** (`user@host`), even one that matches your local shell's default. Some SSH access layers (mesh VPNs with per-connection ACLs, bastion proxies) enforce their own username policy independent of key-based auth — an omitted username silently falls back to your local machine's username, which such a layer can reject even though the configured key is completely valid. The failure mode looks like a broken key ("permission denied") but is actually a policy check on the wrong identity; `bench nodes --status` reporting a node `unreachable` despite `ssh` working fine by hand is the tell.

### `bench nodes` — status, and EC2 start/stop

```bash
succinctly bench nodes --config nodes.yaml --status   # default when no flag given
succinctly bench nodes --config nodes.yaml --start     # start any stopped EC2-backed nodes
succinctly bench nodes --config nodes.yaml --stop      # stop them again (EC2 instances cost money while running)
```

`bench orchestrate` never auto-starts a stopped EC2 instance — that's a silent, cost-incurring side effect a user should choose explicitly via `--start`.

### `bench sync` — cross-compile and deploy the release binary

```bash
succinctly bench sync --config nodes.yaml               # sync every node whose reported --version is stale
succinctly bench sync --config nodes.yaml --node sydney  # sync just one node
succinctly bench sync --config nodes.yaml --force        # re-sync even if the version already matches
```

Cross-compiling for a node requires that target's toolchain already installed locally (`rustup target add aarch64-unknown-linux-gnu`, etc.) **and** a linker that can produce that target's binaries — `rustup target add` alone is not enough for a cross-OS target (e.g. macOS host → Linux target; both being `aarch64` doesn't help, the linker still needs to emit ELF, not Mach-O). `bench sync` doesn't install either for you. A node's `target_triple` disambiguates cases `arch` alone can't (`aarch64-apple-darwin` vs `aarch64-unknown-linux-gnu` are both `aarch64`).

If a working cross-linker isn't set up, skip `bench sync` (`--no-sync`) and build natively on the node instead: install a Rust toolchain there (`curl https://sh.rustup.rs | sh`, plus a C toolchain — e.g. `dnf install gcc` on Amazon Linux, needed by several dependencies' build scripts), copy the source over (`rsync -az --exclude .git --exclude target`), and run `cargo build --release --features bench-runner` directly on the node. `bench orchestrate` only cares that a binary with the `bench-runner` feature ends up at `<working_dir>/target/release/succinctly` — it doesn't care how it got there.

### `bench orchestrate` — run benchmarks across nodes

```bash
succinctly bench orchestrate --config nodes.yaml --all --dry-run   # show the planned schedule, touch nothing
succinctly bench orchestrate --config nodes.yaml --all              # sync (unless --no-sync), then run
succinctly bench orchestrate --config nodes.yaml --arch aarch64 rank_select yaml_bench
succinctly bench orchestrate --config nodes.yaml --node sydney --no-sync --collect-only
```

Each node runs on its own thread; within a node, benchmarks execute in isolation-aware "waves" — every benchmark defaults to `exclusive` (it gets a node to itself, since sharing a CPU while criterion measures wall time skews results), overridable per-name via `nodes.yaml`'s `benchmarks:` list:

```yaml
benchmarks:
  - name: rank_select
    isolation: concurrent   # may share a node's `max_concurrent` slots with other concurrent benchmarks
```

Results land under `coordinator.results_dir` (default `data/bench/distributed/`) as `<run_id>/<node>/<benchmark>/summary.json` (+ `.jsonl`/`.md` for CLI-type benchmarks), plus a per-node `node_info.json` (arch/features), a flattened `results.jsonl`, and a run-level `metadata.json`.

### `bench report` — compare results across nodes/architectures

```bash
succinctly bench report --current data/bench/distributed/2026-08-07T12-00-00
succinctly bench report --current <run> --baseline <prior-run> --threshold 0.10
```

Purely offline (no `nodes.yaml`, no SSH) — reads the `summary.json`/`node_info.json` files a `bench orchestrate` run already produced and writes `<current>/summary.md` with a per-benchmark node comparison table, a per-architecture average-duration table, and (with `--baseline`) a regression table for anything more than `--threshold` (default 10%) slower than the same benchmark on the same node in the baseline run. `--check` verifies the report file is up to date instead of rewriting it (exits non-zero on drift), for CI.

---

## Data Generation

### JSON Test Data

Generate test files in `data/bench/generated/`:

```bash
# Individual sizes
cargo run --release --features cli -- json generate 1kb -o data/bench/generated/comprehensive/1kb.json
cargo run --release --features cli -- json generate 10kb -o data/bench/generated/comprehensive/10kb.json
cargo run --release --features cli -- json generate 100kb -o data/bench/generated/comprehensive/100kb.json
cargo run --release --features cli -- json generate 1mb -o data/bench/generated/comprehensive/1mb.json
cargo run --release --features cli -- json generate 10mb -o data/bench/generated/comprehensive/10mb.json
cargo run --release --features cli -- json generate 100mb -o data/bench/generated/comprehensive/100mb.json

# All sizes at once
cargo run --release --features cli -- json generate-suite
```

### YAML Test Data

```bash
# All patterns and sizes (defaults to --max-size 1gb; 16 patterns x 7 sizes is
# a lot of disk, so cap it unless you need the largest files)
cargo run --release --features cli -- yaml generate-suite --max-size 100mb

# Individual pattern/size (size is positional, pattern is a flag)
cargo run --release --features cli -- yaml generate 1mb --pattern comprehensive -o test.yaml
```

#### Patterns and what they cover

The generated suite is what exercises the **query and streaming** paths
(`dev bench yq`, `yq_comparison`, `yq_select`); `benches/yaml_bench.rs` covers
index **build** over its own fixtures. A construct absent from the suite cannot
be measured end-to-end, so "the benchmarks are neutral" would say nothing about
it — the gap that let the quadratic sequence-iteration bug of #106 survive a
full benchmark run.

> **Pattern coverage note (#517).** `benches/yq_comparison.rs` used to hardcode
> a 5-pattern subset (`comprehensive`, `users`, `nested`, `sequences`,
> `strings`) with no link to the table below, so every pattern added since
> — including `flow`, the pattern #362's closing comment asked to be measured
> end-to-end — was invisible to it. It now derives its pattern list from
> `yaml_pattern_registry::ALL_PATTERNS` (shared with `dev bench yq` via
> `#[path]`, split out of `yaml_generators.rs` so the bench doesn't also
> compile every `generate_*` function), the same source as the table below, so
> a pattern registered here is benchmarked there without a second edit.
> `config` is skipped as before — it generates one `config.yaml`, not a
> `{size}.yaml` per rung of the size ladder, the same gap `dev bench yq` has —
> but now via a named `SKIP` list rather than a bare `!exists()` fallthrough; a
> `check_skip_list()` guard (run at the top of `bench_succinctly_identity`, the
> pattern `jq_string_ops_bench.rs`'s `check_parity()` uses for a
> `harness = false` bench) fails loudly if `SKIP` drifts from the registry's
> `PatternScale::Fixed` patterns.
> Measured on Apple M1 Max: the identity-comparison groups' warm-up/measurement
> time was trimmed from criterion's defaults (3s/5s) to 1s/2s to keep the full
> 16-pattern x 4-size sweep from tripling runtime; the full `cargo bench --bench
> yq_comparison` run went from 7m50s (5 patterns, 46 benchmark ids, default
> timing) to 10m41s (16 patterns/15 with generated data, 126 benchmark ids,
> trimmed timing) — a 1.4x increase for roughly 3x the pattern coverage.

| Pattern         | Shape                                                    |
|-----------------|----------------------------------------------------------|
| `comprehensive` | Mixed features, the default comparison target             |
| `users`         | Records with realistic field mixes                        |
| `nested`        | Deep block mappings (depth 6)                             |
| `sequences`     | Sequence-heavy block content                              |
| `mixed`         | Mappings and sequences interleaved                        |
| `strings`       | Quoted and plain scalars                                  |
| `numbers`       | Integers, decimals, scientific notation                   |
| `unicode`       | Multi-script strings                                      |
| `pathological`  | Wide sibling sets with nesting                            |
| `navigation`    | Top-level array for M2 streaming queries                  |
| `config`        | Realistic fixed-size config template                      |
| `flow`          | Flow `{...}` / `[...]`, bimodal sizes plus deep nesting    |
| `anchors`       | `&name` / `*name`, three anchor-name length buckets        |
| `block-scalars` | `\|` and `>` with all three chomping modes                 |
| `explicit-keys` | `? ` / `: `, including the valueless form                 |
| `multi-doc`     | `---` / `...` streams                                     |

The last five were added by #327; before that, **none** of flow, anchors, block
scalars, explicit keys or multi-document input appeared anywhere in the suite.
Their sizing is deliberate:

- `flow` is bimodal — most collections are 10-30 bytes (the size the P5
  rejection argued real flow collections are), with a 64-256 byte tail that
  spans the ~32-byte threshold where SIMD scanning starts to win. That makes the
  P5 question answerable end-to-end rather than by argument.
- `anchors` uses 2-8, ~24 and ~48 character anchor names, because P4's SIMD
  anchor scanning only pulls ahead from ~32 bytes up.
- `block-scalars` includes ~100-line bodies, the shape P2.7 was measured on.
- `explicit-keys` emits valueless explicit keys (`? a` with no `: value`
  followed by another entry), the specific form that selects the
  `OpenPositions::Dense` fallback. Ordinary `? key` / `: value` pairs stay
  monotonic and use the compact encoding.

`tests/yaml_bench_suite_coverage.rs` asserts on every CI leg that each supported
construct still appears in some pattern, so a future omission fails the build
instead of silently narrowing what the benchmarks can see.

#### Deliberately out of scope

These are **not** generated. Each would make the affected files diverge from
`yq`, so a comparison over them would be timing two different computations. The
coverage test asserts their absence, so fixing one forces a decision here rather
than letting the gap persist unnoticed.

| Construct                            | Why not generated                                                                 |
|--------------------------------------|-----------------------------------------------------------------------------------|
| Merge keys `<<:`                     | Parsed as an ordinary key: output is `{"<<": {...}}` where yq splices (#171)       |
| Tags (`!!str`, `!custom`)            | Rejected outright in block context (documented non-support in `src/yaml/mod.rs`)   |
| Blank lines in a **folded** scalar   | Emits one newline too many per blank line (`"a\n\nb\n"` where yq folds to `"a\nb\n"`) (#329) |

Both #328 and #329 were found while building the suite for #327 (the generator
matches `yq` byte-for-byte on everything it does emit, which is how they
surfaced). #328 — `- &anchor` followed by a collection — is now fixed, and the
`anchors` pattern generates that shape; #329 remains out of scope.

### DSV Test Data

```bash
# All patterns and sizes
cargo run --release --features cli -- dsv generate-suite

# Individual pattern/size
cargo run --release --features cli -- dsv generate 1000 -p users -o users.csv

# Omit the header row
cargo run --release --features cli -- dsv generate 1000 -p users --no-header -o users.csv
```

### Available Patterns

| Format | Patterns |
|--------|----------|
| JSON   | comprehensive, users, nested, arrays, strings, numbers, pathological, mixed, literals, unicode |
| YAML   | comprehensive, users, nested, sequences, strings, numbers, pathological, mixed, unicode, config, navigation |
| DSV    | users, numeric, tabular, mixed, quoted, strings, wide, long, multiline, pathological |

### Standard Sizes

- 1KB, 10KB, 100KB (small files)
- 1MB, 10MB (medium files)
- 100MB (large files)
- 1GB (extra large, rarely used)

---

## Real-Workload Corpus (#301)

The generators above produce *synthetic* inputs. Some performance decisions hinge
on whether an input *shape* (flow-collection size, escape density, nesting depth,
anchor/alias counts, keys per object) actually occurs in real files — the check
that rejected **P5** (real flow collections are 10–30 B, not the 64–128 B the
micro-benchmark favoured). To make that a lookup instead of a bespoke
investigation, a versioned corpus of real, permissively-licensed files is
assembled by a sync script, with per-file provenance in
[`tests/data/bench-corpus/manifest.json`](../../tests/data/bench-corpus/manifest.json)
([provenance & licenses](../../tests/data/bench-corpus/NOTICES.md)).

```bash
# Populate data/bench/corpus/ (copies the committed seed + fetches the large
# tier, verifying each file's sha256 against the manifest).
./scripts/sync-bench-corpus.sh

# Verify the committed seed against the manifest (offline; what CI runs).
./scripts/sync-bench-corpus.sh --check
```

The corpus mirrors the `<workload>/<file>` layout the runners expect, so it feeds
the existing benchmarks with no code changes:

```bash
succinctly dev bench yq  --data-dir data/bench/corpus/yaml
succinctly dev bench jq  --data-dir data/bench/corpus/json
succinctly dev bench dsv --data-dir data/bench/corpus/dsv
```

The `dev bench` commands require `--features bench-runner` (#7384) and write their partial results on Ctrl+C (a `SIGINT` handler over `libc` on Unix, #5551; `ctrlc` on Windows).

### Shape-statistics lookup

`corpus-stats` derives shape distributions directly from the crate's own
semi-index (so they measure exactly what the parsers see) and writes the
representativeness table:

```bash
# Regenerate the human-facing report over the full corpus (after a sync).
succinctly dev bench corpus-stats --data-dir data/bench/corpus \
  --markdown docs/benchmarks/corpus-shape.md
```

Before making any performance doc claim (per #235 Phase 6), consult
[docs/benchmarks/corpus-shape.md](../benchmarks/corpus-shape.md): **confirm the
input shape you are optimising for actually appears at the size you expect.**
This gates the open perf issues #40 #56 #58 #64 #91 #106 #122 #123 #124 #126 #130
#133 #134. The committed golden over the seed
([`tests/data/bench-corpus/expected-shape.md`](../../tests/data/bench-corpus/expected-shape.md))
is drift-checked in CI so the tooling and report cannot silently rot.

### Frequency lookup

The corpus establishes that a shape **exists** at a given size. It cannot establish
**how often** it occurs — a handful of files cannot measure a shape present in a
fraction of a percent of real input, and reading a shape's presence in a corpus this
small as "one file in eight looks like this" inverts the error the corpus exists to
prevent. For frequency, scan whole upstream repositories:

```bash
# The 26-repo set behind the recorded results (streams tarballs; nothing hits disk).
./scripts/survey-yaml-shapes.sh --defaults
```

Results are recorded in
[docs/benchmarks/yaml-shape-survey.md](../benchmarks/yaml-shape-survey.md), which is
where #326 established that bare-dash sequence items occur in 0.042% of real YAML
files — and, conversely, that the corpus's `anchors: 0` was a sampling artefact rather
than upstream reality, since anchors reach 4–11% of files in the ecosystems that use
them. #342 acted on that finding by vendoring a Home Assistant config, so the corpus
now reports 41 anchors and 86 aliases. That page is date-pinned, not CI-checked:
upstream branches move.

### Select scan-length lookup

`corpus-stats` answers "does this input shape exist?". `select-stats` answers the
same question one level down, for the `select` word scans: **how many words does
each scan actually traverse?** It walks the corpus through the same cursor APIs
`jq`/`yq` use and reads counters compiled in by the `select-stats` feature.

```bash
cargo run --release --features bench-runner,select-stats -- \
  dev select-stats --data-dir data/bench/corpus
```

The counters live behind a non-default feature, so they are absent from ordinary
builds and **must never be enabled for a timing run**. The command exits non-zero
if it recorded nothing, so a binary built without the feature cannot be mistaken
for a workload that performs no scans.

Read the `work >=4` column, not `calls <4`: the distribution is bimodal, and the
share of *work* in long scans is what predicts a block kernel's effect. This is
the measurement that justified [select-scan.md](../optimizations/select-scan.md).

---

## Platforms and Hardware

### Primary Benchmark Platforms

#### 1. AMD Ryzen 9 7950X (Zen 4, x86_64)
- **Location**: Local development machine
- **OS**: Linux 6.6.87.2-microsoft-standard-WSL2 (WSL2)
- **SIMD**: AVX2, BMI2 PDEP (3-cycle)
- **Use for**: x86_64 baseline, BMI2 optimizations
- **Access**: Local

#### 2. ARM Neoverse-V2 (AWS Graviton 4)
- **Location**: AWS EC2 instance
- **OS**: Amazon Linux 2023 (the kernel is recorded in each run's `provenance.txt`)
- **SIMD**: NEON (128-bit), SVE2 (128-bit), SVEBITPERM (BDEP/BEXT)
- **Use for**: ARM64 server performance, SVE2 features
- **Access**: Cloud instance, provisioned and run by `scripts/compare-ec2/` for `dev compare jq` ([reproducing-the-jq-comparison.md](reproducing-the-jq-comparison.md#on-aws-ec2-scripted))

#### 3. ARM Neoverse-V1 (AWS Graviton 3)
- **Location**: AWS EC2 instance
- **OS**: Linux 6.14.0-1018-aws
- **SIMD**: NEON (128-bit), SVE (256-bit)
- **Use for**: ARM64 baseline, SVE support
- **Access**: Cloud instance (manual provisioning)

#### 4. Apple M1 Max (Apple Silicon)
- **Location**: Local development machine
- **OS**: macOS Darwin 25.1.0
- **SIMD**: ARM NEON (128-bit)
- **Use for**: Consumer ARM64 performance
- **Access**: Local

### CI/CD Platforms

GitHub Actions runs benchmarks on:
- **ubuntu-24.04** (x86_64)
- **ubuntu-24.04-arm** (ARM64)
- **macos-latest** (Apple Silicon M-series)

### Checking CPU Features

#### Linux
```bash
# All features
lscpu | grep -E "Model name|Architecture|CPU|Flags"
cat /proc/cpuinfo | grep flags

# Specific features
grep -q avx2 /proc/cpuinfo && echo "AVX2: supported"
grep -q popcnt /proc/cpuinfo && echo "POPCNT: supported"
grep -q bmi2 /proc/cpuinfo && echo "BMI2: supported"
grep -q sve2 /proc/cpuinfo && echo "SVE2: supported"
grep -q svebitperm /proc/cpuinfo && echo "SVEBITPERM: supported"
```

#### macOS
```bash
sysctl -n machdep.cpu.brand_string
sysctl -n machdep.cpu.features
system_profiler SPHardwareDataType
```

### Performance Characteristics by Platform

| Platform | Popcount | select_in_word | JSON Parse | YAML Parse | Notes |
|----------|----------|----------------|------------|------------|-------|
| AMD Zen 4 | Hardware | BMI2 PDEP (fast) | ~880 MiB/s | ~250-400 MiB/s | 3-cycle PDEP |
| ARM Graviton 4 | Hardware | SVE2 BDEP | ~550 MiB/s | ~250 MiB/s | SVE2 BDEP slower than BMI2 |
| ARM Graviton 3 | Hardware | Broadword | ~550 MiB/s | ~250 MiB/s | No SVE2 BDEP |
| Apple M1 Max | Hardware | Broadword | ~550 MiB/s | ~250 MiB/s | No SVE/SVE2 |

---

## CI/CD Integration

### Automated Benchmarks

The scheduled workflow (`.github/workflows/scheduled.yml`) runs benchmarks daily on `main` and on
demand (`workflow_dispatch`). They no longer run on every push/PR (#3649): the job uploads artifacts
nobody compares against a baseline and used about 40% of CI's macOS-minutes. The deterministic
regression signal is `perf-guard` in `ci.yml`.

**Test Matrix**:
- x86_64 (ubuntu-24.04)
- ARM64-Linux (ubuntu-24.04-arm)
- ARM64-macOS (macos-latest)

**Benchmarks Run**:
```yaml
- cargo bench --bench rank_select -- --noplot
- cargo bench --bench rank_select --features simd -- --noplot
- cargo bench --bench rank_select --features portable-popcount -- --noplot
```

**Artifacts**: Uploaded as `benchmark-results-{arch}` with 3 text files per platform.

### Slow CI jobs

A `Test` leg can get several times slower and stay green (#5845: the `no-std` legs ran at 2.5-3x for nine
days; #5494: the macOS `cli-gated` leg grew by half in a week). The `ci-times` job in the same scheduled
workflow reads the job times of the newest successful `merge_group` runs of `ci.yml` through the Actions
API and compares each job's median with its median over the two weeks before (`scripts/ci_leg_times.py`).
A job that is both 1.5x and two minutes slower goes in the job summary and in one open issue labelled
`ci-slowdown` (a comment at most once a day). It is a report, not a check, and the thresholds are wide
because runner noise is: the same leg has measured 4.8 and 6.9 minutes in adjacent runs.

Run it by hand with `python3 scripts/ci_leg_times.py report` (needs `gh` and a token), or replay a past
window with `--as-of 2026-10-26T00:00:00Z`: that date flags the `no-std` legs a day after #5232 merged,
and `--as-of 2026-10-24T12:00:00Z` flags nothing. A flagged job is a prompt to read its log: the `finished
in` lines name the test binary that grew.

### What CI Does NOT Run

CI intentionally skips:
- End-to-end comparison benchmarks (require system jq/yq)
- Cross-parser benchmarks (require external dependencies)
- Large file benchmarks (100MB+, too time-consuming)
- All JSON/YAML/DSV benchmarks (require generated data)

These must be run **manually before releases**.

### Adding Benchmarks to CI

To add a benchmark to CI, edit `.github/workflows/scheduled.yml`:

```yaml
- name: Run benchmarks (new_bench)
  run: cargo bench --bench new_bench -- --noplot | tee bench-new.txt
```

**Considerations**:
- Keep runtime under 5 minutes per platform
- Use `--noplot` to skip graph generation
- Use `tee` to save results to artifact
- Avoid requiring external tools or large files

---

## A/B Benchmarking Method

Before/after measurement of a code change has its own failure modes, distinct from running a
benchmark suite. Every rule below cost a wrong conclusion at least once, during the seq-item
detection work in #106; that investigation's write-up in `docs/parsing/yaml.md` (optimisations
O5 and O6) carries the full numbers.

### The never-triggering holdout build

A layout or representation change moves code around, and on this codebase code
layout alone reads ±5% on some rows (#2603, #595, #1587, #2655). An A/B of BASE
against HEAD therefore cannot tell the change's own effect from that bias. The
method that separates them is a third binary, the **holdout**: HEAD's own source
with the mechanism switched off by a cargo feature, so it is functionally BASE
but built from HEAD's code shape. Measure BASE vs HEAD and BASE vs HOLDOUT the
same interleaved way; what the holdout reads is the bias, and the change's own
effect is `HEAD − HOLDOUT`.

Three rules make the holdout trustworthy, each learned the hard way (#3000,
#2999):

1. **Functionally BASE means every allocation BASE made and no other.** #2999's
   first holdout held arrays behind a `Box` where BASE held an inline `Vec` --
   one allocation more per array, a third layout, not BASE's -- and it showed
   the regression it was supposed to isolate. Pin the holdout's shape in a test
   (`size_of`, allocation-visible behaviour) as carefully as the shipped one.
2. **The switch is a measurement feature, never a shipped configuration**, and
   it is non-additive: `--all-features` builds the holdout shape. Tests that
   prove the mechanism are gated on the shipped shape and run on CI's explicit
   feature legs, not under `--all-features`; the second clippy leg lints the
   shipped shape for the same reason.
3. **Retire the switch when its measurement is recorded.** `unboxed-object-map`
   (#3000) was replaced by `unshared-containers` (#2999) once B's numbers were in
   the ADR, and `unshared-containers` was deleted once ADR-0024 recorded C's
   (#5841); a holdout that outlives its experiment is a permanent second layout
   for no measurement. That one had grown to 1,240 test ignores, about 270 `cfg`
   sites and its own CI leg, and had stopped being functionally BASE (#5233 made
   it refuse dynamic path targets). A later change builds its own holdout against
   the HEAD of its day, as #3182's `unshared-strings` did; git history keeps the
   old layouts.

Current switch: none. The `share-stats` feature (the copy-on-write audit,
`SUCCINCTLY_SHARE_STATS=1`) stays: it is additive and instruments the shipped build.

`scripts/ab-cli.py` implements rules 1, 2, 4 and 6 for CLI-level A/B work:

```bash
# what the harness reports for a change that does not exist — run this first, once per machine
scripts/ab-cli.py --before ./succ-base --control --corpus ~/wrk/bench-scratch/mycorpus

# the real comparison
scripts/ab-cli.py --before ./succ-base --after ./succ-head --corpus ~/wrk/bench-scratch/mycorpus
```

Run `--control` before trusting any result. It times the baseline binary against itself
(two copies of it), so whatever it reports is noise by construction, and that is the bar a real
delta has to clear — an idle M4 Pro reads +0.09% median with a per-row range of -1.8%..+1.5%. Without
that number, #332's +1.1% median across 22 workloads was arguable; with it, the consistent
sign was decisive, and the fix was restructured before merge.

**Both sides run from copies made at the start of the run** (#7389). On terminus (WSL2) a
binary that had just been copied started about 12% faster than the same bytes in a file that
`strip` had rewritten in place minutes earlier, so an A/B of two binaries built at different
times compared their ages: `--control`, which copied only one side, read -12% there, and a
startup-scale A/B in #7384 read -4.6% where the same pair read -2.9% from fresh copies. The
harness therefore copies `--before` and `--after` into one temporary directory and times only
those copies, both named `succinctly` so that their `argv[0]`s have one length (a side named
for a multi-call alias keeps its name). `TMPDIR` chooses the directory, which must allow
execution. `scripts/rss-ab.py` and `scripts/perf-ab.py` stage their sides the same way
(`scripts/ab_stage.py`, #8995), and a probe that times binaries itself has to do the same.

Peak RSS moves with file age too. On terminus, the same bytes from a file `strip` had written
2.7 hours earlier and from a copy made just before the run (41 interleaved reps, median RSS):
`jq -n 1` 7,612 kB against 5,908 kB, an 8 MB `jq -c .` 25,464 against 23,560 kB, an 8 MB
`jq -c '.[0]'` 19,548 against 17,304 kB. A second fresh copy read the same as the first
(5,908, 23,536 and 17,248 kB), so the gap is the file, not the run.

**When the cost is memory, time peak RSS too.** `scripts/rss-ab.py` applies the same
interleave, exit-code and identity gates, and reports min-of-N wall *and* peak RSS for a
base, a head and an optional holdout, over a fixed row table (the #3182 corpus of 200k/2M
scalar arrays and 10 MB documents). A value-layout change is judged on that second column
as much as the first: #3182's option D moved peak RSS by +8% to +50% on those rows, which a
wall-clock harness would have reported as a 0-22% slowdown and nothing more.

**Vary the tool flags when the change is flag-sensitive.** The harness passes `yq -o <fmt>
-I0` and nothing else. `--extra-args` replaces that flag list, so a run can exercise `-P`,
`--tab`, `-S`, or a different indent width. It needs the `=` form, since argparse reads a
leading `-` as a flag of its own:

```bash
scripts/ab-cli.py --before ./succ-base --after ./succ-head --corpus <dir> --extra-args='-I4 -P'
```

Do **not** assume `-I0` and `-I2` reach different writers: succinctly renders them
identically (both 2-space block), so neither flag alone tells you whether the block-style or
flow-style writer ran. What decides that is the *corpus* — the `flow` generator pattern
versus the block-shaped ones — so cover both patterns rather than trusting an indent flag to
do it (#1448, which first assumed the opposite and had to re-check).

### 1. Interleave the two binaries; never run all of A then all of B

Alternate them **within** each repetition, then compare min-of-N and median:

```python
for i in range(reps):
    if i % 2 == 0: B.append(time(before)); A.append(time(after))
    else:          A.append(time(after));  B.append(time(before))
```

Running the halves back-to-back made an *improved* binary measure **0.47-0.9x — i.e. up to 2x
slower** — on every workload, because the second half starts on a thermally loaded machine.
Interleaving on the same machine showed the truth (neutral where expected, 1.6-16x on the
affected shape).

This is a **design** fix, not a statistical one: more repetitions and trimmed means do not
rescue a sequentially-run A/B, because the bias is monotonic drift rather than noise. Note that
min and median can *agree with each other* and still both be wrong, so their agreement is
necessary but not sufficient evidence.

Interleaving is not concurrency — one process still runs at a time.

### 2. Process-spawn A/B needs inputs >= 1 MB

Binary startup is ~4-6 ms, which is the entire runtime for 1kb/10kb/100kb inputs — yet those
sizes are in `dev bench yq`'s default list. Deltas there measure startup jitter, not the change.
Use `--sizes 1mb,10mb` for CLI A/B work, or a Criterion in-process benchmark for smaller inputs.

### 3. Report the scaling curve, not a single ratio

Generate two or three sizes. A speedup that **grows with input size** is the signature of an
algorithmic term being removed rather than a constant-factor win, and that shape is far more
robust to timing noise than any absolute number:

| input               | 100 KB | 1 MB  | 4 MB   |
|---------------------|--------|-------|--------|
| #106 speedup (Zen 4)| 1.16x  | 2.97x | 16.37x |

A constant-factor change cannot produce that curve, so the curve independently corroborates the
mechanism claimed for the fix.

### 4. Gate on output identity before believing any timing

Diff both binaries' stdout across every input x query combination, and confirm they still match
the reference tool (`jq`/`yq`). #106 compared 48 configurations per machine, 0 differences. A
faster binary that changed behaviour is not a win, and this check is cheap.

Look at the exit status in the same pass, because identity does not imply it. Two binaries that
both fail the same way print the same error, so the identity gate passes and the table reports a
delta for the time each took to say so. #2626 timed a 3.5 ms parse error (`add` is not a yq builtin
without `--jq-extensions`) and #3479 a 2.8 ms one (`ascii_downcase`), each as a "+0.7%" row with
`0 differences` above it, and both were caught only by noticing the absolute time.
`scripts/ab-cli.py` now runs every configuration once per binary before timing and refuses the
whole run when either binary exits non-zero or the two disagree, naming the input, the query and
the first line of output; it prints how many configurations exited 0 next to the identity count,
and `--allow-nonzero` is for a run whose point is an error path. A harness without this check has
one tell: a row of a few milliseconds against an input of megabytes.

### 5. Measure both architectures — the effect size differs, not just the noise

The same #106 commit measured **6.1x on Apple M4 Pro and 16.4x on Ryzen 9 7950X**. Post-fix
times were comparable (124 ms vs 137 ms); the *pre*-fix times differed 3x (758 ms vs 2240 ms),
because the removed pathology was a cache-thrashing bitmap rescan that Apple's memory subsystem
absorbed far better than Zen 4. An Apple-only measurement understated the win by 2.7x.

Cache- and memory-bound results do not port between platforms. Name the chip in every table —
see [Platforms and Hardware](#platforms-and-hardware).

### 6. Verify the machine is idle — and read the right signal

**On macOS the load average is misleading.** A bench Mac showed a steady load of 1.4-1.5 while
total CPU across all processes was **2.4% of 12 cores**; macOS load counts uninterruptible-wait
threads, so an otherwise-idle desktop with an editor open reads as loaded. Check actual CPU and
look for real work:

```bash
ps -Ao pcpu | awk '{s+=$1} END {printf "total %.1f%%\n", s}'   # actual CPU
pgrep -fl "cargo|rustc|criterion|claude"                        # builds or agent runs
pmset -g batt | head -2                                         # must be AC, not battery
```

On Linux the load average is trustworthy. Never benchmark a laptop on battery.

### 7. A benchmark cannot measure a shape it does not generate

"All benchmarks neutral" is not evidence when the suite lacks the relevant input. In #106 every
YAML generator emitted `- ` (dash-space), so the `-\n` shape carrying a quadratic bug had zero
coverage — justified by a stale comment claiming the parser required dash-space. The fix was to
add a generator pattern for that shape *first*, then measure.

Before trusting a neutral result, confirm the suite contains the shape the change touches. If it
does not, add a pattern to `src/bin/succinctly/yaml_generators.rs` (or the JSON/DSV equivalent)
and regenerate.

### 8. A share of runtime is not a comparison, and one signal finds one regression

`b6c0c3ca` was titled *"cut the duplicate-key probe from 10.4% to 3.9%"* and shipped inside the
very series that #1514 later bisected as a 2-3x regression. Both figures are shares of the
*post-change* runtime. They say the probe got cheaper relative to a binary that was already
much slower than the baseline; they cannot say whether it got closer to it. Measured against
the pre-change commit, that same commit recovered part of one regression and left the other
slightly worse.

A perf claim needs a **named baseline commit that predates the change being judged** — not a
sibling from the same series, and not the current tip. "A benchmark claim is only as fresh as
its baseline" is already on record for the broadword UTF-8 reversal, where a clean rebase
silently improved the control side; this is the same failure with the staleness chosen rather
than inherited.

**Corollary for a detector** — anything that decides whether a fast path applies. Measure it on
the workload where the guarded code was *already fastest*, not the one where it was slowest: a
precheck is charged to every input including the ones it cannot help, so the input with the
least work to save is where its cost shows most. #1514's duplicate-key detector cost ~3% of
`sjq '.'` over a document of small objects and doubled `sjq keys_unsorted` over one holding a
single wide object.

**And pick more than one signal.** #1385 shipped two regressions on two paths. A `git bisect`
on `keys_unsorted` found the evaluator commit and stepped straight over the print-path one,
because `.` had barely moved at that commit; a second bisect on `.` was needed to find it. One
signal proves one thing. Before believing a bisect result, ask which paths the suspected change
touches and whether the signal is sensitive to each of them.

### 9. Pin the build profile before comparing two binaries

Until #2603, `Cargo.toml` had no `[profile.release]`, so `cargo build --release` used Rust's
default `codegen-units = 16`, no LTO — the crate was split into 16 independently-optimized
chunks, and changing code in one module could shift how LLVM laid out *unrelated* modules in the
binary. That has nothing to do with the diff under test: `succinctly jq type`, a query that touches no keys,
measured **+12% on an M4 Pro and +27% on a 7950X** between two binaries whose diff cannot reach
that code path (#1587). It doesn't bisect to the same commit on both machines either — the
signature of a placement artifact, not a real regression, which always gives the same answer on
both.

`--control` does not catch this. It times `--before` against a copy of itself, so the two
binaries always share one codegen placement by construction; it bounds machine noise, not
placement drift between two genuinely *different* builds.

Rebuilding both sides with `CARGO_PROFILE_RELEASE_CODEGEN_UNITS=1` removes it —
`docs/plan/jq-duplicate-key-collapse.md` collapsed that same +12%/+27% pair to +0.2% this way,
mid-investigation, before the practice was written down here. Since #2603 the crate's own
`[profile.release]` pins `codegen-units = 1` and `lto = "fat"`, so a plain
`cargo build --release` on both sides already satisfies this rule. The env-var form is still
the right tool when one side predates #2603 (build *both* sides with it, so the profiles match
rather than the pinned side inheriting the old default from its own `Cargo.toml`), and either
way tell `scripts/ab-cli.py`/`scripts/perf-ab.py` what you did via
`--before-profile`/`--after-profile` (free text, e.g. `codegen-units=1,lto=fat`) — the scripts
cannot read a binary's profile back out, so they only warn when the two builds' profiles are
unrecorded or don't match:

```bash
CARGO_PROFILE_RELEASE_CODEGEN_UNITS=1 CARGO_PROFILE_RELEASE_LTO=fat \
    cargo build --release --features cli   # both checkouts, when either predates #2603

scripts/ab-cli.py --before ./succ-base --after ./succ-head \
    --before-profile codegen-units=1,lto=fat --after-profile codegen-units=1,lto=fat \
    --corpus ~/wrk/bench-scratch/mycorpus
```

#### Why the shipped profile is pinned too (#2603)

For a year this was a benchmarking-time convention only: the shipped profile stayed at the
default because pinning costs compile time, and the interactive loop uses debug builds anyway.
#2603 — the third layout anomaly filed rather than explained, after #595 and #1587 — measured
what the default costs the *shipped* binary instead. One source tree (`8142a5899`), four
profiles, each A/B'd against the default per rule 1 (7 interleaved reps, output identity gated:
0 differences in 29 configurations per box, both boxes idle, control floors −0.05% M4 Pro /
+0.05% 7950X). Median of per-row medians, negative is faster than the default:

| workload set                                 | M4 Pro cgu1 | M4 Pro thin | M4 Pro cgu1+fat | 7950X cgu1 | 7950X thin | 7950X cgu1+fat |
|----------------------------------------------|-------------|-------------|-----------------|------------|------------|----------------|
| jq `.`/`keys_unsorted`/`length`, 3 shapes    | +0.07%      | −0.35%      | −1.26%          | −4.01%     | −1.86%     | −6.12%         |
| jq #2168 shapes, users 14/74 MB              | −0.06%      | −0.78%      | +0.05%          | −15.42%    | +0.58%     | −17.54%        |
| yq `.`/`length`/`.[0]`, 3 shapes             | +1.16%      | −1.30%      | +0.24%          | −2.51%     | −0.43%     | −4.01%         |
| clean `cargo build --release --features cli` | 53 s        | 27 s        | 73 s            | 57 s       | 25 s       | 76 s           |

Default-profile build time: 26 s on the M4 Pro, 25 s on the 7950X. `cgu1` = `codegen-units=1`,
`thin` = `lto="thin"` at 16 units, `cgu1+fat` = both. The medians hide the shape of the x86
result: one codegen unit makes the 7950X's JSON index build **13-21% faster** (`length`,
`keys_unsorted`, every #2168 row) and the jq identity print path **4-6% slower** (`cgu1+fat`;
**10-13%** under `cgu1` alone), while `yq` improves on all nine rows. On the M4 Pro every
profile is within ±1.5% of the default except `cgu1`'s YAML identity rows, a uniform +3.3%.

The deciding measurement is not speed but *drift*. #2603's own commit pair (`3070562d6` →
`417f0948d`, the `getpath` commit and its parent, a diff that cannot reach `keys_unsorted[0]`,
`length` or `.[][0]`) was rebuilt under each profile and A/B'd on the issue's users 14/74 MB
inputs:

| profile  | M4 Pro median (range) | 7950X median (range)              |
|----------|-----------------------|-----------------------------------|
| default  | +0.35% (−1.0%..+0.7%) | **−14.13% (−16.8%..−11.8%, 6/6)** |
| thin     | +0.25% (−0.0%..+0.8%) | +2.17% (−5.4%..+6.0%)             |
| cgu1     | +0.63% (−1.4%..+1.4%) | −1.86% (−5.7%..+2.0%)             |
| cgu1+fat | −0.71% (−2.8%..+0.3%) | +1.96% (+1.4%..+3.2%)             |

Two things follow. The default-profile binary's speed on the index-build path is a **±15%
lottery on x86_64** drawn by every unrelated commit — the −14% here is the 7950X's `cgu1`
"win" above seen from the other side: the main-tip default build had drawn a bad layout, the
`getpath` commit's had drawn a good one. And thin LTO does not close that lottery (a ±6% band on
the same pair); one codegen unit does. `cgu1+fat` has the narrowest band of the four on both
boxes and dominates `cgu1` alone on every speed row, so it is what `[profile.release]` pins.
The +6.2% ARM cost #2603 was filed on did not reproduce on the same box with the same source
under any profile, the default included (the mini's rustc had moved from the one that built the
issue's binaries) — which is itself the layout diagnosis confirmed: the effect belonged to one
compiler's partitioning of one tree, not to the code.

What it costs: release builds compile **~3x slower** on both boxes (the earlier 1.4-1.9x figure
for `cgu1` alone, from a busy M5 Max laptop, is superseded by the idle-box numbers above). The
x86 jq identity path used to give back 4-6% too — a *deterministic*, `cg_annotate`-attributable
inlining outcome (#2655's second finding put an equivalent `Ir` delta in `json/light.rs`,
`trees/bp.rs`, `document.rs` and `memcpy`). #2720 attributed it with callgrind: under
`cgu1+fat` the inherent `JsonFields::uncons` stopped being inlined into the trait wrapper the
identity writer walked its fields with, adding a call and two `memcpy`s of a 96-byte return per
object member. The profile change had only re-priced work the writer should never have done —
it materialized every field of an object (a 144-byte `DocumentField` each, 22.9 MB for the 2 MB
`wide` fixture, half of the print's instructions) before writing the first — and removing that
work (stream the fields off one validating key walk, materialize only for `-S` or a repeated
key) recovered 86% of the `wide` delta and all of `users` in `Ir` (`wide_identity` 583.5 M →
564.9 M against the default profile's 561.9 M; `users_identity` 354.3 M → 330.3 M against
341.7 M), and far more in wall-clock, where the field list's allocation and cache traffic had
been invisible to `Ir`: 7950X `wide` identity **−29%**, `users` −15%, M4 Pro `users` −5%
and `-S` −5..−8%, everything else inside each box's control floor. The `#[inline]` hints the
attribution suggested measured as noise (±0.1% `Ir`) and were not kept. `[profile.bench]`
inherits `release`, so `cargo bench` builds pay the same compile cost and measure the same code.

One measurement lesson from that issue: a *comment-only* edit is not a layout holdout —
rustc emits a byte-identical binary for it — so the band a real code change moves unrelated
rows by has to come from a code change that the timed queries cannot reach (a yq-only helper
in `yq_runner.rs` served). On the 7950X that band was −2..−4% on identity rows and up to −17%
on 5 ms `keys_unsorted`/`length` runs, with `Ir` identical to within 500 instructions — so a
short row's wall-clock move without an `Ir` move is layout, and only `Ir` can settle it.

Also worth knowing: #595's x86-only 12-28% `block_scalars` anomaly was closed as "expected, no
action — binary code-layout artifact from the recompile," using cachegrind to show flat
instruction counts (`Ir`) but rising L1-icache misses (`I1mr`). That diagnosis predates this
rule and never pinned codegen-units — see #1587 for the re-check.

**Update (#1582): `Ir` is not immune to this after all.** The paragraph above once
concluded that `scripts/perf-guard.py`'s CI gate was safe by construction, since it reads
`Ir` and #595's `Ir` stayed flat while only `I1mr` moved. #1582 found a case where `Ir`
itself drifts — 1-3% across every one of perf-guard's six queries between two `main`
commits three days apart, no single PR responsible — and confirmed with a paired
`codegen-units=1` rebuild that it is *not* the `codegen-units=16` mechanism this section
describes (that rebuild left the drift the same size or larger, not collapsed). What
actually protects the gate now is structural: `pull_request` runs compare against a binary
built from the PR's own merge-base in the same run, not a file that can go stale — see the
Perf Regression Guard section above.

#### What the pinned profile does not pin: function placement (#3100)

`cgu1+fat` closed the lottery that came from *partitioning*. It did not close the one that
comes from *placement*, and #3100 is the fourth instance of the class (after #595, #1587
and #2603/#2655). `220cc911b` → `71569fc87` timed the 7950X's `jq keys_unsorted` on the
10 MB `users` document **+12% (min) / +18% (median)** slower. `length` was just as slow, and
every row of the `users`/`arrays`/`wide` × `keys_unsorted`/`.`/`length`/`.[]` table was
slower, against a control range of −0.9%..+1.7%. Instruction counts were identical. The
whole delta bisects to `e11cd6da8` (#2937: math-builtin widening, which is not on any of
these queries' paths). The seven test-only commits after it leave the stripped binary
byte-identical. Current `main` (`82e73c6f9`) has drifted back to the fast side (`users
keys_unsorted` −1.5% against `220cc911b`).

**Attribution.** Cachegrind with `--cache-sim=yes --branch-sim=yes` on the two binaries,
run on the corpus's `users` `1mb` fixture (666,928 bytes), agrees *per function* on `Ir`,
`I1mr`, `D1mr` and the simulated conditional and indirect mispredicts (program totals:
34,280,525 vs 34,280,550 `Ir`). Every hot symbol keeps its size and moves by
exactly +0xB0 (176 bytes, 48 mod 64). The function that moved matters:
`json::simd::avx2::process_chunk_standard` is 54% of the query's `Ir` and 99% of its
indirect branches. Its per-byte `match state` compiles to a jump table, so the build
dispatches one `jmp *reg` per input byte: 666,928 indirect branches on that fixture.
Cachegrind models none of what Zen 4 does with those branches (op cache, BTB, indirect
predictor), so it cannot see the effect.

**The holdout that settled it.** `220cc911b` was rebuilt with an inert padding
function (`.fill N, 1, 0x90` in an `asm!` block) called from `main` behind
`black_box(false)`, so it moves everything linked after it by N bytes and changes no
executed instruction. A comment-only edit would not work, because it produces an
identical binary. `A` is `220cc911b`, and unpadded it places `process_chunk_standard` at
16 mod 64. Delta against `A` (min / median), 10 MB, 9 interleaved reps:

| `process_chunk_standard` at | build (hot code moved) | `users keys_unsorted` | `arrays keys_unsorted` | `wide keys_unsorted` |
|-----------------------------|------------------------|-----------------------|------------------------|----------------------|
| 16 mod 64                   | `A` (baseline)         | —                     | —                      | —                    |
| 16 mod 64                   | `A` padded (+64 B)     | +0.3% / +0.3%         | +0.4% / +0.1%          | +0.5% / +0.6%        |
| 32 mod 64                   | `A` padded (+80 B)     | +9.9% / +9.9%         | +4.0% / +4.0%          | +2.3% / +2.1%        |
| 48 mod 64                   | `A` padded (+96 B)     | +12.1% / +17.4%       | +5.2% / +6.6%          | +1.5% / +3.4%        |
| 0 mod 64                    | `A` padded (+112 B)    | +14.7% / +23.5%       | +6.2% / +7.0%          | +2.8% / +5.0%        |
| 16 mod 64                   | `A` padded (+128 B)    | +0.4% / +0.7%         | −0.2% / −0.9%          | +0.2% / +0.4%        |
| 0 mod 64                    | `e11cd6da8` (+176 B)   | +11.4% / +20.6%       | +6.5% / +7.6%          | +3.4% / +5.1%        |

The padding alone reproduces the regression with no #2937 code in the binary, and the
effect repeats every 64 bytes. The padding shifts the whole block of code linked after it,
not only `process_chunk_standard`, so pinning the cause on that one function rests on its
share of the indirect branches, not on a test that isolates it.

**No build flag fixes it cheaply.** Each LLVM alignment option was applied to both sides:

| `RUSTFLAGS` (`-C llvm-args=...`)  | `A` vs `e11cd6da8` | `A` vs `A` + flag | effect                                                   |
|-----------------------------------|--------------------|-------------------|----------------------------------------------------------|
| `-align-all-functions=6`          | +1.7%              | +11.2%            | cancels the delta by putting both sides at the slow spot |
| `-align-loops=64`                 | −2.4%              | +12.7%            | the same                                                 |
| `-align-all-nofallthru-blocks=5`  | −0.4%              | +0.1%             | narrows the band to about 4%; binary +15%                |

`-align-all-nofallthru-blocks=5` aligns every jump target to 32 bytes, so the dispatch
loop's targets can only sit at 0 or 32 mod 64. At 32 it still reads `users` +3–4% slower.
Current `main` lands there, so turning the flag on for `main` makes
`users keys_unsorted` +4.3% slower and `.[]` 2–4% faster. The binary also grows 15% (12.5 MB to 14.4 MB). None
of the flags was adopted. A source-level fix, a dispatch loop whose speed does not depend
on where its jump targets land, is the remaining option.

**The source-level fix (#7299).** By `618a24ee4` the kernel had become a branch tree rather
than a jump table (three conditional branches per byte, both bit writers' state reloaded and
stored per written bit), and it was still the lottery: two builds a number-decoding change apart
timed `.users[0].name` on the 100 MB `users` document at 145.8 and 158.3 ms on the 7950X, with
`process_chunk_standard`'s `Ir`, branches and simulated mispredicts identical and only its
address changed (48 against 32 mod 64). It was replaced by a branch-free kernel: a compile-time
table of `standard::state_machine` per byte carries the state through one shift, `movemask`
extracts each block's bits, and a block wholly inside a string is skipped. The same padding
holdout, applied to both sides (min / median ms, 11 interleaved reps, 100 MB `users`):

| build (hot function at)                      | `.users[0].name`  | `-c .`        | `length`      |
|----------------------------------------------|-------------------|---------------|---------------|
| old kernel, padded 0/16/32/48 (0/16/32/48)   | 143.5-154.5 (min) | 227.9-235.7   | 126.6-137.4   |
| new kernel, padded 0/16/32/48 (16/32/48/0)   | 117.5-119.6 (min) | 199.1-201.9   | 100.3-102.7   |

The old kernel's band is 7.7% of its fastest layout and the new one's is 1.8% here. An
independent sweep over four more positions read 1.3-4.4% across `.users[0].name`, `-c .`,
`length` and `pathological` `length`, so the new kernel is much less sensitive to placement,
not immune. Its slowest layout is still 17% faster than the old kernel's fastest. The rule below still stands for every other
hot loop.

**Rule.** On x86_64, a wall-clock delta between two builds whose per-function `Ir` agrees
is layout until a padding holdout says otherwise. Before blaming the diff, rebuild the
*base* with an inert padding function sized to move the hot code by 16/32/48/64 bytes, and
time it with the same method. If the padding alone reproduces the delta, the delta is a
position on this curve, not the change's cost. In the #3100 data that curve spans
**15% (min; 23% median) on `users keys_unsorted`** on a 7950X. On `A`'s tree that is
enough to flip the sign of any change under 15% that moves the index builder: an
`Ir`-neutral change that moves the builder forward 16 bytes reads +10% slower.

**On aarch64-apple-darwin the pad has to go inside the ordered block (#7826).** The release binary's
hot functions are linked first, in the order of `scripts/link-order/symbols.txt` (#7260), and ld64
keeps each function's offset mod 64 from the LTO object. A changed link order therefore moves a hot
function only by whole multiples of 64 bytes there, and a padding function called from `main` did not
move the ordered code at all for 16 or 32 bytes on an Apple M4 Pro (LTO emitted the pad after it);
a 48-byte pad moved everything by 64. To get 16/32/48-byte shifts on that target, name the pad
function in the list ahead of the hot ones. The same list is why a regenerated `symbols.txt` is a
placement change in its own right: time it interleaved against the old list with an A/A' control
before committing it (#7894), and regenerate it last before a release
([release.md](release.md#regenerate-the-link-order-list-the-last-code-change-before-the-tag)).

**Placement is not the only thing a startup change moves (#7332).** `.numbers | sort | .[0]` on a
10 MB `numbers` document read +6.5% on a 7950X from a change that only reshaped start-up, with the
per-function `Ir` flat, and the padding holdout above did not reproduce it: bases padded by 16 bytes
to 12 KiB in `main` and in three library modules, and with the heap start moved by 24 to 120
bytes, all stayed within 1% of the unpadded one. The delta was the allocator: the slow build ran
glibc's `malloc_consolidate` (and its `unlink_chunk`) over the million small chunks the sort had
freed, because the index buffers freed at the end happened to join past 64 KiB, and the fast build
never did. `valgrind --tool=cachegrind --cache-sim=yes` on both builds and a `cg_diff` showed a
libc function present in one build only (+54 M `Ir`, +3.2 M `D1mr`); the padding holdout is still the
first test, and this is the second when it fails. `GLIBC_TUNABLES=glibc.malloc.mxfast=0` confirmed
it by putting both builds at the same time. macOS's allocator has no such step, so the M4 Pro read
no change from either the delta or its fix.

### 10. Attribute the cost before you A/B it — hold one suspect quantity fixed

Rules 1-9 assume you already know what to change. When a performance *issue* names a suspected
cause, that is a hypothesis, not a diagnosis — and implementing its suggested fix before testing
it can mean a large, unnecessary change that does not even address the real term. #1213 and #1301
were both filed with a specific named culprit; both named the wrong one.

When the issue blames quantity A and you suspect quantity B, construct inputs that **hold A
provably constant while varying B**. If the time moves, A is not the term.

#1301 reported `del(.items[(0,1)].foo[])` as O(n^2) and attributed it to the path resolver
emitting `k*n` resolved paths instead of `k`. Holding total elements at 80,000 while widening the
computed key from `k = 2` branches to `k = 512` keeps the resolver emitting exactly 80,000 paths
in every row, while the sibling count within one container falls from 40,000 to 156:

| k   | siblings per container | time  | model `82.5ms + 2.52e-7*(n^2/k)` |
|-----|------------------------|-------|----------------------------------|
| 2   | 40,000                 | 890ms | 890                              |
| 8   | 10,000                 | 289ms | 284                              |
| 32  | 2,500                  | 133ms | 133                              |
| 128 | 625                    |  93ms |  92                              |
| 512 | 156                    |  95ms |  85                              |

A one-parameter model fit every row within ~3%, which located the term (`k*m^2`, the square of the
per-container sibling count) and pointed at the four linear scans responsible. The resolver was
never involved.

Two things this buys that a profile does not:

- **It cannot be argued with.** `sample`/`perf` only observe the window they run in, so "you
  attached too late, the resolver had already finished" is a live objection to a profile. A table
  where the blamed quantity is constant by construction has no such escape hatch.
- **It gives you the shape of the term, and therefore a prediction.** Fitting `a + b*(n^2/k)`
  yielded a floor of ~90ms at 80,000 elements *before any code changed*. The fix landed at 88ms.
  A pre-registered target is much stronger evidence than a number admired afterwards.

Report the fitted model alongside the measurements in the commit message and PR, not just in your
own head — "the model fits all seven widths within 3%" is what makes a diagnosis reviewable.

### 11. Attribute an allocation count to call sites — and keep the sampler honest

`examples/alloc_probe_3022.rs` says how many allocator calls one evaluation makes; it cannot say
where they come from. `examples/alloc_sites_3728.rs` can: it records a backtrace for every
`period`th allocator call inside the counted window and groups the samples by their first few
`succinctly::` frames. #3728 found its attribution this way.

```bash
CARGO_PROFILE_RELEASE_DEBUG=1 CARGO_PROFILE_RELEASE_LTO=off CARGO_PROFILE_RELEASE_CODEGEN_UNITS=16 \
CARGO_TARGET_DIR=target/sites \
    cargo build --release --example alloc_sites_3728
target/sites/release/examples/alloc_sites_3728 <file.json> '<query>' [period=37] [frames=3]
```

On #4157's row, `[.[] | path(.[])?] | length` over 2,000 integers (`frames=1`), it reports
`allocs=14013` (`alloc_probe_3022`: 14,014) and six sites: 28.6% in `error::describe_with` and
14.3% each in `cannot_iterate_with`, `PreviewSink::new`, `PathTrail::root`,
`OwnedValue::from_number_literal` and `strip_insignificant_leading_zero_and_plus` — the message
formatting an outer `?` then drops, 7 allocations per member. Three properties of the tool matter
when you read a result:

- **Build it for attribution, not for timing.** The shipped profile (fat LTO, one codegen unit, no
  debug info) gives no `file:line`, and a callee inlined into its caller is not a frame, so its
  allocations are attributed to the caller. Use the build above in a separate `CARGO_TARGET_DIR`;
  its counts can differ slightly from the shipped binary's, so take the headline number from
  `alloc_probe_3022` and use the sampler only for the *shares*.
- **The re-entrancy guard is checked before the sampling counter advances.** Capturing a backtrace
  allocates. If those calls advance the counter too, `allocs` is inflated — 255,740 against 14,013
  on the row above — and the samples lock onto the phase the counter lands on after each capture:
  at period 37 two of the six sites take 99.9% of the samples (`describe_with` 66.6%,
  `cannot_iterate_with` 33.3%), at period 101 four sites take about 25% each, and with the guard
  first the shares stay within a point of 28.6/14.3% at every period. Two cheap checks that the sampler is sound: `allocs`
  is within a call or two of `alloc_probe_3022`'s count (14,013 against 14,014 above; the probe also
  renders the answer), and `period=1` returns one sample per allocation (`samples == allocs`) with
  the same shares as `period=37`.
- **Pick a prime period, and read two.** A pattern that repeats every `k` allocator calls is
  sampled at a fraction of its sites when the period shares a factor with `k` (the row above
  allocates seven times per element: `period=7` or `14` puts 100% of the samples on
  `PreviewSink::new`). Agreement between two coprime periods is the evidence; one period agreeing
  with itself is not.

### 12. Pair A and B over seeded layouts before calling a difference at equal `Ir` (#7960)

Rule 9's padding holdout tests one placement. #7933 needed the distribution instead. Its release
candidate read +10-12% slower on the 7950X's `strings_upcase`, with instruction counts flat and an
interleaved A/A' control that passed, and one A/B could not say how much of that was the change.

The fix is to link each side again under N seeded layouts and pair them seed by seed. The
link-order wrapper takes the seed (`scripts/link-order/link.py`, "Measurement builds only"):

- `SUCCINCTLY_LINK_SAVE_DIR=<dir>` on the release build keeps the link, so
  `scripts/link-order/relink.py <dir> <out>/succinctly --seed N` links the same objects again in
  seconds. With no seed, the re-link is cargo's binary again: byte for byte on Linux, and on macOS
  identical code with a larger `__LINKEDIT`.
- A seed perturbs the layout. `--mode pad` is lld's `--randomize-section-padding=N`, which keeps the
  order and is the Linux default. `--mode shuffle` is a seeded permutation of the ordered block,
  which stays first; it is the only mode on macOS, where ld64 has no padding option.
  Shuffle seeds cannot judge a change to the order itself, such as a regenerated `symbols.txt`,
  since they permute the very block being compared. Judge one with padding seeds on Linux, and on
  macOS with an interleaved A/A'/B, where A' is cargo's own A binary and A its unseeded re-link
  (#8073).
- `SUCCINCTLY_LINK_ORDER_LIST=<tree>/scripts/link-order/symbols.txt` links an older commit's
  objects with that commit's own list. Set it, and point `CARGO_TARGET_<TRIPLE>_LINKER` at this
  branch's `scripts/link-order/cc`, when the trees being compared predate these variables.
- `scripts/layout-ab.py` runs every binary once per repetition, in a shuffled order, behind the
  output and exit gate. It reports the plain A/B of the unseeded links, each side's spread over
  its seeds, the paired `B.sK / A.sK - 1` with a 95% t interval, and each side's seeds against its
  own unseeded link, flagging a pair whose sides disagree there by more than `--max-gap`.

```bash
# each side: one release build that keeps its link
SUCCINCTLY_LINK_SAVE_DIR=$PWD/save-A cargo build --release --features cli,simd,regex,serde
for s in 1 2 3 4 5 6 7 8; do
  scripts/link-order/relink.py save-A bins/A.s$s/succinctly --seed $s   # and the same for B
done
scripts/layout-ab.py --row strings_upcase --input strings-10mb.json --reps 15 \
  --bin A=bins/A/succinctly --bin B=bins/B/succinctly \
  $(for s in 1 2 3 4 5 6 7 8; do printf -- '--bin A.s%s=bins/A.s%s/succinctly --bin B.s%s=bins/B.s%s/succinctly ' $s $s $s $s; done)
```

On #7933's pair, A = `e43c3f9c4` and B = `6362c4bc4`, with C = A plus a planted extra pass in
`ascii_upcase` (+2.80% `Ir`), measured on the 7950X, `strings_upcase`, 8 padding seeds:

| Size   | A/A'   | Plain B/A | Paired B/A     | Paired C/A     | A over its seeds (range) |
|--------|--------|-----------|----------------|----------------|--------------------------|
| 1 MB   | +1.29% | +4.70%    | +0.20% ± 2.19% | +2.94% ± 0.85% | 4.66%                    |
| 10 MB  | +1.02% | +5.83%    | +0.88% ± 2.41% | +3.94% ± 0.88% | 5.00%                    |
| 100 MB | -0.47% | +5.14%    | +1.24% ± 2.27% | +4.08% ± 0.85% | 4.51%                    |

- The plain A/B, with its control passing, calls B a 5-6% regression. Paired over the layouts, B's
  interval includes 0 on every row, and its value per seed runs from -3.9% to +4.4%. That is
  placement.
- The planted cost's interval excludes 0 on every row, while the plain A/B under-reads it.
- Shuffle seeds tell the same story on this row. On an Apple M4 Pro, with shuffle seeds only, the
  planted cost read zero on the `-s` rows it never runs on and was detected on both
  `strings_upcase` rows.

**How many seeds.** Every subset of the 8 seeds was re-analysed. With 4 padding seeds or 6 shuffle
seeds, every subset already found the planted cost. At 8, the interval is ±0.85-1.4% on these rows
and no subset flagged B. Use 8. Rows under about 5 ms stay unreadable either way, as rule 2
already says.

**A runtime switch is the one-binary A/B (#7961).** When the change ships behind a switch, time one
binary against itself: `--bin P=... --bin P0=... --env P:SWITCH=1 --env P0:SWITCH=0`, plus the
seeded copies of each. Set the switch in both arms at equal length, never present against absent:
the environment's size moves the initial stack. On the reader prototype, that difference alone read
-2.00% on one row of one binary, and `=1` against `=0` brought it to +0.61%. The harness warns when
two compared arms differ that way.

**When the two readings disagree beyond placement (#8087).** The harness also reports each arm's
seeded links against its own unseeded link, and the gap between the two arms, which is about paired
minus plain. A gap of a few percent is placement the seeds remove: that is the table above, where B's
own link read 5% slow. Past `--max-gap` (10% by default, above the 4.5-6.4% placement alone moved one
binary in #7960) the row is reported `UNRESOLVED`, and neither reading is a result. On terminus,
`re_match_g` at 100 MB once read plain -9.29% and paired +12.84%: B's four pad seeds all sat 23.6%
over B, A's within 1% of A, while the same pair's 10 MB cell (plain and paired) and its M4 Pro
cells put the change at -5% to -9%. Rebuilt twice, the commit showed it once at 10 MB instead and
once not at all, so it belongs to one build or run, not to a seed; its cause is unknown, and
[the next section](#when-layout-abpy-reports-unresolved-8087) is what to do when the flag fires
again. Across 192 cells of the ADR-0031 runs, the arms' gap exceeded 10% in that cell only. A row
whose two arms' seeds sit together far from their own links (both +23% in another run of the same
row) is not flagged, since the pairing cancels it.

**What it does not cover.** Padding and shuffling are two ways of moving code, not every way a
change moves it: a change that moves the hot block itself, or its alignment against large pages,
may fall outside both. The result is the change's effect averaged over layouts, not its effect in
the one layout that ships.

#### When `layout-ab.py` reports UNRESOLVED (#8087)

The one case so far was never explained: by the time it was studied its binaries had been deleted,
and two later builds of the same commit, in other directories, did not show it. #8087 was closed
on this section, so the next time the flag fires, the binaries in hand are the reproducer. Work
through these steps before cleaning up.

1. **Report neither reading for the row.** List it as unresolved with its plain figure, its paired
   figure and the gap. The run's other rows stand.
2. **Keep the binaries.** Copy every binary of the cell, and the saved links
   (`SUCCINCTLY_LINK_SAVE_DIR`), somewhere no cleanup step removes, and say where in the issue
   (step 8). In #8087, rebuilding the same commit lost the effect twice.
3. **Re-run the cell with the same binaries** and another `--order-seed`. On Linux, also check
   with `cmp` that the slow arm's unseeded link is byte-identical to
   `scripts/link-order/relink.py <save-dir> <out>` with no seed, as the method expects.
   - If the flag clears, it came from the run, not the files. Record the box's state (other jobs,
     load, uptime) in the issue and stop.
   - If it holds, the files carry it. Go on.
4. **Find the odd binary.** The arm whose seeds-over-own-link figure is far from 0 is the one that
   moved. Within it, either its unseeded link is the outlier and its seeds agree with each other
   (#8087's case), or one seed is. From here on, time that binary against one normal binary of
   the same arm, interleaved, and nothing else.
5. **Copy test.** `cp` the slow binary to a new file and time the copy against the original.
   The bytes are the same but the file's pages are new in the page cache. If the copy is fast, the
   cause is where the file's pages landed, not its code. This was one of #8087's two open suspects,
   and it takes a minute.
6. **Instruction counts.** Count both binaries with `valgrind --tool=cachegrind` (or
   `scripts/perf-ab.py`). If `Ir` is equal, the difference is microarchitectural, as rule 9 reads
   it. If `Ir` differs, the binaries do not run the same code, which a relink should never cause.
   Compare their sections (`readelf -SW`) and symbols (`nm -n`).
7. **Counters and placement.**
   - Linux: `perf stat -r 5 -e cycles,instructions,branch-misses,L1-icache-load-misses,iTLB-load-misses`
     on both. terminus is a WSL2 VM (`uname -r` ends in `microsoft-standard-WSL2`) whose guest
     does expose the hardware counters, but there is no system `perf` and no root to install one.
     Use `~/.local/bin/perf`, a 6.18.0 build with no libelf, built for this in 2026-11. `perf stat`
     is unaffected. `perf report` prints file offsets instead of function names, which
     `addr2line -f -e <binary>` resolves, since the release profile does not strip. At `perf_event_paranoid` 2, add `:u` to
     each event, and `perf list` names Zen 4's own events (`ic_*`, `op_cache_*`, `bp_*`) for the
     op cache and the branch predictor. `valgrind --tool=cachegrind --cache-sim=yes` simulates
     I1, D1 and LL misses at each binary's real addresses, but not the op cache or the branch
     predictor.
   - macOS: `xcrun xctrace record --template "CPU Counters" --launch -- <binary> jq ...`.
   - Placement: take the hottest symbols from a profile and compare their addresses modulo 32, 64
     and 4096 between the slow and the normal binary (`nm -n`). For a regex row, include
     Oniguruma's tables (`OnigEncAsciiCtypeTable`, `EncLen_UTF8`, `CR_Word`). In #8087 those were
     32-byte aligned in every binary.
8. **File an issue** that names #8087. Give the cell (row, input size, box, mode), each arm's
   seeds-over-own-link figure, where the binaries are kept, and what steps 3 to 7 found.

Already ruled out in #8087, so not worth re-checking on the same evidence:

| Candidate                                       | Evidence                                                                                    |
|-------------------------------------------------|---------------------------------------------------------------------------------------------|
| The relink is not cargo's binary                | The unseeded relink was byte-identical to cargo's link                                      |
| Paging, RSS or THP                              | Peak RSS, minor and major faults and context switches were equal across all six binaries    |
| Padding undoes the link-order packing           | lld keeps the order and pads about 1.5 KB across the 1,512 ordered functions                |
| Hot Oniguruma tables straddle a line or a page  | All 32-byte aligned; one relink of the eight put one table across a page                    |
| One seed, or pad mode itself                    | Four seeds were slow by the same 24-26%, and the same seeds were normal in the next build   |

Two suspects remained open. One is the page-cache placement of a freshly written binary, which
step 5 tests. The other is the build directory, which changes symbol hashes and the embedded path
bytes, so a rebuild elsewhere is a different binary. To test it, build the commit twice in one path
and once in another, check with `cmp` which outputs are identical, and time them.

### Building both halves on a remote box

A source-only tarball plus a reverse patch of the commit under test is enough, with no pushing:

```bash
git diff HEAD <commit>~1 -- <changed files> > /tmp/revert.patch
tar czf /tmp/src.tgz --exclude=target --exclude=.git --exclude=data \
    Cargo.toml Cargo.lock src benches tests scripts        # ~770 KB
# remote: build HEAD -> succ-after; patch -p1 < revert.patch; build -> succ-before
```

Under `ssh -o BatchMode=yes` the login profile is not read, so prepend
`export PATH="$HOME/.cargo/bin:$PATH"` in the remote script (or use `bash -lc`).

---

## Interpreting Results

### Understanding Criterion Output

```
test bench_name ... bench:  1,234 ns/iter (+/- 56)
                              ^^^^^           ^^^^
                              mean           std dev
```

**Key metrics**:
- **Mean**: Average time per iteration
- **Std dev**: Standard deviation (lower = more consistent)
- **Throughput**: MiB/s, GB/s (for data-processing benchmarks)
- **Speedup**: Relative to baseline (e.g., 1.5x, 2.0x)

### Performance Expectations

#### Core Operations (x86_64 Zen 4)

| Operation | Expected Performance | Notes |
|-----------|---------------------|-------|
| rank1 | ~1-2 ns | O(1) with 3-level directory |
| select1 | ~10-20 ns | O(log n) binary search + scan |
| find_close | ~5-10 ns | O(1) with RangeMin |
| popcount (hardware) | ~1-2 ns | Single instruction |
| popcount (portable) | ~10-15 ns | Broadword algorithm |

#### Parsing Throughput (x86_64 Zen 4)

| Parser | Expected Throughput | Notes |
|--------|---------------------|-------|
| JSON (PFSM) | 800-900 MiB/s | Table-driven |
| YAML (oracle) | 250-400 MiB/s | Context-sensitive |
| DSV (API iteration) | 85-1676 MiB/s | Depends on pattern |
| DSV (parse only) | 1.3-3.7 GB/s | Index building |

#### Comparison Benchmarks (Expected Speedups)

| Benchmark | Expected Speedup | vs |
|-----------|------------------|-----|
| jq (x86_64) | 1.1-2.6x | System jq |
| jq (ARM) | 1.0-2.9x | System jq |
| yq (x86_64) | 7-27x | System yq |
| yq (ARM) | 1.3-9.9x | System yq |

### When to Investigate

**Investigate regressions when**:
- Core operations >10% slower than baseline
- End-to-end >5% slower than baseline
- Memory usage >10% higher than baseline
- Speedup vs competitors drops >20%

**Common causes**:
- Branch mispredictions (check with `perf stat`)
- Cache misses (check with `perf stat`)
- Memory bandwidth saturation
- Compiler regression (try different rustc versions)
- System load (ensure clean benchmark environment)

### Micro-Benchmark vs End-to-End

**Critical lesson**: Micro-benchmark wins don't always translate to real-world gains.

**Examples of misleading micro-benchmarks**:
- **P2.8 (SIMD Threshold Tuning)**: +2-4% micro, **-8-15% end-to-end** ❌
- **P3 (Branchless Character Classification)**: +3-29% micro, **-25-44% end-to-end** ❌
- **P2.6 (Software Prefetching)**: Looked promising, **-30% end-to-end** ❌

**Always validate with end-to-end benchmarks** before claiming an optimization works.

---

## Updating Documentation

### When to Update Docs

**Required**:
- After implementing optimization (document in `docs/parsing/yaml.md` or `docs/optimizations/`)
- Before release (update `docs/benchmarks/*.md` if significant changes)

**Optional**:
- After micro-optimizations (if <5% improvement)
- During exploration (use `docs/plan/` for proposals)

### Which Files to Update

#### 1. Optimization Phase Results

**File**: `docs/parsing/yaml.md` (or `docs/parsing/json.md`, `docs/parsing/dsv.md`)

**When**: After implementing an optimization phase

**Format**:
```markdown
### P#: Optimization Name - ACCEPTED ✅ / REJECTED ❌

**Goal**: Brief description of what you tried to optimize

**Approach**: Implementation details

**Benchmark Results** (Platform Name, Date):

| Benchmark | Before | After | Improvement |
|-----------|--------|-------|-------------|
| test/100  | 123µs  | 100µs | **-18.7%** (1.23x faster) |

**Key Findings**:
- Bulleted summary
- Include why accepted/rejected

**See Also**: [yq.md](../benchmarks/yq.md) for end-to-end results
```

#### 2. End-to-End Comparison Results

**Files**: `docs/benchmarks/jq.md`, `docs/benchmarks/yq.md`, `docs/benchmarks/dsv.md`

**When**: Before major releases or after significant optimizations

**Format**: Follow existing table format:

```markdown
### Platform Name (CPU Details)

| Size      | succinctly   | competitor   | Speedup       | succ Mem | comp Mem | Mem Ratio |
|-----------|--------------|--------------|---------------|----------|----------|-----------|
| **1MB**   |   20.5 ms    |  111.2 ms    | **5.4x**      |   10 MB  |   82 MB  | **0.12x** |
```

**Include**:
- Platform details (CPU model, OS, SIMD features)
- Date of benchmark run
- Tool versions (jq/yq version)
- Speedup and memory ratio

#### 3. Cross-Parser Comparison

**Files**: `docs/benchmarks/cross-language.md`, `docs/benchmarks/rust-parsers.md`

**When**: After major changes to JSON parsing or before releases

**Format**: Follow existing table format with all parsers in same table

#### 4. Benchmark Inventory

**File**: `docs/benchmarks/inventory.md`

**When**: Adding new benchmark reports or reorganizing docs

**Update**: Add new sections to the inventory index

### Versioning and Dating

**Always include**:
- **Date**: When benchmark was run (e.g., "2026-01-17")
- **Platform**: CPU model and OS version
- **Tool versions**: For comparison benchmarks (jq-1.6, yq v4.48.1)
- **Build flags**: Any special RUSTFLAGS or features, and — for an A/B comparing two binaries —
  which release profile built each side (see [A/B Benchmarking Method § 9](#ab-benchmarking-method),
  #1587). Since #2603 a plain `cargo build --release` is `codegen-units=1`, `lto="fat"`; a binary
  built from a tree older than that is default `codegen-units=16`, which can add its own
  ±10-27% independent of the change being measured, so say which.

**Example**:
```markdown
**Date**: 2026-01-17
**Platform**: AMD Ryzen 9 7950X (Zen 4, x86_64)
**OS**: Linux 6.6.87.2-microsoft-standard-WSL2
**Build**: `RUSTFLAGS="-C target-cpu=native" cargo build --release` (codegen-units=1, both sides)
```

### Formatting Tables

Use fixed-width alignment for readability:

```markdown
| Size      | succinctly   | competitor   | Speedup       |
|-----------|--------------|--------------|---------------|
| **1KB**   |    2.5 ms    |   58.8 ms    | **24x**       |
| **10KB**  |    2.6 ms    |   59.9 ms    | **23x**       |
```

**Tips**:
- Bold the size column for emphasis
- Bold speedup numbers that exceed baseline
- Right-align numeric columns
- Use consistent units (ms, µs, ns, MiB/s)

---

## Troubleshooting

### Benchmark Won't Run

#### Error: "No such file or directory"

**Cause**: Missing test data

**Fix**:
```bash
# Generate all test data
cargo run --release --features cli -- json generate-suite
cargo run --release --features cli -- yaml generate-suite
cargo run --release --features cli -- dsv generate-suite
```

#### Error: "Command 'jq' not found"

**Cause**: Comparison benchmarks require system tools

**Fix**:
```bash
# Ubuntu/Debian
sudo apt-get install jq

# macOS
brew install jq

# For yq
sudo wget https://github.com/mikefarah/yq/releases/latest/download/yq_linux_amd64 -O /usr/local/bin/yq
sudo chmod +x /usr/local/bin/yq
```

#### Error: "Benchmark takes too long"

**Cause**: Large file benchmarks (100MB+) can take 10+ minutes

**Fix**: Use `--quick` flag or filter to smaller sizes
```bash
cargo bench -- --quick
cargo bench -- "1mb"  # Only 1MB files
```

### Inconsistent Results

#### High Standard Deviation

**Causes**:
- System load (other processes running)
- Thermal throttling
- Power management

**Fix**:
```bash
# Close other applications
# Disable CPU frequency scaling (Linux)
sudo cpupower frequency-set --governor performance

# Run with higher sample size
cargo bench -- --sample-size 100
```

#### Results Vary Between Runs

**Causes**:
- Cache state differences
- Memory allocator non-determinism
- Background processes

**Fix**:
- Run multiple times and average
- Use `--warm-up-time` for longer warm-up
- Check for background processes (`top`, `htop`)

### Cross-Parser Benchmark Issues

#### Error: "Failed to parse with simd-json"

**Cause**: simd-json requires mutable input

**Fix**: Already handled in `bench-compare`, but verify test data is valid JSON

#### Memory Measurements Don't Match Docs

**Cause**: Allocator differences or OS differences

**Fix**: Use tracking allocator in `bench-compare` (already implemented)

### CI Benchmark Failures

#### Timeout

**Cause**: Benchmark takes too long on CI runners

**Fix**: Reduce sample size or filter benchmarks in `.github/workflows/ci.yml`

#### Artifact Upload Failed

**Cause**: File size too large or network issue

**Fix**: Use `--noplot` to skip graphs, check file size

---

## Advanced Topics

### Profiling with Perf

```bash
# Build with debug symbols
cargo build --release

# Record profile
perf record --call-graph=dwarf ./target/release/succinctly jq '.users[]' large.json

# Analyze
perf report
```

### Flame Graphs

```bash
# Install flamegraph
cargo install flamegraph

# Generate flame graph
cargo flamegraph --bench yaml_bench -- --bench
```

### Comparing Multiple Baselines

```bash
# Save baseline before optimization
git checkout main
cargo bench -- --save-baseline main

# Implement optimization
git checkout feature-branch

# Compare
cargo bench -- --baseline main
```

### Custom Benchmark Filters

```bash
# Multiple patterns (OR)
cargo bench -- "rank1|select1"

# Case insensitive
cargo bench -- "(?i)RANK"

# Exclude pattern
cargo bench -- --skip "100mb"
```

---

## See Also

- [docs/benchmarks/inventory.md](../benchmarks/inventory.md) - Complete benchmark report index
- [docs/benchmarks/README.md](../benchmarks/README.md) - Benchmark results overview
- [docs/guides/developer.md](developer.md) - General development workflow
- [docs/guides/release.md](release.md) - Release process (includes benchmark requirements)
- [docs/optimizations/history.md](../optimizations/history.md) - Optimization history and lessons learned
