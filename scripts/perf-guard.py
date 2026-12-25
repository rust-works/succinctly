#!/usr/bin/env python3
"""CI instruction-count regression guard for `succinctly jq`/`yq` (issue #1523).

#1385's two fix commits made `succinctly jq` 2-3x slower on object-heavy input,
landed on `main`, and were found only because someone happened to re-verify an
unrelated, already-deferred perf issue on a pinned bench box a day later --
nothing in CI would have caught it. Wall-clock timing in CI is the wrong
mechanism (shared runners are noisy neighbours; a threshold loose enough not
to flake is loose enough to let a real 2-3x regression through). This script
uses `valgrind --tool=cachegrind` instead: binary instruction-count
instrumentation, deterministic regardless of what else the runner is doing,
so a real 2-3x work increase shows up as a 2-3x instruction-count increase and
a 5% threshold is meaningful rather than aspirational.

Two modes (both require --arch, since instruction counts are architecture-
specific -- different ISA, different codegen -- so the baseline file holds
one set of counts per arch, not one shared set):

    scripts/perf-guard.py --binary target/release/succinctly --arch x86_64 --check
        Measure the fixed query/shape matrix below, compare each against
        that arch's entry in the committed baseline
        (tests/data/perf-guard-baseline.json), and fail (exit 1) if any
        drifts by more than --threshold percent.

    scripts/perf-guard.py --binary target/release/succinctly --arch x86_64 --update-baseline
        Re-measure and overwrite that arch's entry in the baseline file. Run
        this deliberately, with a stated reason in the commit message --
        never automatically -- or the guard silently ratchets and stops
        catching anything (the exact failure mode this issue was filed to
        prevent). `--arch` must match one of ci.yml's `perf-guard` matrix
        names (currently `x86_64`, `ARM64-Linux`) for the CI job to find it.

`--check` also accepts `--baseline-binary PATH` in place of the default
`--baseline FILE`: instead of comparing against the checked-in JSON, it
measures a second binary (also generated fresh, same as `--binary`) and
compares against that (issue #1582). ci.yml's `perf-guard` job uses this on
`pull_request` runs, building `--baseline-binary` from the PR's own
`git merge-base` -- see "Why a baseline binary, not just the file" below.

The query/shape matrix is #1523's own "minimum viable set": #1514's two
regressions were complementary and each was invisible to the other's own
signal (one showed only in a `wide`-shaped `keys_unsorted` query, the other
only in a plain `.` identity query and would have looked like an *improvement*
under `keys_unsorted` alone) -- so this covers both queries against both a
`wide` (many top-level keys, no nesting) and a `users` (typical small-record)
shape, plus an `arrays` shape (no objects, isolates whether a regression is
object-specific) and one `yq`-mode query (the shared evaluator's cost is
otherwise unverified in yq mode at all) -- #2655 adds a second yq-mode row,
see below.

#2655 added a second class the original set missed entirely: every query
above it reads only, so none exercised the write/path machinery at all --
`del()`/`=`/`path(...)` and an `as` binding route through one of *two*
walkers depending on shape (`needs_path_prepass`, `src/jq/eval.rs`): a
plain `Identity`/`Field`/`Index`/`Slice`/`Iterate` chain (nested under
`Pipe`/`Paren`/`Optional`) takes the single-path walkers (`walk_path`/
`set_path`/`set_path_steps`/`update_path`/`delete_at_path`); anything else
-- a computed key, a `Comma`, or a control-flow shape like `select`/`as`/
`..`/`if` -- needs `resolve_node`/`resolve_node_sink` first. A regression
confined to either was invisible before this issue (#2042's own +21-33%,
the incident that exposed the gap, was in `resolve_node_sink`'s own
`as`-binding/frame-witness machinery). `users_del_select` (a `select`),
`users_del_bound_select` (an `as` binding, #2042's own shape) and
`users_update_select` (`|=` over the same `select`-shaped target, #2905)
exercise `resolve_node`/`resolve_node_sink`; `users_assign_scores`/
`users_path_walk` are plain field/iterate targets, so they exercise the
single-path walkers instead -- first-ever coverage for that route, not a
second instance of the `resolve_node_sink` coverage the other rows already
give. `users_yq_del_select` covers yq-mode writes, which take a different route
(`evaluate_yaml_cursor`'s DOM path in `src/bin/succinctly/yq_runner.rs`)
than any jq-mode row above and that `users_yq_keys_unsorted` (a read) never
exercised either.

Fixtures are generated fresh each run (`succinctly json generate --seed
<fixed>`) rather than checked in, so instruction counts stay meaningful
without growing the repo -- generation is deterministic per pattern/seed, so
the *content* measured is stable run to run. Two rows (`users_compact_identity`
/`users_compact_latefail`, #2608) are derived rather than generated directly:
`measure_all` runs the binary under test over the base `users`/2mb fixture
(`jq -c .`) to get a self-certified canonical compact fixture, then, for the
latefail twin, applies one raw byte edit duplicating the last object's last
member -- see `measure_all` and `inject_duplicate_last_member`.
`mid512_map_length_add` (#4168) is synthesized by this script instead
(`generate_mid_width_fixture`), since `json generate` has no pattern for an
array of mid-width objects.

Known scope limits, deliberate for this minimum-viable-set v1 rather than
oversights -- worth revisiting once this guard has a track record:

- One fixed size (2mb) per query, not a scaling curve across sizes. Catches
  the #1514 shape (a regression visible at a realistic size) but not one
  that only shows up at a different scale.
- The CI job builds with `cargo build --release --features cli`, which does
  not enable the `simd` feature -- so a regression confined to
  `BalancedParens`'s SIMD-accelerated rank/select index build (`src/trees/
  bp.rs`'s NEON/SSE4.1 L1/L2 index builders, gated behind `feature = "simd"`)
  or `src/bits/popcount.rs`'s explicit intrinsics is invisible here, the same
  split `bench`'s own default/simd/portable-popcount 3-way matrix exists to
  separate for `rank_select`.
- The committed `--baseline` file carries a real staleness risk: at this
  project's merge cadence, `Ir` drifts 1-3% across every query within days
  from ordinary accumulated changes alone (measured directly: baseline
  source commit vs. `main` 3 days/147 commits later, 55 of them touching
  `eval.rs`/`json`/`yaml`). This is *not* a `codegen-units=16` artifact --
  pinning `codegen-units=1` on both sides of that same comparison left the
  drift the same size or larger, so #1587's fix for a similar-looking
  wall-clock/icache issue does not apply here. It is why `--baseline-binary`
  exists: a same-run comparison cancels staleness from any cause, instead of
  trying to keep a checked-in file fresh against a fast-moving `main`. `ci.yml`
  now passes `--baseline-binary` on *every* run this job triggers for --
  `pull_request` against the PR's own `git merge-base`, and (#2117) `push`
  against `github.event.before`, the commit `main` pointed to immediately
  before that push -- so the checked-in file only still matters as a
  fallback for the rare case neither can supply a binary (a branch's first
  push, or a `before` SHA this checkout doesn't have), and as a seed for a
  human running this script locally with no comparison binary of their own.

Standard library only; no third-party dependencies.
"""

import argparse
import json
import os
import random
import re
import shutil
import statistics
import subprocess
import sys
import tempfile

# Fixed seed for every generated fixture -- the whole point of a checked-in
# instruction-count baseline is that the input content doesn't change between
# runs, only the code being measured does.
FIXTURE_SEED = 20260101

# #4168: the mid-width census row's fixture is built here, not by `json
# generate` (which has no such pattern). `MID_WIDTH_PATTERN` is the sentinel
# `QUERIES` carries in its pattern column so `measure_all` knows not to ask the
# binary for it. 663 objects of 512 keys each is the shape (and, with 12 bytes
# a member, the ~4 MB size) #4167's -6.8% was measured on.
# The row's size column (`4mb`) is a label only: nothing reads it for this
# pattern, so the real size is these two constants.
MID_WIDTH_PATTERN = "mid512"
MID_WIDTH_ROW = "mid512_map_length_add"
MID_WIDTH_OBJECTS = 663
MID_WIDTH_KEYS = 512

# #7798: the fixtures of the per-record, multi-file, escape-heavy and fold rows, also written by
# this script (`write_synthetic_fixtures`), so a `--baseline-binary` run reads byte-identical input
# and a merge-base build measures every row. The pattern column of those rows names one of
# `SYNTHETIC_PATTERNS`; their size column is a label, as for `MID_WIDTH_PATTERN`. Every row before
# these reads one file and evaluates one program over it, so a cost paid once per record, per file
# boundary, per backslash or per fold step passed the guard at +0.0% (see the #7798 rows below).
#
# The records are `RECORDS_COUNT` small objects (`id`, `name`, `age`, `active`, `score`, ~64 bytes
# each, ~290 KB): small, so what a run pays per record is a large share of it, and past
# `LAZY_PREFIX_BYTES` (256 KiB, `src/bin/succinctly/jq_runner/lazy_start.rs`), so NDJSON of them takes the lazy
# route a 10 MB file does, a window at a time, rather than the read-it-whole route of a short file.
# The escape-heavy NDJSON is past it too (`ESCAPES_BYTES`).
RECORDS_COUNT = 4500
ESCAPES_BYTES = 300 * 1024
# The patterns: `records-ndjson` (one record per line), `records-doc` (`{"users":[...]}` of the same
# records), `records-array-2`/`records-array-16` (the records as one JSON array, `[` + records
# joined by `,\n` + `]`, cut into 2 or 16 files inside a record), `escapes-ndjson` (NDJSON whose
# strings hold a backslash every few bytes) and `none` (no input file: a `-n` row that reads
# nothing). #5429 adds `records-yaml` (the records as block YAML, `users:` and one item each, with an
# `email`) and `records-yaml-header` (the same text behind one comment line), written as `.yaml`.
# #8992 adds `records-yaml-noted`: the same records, each `name` quoted and each `id` commented.
SYNTHETIC_PATTERNS = (
    "records-ndjson",
    "records-doc",
    "records-array-2",
    "records-array-16",
    "escapes-ndjson",
    "none",
    "records-yaml",
    "records-yaml-header",
    "records-yaml-noted",
)
# The extension a pattern's files are written with, where it is not `.json`: format detection reads it.
SYNTHETIC_EXTENSIONS = {"records-yaml": ".yaml", "records-yaml-header": ".yaml",
                        "records-yaml-noted": ".yaml"}
