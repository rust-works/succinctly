# Wiki Ingestion Log

Tracks updates to the knowledge wiki pages in `docs/`.

## 2026-12-14 — Full-stack `succinctly jq` optimization series (#8850–#8871)

**Sources ingested:**
- Merged optimization PRs #8850, #8852, #8854, #8855, #8857, #8858, #8861, #8862, #8866, #8868, #8870, and #8871 (`2453f0419` to `b6d2195e2`)
- `src/json/simd/step.rs` (`build_semi_index_standard_64`), `src/json/simd/neon.rs`, `src/json/simd/avx2.rs`, `src/jq/value.rs` (inline SSO `SharableLiteral`), `src/jq/eval.rs` (`fold_env`), `src/jq/json_fast.rs`, and `src/bin/succinctly/jq_runner.rs`
- Interleaved A/A'/B cumulative benchmarks (`2453f0419` vs `7eca99981`, 19 workloads x 7 reps) on Apple M6 (ARM64 macOS, 17/19 readable rows, 1.788x geomean) and AMD Ryzen 9 7950X (x86_64 Linux via `terminus` under exclusive `benchlock.py`, 16/19 readable rows, 1.841x geomean)

**Pages updated:**
- [parsing/json-index.md](parsing/json-index.md) — documented #8858 (NEON `STEP_TABLE`, fused BP build, 0-alloc 1-word BP, canonical identity echo) and #8870 (64-byte bit-parallel SIMD/CLMUL Standard Cursor kernel in `src/json/simd/step.rs`)
- [optimizations/simd-strategy.md](optimizations/simd-strategy.md) — added PCLMULQDQ to the Platform Support table and updated the JSON SIMD section for #8870 and #8850
- [reference/jq-evaluator.md](reference/jq-evaluator.md) — added optimization milestones summary for #8850–#8870 and the cumulative cross-architecture benchmark table

## 2026-11-23 — The bug-hunting guide covers the hunt's second round

**Sources ingested:**
- The second round's hunters' reports (five territories), the coordinator's log, the filing log (issues to #7815) and
  the issue states on GitHub, the briefs' added rules, the A/B timing reports of the branches timed in the round, the
  attribution of the M4 Pro's 1 MB rows, the mid-way `dev compare jq --full` run, the fourth integration and
  verification passes, the AVX2 pass and the shipped-text audit
- `src/bin/succinctly/jq_runner/window.rs` (`WINDOW_BYTES`, the `min_windowed_*_bytes` thresholds, the debug window's
  limits) and `tests/common/small_window.rs`

**Pages updated:**
- [guides/bug-hunting.md](guides/bug-hunting.md) — the second round: headline counts as of 2026-11-23 00:45 UTC, the
  strategies that paid off (builtin families, split files by unopenable files, terminals and devices through a
  pseudo-terminal, debug against release, call-heavy grids and def DAGs, attribution by holding one quantity
  constant, three-way upstream suites with stderr), the round's coverage map and the updated never-covered list, new
  harness rules, the timing pass and its acceptance policy with the round's scoreboard, what the CI perf guard does
  not see, regressions from the hunt's own fixes, shipped-text rules, permission boundaries, hand-over, and the
  stopping rules as applied; the window thresholds corrected to the 256 KiB window
- [guides/developer.md](guides/developer.md) — the window is 256 KiB since #7412, and the debug window's range is 8192
  to 262144

## 2026-11-23 — A guide to differential bug hunting

**Sources ingested:**
- The briefs, filing log, verification passes (on `main` at `41642530`, `b7e58eb2a` and `47c652241`), integration
  passes, A/B timing reports and hunters' reports of the 2026-11-21/22 `succinctly jq` bug hunt (issues #7425 to #7700)
- [ADR-0018](adrs/adr-0018.md), [compliance/jq/limitations.md](compliance/jq/limitations.md) (structure),
  [comparison/jq/README.md](../comparison/jq/README.md), [guides/benchmarking.md](guides/benchmarking.md) and
  [guides/developer.md](guides/developer.md)

