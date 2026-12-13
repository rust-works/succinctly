# jq Evaluator

[Home](../../) > [Docs](../) > [Reference](./) > jq Evaluator

A jq-compatible query language implementation that works with succinctly's semi-indexed documents, supporting both JSON and YAML inputs.

## What It Does

The jq module provides `parse()` and `eval()` functions that execute jq expressions against semi-indexed documents without building a DOM:

```rust
use succinctly::jq::{parse, eval, JqSemantics, QueryResult};
use succinctly::json::{JsonIndex, StandardJson};

let json = br#"{"users": [{"name": "Alice"}, {"name": "Bob"}]}"#;
let index = JsonIndex::build(json);
let cursor = index.root(json);

let expr = parse(".users[].name").unwrap();
let result = eval::<Vec<u64>, JqSemantics>(&expr, cursor);
```

## Architecture

```mermaid
graph TD
    Q[Query string] --> P[Parser\nsrc/jq/parser.rs]
    P --> AST[Expr AST\nsrc/jq/expr.rs]
    AST --> E[Evaluator\nsrc/jq/eval.rs, eval_generic.rs]
    E --> JQ[JqSemantics\nJSON input]
    E --> YQ[YqSemantics\nYAML input, type preservation]
    JQ --> D[Document trait\ncursor-based navigation]
    YQ --> D
    D --> R[QueryResult::One / QueryResult::Many]
```

### Generic over Document

The evaluator is generic over a `Document` trait, which is implemented by both `JsonIndex` and `YamlIndex` cursors. This means the same jq expression AST works for both JSON and YAML inputs.

### Evaluation Semantics

| Mode          | Used By      | Behavior                                           |
|---------------|--------------|----------------------------------------------------|
| `JqSemantics` | `sjq` (JSON) | Standard jq behavior                               |
| `YqSemantics` | `syq` (YAML) | Preserves YAML types (quoted strings stay strings) |

### Owned values and long number literals

A document number keeps its source token in `OwnedValue::NumberLiteral`. The internal
reindex bridge now writes that token verbatim at every length, so a filter sees the
same decimal value whether it reads the original cursor or a materialized value.
Computed floats retain their separate internal token, and NaN retains its sentinel.

The evaluator runs a bounded set of operations directly on owned state: entries
conversion, literal numeric updates to an existing object field, and their
supported pipes. Other expressions still use the lossless reindex bridge. Loop
results can be projected through the sink before array collection, so
`[while(.i < N; .i += 1) | .i]` stores only projected integers. An array
requesting all complete states still stores those states.