# The one comment line `records-yaml-header` starts with.
YAML_HEADER = "# Users, one record per item.\n"
# How many times each of those rows is measured, where every other row takes the median of `--reps`
# (3). One is enough: their counts were the same on every rep (3 reps of each of two builds on
# x86_64, every row), and what a row adds to the job is mostly valgrind starting the binary, which
# three reps would pay three times over.
SYNTHETIC_REPS = 1

# #7881: the text the `argjson_objects` row passes to `--argjson`: `ARGJSON_OBJECTS` small objects
# in one array, about 52 KB (Linux holds one argument to 128 KiB). The row reads no file (pattern
# `none`); its value is on the command line (`QUERY_FLAGS`), where no fixture row can put one.
ARGJSON_OBJECTS = 1000
ARGJSON_OBJECTS_TEXT = "[" + ",".join(
    '{"id":%d,"name":"user%05d","tags":["alpha","beta"]}' % (i, i) for i in range(ARGJSON_OBJECTS)
) + "]"

# (id, generate-pattern, size, mode, filter) -- ids are the baseline file's
# keys, so renaming one here orphans its old baseline entry (caught by
# `--check`'s own "missing baseline entry" error) rather than silently
# comparing against the wrong row. Several rows share a (pattern, size) --
# `measure_all` below generates each distinct (pattern, size) fixture once
# and reuses it, rather than regenerating an identical file per row.
QUERIES = [
    ("wide_keys_unsorted", "wide", "2mb", "jq", "keys_unsorted"),
    ("wide_escaped_keys_unsorted", "wide-escaped-keys", "2mb", "jq", "keys_unsorted"),
    ("wide_identity", "wide", "2mb", "jq", "."),
    ("users_keys_unsorted", "users", "2mb", "jq", "keys_unsorted"),
    ("users_identity", "users", "2mb", "jq", "."),
    ("arrays_identity", "arrays", "2mb", "jq", "."),
    ("users_yq_keys_unsorted", "users", "2mb", "yq", "keys_unsorted"),
    # #3157: the owned print path. Every row above either streams (keys_unsorted,
    # identity) or, for `map_iterate` below, produces a `LazySeq`; none reaches
    # `GenericResult::Owned` directly, so #3009's rewrite of that path (29-42%
    # cheaper peak RSS, ~20% cheaper wall clock, by no longer rebuilding into
    # `lazy::JqValue` before printing) had nothing watching it for a regression
    # back. `to_entries` on the `wide` fixture is #3009's own headline shape: a
    # large owned tree of many small objects, reaching `GenericResult::Owned`
    # directly via `eval_generic.rs`'s `Builtin::ToEntries` arm. No
    # `QUERY_THRESHOLDS` entry: this is a new row with nothing accepted against
    # it yet.
    ("wide_to_entries", "wide", "2mb", "jq", "to_entries"),
    # #2666 / #8570: the `map(f)` atomicity boundary on the one fixture where
    # `map` applies at the root (a top-level array of arrays).
    # `arrays_first_map_iterate` (`first(map(length) | .[])`) was retired by
    # #8570 when ADR-0022's error skip was retired for non-inert `map` stages
    # (not repointed, so CI does not hide the increase behind a +0.0% delta).
    # Replaced by two rows under new names:
    # - `arrays_first_map_inert_iterate`: an inert `map` stage (`tostring`
    #   passes `expr_is_inert`) under `first(.. | .[])`, which still stops
    #   early under `Budget::AtMost(1)`.
    # - `arrays_map_length_first`: a non-inert `map` stage (`length` can raise
    #   on a boolean) under `.[0]`, which runs every element in O(1) memory.
    # - `arrays_map_iterate`: bare `map(length) | .[]` (#2666's atomic row).
    ("arrays_first_map_inert_iterate", "arrays", "2mb", "jq", "first(map(tostring) | .[])"),
    ("arrays_map_length_first", "arrays", "2mb", "jq", "map(length) | .[0]"),
    ("arrays_map_iterate", "arrays", "2mb", "jq", "map(length) | .[]"),
    # #2655: path-mode rows. Every query above reads only -- none exercises
    # the write/path machinery at all, so a regression confined to it (like
    # #2042's own +21-33%, in `resolve_node_sink`'s `as`-binding machinery)
    # passes this guard at -0.0% no matter how large. Five rows on the
    # existing `users`/`2mb` fixture: `users_del_select`/`users_del_bound_select`/
    # `users_update_select` below all have a `select`/`as` in them, so
    # `needs_path_prepass` routes them through `resolve_node`/
    # `resolve_node_sink` (`src/jq/eval.rs`) -- the general resolver #2042
    # hit; `users_assign_scores`/`users_path_walk` are plain field/iterate
    # targets, so they route through the single-path walkers (`walk_path`/
    # `set_path`) instead -- a different route, not a second instance of the
    # same coverage. See the module docstring for the full split.
    ("users_del_select", "users", "2mb", "jq", "del(.users[] | select(.score < 100))"),
    (
        "users_del_bound_select",
        "users",
        "2mb",
        "jq",
        "del(.users[] | .score as $y | select($y < 100))",
    ),
    ("users_assign_scores", "users", "2mb", "jq", "(.users[] | .score) = 1"),
    ("users_path_walk", "users", "2mb", "jq", "[path(.users[] | .age)] | length"),
    # #2905: `|=` had no row at all -- every row above either reads
    # (`users_path_walk`) or uses `=`/`del()` (both function-call-shaped, so
    # their whole argument expression is what gets resolved). `|=` is a very
    # low-precedence infix operator in jq's own grammar, lower than `|`, so
    # `.users[] | select(.score < 100) | .score |= . + 1` -- the literal
    # shape this issue's own suggested fix direction named -- parses as
    # `.users[] | select(...) | (.score |= . + 1)`: `select` sits in the
    # *outer* pipe, not inside `|=`'s own target expression, which is then
    # just a bare `.score` field access. Confirmed live (temporary
    # `resolve_node_sink` instrumentation, both jq and succinctly's own
    # parse): that literal form measures 0 calls, identical to
    # `users_assign_scores`'s already-covered plain-field shape -- it would
    # not have closed the gap this issue exists to close. The explicit
    # parens below are load-bearing: they force `select(...) | .score` to be
    # `|='s own resolved target as one expression, the same way
    # `users_del_select`'s `del(...)` argument already is, and do reach
    # `resolve_node_sink` (confirmed, 7 calls on this fixture). Output
    # verified identical to jq 1.7.1 on a `users`-shaped fixture first.
    (
        "users_update_select",
        "users",
        "2mb",
        "jq",
        "(.users[] | select(.score < 100) | .score) |= . + 1",
    ),
    # yq-mode writes take a different route (`evaluate_yaml_cursor` -> the
    # DOM path in `src/bin/succinctly/yq_runner.rs`) than jq-mode `del()`
    # above -- `users_yq_keys_unsorted` is this matrix's only yq row and it
    # only reads.
    ("users_yq_del_select", "users", "2mb", "yq", "del(.users[] | select(.score < 100))"),
    # #2608: compact (`-c`) rows. Every row above runs pretty-printed output
    # (no row passes `-c`/`--tab`/`--indent`), so none of them ever reaches
    # `stream_json`'s canonical-compact echo fast path at all -- it is gated
    # on `indent.is_compact()` -- the same "this guard cannot see a shape it
    # does not run" blind spot #2655's own comment above calls out for the
    # write/path machinery. `QUERY_FLAGS` below carries the `-c` these two
    # rows need; `measure_all` derives their fixtures from the base
    # `users`/2mb fixture rather than generating them directly (see its own
    # comment). `users_compact_identity` runs `-c .` over a fixture that is
    # *already* canonical compact jq output (self-certified by round-tripping
    # the base fixture through this run's own binary), so the whole document
    # is echoed verbatim instead of re-rendered -- a regression here is
    # either the echo silently ceasing to fire (same output, far more work)
    # or the scan itself growing slower. `users_compact_latefail` is its
    # twin: the same fixture with one byte-edited duplicate of the very last
    # user object's last member, so the canonical scan walks the *entire*
    # document before failing at that last object, then pays the ordinary
    # re-render on top -- the gate's own precheck cost, worst-cased. Since
    # #7366 a repeat in a nested object no longer fails the scan: it is
    # recorded and the document printed around it, so this twin times that
    # route instead (see its `QUERY_THRESHOLDS` entry). Measured
    # against the PR's own merge-base (`--baseline-binary`, #1582; 7950X
    # callgrind, a 7MB `{"data":[...]}` fixture of the same record shape as
    # the 2MB `users` fixture here): `users_compact_identity` ~-66% Ir (the
    # walk disappears entirely), `users_compact_latefail` ~+13% Ir (full
    # scan, then full re-render).
    ("users_compact_identity", "users", "2mb", "jq", "."),
    ("users_compact_latefail", "users", "2mb", "jq", "."),
    # #3479: `-R` rows. `succinctly yq -R` evaluates one tiny document per
    # input line, through the DOM route that a bridged builtin (a construct the
    # generic evaluator has no native arm for) used to pay a decode, a
    # serialize and an index build for on every call. No row above runs `-R`,
    # so a bridge that quietly stopped reusing the DOM document's index passed
    # this guard at +0.0% while `-R` got up to 80% slower: #3535 shipped with
    # `.[0:3]` (a partial slice, which has no native arm) at +74% wall-clock /
    # +83.7% instructions on a 7950X, found a day later by hand. The three
    # shapes are the bridge's three call patterns: a partial slice (the
    # catch-all arm), `. + "x"` (the owned fast path) and `test("age")` (the
    # regex bridge). The fixture is the `users`/2mb document's records, one
    # per line (see `measure_all`).
    ("users_yq_raw_slice", "users", "2mb", "yq", ".[0:3]"),
    ("users_yq_raw_concat", "users", "2mb", "yq", '. + "x"'),
    ("users_yq_raw_test", "users", "2mb", "yq", 'test("age")'),
    # #4168: `census` rows. `length` on a container runs the census (the pass
    # that counts an object's members and checks them for duplicate keys), and
    # no row above isolates it: #4167 (closing #3343) moved `length` on the
    # `wide`/2mb fixture -12.2% Ir (245.6 M -> 215.7 M, 7950X), but the same
    # 30 M instructions read -6.5% on `wide_identity` and -2.5% on
    # `wide_keys_unsorted`, diluted by the print and the key walk. A census
    # regression half that size (+15 M) would read +6.1% here, +3.3% on
    # `wide_identity` and nothing on `wide_keys_unsorted`. `keys | length`
    # reads identically to `length` on this fixture (both -12.20%), so it is
    # not a second row.
    ("wide_length", "wide", "2mb", "jq", "length"),
    # #6619: a `--seq` stream with a diagnostic. Every other `--seq` shape the project times reads
    # a clean stream, which takes #5674's plain route; one truncated record sends the run down the
    # route #6500 made incremental, so a change that went back to materializing every record (the
    # 0.22x and 1.1 GB at 100 MB #6500 started from) read 0.0% on every row above. `json-seq-bad-last`
    # is the `json-seq` pattern's records and one cut-off record after them, read as `-r .name`
    # (`QUERY_FLAGS`), so the time and, through the instruction count, the work are both watched.
    # #7260: read behind one LF (`SEQ_LF_LED_ROWS`), since the stream itself is now read a window
    # at a time.
    ("seq_name_bad_last", "json-seq-bad-last", "2mb", "jq", ".name"),
    # #6620: the same stream read through the owned evaluator's other doors. `.name` is a path
    # read, and `[.id,.name]` and `keys` were the programs no door answered (2.5 s against jq's
    # 1.5 s over 100 MB on a 7950X, 0.59x and 0.72x) until #6739 made them doors: a change that
    # sent either back through the re-index bridge reads about +80% here and nothing on any row
    # above, which has no `--seq` row over a constructor or `keys`.
    ("seq_array_bad_last", "json-seq-bad-last", "2mb", "jq", "[.id,.name]"),
    ("seq_keys_bad_last", "json-seq-bad-last", "2mb", "jq", "keys"),
    # The mid-width shape: an array of equal objects of a few hundred keys,
    # where #4167's prefilter gate (128 keys) applies per object. -6.8% Ir
    # there, -0.85% on the same filter over 8-key objects (so no 8-key row:
    # below any threshold it would guard nothing), and none of the rows above
    # shows it. Its fixture is synthetic (`generate_mid_width_fixture`),
    # because `json generate` has no pattern that makes this shape.
    (MID_WIDTH_ROW, MID_WIDTH_PATTERN, "4mb", "jq", "map(length) | add"),
    # #7798: five shapes no row above reaches. In each, a fix branch's own A/B found a cost (or a
    # win) that this guard passed at +0.0%. The figures after each shape are what its rows read with
    # that branch against its base (cachegrind on the AMD Ryzen 9 7950X box; every row against every
    # branch is tabled in #7798). Fixtures: `SYNTHETIC_PATTERNS`; tighter thresholds:
    # `QUERY_THRESHOLDS`.
    #
    # 1. One evaluation per record over many small NDJSON records. #7719's first branch made the
    #    route check that runs once per document (`path_mode::route`) walk more, a cost per record
    #    that grows with the program's node and field count: `nd_pipe30` +2.29%, `nd_two_defs` +2.74%,
    #    `nd_select_name` +1.61%, `nd_id` +0.98%. A `-n inputs` row cannot see it (the route runs
    #    once per program there). The branch as rebuilt decides it once per program: `nd_pipe30`
    #    -9.58%, `nd_two_defs` -5.20%.
    ("nd_id", "records-ndjson", "290kb", "jq", ".id"),
    ("nd_select_name", "records-ndjson", "290kb", "jq", "select(.age > 30) | .name"),
    ("nd_pipe30", "records-ndjson", "290kb", "jq",
     ".id" + " | . + 1 | tostring | length | . * 3" * 7 + " | . + 1"),
    ("nd_two_defs", "records-ndjson", "290kb", "jq",
     "def old: .age > 30; def nm: .name; select(old and .active) | nm"),
    # 2. One document split across files, cut inside a record at every boundary. #7750's first
    #    branch ran jq's parser model over the whole open tail a file carried onto the next, at
    #    every boundary, quadratic in the file count: `split2_length` +85.7%, `split16_length`
    #    +221.6%, `split2_compact` +17.7%, `split16_compact` +135.4%. (NDJSON cut mid-line paid one
    #    partial line per boundary there, +0.04% on these records cut into 16 files: no row of that
    #    shape.)
    ("split2_length", "records-array-2", "290kb", "jq", "length"),
    ("split16_length", "records-array-16", "290kb", "jq", "length"),
    ("split2_compact", "records-array-2", "290kb", "jq", "."),
    ("split16_compact", "records-array-16", "290kb", "jq", "."),
    # 3. Escape-heavy strings through the `-n inputs` routes, and `-e`. #7758's branch searched each
    #    text for a backslash, at about 144 instructions a backslash: `esc_reduce_inputs` +13.97%,
    #    `esc_inputs_id` +13.80% (plain text: +0.0%). #7757's made `-e` cheaper: `nd_e_iterate`
    #    -11.25%, `nd_iterate` +0.00%. `nd_iterate` is the `-e` row's twin without it, so a change
    #    to the `-e` route alone shows as the two rows parting.
    ("esc_reduce_inputs", "escapes-ndjson", "300kb", "jq", "reduce inputs as $x (0; .+1)"),
    ("esc_inputs_id", "escapes-ndjson", "300kb", "jq", "inputs | .id"),
    ("nd_e_iterate", "records-ndjson", "290kb", "jq", ".[]"),
    ("nd_iterate", "records-ndjson", "290kb", "jq", ".[]"),
    # 4. Per-element boolean operators, object construction and string interpolation, with and
    #    without a def, per record and over a document. #7787's branch asked a settle question on
    #    every evaluation of every operator, object value and interpolation part:
    #    `nd_select_and_or` +5.08%, `nd_two_defs` (above) +4.62%, `doc_select_and_or` +4.28%,
    #    `doc_and_def` +3.10%, `nd_obj_interp_def` +2.20%, `nd_obj_interp` +1.07%. (Object
    #    construction and interpolation over a document read +0.00% there: no row of that shape.)
    ("nd_select_and_or", "records-ndjson", "290kb", "jq",
     "select(.score > 500 and .age < 40 or .active and .age > 70) | .id"),
    ("nd_obj_interp", "records-ndjson", "290kb", "jq",
     '{n: .name, a: .age, s: "\\(.name): \\(.age)"}'),
    ("nd_obj_interp_def", "records-ndjson", "290kb", "jq",
     'def nm: .name; {n: nm, a: .age, s: "\\(nm)-\\(.id)"}'),
    ("doc_select_and_or", "records-doc", "290kb", "jq",
     "[.users[] | select(.score > 500 and .age < 40 or .active and .age > 70)] | length"),
    ("doc_and_def", "records-doc", "290kb", "jq",
     "def old: .age > 30; .users | map(select(old and .active)) | length"),
    # 5. Fold steps, `-n` with no input. #7451 (a step's input-free operand), #7702 (a step whose
    #    update calls a def) and #7721 (a step that reads a bound array with `getpath`) each took a
    #    fold that copied its state or the container at every step, quadratic in the step count, to
    #    one that does not: `fold_append` -93.82%, `fold_def_update` -94.76%, `fold_foreach`
    #    -94.54%, `fold_bound_getpath` -94.85%. No row above runs `reduce` or `foreach`. A few
    #    hundred steps are enough: going back to the quadratic step multiplies the row's count many
    #    times over.
    ("fold_append", "none", "-", "jq",
     'reduce range(0; 800) as $t ([]; . + [$t | tostring | split("")]) | length'),
    ("fold_def_update", "none", "-", "jq",
     "def f($v): .a = $v; {x: [range(500)]} | reduce range(200) as $i (.; f($i)) | .a"),
    ("fold_foreach", "none", "-", "jq",
     "def f($v): .a = $v; {x: [range(500)]} | [foreach range(200) as $i (.; f($i); .a)] | length"),
    ("fold_bound_getpath", "none", "-", "jq",
     "[range(300)] as $a | reduce range(300) as $i (0; . + ($a | getpath([$i])))"),
    # #7881: reading an `--argjson` value. No row above passes a named argument larger than a few
    # bytes, so #7743 (argv-order option errors, #7712), which made the option walk parse each
    # `--argjson` text to check it and the run parse it again to bind it, doubled the cost of every
    # such value and passed the guard at +0.0%. `ARGJSON_OBJECTS_TEXT` (~52 KB) makes the value
    # nearly all of the run: cachegrind on the AMD Ryzen 9 7950X box read this row at about twice
    # its count with the second parse (a 100 KB value of the same shape: 81.2M instructions against
    # 39.6M for the commit before #7743). A `--jsonargs` word takes the same route and cannot be a
    # row here: a word comes after the program, where a row has only its files.
    ("argjson_objects", "none", "-", "jq", "$v | length"),
    # #5429 (ADR-0030 P2 decision 4): a slice keeps its elements' presentation handles, behind one
    # null check in `ArrayOf::slice` that every jq-mode slice pays. A loop that peels one element
    # per step is that check at its most frequent: 20,000 slices, each an O(1) window.
    ("slice_while_loop", "none", "-", "jq",
     "[range(20000)] | [while(length > 0; .[1:])] | map(.[0]) | add"),
    # #8972: selective yq `=` creating a new field on a subset of records. No row above runs a
    # yq-mode plain assignment (`=`), so #8466's Pass-2 LHS re-read (which gated on
    # `needs_path_prepass`, cloning and re-evaluating the whole LHS even when `select(.active)` is
    # disjoint from the created `.y`) passed the guard at +0.0% while costing +10-17% on this
    # shape. Reuses the synthetic `records-doc` fixture (`4,500` records, ~290 KB, 1 rep) with
    # `-o json -I 0` so output formatting does not dilute the evaluator's write/reread work.
    ("doc_yq_assign_select", "records-doc", "290kb", "yq", "(.users[] | select(.active)).y = 1"),
    # #5429: an object built in yq mode keeps its entries' presentation (comments, quoting, tags,
    # flow style), so the build first asks whether the text around each value can hold any. The two
    # rows are the cost of that question on block YAML with none (`yaml_obj_construct`), and with a
    # single comment at the top (`yaml_header_obj_construct`), where only the first records' windows
    # reach a mark and every later one must still be answered "plain" without reading it. The
    # second shape cost +16-18% wall-clock (Apple M6) on #9003's first branch.
    ("yaml_obj_construct", "records-yaml", "480kb", "yq", '[.users[] | {"n": .name, "e": .email}]'),
    ("yaml_header_obj_construct", "records-yaml-header", "480kb", "yq",
     '[.users[] | {"n": .name, "e": .email}]'),
    # #8992: an array built from nodes that hold presentation, by an expression the streaming route
    # does not cover, prints each node through its presentation tree. The tree's walk asks for one
    # node's text position several times in a row (value, style, tag, comments), and each repeat
    # used to be a full rank and select.
    ("yaml_noted_reshape", "records-yaml-noted", "560kb", "yq", "[.users[]] + []"),
]