**Pages updated:**
- [guides/bug-hunting.md](guides/bug-hunting.md) — new: what counts as a finding and the reference rule (jq 1.7.1,
  with jq 1.8.2 where upstream fixed a bug), the known-set check, the strategies with their yields, a coverage map of
  what was hunted, what was clean and what was never covered, the harness rules, the path from finding to merged fix,
  coordinating several agents, and a checklist for the next hunt
- [guides/README.md](guides/README.md) and [index.md](index.md) — link the guide

## 2026-11-11 — A write holds no tree for the parts of a document that say nothing (issue #6880)

**Sources ingested:**
- `src/jq/eval_generic.rs` (`CommentTree::collapse_if_silent`, `to_owned_with_comments_pruned`) and
  `src/bin/succinctly/yq_runner.rs` (`reconcile_presentation_at_depth`, the snapshot's gate): interleaved
  release A/B against `main` @ `13def7c58` on a Ryzen 9 7950X and an Apple M4 Pro, peak RSS and wall time
  at 20 and 100 MiB over `users`, `comprehensive`, `nested` and the shapes that cannot collapse

**Pages updated:**
- [plan/yq-memory-optimization.md](plan/yq-memory-optimization.md) — "The two trees shrank as #6880": the
  rule, the gate, the measurements and the first version's 30% slowdown on the 7950X

## 2026-11-10 — The yq memory plan's unlanded phases are decided (issue #5865)

**Sources ingested:**
- `docs/plan/yq-memory-optimization.md` against `main` @ `f2535c855`: peak RSS of M1, M4 and a
  whole-document write at 20 and 100 MiB on a Ryzen 9 7950X and an Apple M4 Pro, DHAT attribution of
  the peak on the 7950X, and `succinctly jq` as the streaming control for M1
- `src/bin/succinctly/output.rs` (`format_json_impl`), `src/bin/succinctly/yq_runner.rs` (the
  `all_results` collection) and `src/jq/eval_generic.rs` (`CommentTree`, `NodeMeta`)

**Pages updated:**
- [plan/yq-memory-optimization.md](plan/yq-memory-optimization.md) — a "Phase decisions" section with
  the measurements: M1 is #6813, M4 is #6814 (the printer, not `to_json`), M5 and M6 are not pursued,
  and the presentation tree (#6815) is the largest term of a YAML-output write; archived in place
- [plan/README.md](plan/README.md) — the plan moves from Live to Archived Plans as a Snapshot

## 2026-11-05 — The owned front doors answer `map(.field)` (issue #6122)

**Sources ingested:**
- `src/jq/eval.rs` (`eval_owned_map_projection`, `owned_state_expr_shape`) and the A/B recorded in
  PR #6191: `.users |= map(.age)` on a 74 MB `users` document, Ryzen 9 7950X 1583 ms to 986 ms
  (0.80x to 1.28x of jq 1.7.1) and Apple M4 Pro 820 ms to 423 ms (0.92x to 1.79x)

**Pages updated:**
- [reference/jq-evaluator.md](reference/jq-evaluator.md) — the list of stages that answer from the
  owned tree gains `map` of static steps, and says what it does for `|=`

## 2026-11-02 — Audit of docs/plan/: archive finished plans in place (issue #5847)

**Sources ingested:**
- Every file in `docs/plan/`, each checked against the state of the issues it tracks and the
  code it names (`git grep`), and the inbound links to each from source, tests, scripts and docs
- `lychee.toml`: the link checker reads only `**/*.md`, so a move would break the ~48 references
  from `.rs`, test and script files unchecked, including an error message in `src/jq/eval.rs`

**Pages updated:**
- [plan/README.md](plan/README.md) — every plan indexed (nine had no row), statuses corrected, a
  Live/Archived split, and the archive-in-place rule
- Status lines added or corrected in [plan/jq.md](plan/jq.md), [plan/yq.md](plan/yq.md),
  [plan/dsv.md](plan/dsv.md), [plan/m2-benchmark-improvements.md](plan/m2-benchmark-improvements.md),
  [plan/compact-index-investigation.md](plan/compact-index-investigation.md),
  [plan/issue-3025-spike.md](plan/issue-3025-spike.md), [plan/issue-3025-results.md](plan/issue-3025-results.md),
  [plan/jq-lazy-map-select.md](plan/jq-lazy-map-select.md) and
  [plan/jq-path-trackability-deferral.md](plan/jq-path-trackability-deferral.md) (both said "design
  only, not implemented"), [plan/jq-alt-retry-stash-audit.md](plan/jq-alt-retry-stash-audit.md) and
  [plan/yq-memory-optimization.md](plan/yq-memory-optimization.md) (M2 was still "Pending")
- [plan/jq-path-mode-interpreter-spike.md](plan/jq-path-mode-interpreter-spike.md) — the `path_spike`
  file, dev command and script names it cited now point at their `path_mode` successors
- [parsing/yaml-simd-build-matrix.md](parsing/yaml-simd-build-matrix.md) — moved from
  `plan/simd-features.md`: a current reference page, not a plan
- Deleted, with no inbound links and nothing recorded only in them: `plan/documentation-refactor.md`,
  `plan/optimization-docs-plan.md`, `plan/generic-eval-refactor.md`, `plan/issue-3025-implementation.md`

## 2026-11-02 — The optimization log leaves CLAUDE.md (issue #5846)

**Sources ingested:**
- The "Key insights", "Recent YAML optimizations" and "UTF-8 validation optimizations" sections of `CLAUDE.md`,
  checked against the sections each entry links to in [parsing/yaml.md](parsing/yaml.md) and
  [benchmarks/utf8-validate.md](benchmarks/utf8-validate.md)
- The ten performance tables in `CLAUDE.md`, checked against [benchmarks/jq.md](benchmarks/jq.md) and
  [benchmarks/yq.md](benchmarks/yq.md)

**Pages updated:**
- [optimizations/lessons.md](optimizations/lessons.md) — new; the three `CLAUDE.md` sections moved verbatim
- [adrs/adr-0000.md](adrs/adr-0000.md) — an amendment recording the move
- [STYLE_GUIDE.md](STYLE_GUIDE.md) — the benchmark tables live only under `benchmarks/`; `CLAUDE.md` quotes ranges
- [optimizations/README.md](optimizations/README.md), [index.md](index.md), [parsing/json.md](parsing/json.md),
  [parsing/yaml.md](parsing/yaml.md), [plan/cspoppy.md](plan/cspoppy.md) and
  [plan/decode-failure-routing.md](plan/decode-failure-routing.md) — links to the moved entries

## 2026-10-25 — Dynamic path targets run on the path-mode interpreter (issue #5223)

**Sources ingested:**
- `takes_program`, `is_static_target`, `run_program` and `Interp` in `src/jq/path_mode.rs`; the routing in
  `eval_with_cursor_unscoped`, `eval_each_with_cursor_unscoped` and `eval_using_unscoped`
  (`src/jq/eval_generic.rs`) and `eval_owned_with_file_index` (`src/jq/eval.rs`)
- `src/jq/c_builtin_identity.rs`; `OwnedValue::promote_identities` and `jv_identical` in `src/jq/value.rs`

**Pages updated:**
- [reference/jq-evaluator.md](reference/jq-evaluator.md) — a "Path mode: the carried register" section
- [adrs/adr-0026.md](adrs/adr-0026.md) — new; supersedes the register model of
  [plan/jq-path-register-producer-contract.md](plan/jq-path-register-producer-contract.md), now Archived
- [compliance/jq/limitations.md](compliance/jq/limitations.md) — "Dynamic path targets run on the path-mode
  interpreter", and the #3963/#3808 `_modify` retry entry rewritten to jq's behaviour

## 2026-10-21 — The balanced-parentheses section of hierarchical-structures.md described an index `bp.rs` does not have (issue #5036)

**Sources ingested:**
- `BalancedParens`, `build_bp_index`, `find_close`, `find_close_from`, `find_open`, `enclose_indexed`,
  `word_max_excess_rev` and the `build_l1_index_*`/`build_l2_index_*` builders in `src/trees/bp.rs`
- `git log -S l0_max_excess_rev --all -- src`: the reverse max-excess index exists only on the unmerged branch
  `newhoggy/optimise-enclose-and-find_open` (`93963776a`), while its docs commit (`73fdcb2e8`) reached `main`

**Pages corrected:**
- [optimizations/hierarchical-structures.md](optimizations/hierarchical-structures.md) — the "RangeMin
  Structure" section now describes the real per-word / 32-word / 1,024-word min-excess levels and field types
  and the `find_close` state machine; "Indexed find_open" became "find_open and enclose": `find_open` is a
  linear backward scan, `enclose` is indexed (#4102), and the 16-492x reverse-index numbers are marked as
  measured on an unmerged branch. The RangeMax rows of both tables are gone, and Key Lessons 2 ("3-6%") and 6
  ("symmetric operations need symmetric indices") no longer say what the code contradicts; the RangeMin rows'
  `~39%` came from #5026
- [plan/sve2-optimizations.md](plan/sve2-optimizations.md) — "Indexed find_open" moved from the merged
  algorithmic optimizations to a "measured on a branch, not merged" row

## 2026-10-11 — The #3343 prefilter at the other batch sort sites (issue #4169)

**Sources ingested:**
- `any_hash_repeats`, `prefilter_candidates`, `keys_repeat` and `object_keys_repeat` in
  `src/jq/document.rs`; `spans_repeat` in `src/bin/succinctly/jq_runner.rs`
- Interleaved wall-clock A/B with a control and a holdout on an AMD Ryzen 9 7950X and an Apple M4
  Pro over `wide` 2-100 MB, a 1.0-2.0 M-key `keys_unsorted` sweep and arrays of equal
  objects; cachegrind `Ir`; `time -l` instructions retired; peak RSS

**Pages updated:**
- [parsing/json.md](parsing/json.md) — new "The other batch sites (#4169)" subsection of "Key
  Census of a Wide Object (#3343)": which queries reach each site, the shipped results, and why
  `object_keys_repeat` keeps its sort
- [optimizations/README.md](optimizations/README.md) — one row in Notable Failures

## 2026-10-10 — Canonical-echo wide-object key check: table-vs-sort crossover located, table stays (issue #4158)

**Sources ingested:**
- `KeyHashes::has_repeat` in `src/jq/document.rs` and `scan_canonical_object_wide` in
  `src/json/light.rs` (#3333), against a sort-based variant of the same tier
- Interleaved wall-clock A/B (2 runs, 21 reps, plus `--control`) on an AMD Ryzen 9 7950X and
  an Apple M4 Pro over arrays of objects of 17 to 128,000 keys and the `wide` files

**Pages updated:**
- [parsing/json.md](parsing/json.md) — the "Rejected: sort the collected hashes" paragraph of
  "Wide objects: one exactly sized table (#3333)" now carries the located crossover (7950X: from
  64,000 keys, where the table reaches the core's 1 MB L2; M4 Pro: none) and the decision not to
  add a threshold

## 2026-10-09 — Key census: one scan per key, a bitset prefilter instead of the sort (issue #3343)

**Sources ingested:**
- `census`, `repeated_hashes`, `key_hash_and_end_of` and `DistinctKeyCursors::next` in
  `src/jq/document.rs`; `StandardJson::key_raw_unescaped_with_end` in `src/json/light.rs`
- Interleaved wall-clock A/B on an AMD Ryzen 9 7950X and an Apple M4 Pro over `wide` 2-100 MB,
  many-small-objects, `users` and `wide-escaped-keys`; cachegrind `Ir`; `time -l` instructions
  retired; `scripts/perf-guard.py --check` against a base binary

**Pages updated:**
- [parsing/json.md](parsing/json.md) — new "Key Census of a Wide Object (#3343)" section: the cost
  was the second quote scan, not the delimiter checks; the prefilter's results and gate; the
  candidates that lost (sized table, radix partition, gap fast path) with their numbers
- [optimizations/README.md](optimizations/README.md) — two rows in Notable Failures

## 2026-10-09 — Settled vs sink-fed operand chains measured, no change (issue #4132)

**Sources ingested:**
- `settles_both`, `settled_operand_strategy`, `settle_then_replay` in `src/jq/eval.rs` and the
  generic evaluator's `binary_fanout_each_generic`
- Interleaved wall-clock A/B (shipped / analysis disabled / widened rule, plus a control copy) on
  an AMD Ryzen 9 7950X and an Apple M4 Pro, cachegrind `Ir` and D1 misses with a D1-size sweep,
  and `time -l` instructions retired

**Pages updated:**
- [optimizations/jq-settled-operands.md](optimizations/jq-settled-operands.md) — new page: the
  settled path's win on long `def` chains is stack-footprint cache misses, not instructions; the
  rule is left as is
- [optimizations/README.md](optimizations/README.md) — index and rejected-experiments rows

## 2026-10-09 — Canonical-echo wide objects settle in one exactly sized table (issue #3333)

**Sources ingested:**
- `scan_canonical_object` / `scan_canonical_object_wide` in `src/json/light.rs` and
  `KeyHashes::has_repeat` / `SATURATING_KEYS` in `src/jq/document.rs`
- Callgrind line attribution of `KeyHashes::insert`, cachegrind `Ir`, and interleaved wall-clock A/B
  with a never-taking holdout on an AMD Ryzen 9 7950X and an Apple M4 Pro, plus a sort-based
  alternative measured on both

**Pages updated:**
- [parsing/json.md](parsing/json.md) — new "Wide objects: one exactly sized table (#3333)" section:
  the attribution, the table, the layout-band residual, and the rejected sort

## 2026-10-07 — Canonical-echo strings walk a specials mask (issue #3340)

**Sources ingested:**
- `src/util/simd/specials.rs` (new: `SpecialMask`, `classify_64`) and `scan_json_string_span` /
  `canonical_escape_len` in `src/json/light.rs`
- Interleaved wall-clock A/B with a never-calling holdout on an AMD Ryzen 9 7950X and an Apple
  M4 Pro, cachegrind `Ir` and `time -l` instructions retired, over #3168's corpus, the #2608 corpus
  and the generator patterns

**Pages updated:**
- [parsing/json.md](parsing/json.md) — new "Strings over one specials mask (#3340)" section with the
  holdout table and the one residual; the #3168 "nothing ships" line now points to it
- [optimizations/simd.md](optimizations/simd.md) — a block mask beats a per-call SIMD entry when
  queries are dense

## 2026-09-27 — SIMD string skip re-measured and rejected again (issue #3168)

**Sources ingested:**
- The #2608 commit `c74f11a66` (`find_jq_escape`, a jq-table `define_escape_scanner!`), re-applied on
  `60e74bcd9`, with a once-per-string holdout and 0/8/16-byte scalar-prefix variants
- Cachegrind and interleaved wall-clock A/B on an AMD Ryzen 9 7950X and an Apple M4 Pro,
  2026-09-27, over a new corpus: tiny, 4-64-byte strings, escape-dense strings, short-key records,
  plus the #2608 `data`/`users` files

**Pages updated:**
- [parsing/json.md](parsing/json.md) — the #2608 "Rejected" paragraph becomes the #3168 result:
  three measurement tables, the per-call mechanism, and the one-pass follow-up (#3340)
- [parsing/json-index.md](parsing/json-index.md) — pointer wording

## 2026-09-19 — Canonical compact echo fast path documented (issue #2608)

**Sources ingested:**
- `src/json/light.rs` — `JsonCursor::stream_json`'s `// #2608:` block, `canonical_compact_jq_span_end`,
  `scan_canonical_value`, `scan_json_string_span`, `scan_canonical_object`, and their doc comments
  (safety argument, the `raw_bytes()`/`text_range` rescan removal, the UTF-8-decode-to-`from_utf8` split)
- `is_canonical_compact_jq_span_agrees_with_rerender_2608`, `is_canonical_compact_jq_span_fuzz_2608`,
  `canonical_echo_stops_at_the_value_end_2608` (`src/json/light.rs`) and
  `test_canonical_compact_echo_declines_non_canonical_spans_2608`,
  `test_canonical_echo_stops_at_the_root_value_2608`,
  `test_invalid_utf8_in_string_survives_the_echo_gate_2608`,
  `test_ascii_output_still_escapes_through_new_echo_gate_2608` (`tests/jq_cli_tests.rs`) — verified
  each name exists before citing it
- Callgrind and interleaved wall-clock A/B measurements supplied for this task (an AMD Ryzen 9 7950X,
  an Apple M4 Pro, 2026-09-19): gate cost per input byte across the #2919-as-reviewed,
  `text_range`-rescan-removed, and final UTF-8-single-pass revisions; canonical/late-fail/early-fail/
  pretty/`--preserve-input` result rows; the reverted `define_escape_scanner!` SIMD attempt on
  `scan_json_string_span`

**Pages updated:**
- [parsing/json.md](parsing/json.md) — new "Canonical Compact Echo (`-c`, #2608)" section under
  `## Performance`: the mechanism, the gate-cost-per-byte table across three revisions, the
  interleaved wall-clock results table, the rejected SIMD-skip attempt, and two reported-not-built
  follow-ups (`arrays`-shaped late failure, `wide`'s `KeyHashes::insert` tier)
- [parsing/json-index.md](parsing/json-index.md) — new "Optimizations" section linking to the json.md
  section
- `CLAUDE.md` — two new key-insight bullets: an A/B row divergence factor of 3.4x in instructions
  executed made one "+7%" figure describe two rows with opposite root causes; and the echo itself is
  free (0.02 Ir/byte) while the gate is the real cost (32.7 Ir/byte), including a SIMD win on the gate
  that cost 3-9% wall-clock instead

## 2026-07-20 — SVE2 validation path: skip visibility, CI wiring, QEMU script (issue #194)

**Sources ingested:**
- `src/util/simd/sve2.rs`, `src/dsv/simd/sve2.rs`, `src/json/simd/sve2.rs` — remaining silent SVE2
  test self-skips, now routed through `note_simd_skip_unless` (#191 mechanism)
- `.github/workflows/ci.yml` — ARM64 job now pins `SUCCINCTLY_EXPECT_SIMD=neon,sve2,sve2-bitperm`
  (macOS: `neon`) and adds a `SUCCINCTLY_SVE2=1` step covering the JSON SVE2 dispatch
- `scripts/test-sve2-qemu.sh` (new) — local SVE2 validation under `qemu-aarch64 -cpu max` in Docker

**Pages corrected:**
- `CONTRIBUTING.md` (SIMD CI coverage) — ARM row now asserts SVE2 + SVE2-BITPERM; added the
  expectation-pin paragraph and the SVE2 validation-path paragraph (Neoverse runner, JSON dispatch
  step, QEMU script for Apple Silicon)
- [environment-variables.md](reference/environment-variables.md) — `SUCCINCTLY_SVE2` now documents
  how the path is validated; `SUCCINCTLY_EXPECT_SIMD` example covers all three CI legs
- [sve2-optimizations.md](plan/sve2-optimizations.md) — replaced the aspirational `test-arm64-sve2`
  job stub with the actual mechanism

## 2026-07-15 — Rust succinct-library evaluation (issue #47)

**Sources ingested:**
- crates.io + GitHub metadata for `succinct`, `vers-vecs`, `fid`, `bio`, `sucds`, `sux` — versions,
  maintenance status, `no_std` support (verified by compiling, not by reading the attribute)
- `src/bits/` — `bitvec.rs`, `rank.rs`, `select.rs`, `popcount.rs`; the ~25% overhead note at `rank.rs:352-354`
- `src/trees/bp.rs`, `src/json/light.rs`, `src/dsv/index.rs` — coupling that a generic crate cannot supply
- New measurements from `bench-compare/benches/succinct_libs.rs` (Apple M5 Max)

**Pages created:**
- [adr-0011.md](adrs/adr-0011.md) — why succinct structures are built in-crate rather than taken from a crate
- [rust-succinct-libs.md](benchmarks/rust-succinct-libs.md) — rank/select vs vers-vecs, sucds, sux

**Pages corrected:**
- [prior-art.md](architecture/prior-art.md), `CLAUDE.md`, `README.md`,
  [hierarchical-structures.md](optimizations/hierarchical-structures.md) — all claimed the rank directory costs
  ~3% space. That is the Poppy *paper's* figure; succinctly's directory costs ~25% by design
  (`src/bits/rank.rs:352-354`), and a full `BitVec` measures 27.5–47.5% resident. Corrected throughout.

## 2026-07-15 — YAML Test Suite conformance (issue #49)

**Sources ingested:**
- [YAML Test Suite](https://github.com/yaml/yaml-test-suite) at tag `data-2022-01-17` — 402 cases, vendored
- `tests/yaml_test_suite.rs` — the previous 5040-line generated harness (replaced)
- `src/yaml/` — parser, error variants, scalar type resolution
- `src/json/validate.rs`, `src/bin/succinctly/json_validate.rs` — the JSON validation precedent being mirrored
- `src/bin/succinctly/yq_runner.rs` — the two YAML→JSON output paths
- Measured runs of `succinctly yq` against all 402 suite cases

**Pages created:**
- [compliance/yaml/limitations.md](compliance/yaml/limitations.md) — measured YAML Test Suite conformance (load 72.4%, reject 11.7%), unsupported features, the two-output-path divergence, and the rejection of the hybrid-parser proposal

**Pages updated:**
- [index.md](index.md) — new "Specification Compliance" section; the knowledge map previously did not link `compliance/` at all
- [README.md](README.md) — compliance section and "Finding What You Need" entry
- [compliance/yaml/1.2.md](compliance/yaml/1.2.md) — corrected two false claims: that `Null` resolves to null (it does not), and that tags are escaped in output (they are a parse error in block context, silently absorbed in flow context); added the missing breadcrumb
- [parsing/README.md](parsing/README.md) — YAML was described as "Feasibility analysis (not implemented)"; it ships
- [parsing/yaml.md](parsing/yaml.md) — marked §8 "Strict mode only" as superseded (never implemented; contradicted by the measured 11.7% rejection rate) and the phased plan's "Not Supported" lists as historical
- [parsing/yaml-index.md](parsing/yaml-index.md) — added a Validation section mirroring `parsing/json-index.md`

**Corrections to record:**
- The repo claimed to run the YAML Test Suite. It ran a hand-picked 253 of 402 cases with all 64 error cases `#[ignore]`d, 54 of the then-failing cases absent, at least one expectation transcribed wrongly (`4Q9F`), and comparisons made against a test-local converter rather than the shipped one.
- `succinctly yq` has two YAML→JSON implementations that disagree on the *value* of 29 suite cases; `-I 0` silently selects between them.

**Not yet covered (gaps to fill in future ingestion):**
- Scalar type resolution is duplicated across 5 sites in `src/`; the `NULL`/`Null`, hex/octal int, and bare `nan`/`inf` divergences from the 1.2 core schema are recorded but not fixed
- `docs/README.md` and `docs/index.md` still state different yq speedup figures for the same comparison

## 2026-07-15 — Environment variable reference (issue #48)

**Sources ingested:**
- `src/json/simd/mod.rs` — `SUCCINCTLY_SVE2` dispatch, cfg gating, NEON/SVE2 trade-off
- `src/bin/succinctly/jq_runner.rs` — `NO_COLOR`, `JQ_COLORS`, `JQ_LIBRARY_PATH`, `HOME`, `SUCCINCTLY_PRESERVE_INPUT`
- `src/bin/succinctly/yq_runner.rs` — color handling
- `src/jq/eval.rs` — `TZ` parsing, `$ENV`/`env`/`env()`/`strenv()` builtins
- `docs/STYLE_GUIDE.md` — STYLE-0003 (document env-switchable dispatch), STYLE-0004
- Behavior of `jq-1.7.1-apple`, probed directly to establish the compatibility target

**Pages created:**
- [environment-variables.md](reference/environment-variables.md) — all 8 environment-variable entries,
  their accepted values, precedence, and caveats

**Findings folded back into the code:**
- `NO_COLOR=""` wrongly disabled color; the convention and jq both require a non-empty value
- `succinctly yq` ignored `NO_COLOR` entirely
- `JQ_COLORS` was unvalidated, interpolating arbitrary text into an escape sequence
- `SUCCINCTLY_SVE2` was re-read from the environment on every index build

**Not yet covered:**
- `docs/index.md` Core Data Structures table is a concept map, so the reference page is
  deliberately not listed there
- Colored-output layout still differs from jq (reset placement, and jq 1.7's `0;90` default for
  `null` versus succinctly's `1;30`) — pre-existing, not part of issue #48

## 2026-04-07 — Initial wiki creation

**Sources ingested:**
- `docs/architecture/` — all 6 files (README, core-concepts, bitvec, balanced-parens, semi-indexing, prior-art)
- `docs/parsing/` — json.md, yaml.md (first 100 lines), dsv.md
- `docs/optimizations/simd.md` — first 100 lines
- `src/lib.rs`, `src/jq/mod.rs` — public API and module structure
- `CLAUDE.md` — optimization history, CLI reference, feature flags
- Repository exploration — full file tree of docs/ and src/

**Pages created:**
- [index.md](index.md) — Knowledge map entry point with concept graph, paper references, cross-links
- [bitvec.md](architecture/bitvec.md) — BitVec rank/select, Poppy structure, SIMD popcount
- [balanced-parens.md](architecture/balanced-parens.md) — BP tree encoding, RangeMin, generic SelectSupport
- [json-index.md](parsing/json-index.md) — JSON semi-indexing, PFSM, SIMD classification pipeline
- [yaml-index.md](parsing/yaml-index.md) — YAML oracle parser, virtual brackets, P0-P12/O1-O4 optimization history
- [dsv-index.md](parsing/dsv-index.md) — DSV quote handling, prefix XOR, BMI2 toggle
- [jq-evaluator.md](reference/jq-evaluator.md) — jq parser/evaluator, JqSemantics vs YqSemantics, supported syntax
- [simd-strategy.md](optimizations/simd-strategy.md) — Per-module SIMD usage, platform support, lessons learned

**Not yet covered (gaps to fill in future ingestion):**
- Detailed `src/bits/` source analysis (compact_rank.rs, elias_fano.rs)
- Full YAML parsing doc (only first 100 lines ingested; yaml.md is very long)
- `docs/optimizations/` — 10 remaining technique guides
- `docs/getting-started/` and `docs/guides/` — user-facing documentation
- `docs/plan/` — implementation planning documents
- Academic paper PDFs (referenced by URL but not ingested)
- Test suite structure (`tests/`)

- 2026-09-23: Updated the jq evaluator map for #3025's lossless long-number reindex bridge, bounded owned operations, and projected array collection. Sources: `src/jq/value.rs`, `src/jq/eval.rs`, `src/jq/eval_generic.rs`, the #3025 spike and implementation results, and the pinned jq/yq differential checks.
- 2026-10-01: Updated the jq evaluator map for #3439's `select` door on owned values (which stages answer from the tree instead of the reindex bridge) and the attribution that `range/3`'s generic loop is linear. Sources: `src/jq/eval.rs`, issue #3439.