A generator that emits a large computed container into a later pipe stage
(`range([]; {}; [1]) | ...`, `while(...; . + [1]) | ...`) reaches the bridge once
per output, and the bridge serializes and indexes the whole container each time:
linear per output, quadratic over the run. A few stages therefore answer from the
owned tree instead -- `length`, a leading `.field`/`.[n]`, (#3439) `select(cond)`
when `cond` is a comparison/boolean over `type`, `length` of an array or object and
navigation, and (#6122) `map(.field)` / `map(.a.b)` / `map(.[n])` over an array
(each element's steps read off the tree; an element a step would raise on, or a
non-array, keeps the bridge) -- and any other stage still pays the bridge. The same
`map` is what lets `.users |= map(.age)` run on the one owned copy of the document:
it was written out as text and indexed once more, and read at 0.75x of jq 1.7.1 on a
Ryzen 9 7950X and 0.93x on an Apple M4 Pro at 7 MB. The producing loop is not
the cost: `range/3`'s generic loop appends to its accumulator in place once its
consumer lets go of each value; only a consumer that *keeps* every value forces a
copy per step, in jq as well (`/usr/bin/jq` 1.7.1: 0.16 s at 10,000 steps, 0.71 s at 20,000).

See [the #3025 spike](../plan/issue-3025-spike.md) for the 200,000-digit
cost and the [implementation results](../plan/issue-3025-results.md).

### Path mode: the carried register

jq's `path(f)` runs `f` with a register `(path, value)` that only navigation advances, and checks
it with pointer identity (`jv_identical`) at every index, `getpath` and the end of the path. A
jq-mode program whose path target is more than navigation -- an argument of `path`/`del`/`pick`,
or an assignment target, that binds, folds, branches, retries a `?//` or calls a function -- runs
whole through the path-mode interpreter ([src/jq/path_mode.rs](../../src/jq/path_mode.rs)), which
carries that register with every output instead of inferring it. Its values use `OwnedValue`'s
storage identity (shared containers, promoted strings and number literals), and jq's C builtins
that hand back their input are listed in `src/jq/c_builtin_identity.rs`. Navigation-only targets
and value filters over them (`select`, `//`, `first`, a caught `try`) stay on the streaming
walkers. See [ADR-0026](../adrs/adr-0026.md) for the decision and the
[Phase 0 spike report](../plan/jq-path-mode-interpreter-spike.md) for how it was measured.

### Streaming

For large outputs, the evaluator supports streaming via `StreamableValue`, writing results incrementally without buffering the entire output. The YAML identity query (`yq '.'`) uses direct cursor-to-JSON streaming (P9 optimization).

### Optimization milestones (#8850–#8870)

Eleven focused optimization PRs landed across the full `succinctly jq` stack (from `2453f0419` to `7eca99981`), with `scripts/perf-guard.py` tight thresholds restored in `#8871`:

| PR    | Layer / Optimization                                                                                                         |
|-------|------------------------------------------------------------------------------------------------------------------------------|
| #8850 | Zero-alloc CLI output formatting, SIMD jq string escaping, and callback streaming                                            |
| #8852 | `select_in_word`, `ib_select1_sequential`, BP navigation, and `ArrayOf` hot paths                                            |
| #8854 | Zero-alloc truthiness, direct field-compare `select`, owned `tojson`/`fromjson`/`join`, and single-object fast path          |
| #8855 | Memo bloom/MRU in-place hits, zero-copy regex/date inputs, and span-only `sub`/`gsub`/`scan`/`split`                         |
| #8857 | Zero-clap `jq` argv fast path, lazy `ModuleLoader`/`program_context`, `Cow` `ColorScheme`, and main-thread fast path         |
| #8858 | NEON `STEP_TABLE` semi-indexer, fused single-pass BP build, 0-alloc 1-word BP, O(1) `max_excess_exceeds`, identity echo      |
| #8861 | Homogeneous scalar sort, inline `SortKey`, stack-16 object compare, O(N+M) array sub/`contains`, lazy `paths(f)`, `--stream` |
| #8862 | Zero-copy SWAR `JvParser` strings and batched NDJSON semi-indexing                                                           |
| #8866 | 14-byte inline SSO in `SharableLiteral` (cold out-of-line heap clone/drop), fast `parse_i64_exact`, SWAR `json_fast`         |
| #8868 | Zero-AST-clone thread-local lexical fold environment for `reduce`/`foreach` loop variables                                   |
| #8870 | 64-byte bit-parallel SIMD/CLMUL stage-1 Standard Cursor semi-indexer (NEON + AVX2/PCLMULQDQ)                                 |

Cumulative interleaved A/A'/B wall-time impact (`2453f0419` to `7eca99981`, 7 reps, byte-identical output; rows with `|A/A'| > 1.5%` excluded and marked `-`):

| Workload                  |  Apple M6 (ARM64) | M6 Speedup | Ryzen 9 7950X (x86_64) | 7950X Speedup |
|---------------------------|------------------:|-----------:|-----------------------:|--------------:|
| `array_sub 15k-8k ints`   | 194.17 -> 3.55 ms | **54.72x** |      287.33 -> 2.77 ms |   **103.59x** |
| `ndjson50k -c .`          |  16.49 -> 6.03 ms |  **2.74x** |       20.53 -> 6.73 ms |     **3.05x** |
| `arrays10m length`        |  15.15 -> 7.94 ms |  **1.91x** |      16.66 -> 13.03 ms |     **1.28x** |
| `users10m .users[0].name` |  13.27 -> 8.24 ms |  **1.61x** |      15.91 -> 13.18 ms |     **1.21x** |
| `users10m -c .`           | 18.51 -> 11.64 ms |  **1.59x** |      22.92 -> 16.89 ms |     **1.36x** |
| `users10m select+map`     | 51.65 -> 34.44 ms |  **1.50x** |                      - |             - |
| `numbers10m length`       |                 - |          - |      29.62 -> 20.13 ms |     **1.47x** |
| `ndjson50k select+obj`    | 37.01 -> 25.76 ms |  **1.44x** |      60.53 -> 37.42 ms |     **1.62x** |
| `reduce obj_update 20k`   |   8.20 -> 5.82 ms |  **1.41x** |        9.65 -> 6.70 ms |     **1.44x** |
| `reduce sum 100k`         |  11.50 -> 8.20 ms |  **1.40x** |      15.89 -> 12.56 ms |     **1.27x** |
| `users5m \|= update`      | 43.47 -> 31.78 ms |  **1.37x** |      92.68 -> 72.08 ms |     **1.29x** |
| `users5m del(select)`     | 38.03 -> 28.13 ms |  **1.35x** |      65.37 -> 56.42 ms |     **1.16x** |
| `users5m sort_by(.score)` | 29.08 -> 22.39 ms |  **1.30x** |      48.57 -> 33.26 ms |     **1.46x** |
| `wide5m to_entries`       | 35.93 -> 28.15 ms |  **1.28x** |      68.49 -> 57.80 ms |     **1.18x** |
| `escaped5m -c .`          |   7.94 -> 6.28 ms |  **1.26x** |       11.53 -> 8.08 ms |     **1.43x** |
| `users5m group_by(.age)`  | 28.34 -> 22.65 ms |  **1.25x** |      46.26 -> 32.90 ms |     **1.41x** |
| `users10m . (pretty)`     | 29.90 -> 26.07 ms |  **1.15x** |                      - |             - |
| `wide5m keys_unsorted`    | 11.54 -> 10.22 ms |  **1.13x** |                      - |             - |
| `startup 50x (-nc 1+1)`   |                 - |          - |      51.01 -> 43.39 ms |     **1.18x** |
| **Geomean (readable)**    |    **17/19 rows** | **1.788x** |         **16/19 rows** |    **1.841x** |

## Supported Syntax

The implementation covers a substantial subset of jq:

- **Navigation**: `.field`, `.[n]`, `.[]`, `.[n:m]`, `..` (recursive descent)
- **Construction**: `[expr]` (arrays), `{key: expr}` (objects)
- **Operators**: arithmetic (`+`, `-`, `*`, `/`, `%`), comparison, boolean (`and`, `or`, `not`), alternative (`//`)
- **Assignment**: `=`, `|=`, `+=`, `-=`, `*=`, `/=`, `%=`, `//=`, `del()`
- **Control flow**: `if-then-else-end`, `try-catch`, pipes (`|`), comma (multiple outputs)
- **Builtins**: `length`, `keys`, `values`, `has()`, `in()`, `map()`, `select()`, `empty`, `range()`, `limit()`, `first()`, `last()`, `type`, `tostring`, `tonumber`, `ascii_downcase`, `ascii_upcase`, `split()`, `join()`, `test()`, `match()`, `capture()`, `gsub()`, `sub()`, `ltrimstr()`, `rtrimstr()`, `startswith()`, `endswith()`, `contains()`, `inside()`, `indices()`, `sort_by()`, `group_by()`, `unique_by()`, `min_by()`, `max_by()`, `flatten`, `transpose`, `to_entries`, `from_entries`, `with_entries`, `paths`, `getpath`, `setpath`, `delpaths`, `leaf_paths`, `env`, `input`, `inputs`, `debug`, `stderr`, `halt`, `halt_error`, `def-;` (function definitions), `label-break`, `foreach`, `reduce`, `$__loc__`, `@format` strings
- **Format functions**: `@csv`, `@tsv`, `@dsv(delim)`, `@json`, `@text`, `@uri`, `@base64`, `@base64d`, `@html`, `@sh`, `@yaml`, `@props`
- **Position navigation** (succinctly extension): `at_offset(n)`, `at_position(line; col)`

## Depends On

- [JsonIndex](../parsing/json-index.md) — cursor API for JSON documents
- [YamlIndex](../parsing/yaml-index.md) — cursor API for YAML documents
- [DsvIndex](../parsing/dsv-index.md) — via `--input-dsv` flag

## Source & Docs

- Implementation: [src/jq/](../../src/jq/) (parser.rs, expr.rs, eval.rs, eval_generic.rs, path_mode.rs, value.rs, stream.rs, lazy.rs, document.rs)
- CLI integration: [src/bin/succinctly/jq_runner.rs](../../src/bin/succinctly/jq_runner.rs), [src/bin/succinctly/yq_runner.rs](../../src/bin/succinctly/yq_runner.rs)
- CLI guide: [guides/cli.md](../guides/cli.md)