# Per-query extra CLI flags, inserted between the mode (`jq`/`yq`) and the
# filter expression -- e.g. `succinctly jq -c . fixture.json`. A parallel dict
# rather than a sixth `QUERIES` element: every existing row above stays a
# plain 5-tuple with unchanged unpacking and unchanged behaviour (no flags),
# and `measure_all`'s command construction stays a single obvious
# `[binary, mode, *flags, filter_expr, *fixture_paths]` regardless of whether a
# given row uses this dict at all (#2608).
QUERY_FLAGS = {
    "users_compact_identity": ["-c"],
    "users_compact_latefail": ["-c"],
    "users_yq_raw_slice": ["-R"],
    "users_yq_raw_concat": ["-R"],
    "users_yq_raw_test": ["-R"],
    "seq_name_bad_last": ["--seq", "-r"],
    "seq_array_bad_last": ["--seq", "-c"],
    "seq_keys_bad_last": ["--seq", "-c"],
    # yq's lexer has no `keys_unsorted`, so yq mode needs the flag for it (#4808); its cost
    # is one boolean in the parser, nothing on the keys walk this row measures.
    "users_yq_keys_unsorted": ["--jq-extensions", "-o", "yaml"],
    # The yq rows read a `.json` fixture, and `-o` defaults to `auto` (#6703), which prints JSON for
    # one: `users_yq_del_select` fell 41% in instructions because it stopped running the YAML
    # writer it exists to guard. `-o yaml` keeps the workload these rows were baselined on.
    "users_yq_del_select": ["-o", "yaml"],
    # #7798: `-c` wherever a row prints records, so the rows measure the work per record rather than
    # the pretty-printer; `-n` for the `inputs` and fold rows; `-e` for the `-e` row.
    "nd_two_defs": ["-c"],
    "split2_compact": ["-c"],
    "split16_compact": ["-c"],
    "esc_reduce_inputs": ["-n"],
    "esc_inputs_id": ["-n", "-c"],
    "nd_e_iterate": ["-e", "-c"],
    "nd_iterate": ["-c"],
    "nd_select_and_or": ["-c"],
    "nd_obj_interp": ["-c"],
    "nd_obj_interp_def": ["-c"],
    "fold_append": ["-n"],
    "fold_def_update": ["-n"],
    "fold_foreach": ["-n"],
    "fold_bound_getpath": ["-n"],
    "slice_while_loop": ["-n"],
    # #7881: the value under test is the flag's own argument.
    "argjson_objects": ["-n", "--argjson", "v", ARGJSON_OBJECTS_TEXT],
    # #8972: compact JSON output so formatting does not dilute the selective `=` write cost.
    "doc_yq_assign_select": ["-o", "json", "-I", "0"],
}

# Rows whose fixture is the base `users`/2mb document's records, one compact
# object per line (#3479). Listed once so `measure_all` and the self-tests
# agree on which rows are derived this way.
LINES_FIXTURE_ROWS = ("users_yq_raw_slice", "users_yq_raw_concat", "users_yq_raw_test")

# Rows whose fixture is the `json-seq-bad-last`/2mb stream with one LF before its first RS
# (#7260). Since #7260 a lone `--seq` file of 64 KiB or more is read a window at a time, past a bad
# record too (#7322), so the generated stream itself no longer reaches the route these rows were
# added to watch: jq's reader walking the stream whole, converting each record as it goes (#6594)
# and answering `.name`, `[.id,.name]` and `keys` from the owned record (#6739). A stream that does
# not open with an RS is handed to that route at its first byte (#7312), and jq reads the LF as the
# whitespace it is, so the records, the diagnostic and the output are the generated stream's. The
# windowed route over the generated stream is timed by `comparison/jq/queries/perf.tsv`'s
# `seq_field_bad_first` / `seq_field_bad_last` rows.
SEQ_LF_LED_ROWS = ("seq_name_bad_last", "seq_array_bad_last", "seq_keys_bad_last")
SEQ_LF_LED_SOURCE = ("json-seq-bad-last", "2mb")

IR_PATTERN = re.compile(r"I\s+refs:\s+([\d,]+)")

DEFAULT_THRESHOLD = 5.0

# Per-query threshold overrides for a drift that is real, understood, and
# accepted as the deliberate cost of a correctness fix -- not a regression
# this guard should keep failing on every future run. `length`/`census`
# absorbed a similar ~10% cost for the same reason (#1677's `,`/`:`
# delimiter check) without ever needing an entry here, simply because it
# isn't one of `QUERIES` above; `wide_keys_unsorted` doesn't have that
# option; it's one of the tracked queries, so its accepted cost needs an
# explicit, narrower threshold instead of silently failing forever.
#
# Measured live on this repo's own CI runners (not a pinned bench box --
# `--baseline-binary`'s same-run merge-base comparison, #1582, is what makes
# this number trustworthy despite that): `wide_keys_unsorted` (159K short
# top-level keys, no nesting) is the one workload with nothing else to
# dilute #1677's two new per-key checks (`key_delimiter_ok`,
# `key_only_value_delimiter_ok`) against -- x86_64 measured +4.8%, already
# under `DEFAULT_THRESHOLD`; ARM64-Linux measured +8.6%, consistently,
# across a redundant-decode fix that halved `key_is_malformed`'s own cost
# without moving this number (both delimiter checks were already on their
# cheapest available scan direction -- see `following_gap_ok`'s own doc
# comment for the +16%-to-noise fix that predates this). 10% leaves headroom
# above the observed ARM64 number while still catching a *further*
# regression on top of this one.
#
# An override is a permanent loosening of a row whose only job is to be
# watched, so one that covers a *one-off* drift (an accepted improvement, or
# a cost that only shows against a merge-base predating the change) must go
# once `main` has moved past the change: with `--baseline-binary` on every
# PR and push run the checked-in file is never consulted, so the row reads
# ~0% again from then on and the override only blinds it. The guard is
# `abs(drift)`, so direction is irrelevant to whether an override is needed
# (see 9d555f3f0, which corrected exactly that misreading).
# `users_keys_unsorted` carried one such entry for #2878's document-splitter
# scan (-8.2% ARM64 / +2.2% x86_64 against its own merge-base) until #2963
# removed it.
#
# `users_identity` (#2720) carried an override of the same one-off kind --
# the identity writer no longer materializing every field of an object up
# front before writing the first one made the row faster (-7.2% x86_64 /
# -7.1% ARM64-Linux against the PR's own merge-base). #2720 is long since in
# `main` -- unlike the two cleanups below, this entry sat untargeted through
# both of them, so #3345 removed it once an unrelated PR's own CI logs
# confirmed the row back at ~0% drift.
#
# `users_del_select` / `users_del_bound_select` / `users_yq_del_select` (#2999)
# and `users_assign_scores` (#3009) carried overrides of the same kind --
# structural sharing in `OwnedValue` (ADR-0024, option C) and printing an
# owned result directly instead of rebuilding it (#3000's residual) each made
# a write/`del` shape faster. Both changes are now in `main`; the entries
# were removed together (#3077, #3161) once every row read ~0% again against
# a merge-base that already included both.
#
# `users_compact_identity` / `users_compact_latefail` (#2608) and
# `arrays_first_map_iterate` (#3035) carried overrides of the same kind --
# a one-off cost that only shows against a merge-base predating the change
# (the canonical-compact echo fast path and its precheck cost for the
# former two, a codegen ripple for the latter -- on ARM64 only, the byte
# loop of `find_matching_close` spilled two values to the stack inside its
# inlined copy in `split_json_values`, +3 `Ir` per input byte, which
# #3350 bisected to #3035's own commit and fixed with `#[inline(never)]`).
# All
# three changes are now in `main`; the entries were removed together
# (#3170, #3175) once every row read ~0% again against a merge-base that
# already included all three.
#
# #3140 (`BalancedParens::find_close` answering a leaf before entering its
# state machine, cheaper on every row that walks object fields or array
# elements) carried nine overrides of the same one-off kind
# (`wide_identity`, `users_identity`, `users_compact_latefail`,
# `wide_keys_unsorted`, `wide_escaped_keys_unsorted`, `arrays_identity`,
# `users_path_walk`, `arrays_map_iterate`, `wide_to_entries`). Now in
# `main`; the entries were removed (#3345), restoring `wide_keys_unsorted`
# to its own permanent 10.0 above and `users_identity` to none (see that
# entry's own removal, also #3345) once every row read ~0% again against a
# merge-base that already included it.
#
# `wide_identity` / `users_identity` / `users_compact_latefail` (#3344, then
# #4167, which closed #3343) carried overrides of the same one-off kind: `find_close`
# scanning the starting word directly (#3344, -6.7% / -6.7% / -6.4% x86_64) and
# `census` sorting only the hashes that land on an already-set bit instead of
# all of them (#4167, `wide_identity` -6.5% x86_64). Both are now in `main`;
# the entries were removed (#4170) once all three rows read -0.0% / -0.0% /
# +0.0% on both x86_64 and ARM64-Linux against a merge-base that already
# included #4167 (PR #4176's perf-guard logs).
#
# `users_del_select` / `users_del_bound_select` / `users_update_select` /
# `users_assign_scores` (#3069) carried overrides of the same one-off kind:
# the reindex bridge now hands a container back out as the storage that
# went in (`bridge_provenance`), so these write shapes stop rebuilding the
# bridged document they resolve over (-25.9% / -25.2% / -25.2% / -17.9% on
# x86_64 against the PR's own merge-base, outputs byte-identical). Now in
# `main`; the entries were removed together once every row read ~0% again
# against a merge-base that already included it.
#
# `users_yq_del_select` (#3479) carried an override of the same one-off kind:
# `OwnedValue::to_json_for_reindex` writes one buffer instead of a `String`
# per node joined together, and `succinctly yq`'s DOM route reuses its
# document's index across a bridge, so the yq-mode write row stops paying for
# the bridge's reserialization (-5.9% x86_64 / -7.4% ARM64-Linux against the
# PR's own merge-base, outputs byte-identical). Now in `main`; the entry was
# removed once the row read ~0% again against a merge-base that already
# included it.
#
# `users_yq_raw_slice` (#3479) carried an override of the same one-off kind:
# `eval_single`'s catch-all arm evaluates a partial slice over the DOM document
# `succinctly yq -R` registered instead of serializing and indexing the line a
# second time, which took the row back to what it cost before #3535 added
# that second pass (-44.7% ARM64-Linux / -45.0% x86_64 against the PR's own
# merge-base; the answers are pinned by
# `test_raw_input_partial_slice_matches_the_cursor_route_3479`). Now in `main`
# (#3642); the entry was removed once the row read ~0% again against a
# merge-base that already included it.
#
# `users_path_walk` (#3477) carried an override of the same one-off kind:
# `[path(.users[] | .age)] | length` had `length` answered from the owned
# tree (`eval_owned_length`) instead of serializing and reindexing it first
# (-31.7% ARM64-Linux / -28.5% x86_64 against the PR's own merge-base). Now in
# `main`; the entry was removed once the row read ~0% again against a
# merge-base that already included it.
#
# `users_yq_raw_concat` (#3479) carried an override of the same one-off kind:
# `evaluate_input` asks `eval_owned_scalar_fast` before indexing a scalar
# `succinctly yq -R` line, so `. + "x"` is answered by the owned fast path
# without serializing and indexing the line at all (-85.4% x86_64 / -84.6%
# ARM64-Linux against the PR's own merge-base; the answers are pinned by
# `registered_document_scalar_door_agrees_with_the_index_route_3479` and
# `test_dom_route_scalar_door_answers_like_the_cursor_route_3479`). Now in
# `main` (#3679); the entry was removed once the row read ~0% again against a
# merge-base that already included it.
#
# `users_yq_del_select` (#2640) carried an override of the same one-off kind:
# YAML has no delimiter checks to run, but `element_gap_ok`,
# `value_delimiter_ok` and the free `trailing_element_gap_ok` resolved a
# position or decoded a value before consulting the always-true default;
# `DocumentCursor::HAS_DELIMITER_CHECKS` (false for YAML) now skips that, and
# the yq-mode `del(.users[] | select(...))` row walks the document through
# those helpers (-7.8% x86_64 / -5.8% ARM64-Linux against the PR's own
# merge-base, outputs byte-identical). Now in `main` (#3691); the entry was
# removed (#3693) once the row read ~0% again against a merge-base that
# already included it.
#
# `users_yq_del_select` (#2664), `users_compact_identity` (#3340), and
# `users_keys_unsorted` / `arrays_first_map_iterate` (#4160, PR #4172) carried
# overrides of the same one-off kind: the shared YAML walk reading a mapping's
# members without building a `DocumentField` each (-5.2% x86_64), the
# canonical-echo gate's string arm walking one 64-byte specials mask per block
# (-7.0% x86_64 / -5.1% instructions retired on an M4 Pro), and the default
# document loop no longer counting newlines up to a value's end for a location
# the M2 fast path never reads (x86_64 -9.4% / -7.0%, ARM64-Linux -6.1% /
# -3.6% Ir). All three changes are now in `main`; the entries were removed
# (#4228) once the four rows read -0.0% / -0.0% / -0.0% / +0.0% on x86_64 and
# -0.0% / +0.0% / -0.0% / +0.0% on ARM64-Linux against a merge-base that
# already included them (PR #4222's perf-guard logs).
#
# `arrays_map_iterate` (#4217, PR #4246) carried one of the same kind: a scalar
# crossing the owned-evaluator bridge reuses its index buffers instead of
# allocating and freeing three per scalar, and `map(length) | .[]` bridges one
# scalar per array element (-7.0% ARM64-Linux / -5.3% x86_64 against the PR's
# own merge-base, outputs byte-identical). Now in `main`; the entry was removed
# (#4279) once the row read ~0% again against a merge-base that already
# included it.
#
# Seven rows carried the same kind for #4177 (PR #4338): the top-level document
# splitter finds a container's end over a 64-byte mask instead of byte by
# byte (`json::light::container_end`), and every row below spends its time in
# that walk over one large top-level container. Measured against the PR's own
# merge-base (x86_64 / ARM64-Linux, outputs byte-identical; every drift was an
# improvement): `wide_escaped_keys_unsorted` -6.0% / within threshold,
# `users_keys_unsorted` -16.6% / -18.4%, `arrays_identity` -6.2% / -5.3%,
# `arrays_first_map_iterate` -30.4% / -27.8%, `users_compact_identity` -11.6% /
# -11.3%, `wide_length` -9.2% / -8.1%, `mid512_map_length_add` -9.6% / -8.3%.
# Now in `main`; the entries were removed (#4343) once the rows read ~0% again
# against a merge-base that already included it.
#
# `users_yq_del_select` (#4102, PR #4863) carried one of the same kind: a
# mapping's `value()` no longer reads every key to look for a `<<` merge key in
# a document whose text cannot spell one (`YamlIndex::may_have_merge_keys`), and
# the yq-mode write row builds the value of every `users` record (-8.5% x86_64 /
# -7.6% ARM64-Linux against the PR's own merge-base, outputs byte-identical). The
# same change costs `users_yq_keys_unsorted` +3.6% x86_64 (the one-off byte
# search over a 2 MB document), inside the default threshold. Now in `main`; the
# entry was removed once the row read +0.0% / +0.0% on x86_64 / ARM64-Linux
# against a merge-base that already included it (PR #4878's perf-guard logs).
#
# Nine rows carried overrides of the same one-off kind long after `main` had the changes they were
# for (#7913): `users_yq_raw_test` 65.0 (#5531, the regex builtins keep a pattern's compiled form),
# `users_yq_raw_slice` 90.0 (#5675's whole-run string writer, then #6258's in-place literal slice),
# `arrays_map_iterate` 8.0 (#6069, an x86_64 codegen ripple), `users_del_select` /
# `users_del_bound_select` / `users_assign_scores` / `users_update_select` 30.0 each (#6125, a plain
# container read in one pass), `users_yq_del_select` 15.0 (#6880, the write's collapsed
# presentation tree) and `users_compact_latefail` 85.0 (#7366, the text print around a nested
# repeat). The entries were removed once every one of them read within 0.0% on x86_64 and
# ARM64-Linux against a merge-base that already included its change (the perf-guard logs of PRs
# #7911 and #7912).
#
# `seq_name_bad_last` (#6619) carries a TIGHTER threshold than the default (3.0 against 5.0), the one
# override here that is not a loosening. #6594 (#6500) converts each record as the queue is read
# instead of materializing every record first, and what that saves is mostly peak memory (1.1 GB
# at 100 MB), which an instruction count cannot see. What it does save in instructions is small and
# exact: -4.3% x86_64 on this 2 MB row against a merge-base without it (every other row +0.0%). A
# revert would read +4.5%, which the default 5.0 lets through. Memory and time are watched by the
# `seq_field_bad_first` / `seq_field_bad_last` rows of `comparison/jq/queries/perf.tsv`.
#
# The per-record and per-element rows of #7798 (`nd_*` but the `-e` pair, `doc_select_and_or`,
# `doc_and_def`) carry a TIGHTER threshold too, 2.0, for the same reason: the costs they were added
# for are real and below the default. Cachegrind on the AMD Ryzen 9 7950X box, each branch against
# its base: #7719's first branch +2.29% (`nd_pipe30`), +2.74% (`nd_two_defs`), +2.92%
# (`nd_select_and_or`); #7787's +4.62% (`nd_two_defs`), +5.08% (`nd_select_and_or`), +2.20%
# (`nd_obj_interp_def`), +4.28% (`doc_select_and_or`), +3.10% (`doc_and_def`). Their noise is far
# below 2.0: two builds of one source count the same to within 7 instructions on every rep, and
# between six `main` commits of the two days before these rows (43 to 94 commits apart) and the
# `main` they were added on, the largest move on any of them is 0.22%. `nd_id`, `nd_select_name`
# and `nd_obj_interp` read +0.98% / +1.61% / +1.49% on #7719's first branch, below any threshold
# that noise allows; they are there for a larger cost per record: about 1,000 instructions added
# to `path_mode::route`, which they pay once per record, moves them +10.48% / +6.16% / +2.83%.
QUERY_THRESHOLDS = {
    "seq_name_bad_last": 3.0,
    "nd_id": 2.0,
    "nd_select_name": 2.0,
    "nd_pipe30": 2.0,
    "nd_two_defs": 2.0,
    "nd_select_and_or": 2.0,
    "nd_obj_interp": 2.0,
    "nd_obj_interp_def": 2.0,
    "doc_select_and_or": 2.0,
    "doc_and_def": 2.0,
    "wide_keys_unsorted": 10.0,
    # #8992: the pull request that adds the row also makes it cheaper than its base: -8.8% on
    # x86_64 and -5.6% on ARM64 in CI.
    "yaml_noted_reshape": 10.0,
}

# #7913: nine one-off entries above stayed for up to four weeks after `main` had their changes,
# because nothing but a comment said they were one-off. Every entry above `DEFAULT_THRESHOLD` is
# now named in exactly one of these: `ONE_OFF_UNTIL`, with the number of the pull request whose
# change it covers, or `PERMANENT_LOOSE`. `scripts/test_perf_guard.py` fails once `main` is
# `ONE_OFF_GRACE_MERGES` merges past that pull request's merge, which leaves the pull request's
# own runs, the merge queue behind it and the follow-up that removes the entry room to pass.
ONE_OFF_UNTIL = {"yaml_noted_reshape": 9717}
PERMANENT_LOOSE = frozenset({"wide_keys_unsorted"})
ONE_OFF_GRACE_MERGES = 50


def stale_one_offs(subjects, one_offs=None, grace=ONE_OFF_GRACE_MERGES):
    """The rows of `one_offs` (row -> pull request number) whose pull request was merged `grace`
    or more first-parent commits before HEAD. `subjects` is `git log --first-parent --format=%s`,
    HEAD first; a pull request it does not hold (not merged yet, or a shallow clone) is not stale."""
    one_offs = ONE_OFF_UNTIL if one_offs is None else one_offs
    merged = {}
    for age, subject in enumerate(subjects):
        words = subject.split()
        if words[:3] == ["Merge", "pull", "request"] and len(words) > 3:
            merged.setdefault(words[3], age)
    return sorted(row for row, pr in one_offs.items() if merged.get(f"#{pr}", -1) >= grace)

# argparse wants a plain string for `epilog`; keeping it as a real constant
# (not a slice of `__doc__`) means reflowing the module docstring above can
# never silently truncate or misplace `--help` output.
EPILOG = (
    "The query/shape matrix is #1523's own \"minimum viable set\": #1514's two "
    "regressions were complementary and each was invisible to the other's own "
    "signal (one showed only in a `wide`-shaped `keys_unsorted` query, the "
    "other only in a plain `.` identity query and would have looked like an "
    "*improvement* under `keys_unsorted` alone) -- so this covers both queries "
    "against both a `wide` (many top-level keys, no nesting) and a `users` "
    "(typical small-record) shape, plus an `arrays` shape (no objects, "
    "isolates whether a regression is object-specific) and one `yq`-mode "
    "query (the shared evaluator's cost is otherwise unverified in yq mode "
    "at all) -- #2655 adds a second yq-mode row below. #2655 also added "
    "path-mode coverage on top of that: every row before #2655 read only, "
    "so a regression confined to del()/=/path(...)/an as binding's resolver "
    "passed at -0.0% no matter how large. users_del_select/"
    "users_del_bound_select exercise resolve_node/resolve_node_sink "
    "(needs_path_prepass's multi-path route); users_assign_scores/"
    "users_path_walk exercise the single-path walkers instead (a plain "
    "field/iterate target skips resolve_node entirely) -- first coverage "
    "for that route, not a second instance of the other two rows'. "
    "users_yq_del_select covers yq-mode writes (a different route, "
    "evaluate_yaml_cursor's DOM path) than any jq-mode row. |= is not yet "
    "covered either way -- #2905."
)


def positive_int(text):
    value = int(text)
    if value < 1:
        raise argparse.ArgumentTypeError(f"must be >= 1, got {value}")
    return value


def parse_args(argv=None):
    p = argparse.ArgumentParser(
        description="CI instruction-count regression guard for succinctly jq/yq.",
        formatter_class=argparse.RawDescriptionHelpFormatter,
        epilog=EPILOG,
    )
    p.add_argument("--binary", required=True, help="path to the succinctly binary (release build)")
    baseline_source = p.add_mutually_exclusive_group()
    baseline_source.add_argument("--baseline", default="tests/data/perf-guard-baseline.json",
                    help="path to the checked-in baseline file")
    baseline_source.add_argument("--baseline-binary", default=None,
                    help="path to a second built binary (e.g. the PR's git merge-base) to "
                         "measure and compare against instead of --baseline -- cancels drift "
                         "from any cause shared by both binaries (staleness, codegen shift, "
                         "toolchain version), since both are built the same way in the same "
                         "run. Only valid with --check (issue #1582).")
    p.add_argument("--arch", required=True,
                    help="baseline key for this run, e.g. x86_64/ARM64-Linux -- instruction "
                         "counts are architecture-specific (different ISA, different codegen), "
                         "so the baseline file holds one set of counts per arch, not one shared "
                         "set")
    p.add_argument("--valgrind-bin", default="valgrind", help="path to valgrind")
    p.add_argument("--threshold", type=float, default=DEFAULT_THRESHOLD,
                    help="max allowed instruction-count drift, in percent")
    p.add_argument("--reps", type=positive_int, default=3,
                    help="measurement repetitions per query (median reported)")
    mode = p.add_mutually_exclusive_group(required=True)
    mode.add_argument("--check", action="store_true", help="compare against the baseline; exit 1 on drift")
    mode.add_argument("--update-baseline", action="store_true", help="overwrite the baseline file")
    return p.parse_args(argv)


def _run_generate(binary, pattern, size, seed, out_path):
    cmd = [binary, "json", "generate", size, "-p", pattern, "-s", str(seed), "-o", out_path]
    result = subprocess.run(cmd, stdout=subprocess.DEVNULL, stderr=subprocess.PIPE, text=True)
    return cmd, result


def generate_fixture(binary, pattern, size, seed, out_path):
    cmd, result = _run_generate(binary, pattern, size, seed, out_path)
    if result.returncode != 0:
        sys.exit(f"'{' '.join(cmd)}' exited {result.returncode}; stderr:\n{result.stderr}")


def pattern_is_unknown(stderr, pattern):
    """Whether `stderr` is `json generate` refusing `pattern` itself (clap's `invalid value
    '<pattern>' for '--pattern <PATTERN>'`), as opposed to any other way generating can fail."""
    return f"invalid value '{pattern}' for '--pattern" in stderr


def generate_fixture_if_known(binary, pattern, size, seed, out_path):
    """[`generate_fixture`] for the baseline binary (#6619): `False` when it does not know
    `pattern`, which is what a PR that adds a generator pattern and a row over it looks like to the
    merge-base build it is compared with. Any other failure is as fatal as it is for the binary
    under test."""
    cmd, result = _run_generate(binary, pattern, size, seed, out_path)
    if result.returncode == 0:
        return True
    if pattern_is_unknown(result.stderr, pattern):
        return False
    sys.exit(f"'{' '.join(cmd)}' exited {result.returncode}; stderr:\n{result.stderr}")


def generate_compact_fixture(binary, source_path, out_path):
    """Canonicalizes `source_path` into compact jq output by running the
    binary under test over it (`jq -c .`), rather than assuming the
    generator's own formatting already matches that binary's writer byte for
    byte -- self-certifying, and deterministic given a fixed source file
    (#2608). This is what makes `users_compact_identity` reach
    `stream_json`'s canonical-compact echo fast path: the fast path only
    fires when the span it's about to write is *exactly* what this same
    write path would have produced anyway."""
    cmd = [binary, "jq", "-c", ".", source_path]
    with open(out_path, "wb") as out:
        result = subprocess.run(cmd, stdout=out, stderr=subprocess.PIPE)
    if result.returncode != 0:
        sys.exit(
            f"'{' '.join(cmd)}' exited {result.returncode}; stderr:\n"
            f"{result.stderr.decode(errors='replace')}"
        )


def generate_lines_fixture(binary, source_path, out_path):
    """Writes `source_path`'s `users` records one compact object per line
    (`jq -c '.users[]'`) for the `-R` rows (#3479), using the binary under
    test for the same reason `generate_compact_fixture` does. The `.json`
    extension is load-bearing for the `yq`-mode rows, as for every other
    fixture here."""
    cmd = [binary, "jq", "-c", ".users[]", source_path]
    with open(out_path, "wb") as out:
        result = subprocess.run(cmd, stdout=out, stderr=subprocess.PIPE)
    if result.returncode != 0:
        sys.exit(
            f"'{' '.join(cmd)}' exited {result.returncode}; stderr:\n"
            f"{result.stderr.decode(errors='replace')}"
        )


def write_lf_led_fixture(source_path, out_path):
    """Writes `source_path` with one LF before it, for `SEQ_LF_LED_ROWS` (#7260): a `--seq` stream
    whose first byte is not an RS is handed whole to the route that walks it with jq's reader."""
    with open(source_path, "rb") as f:
        data = f.read()
    with open(out_path, "wb") as f:
        f.write(b"\n" + data)


def inject_duplicate_last_member(compact_path, out_path):
    """Byte-edits `compact_path` (expected to end `...}]}`, i.e. a top-level
    `{"users":[...]}` document) into `users_compact_latefail`'s twin: the
    last user object's last member (`"score":N`, no decoding involved) is
    duplicated immediately before that object's own closing `}` --
    `{"...,"score":5}]}` -> `{...,"score":5,"score":5}]}`. Deliberately raw
    bytes, not a JSON parse -- the fixture this runs on is already known-
    canonical compact `users` output (`generate_compact_fixture`), so its
    shape is fixed and a byte search is both simpler and cannot itself
    perturb the very spelling `users_compact_identity`'s twin needs to stay
    unchanged (#2608). A duplicate key is syntactically legal JSON (jq's own
    "last value wins" semantics apply on re-render), so the result still
    round-trips -- it is only *not certifiable as canonical*, which is the
    point: `canonical_compact_jq_span_end`'s duplicate-key check rejects it
    only once it reaches this last object, after walking every one before
    it."""
    with open(compact_path, "rb") as f:
        data = f.read()
    tail = b"}]}"
    close_brace = data.rfind(tail)
    if close_brace == -1:
        sys.exit(
            f"{compact_path}: expected a '{tail.decode()}' tail (top-level "
            f"{{\"users\":[...]}} document) -- unexpected users-fixture shape"
        )
    comma = data.rfind(b",", 0, close_brace)
    if comma == -1:
        sys.exit(f"{compact_path}: no comma found before the last object's closing brace")
    last_member = data[comma + 1:close_brace]
    new_data = data[:close_brace] + b"," + last_member + data[close_brace:]
    with open(out_path, "wb") as f:
        f.write(new_data)


def generate_mid_width_fixture(out_path):
    """Writes `MID_WIDTH_OBJECTS` objects of `MID_WIDTH_KEYS` keys each as one
    compact top-level array (#4168). Every object has the same key set
    (`k0000`..`k0511`, so none repeats a key and the census has nothing to
    reject) and a 3-digit integer per key from a generator seeded with
    `FIXTURE_SEED`. Pure Python and independent of the binary under test, so a
    `--baseline-binary` run measures byte-identical input on both sides."""
    rng = random.Random(FIXTURE_SEED)
    keys = [f"k{i:04d}" for i in range(MID_WIDTH_KEYS)]
    objects = []
    for _ in range(MID_WIDTH_OBJECTS):
        members = ",".join(f'"{key}":{rng.randrange(100, 1000)}' for key in keys)
        objects.append("{" + members + "}")
    with open(out_path, "w") as out:
        out.write("[" + ",".join(objects) + "]\n")


def synthetic_records():
    """The `RECORDS_COUNT` compact records of the #7798 rows, in order. Seeded with `FIXTURE_SEED`, so
    every run writes the same bytes. `score` is last, so `-e -c '.[]'` ends on a number (truthy) and
    exits 0."""
    rng = random.Random(FIXTURE_SEED)
    records = []
    for i in range(RECORDS_COUNT):
        age = rng.randrange(18, 80)
        active = "true" if rng.randrange(2) else "false"
        score = rng.randrange(1000)
        records.append(f'{{"id":{i},"name":"user{i}","age":{age},"active":{active},"score":{score}}}')
    return records


def records_yaml():
    """`synthetic_records` as one block YAML document, `{"users": [...]}`, each record an item of
    plain scalars with an `email` added after `name` (#5429)."""
    lines = ["users:"]
    for record in synthetic_records():
        fields = json.loads(record)
        fields = {"id": fields["id"], "name": fields["name"],
                  "email": f"{fields['name']}@example.org", **fields}
        first = True
        for key, value in fields.items():
            text = ("true" if value else "false") if isinstance(value, bool) else value
            lines.append(f"  {'- ' if first else '  '}{key}: {text}")
            first = False
    return "\n".join(lines) + "\n"


def records_yaml_noted():
    """`records_yaml` with presentation on every record: a comment on its `id` and its `name` in
    single quotes (#8992)."""
    lines = []
    for line in records_yaml().splitlines():
        key, _, value = line.partition(": ")
        if key == "  - id":
            line = f"{line} # record {value}"
        elif key == "    name":
            line = f"{key}: '{value}'"
        lines.append(line)
    return "\n".join(lines) + "\n"


def cut_points(text, parts):
    """Where `split_text` cuts `text` into `parts`: at `k * len / parts`, moved forward while the cut
    would fall on or right after a newline or space, so a value spans every boundary (a record of the
    array, or a line of the NDJSON) and each file but the last ends inside one (#7750's shape)."""
    cuts = []
    for k in range(1, parts):
        c = k * len(text) // parts
        while text[c - 1:c] in (b"\n", b" ") or text[c:c + 1] == b"\n":
            c += 1
        cuts.append(c)
    return cuts


def split_text(text, parts):
    """`text` cut at `cut_points` into `parts` byte strings that concatenate back to it."""
    bounds = [0] + cut_points(text, parts) + [len(text)]
    return [text[bounds[i]:bounds[i + 1]] for i in range(parts)]


# JSON source fragments of `escapes-ndjson`, already escaped; all but the three plain words hold a
# backslash. No escape jq refuses (#7758's shape: a search for a refused escape pays per backslash).
ESCAPE_FRAGMENTS = (
    r"line\nbreak", r"say \"hi\"", r"C:\\path\\to", r"caf\u00e9", "café", r"smile \ud83d\ude00",
    r"tab\there", r"a\/b", r"\"q\"", r"\\", r"\n", r"\ud83d\ude00\ud83d\ude00", "word", r"x\ty", "été",
)


def escapes_ndjson():
    """`ESCAPES_BYTES` or a little more of NDJSON whose strings are dense with escapes, one object
    per line (with an escaped key and nested object as well), seeded with `FIXTURE_SEED`."""
    rng = random.Random(FIXTURE_SEED)

    def text(n):
        return " ".join(ESCAPE_FRAGMENTS[rng.randrange(len(ESCAPE_FRAGMENTS))] for _ in range(n))

    lines = []
    written = 0
    i = 0
    while written < ESCAPES_BYTES:
        line = (
            '{"id":%d,"name":"%s","text":"%s","tags":["%s","%s"],"k\\"ey":{"note\\n":"%s"},"score":%d}\n'
            % (i, text(3), text(12), text(1), text(2), text(4), rng.randrange(1000))
        ).encode()
        lines.append(line)
        written += len(line)
        i += 1
    return b"".join(lines)


def write_synthetic_fixtures(tmp):
    """Writes the fixtures of `SYNTHETIC_PATTERNS` under `tmp` and returns {pattern: [paths]}, the
    files a row passes after its filter, in order (none for `none`). Pure Python and independent of
    the binary under test (#7798)."""
    records = synthetic_records()
    ndjson = "".join(r + "\n" for r in records).encode()
    array = ("[" + ",\n".join(records) + "]\n").encode()
    doc = ('{"users":[' + ",".join(records) + "]}\n").encode()
    texts = {
        "records-ndjson": [ndjson],
        "records-doc": [doc],
        "records-array-2": split_text(array, 2),
        "records-array-16": split_text(array, 16),
        "escapes-ndjson": [escapes_ndjson()],
        "none": [],
        "records-yaml": [records_yaml().encode()],
        "records-yaml-header": [(YAML_HEADER + records_yaml()).encode()],
        "records-yaml-noted": [records_yaml_noted().encode()],
    }
    paths = {}
    for pattern in SYNTHETIC_PATTERNS:
        parts = texts[pattern]
        paths[pattern] = []
        for i, part in enumerate(parts):
            # The extension is what format detection reads: `.json` but for `SYNTHETIC_EXTENSIONS`.
            extension = SYNTHETIC_EXTENSIONS.get(pattern, ".json")
            path = os.path.join(tmp, f"{pattern}" + (f".{i:02d}" if len(parts) > 1 else "") + extension)
            with open(path, "wb") as f:
                f.write(part)
            paths[pattern].append(path)
    return paths


def run_cachegrind_once(valgrind_bin, binary, mode, flags, filter_expr, fixture_paths):
    with tempfile.TemporaryDirectory() as tmp:
        log = os.path.join(tmp, "cg.log")
        cg_out = os.path.join(tmp, "cg.out")
        cmd = [
            valgrind_bin, "--tool=cachegrind", f"--log-file={log}",
            f"--cachegrind-out-file={cg_out}",
            binary, mode, *flags, filter_expr, *fixture_paths,
        ]
        # `--log-file` captures valgrind's own diagnostics; the *traced*
        # binary's stderr is separate and captured too (not discarded) so a
        # failure -- the traced binary erroring on a query it always used to
        # handle, for instance -- reports why, not just an opaque nonzero
        # exit. `LC_ALL=C` pins cachegrind's number formatting so a locale
        # change on the runner can't silently alter how IR_PATTERN below
        # needs to parse it.
        env = {**os.environ, "LC_ALL": "C"}
        # A row with no input file (#7798's `-n` fold rows) reads an empty stdin rather than
        # whatever the guard itself was started with; a row with files keeps the stdin it had.
        stdin = None if fixture_paths else subprocess.DEVNULL
        result = subprocess.run(cmd, stdin=stdin, stdout=subprocess.PIPE, stderr=subprocess.PIPE,
                                text=True, env=env)
        if result.returncode != 0:
            sys.exit(
                f"'{' '.join(cmd)}' exited {result.returncode}; stderr:\n{result.stderr}"
            )
        # A query that silently starts producing no output (a bug that
        # changes correctness, not just cost) would look exactly like a
        # legitimate speedup -- catch that before the instruction count is
        # ever trusted, rather than only checking the exit code.
        if not result.stdout.strip():
            sys.exit(
                f"'{' '.join(cmd)}' exited 0 but produced no output -- refusing to trust "
                f"its instruction count (a correctness regression can look exactly like a "
                f"speedup)"
            )
        if not os.path.exists(log):
            sys.exit(f"'{' '.join(cmd)}' exited 0 but wrote no cachegrind log at {log}")
        with open(log) as f:
            text = f.read()
        m = IR_PATTERN.search(text)
        if not m:
            sys.exit(f"could not find instruction count in cachegrind output:\n{text}")
        return int(m.group(1).replace(",", ""))


def measure_query(valgrind_bin, binary, mode, flags, filter_expr, fixture_paths, reps):
    counts = [
        run_cachegrind_once(valgrind_bin, binary, mode, flags, filter_expr, fixture_paths)
        for _ in range(reps)
    ]
    # `statistics.median` returns a float for an even-length input (the
    # average of the two middle values) but an int for odd-length -- round
    # to a plain int either way so the baseline file's schema doesn't flip
    # between int/float purely as a side effect of --reps's parity.
    return round(statistics.median(counts))


# #6153: where the scratch directory of a measurement lives. Not `$TMPDIR`: the length of the path a
# binary is started from moves some rows' instruction counts (see `measured_path`), so it has to be
# the same on every machine. `/tmp/tmpXXXXXXXX/bin/succinctly` is 31 characters.
SCRATCH_ROOT = "/tmp" if os.path.isdir("/tmp") else None

# The lengths of the started path that read 956.33M on `arrays_map_iterate` where 900.79M is the
# other answer (ubuntu-26.04, glibc 2.43, valgrind 3.26): 36 to 51 characters. `measured_path` stays
# out of it, and the self-tests pin that.
SLOW_PATH_LENGTHS = range(36, 52)


def measured_path(tmp, binary):
    """The path `binary` is started from under valgrind (#6153): a symlink to it named
    `<tmp>/bin/succinctly`, so every binary the guard measures, in any run, is started from a path
    of one length however its caller spelled it. The instruction count of a row can depend on that
    length; docs/guides/benchmarking.md has the sweep and the rows it moved."""
    bin_dir = os.path.join(tmp, "bin")
    os.makedirs(bin_dir)
    path = os.path.join(bin_dir, "succinctly")
    os.symlink(os.path.abspath(binary), path)
    return path


def measure_all(binary, valgrind_bin, reps, label="binary", baseline_run=False):
    """Generate each distinct (pattern, size) fixture exactly once -- several
    `QUERIES` rows share one, and regenerating an identical file per row
    would be pure waste -- then measure every query against its fixture.
    Returns {query_id: median instruction count}. `label` only affects the
    printed header, distinguishing this run's output in CI logs when
    `measure_all` is called twice (current binary, then --baseline-binary).

    With `baseline_run`, a row whose fixture the binary cannot generate because it does not know
    the pattern is left out of the result (#6619): the row is new in this PR, and `report_drift`
    says so instead of comparing it."""
    with tempfile.TemporaryDirectory(dir=SCRATCH_ROOT) as tmp:
        fixture_paths = {}
        for _, pattern, size, _, _ in QUERIES:
            shape = (pattern, size)
            if pattern == MID_WIDTH_PATTERN or pattern in SYNTHETIC_PATTERNS:
                continue  # synthesized below, not generated by the binary
            if shape not in fixture_paths:
                # `succinctly json generate` always writes JSON; the `.json`
                # extension matters for the `yq`-mode query above -- `yq`'s
                # input-format auto-detection is by file extension, not
                # content sniffing, so this is what makes it resolve to JSON
                # rather than falling through to YAML's own default.
                path = os.path.join(tmp, f"{pattern}_{size}.json")
                if baseline_run:
                    known = generate_fixture_if_known(binary, pattern, size, FIXTURE_SEED, path)
                else:
                    generate_fixture(binary, pattern, size, FIXTURE_SEED, path)
                    known = True
                fixture_paths[shape] = path if known else None

        # #2608: `users_compact_identity`/`users_compact_latefail` don't read
        # a generated fixture directly -- they're derived from the base
        # `users`/2mb one above, using this run's own `binary` (so a fixture
        # measured against `--baseline-binary` is canonicalized by *that*
        # binary's writer, not this run's, keeping each `measure_all` call
        # self-consistent the same way its own fixture generation already is).
        derived_fixture_paths = {}
        if ("users", "2mb") not in fixture_paths:
            # Fail loudly rather than fall back to measuring `-c .` over the
            # pretty-printed fixture: that early-fails on its first whitespace
            # byte and never reaches the echo, so the rows would keep
            # reporting a number for a shape they no longer measure (#2608
            # review) -- the same blind spot the row comment above warns
            # about.
            sys.exit(
                "the #2608 compact rows derive from the `users`/2mb fixture, which is no "
                "longer in QUERIES -- re-derive them from a shape that is, or drop them"
            )
        base = fixture_paths[("users", "2mb")]
        compact_path = os.path.join(tmp, "users_2mb_compact.json")
        generate_compact_fixture(binary, base, compact_path)
        derived_fixture_paths["users_compact_identity"] = compact_path
        latefail_path = os.path.join(tmp, "users_2mb_compact_latefail.json")
        inject_duplicate_last_member(compact_path, latefail_path)
        derived_fixture_paths["users_compact_latefail"] = latefail_path
        # #3479: the `-R` rows read the same records one per line.
        lines_path = os.path.join(tmp, "users_2mb_lines.json")
        generate_lines_fixture(binary, base, lines_path)
        for query_id in LINES_FIXTURE_ROWS:
            derived_fixture_paths[query_id] = lines_path

        # #7260: the `--seq` rows read their stream behind one LF (`SEQ_LF_LED_ROWS`). A baseline
        # that cannot generate the stream (#6619) leaves the rows out, as it leaves out its own.
        seq_source = fixture_paths.get(SEQ_LF_LED_SOURCE)
        if seq_source is not None:
            lf_led_path = os.path.join(tmp, "json-seq-bad-last_2mb_lf_led.json")
            write_lf_led_fixture(seq_source, lf_led_path)
            for query_id in SEQ_LF_LED_ROWS:
                derived_fixture_paths[query_id] = lf_led_path

        # #4168: the mid-width census row's fixture, written by this script.
        mid_width_path = os.path.join(tmp, "mid512_4mb.json")
        generate_mid_width_fixture(mid_width_path)
        derived_fixture_paths[MID_WIDTH_ROW] = mid_width_path

        # #7798: the per-record, multi-file, escape-heavy and fold rows' fixtures, written by this
        # script: a list of files per pattern (several for a split document, none for `none`).
        synthetic_paths = write_synthetic_fixtures(tmp)

        # What valgrind starts, and so what `argv[0]` is: see `measured_path`. The fixtures above
        # are still written by `binary` itself, from wherever the caller put it.
        run_binary = measured_path(tmp, binary)

        measured = {}
        print(f"Measuring {label} ({binary}):")
        print(f"{'query':<26} {'instructions':>16}")
        print("-" * 44)
        for query_id, pattern, size, mode, filter_expr in QUERIES:
            # Not `.get(query_id, fixture_paths[...])`: that evaluates the
            # default eagerly, and a derived row has no generated fixture.
            if pattern in SYNTHETIC_PATTERNS:
                inputs = synthetic_paths[pattern]
            else:
                fixture_path = derived_fixture_paths.get(query_id) or fixture_paths[(pattern, size)]
                if fixture_path is None:
                    print(f"{query_id:<26} {'(pattern unknown to this binary)':>16}")
                    continue
                inputs = [fixture_path]
            flags = QUERY_FLAGS.get(query_id, [])
            row_reps = SYNTHETIC_REPS if pattern in SYNTHETIC_PATTERNS else reps
            ir = measure_query(valgrind_bin, run_binary, mode, flags, filter_expr, inputs, row_reps)
            measured[query_id] = ir
            print(f"{query_id:<26} {ir:>16,.0f}")
            sys.stdout.flush()
        print()
    return measured


def report_drift(baseline, measured, default_threshold):
    """Print the per-row table and return the rows over their threshold, as
    [(query_id, drift, threshold)]. A row the baseline has no number for is new in this PR (its
    fixture is one the baseline binary cannot generate, #6619): it is printed and not compared, as
    a new row has nothing accepted against it yet."""
    failed = []
    print(f"{'query':<26} {'baseline':>14} {'current':>14} {'drift':>8}")
    print("-" * 66)
    for query_id, _, _, _, _ in QUERIES:
        cur = measured[query_id]
        if query_id not in baseline:
            print(f"{query_id:<26} {'(new row)':>14} {cur:>14,.0f} {'':>8}  not compared")
            continue
        base = baseline[query_id]
        drift = (cur / base - 1) * 100 if base else float("inf")
        threshold = QUERY_THRESHOLDS.get(query_id, default_threshold)
        flag = "  <-- FAIL" if abs(drift) > threshold else ""
        print(f"{query_id:<26} {base:>14,.0f} {cur:>14,.0f} {drift:>+7.1f}%{flag}")
        if abs(drift) > threshold:
            failed.append((query_id, drift, threshold))
    return failed


def load_baseline_file(path):
    """The whole checked-in file: {arch: {query_id: instructions}}."""
    if not os.path.exists(path):
        return {}
    with open(path) as f:
        try:
            return json.load(f)
        except json.JSONDecodeError as e:
            sys.exit(f"{path} is not valid JSON ({e}) -- a stale conflict marker from a bad "
                     f"rebase/merge, or a truncated write?")


def save_baseline_file(path, data):
    with open(path, "w") as f:
        json.dump(data, f, indent=2, sort_keys=True)
        f.write("\n")


def main(argv=None):
    args = parse_args(argv)

    if shutil.which(args.valgrind_bin) is None:
        sys.exit(
            f"valgrind not found at {args.valgrind_bin!r} -- install it (e.g. `apt-get install "
            f"valgrind` on Linux) or pass --valgrind-bin. This guard has no valgrind on macOS "
            f"(Apple Silicon isn't supported by valgrind at all), so it only runs on the "
            f"Linux CI legs (issue #1523)."
        )
    if not os.path.exists(args.binary):
        sys.exit(f"binary not found: {args.binary}")
    if not os.access(args.binary, os.X_OK):
        sys.exit(f"binary is not executable: {args.binary} (lost its execute bit in transit?)")

    if args.baseline_binary and args.update_baseline:
        sys.exit("--baseline-binary is only valid with --check -- there's nothing to update "
                 "a checked-in baseline *from* a transient second binary.")
    if args.baseline_binary:
        if not os.path.exists(args.baseline_binary):
            sys.exit(f"baseline binary not found: {args.baseline_binary}")
        if not os.access(args.baseline_binary, os.X_OK):
            sys.exit(f"baseline binary is not executable: {args.baseline_binary} (lost its "
                     f"execute bit in transit?)")

    # Fail fast on a missing/incomplete baseline before running any of the
    # (expensive, cachegrind-instrumented) measurements below. Instruction
    # counts are architecture-specific (different ISA, different codegen),
    # so the baseline file is keyed by `--arch` -- x86_64's counts are not a
    # valid baseline for ARM64-Linux's run or vice versa. None of this
    # applies when `--baseline-binary` is given: `measure_all` below always
    # returns exactly `known_ids`, so there's no file to be stale/incomplete.
    #
    # Loaded whenever `--baseline-binary` isn't in play -- including
    # `--update-baseline` -- because `--update-baseline` merges `measured`
    # into whatever this dict already holds and then writes the whole thing
    # back out. Gating the load on `args.check` left `--update-baseline`
    # starting from `{}` and overwriting the file with only the arch just
    # measured, silently deleting every other arch's entries (#1582).
    baseline_file = {}
    baseline = {}
    known_ids = {q[0] for q in QUERIES}
    if not args.baseline_binary:
        baseline_file = load_baseline_file(args.baseline)
    if args.check and not args.baseline_binary:
        baseline = baseline_file.get(args.arch, {})
        missing = known_ids - set(baseline)
        if missing:
            sys.exit(
                f"baseline for arch {args.arch!r} is missing entries for: {sorted(missing)} "
                f"-- run with --update-baseline first (and commit the result)."
            )

    measured = measure_all(args.binary, args.valgrind_bin, args.reps, label="current binary")

    if args.update_baseline:
        baseline_file[args.arch] = measured
        save_baseline_file(args.baseline, baseline_file)
        print(f"Wrote {len(measured)} entries for arch {args.arch!r} to {args.baseline}")
        return 0

    if args.baseline_binary:
        # A same-run comparison against the PR's own merge-base: whatever
        # staleness the checked-in file would carry (real accumulated drift,
        # codegen shift, toolchain version) is shared by both binaries here
        # and cancels out, leaving only what this binary's diff changed
        # (issue #1582).
        baseline = measure_all(args.baseline_binary, args.valgrind_bin, args.reps,
                                label="baseline binary", baseline_run=True)

    stale = set(baseline) - known_ids
    if stale:
        print(f"NOTE: baseline has stale entries no longer measured: {sorted(stale)}")

    failed = report_drift(baseline, measured, args.threshold)

    print()
    if failed:
        print(f"FAILED: {len(failed)} quer{'y' if len(failed) == 1 else 'ies'} exceeded "
              f"its threshold:")
        for query_id, drift, threshold in failed:
            print(f"  {query_id}: {drift:+.1f}% (threshold {threshold}%)")
        print()
        print(failure_advice(bool(args.baseline_binary)))
        return 1

    print("OK: all queries within threshold")
    return 0


def failure_advice(baseline_binary: bool) -> str:
    """The closing message printed after a failed run's per-query table
    (#3169). Must depend on `baseline_binary`: CI's `--baseline-binary` mode
    (every `pull_request` run, and a `push` run whose `before` is a real,
    buildable commit -- see ci.yml's own "Build previous-commit binary"
    step for the fallback case) never consults the checked-in baseline file
    at all -- `--update-baseline` is not just unhelpful there but rejected
    outright by `--baseline-binary is only valid with --check`, since
    there's nothing to update a checked-in baseline *from* a transient
    second binary. Advising it anyway sent a real PR (#3160) chasing a
    baseline regeneration that could never have changed the result -- the
    `QUERY_THRESHOLDS` override (see that dict's own comment for the
    procedure #2878/#2720/#2999/#3009 all followed) is what actually clears
    a `--baseline-binary` failure."""
    if baseline_binary:
        return (
            "A drift in either direction fails: a genuine improvement needs the same "
            "conscious threshold update as a regression, so a stale threshold can't "
            "quietly keep passing. This run compared against a same-run baseline binary "
            "(--baseline-binary), not the checked-in baseline file -- --update-baseline "
            "cannot help here and is rejected outright in this mode. If this is real and "
            "understood (new correctness work that genuinely costs more, or an "
            "optimization that genuinely costs less), add a QUERY_THRESHOLDS override "
            "sized from this run's own measured drift, and name the row in ONE_OFF_UNTIL with "
            "this pull request's number so it is removed once main carries the change (see "
            "that dict's own comment for the procedure). "
            "If it's unexpected, that's exactly what this guard exists to catch -- see "
            "docs/guides/benchmarking.md for how to investigate."
        )
    return (
        "A drift in either direction fails: a genuine improvement needs the same "
        "conscious baseline update as a regression, so a stale baseline can't quietly "
        "keep passing. If this is real and understood (new correctness work that "
        "genuinely costs more, or an optimization that genuinely costs less), re-run "
        "with --update-baseline and say why in the commit message. If it's unexpected, "
        "that's exactly what this guard exists to catch -- see "
        "docs/guides/benchmarking.md for how to investigate."
    )


if __name__ == "__main__":
    sys.exit(main())
