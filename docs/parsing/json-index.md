# JsonIndex

[Home](../../) > [Docs](../) > [Parsing](./) > JsonIndex

Semi-index for JSON documents. Builds a structural index (19-38% of the input, see [Index Size](../architecture/semi-indexing.md#index-size)) enabling O(1) navigation without constructing a DOM tree.

## What It Does

`JsonIndex` scans a JSON document once, producing:

| Component                 | Purpose                        | Size                                     |
|---------------------------|--------------------------------|------------------------------------------|
| Interest Bits (IB)        | Mark structural byte positions | 12.5% of input (one bit per byte)        |
| IB rank (`ib_rank`)       | O(1) rank/select on IB         | 6.25% of input (a `u32` per 64-bit word) |
| Balanced Parentheses (BP) | Encode tree structure          | 2 bits per node (a key or a value)       |
| BP directories            | O(1) navigation on BP          | ~58% of the BP bits                      |

The whole index is 18.75% of the input plus about 0.4 bytes per node: 19-38% on the generator's
patterns, more the denser the nodes.

After indexing, a cursor API navigates the document structure in O(1) per step, extracting values lazily only when accessed.

## Parsing Pipeline

```mermaid
graph TD
    A[JSON bytes] --> B[SIMD Character Classification\nAVX2 / SSE2 / NEON]
    B --> C[PFSM State Machine\n4-state: InJson, InString, InEscape, InValue]
    C --> D[BitWriter]
    D --> E[IB bits, BP bits]
    E --> F[Index Construction\nrank/select on IB and BP]
    F --> G[JsonIndex ready for cursor queries]
```

### PFSM (Parallel Finite-State Machine)

The parser uses precomputed 256-entry lookup tables that pack all 4 state transitions into a single `u32`. Each byte lookup produces the next state and output bits in one table access. This is **40-77% faster** than scalar parsing.

Based on [Mytkowicz et al. 2014](https://dl.acm.org/doi/10.1145/2597917.2597946) (Data-Parallel Finite-State Machines).

### SIMD Character Classification

Before the state machine runs, SIMD identifies structural characters in parallel:

| Platform | Width              | Throughput                         |
|----------|--------------------|------------------------------------|
| AVX2     | 64 bytes/iteration | ~880+ MiB/s (PCLMULQDQ prefix-XOR) |
| SSE2     | 32 bytes/iteration | -                                  |
| NEON     | 64 bytes/iteration | -                                  |

Based on [simdjson](https://arxiv.org/abs/1902.08318) (Langdale & Lemire 2019).

The AVX2 kernel inverts that order (#7299): it steps a compile-time table of the state
machine (`STEP_TABLE` in [src/json/standard.rs](../../src/json/standard.rs), one load and one
shift per byte, no branch on the input), then uses `movemask` to pull each 32-byte block's
IB, BP-open and BP-close bits out of the stored steps, and skips a block that lies wholly
inside a string. The per-byte branch tree it replaced was 1.2x (all-backslash strings) to
about 50x (long strings) slower, and moved by up to 10% with code placement on Zen 4, where
the new kernel moves by 1-4%.

Since #7305 the SSE2 builder (x86_64 without AVX2, and every `no_std` x86_64 build) runs the
same kernel. The block loop lives once, in `json::simd::step`. Each instruction set answers
only two questions per block: which bytes are `"` or `\`, and the IB, BP-open and BP-close
masks of the 32 stored steps. The SSE2 builder had kept the per-byte branch tree, and it was
no faster than the scalar PFSM builder. On a Ryzen 9 7950X the shared kernel is 1.25x
(strings made only of escapes) to 38x (long strings) faster than it.
Both instruction sets read the three masks as two 16-byte halves, and a run of blocks
inside a string is skipped with one write for the whole run. Together those make the AVX2
kernel 9-18% faster than #7299's on every generated pattern and size.

In #8858 the ARM64 NEON Standard Cursor builder adopted the shared `STEP_TABLE` kernel, and
`JsonIndex` construction gained a fused single-pass BP build, zero-allocation 1-word BP for
tiny documents, O(1) `max_excess_exceeds`, and a pre-index canonical identity echo for `-c .`.

In #8870 both ARM64 NEON and x86_64 AVX2 Standard Cursor builders replaced the per-byte
serial `STEP_TABLE` loop with a 64-byte bit-parallel SIMD nibble-lookup + carryless
prefix-XOR kernel (`build_semi_index_standard_64` in `src/json/simd/step.rs`):
- **8-bit nibble classification (`CLASSIFY_LO` / `CLASSIFY_HI`)**: partitions all 256 byte
  values into `[quote, backslash, open, close, value]` with zero false positives.
- **Branch-free escape & string masking**: computes escaped-byte masks in 8 scalar ops and
  string-interior masks via `_mm_clmulepi64_si128` (AVX2+PCLMULQDQ) or 6 barrel-shifted
  `xor`s (NEON and non-PCLMULQDQ AVX2). Because `IB == BP_OPEN` in Standard Cursor, each
  64-byte block writes one `u64` IB word directly and compacts BP only for non-empty 32-byte
  halves.
- **Zero-write long-string skip**: consecutive 64-byte blocks wholly inside a string scan
  with `vmaxvq_u8` (NEON) / `_mm256_testz_si256` (AVX2) without writing memory inside the
  loop, bulk-zeroing `ib_words` once per run.
- **Exact malformed-JSON fallback**: any block with an outside-string backslash or a quote
  immediately following a value character falls back to `step_fallback_64` (`STEP_TABLE`),
  preserving bit-for-bit parity with `build_semi_index_scalar`.
- **Measured wall-time gain (#8870 alone)**: 1.138x geomean (-12.1%, 12/12 faster, up to
  1.46x on `numbers10m`) on Apple M6 and 1.081x geomean (-7.5%, 11/11 readable rows faster)
  on AMD Ryzen 9 7950X.

## Interest Bits and BP Encoding

```
JSON:  {"name":"Alice","age":30}
IB:    1 1     1       1    1
       {  "     "       "    3

BP:    1 10   10     10   10  0
       { key  value  key  value }
```

Navigation maps between BP positions and text positions via rank/select:
- Text position → BP position: `rank1` on IB
- BP position → text position: `select1` on IB

## Cursor API

```rust
let index = JsonIndex::build(json_bytes);
let cursor = index.root(json_bytes);

// Navigate without parsing values
let first_child = cursor.first_child();
let next = first_child.next_sibling();

// Extract value only when needed
let name: &str = cursor.as_str();
```

## Validation

`JsonIndex` performs minimal validation during indexing (structural characters only). For strict RFC 8259 validation, use `--validate` flag or the `json validate` subcommand.

## Optimizations

- Canonical compact echo (`-c`, #2608): a strict single-pass scan certifies a node's source span
  as byte-for-byte what the compact jq-compat re-render would produce, and `stream_json` echoes it
  verbatim instead of walking the semi-index — removing the walk entirely on the accepting path, at
  the cost of a scan charged to every render. See
  [json.md#canonical-compact-echo--c-2608](json.md#canonical-compact-echo--c-2608) for the
  measurements and the SIMD string skip #3168 measured and rejected again.

## Depends On

- [BalancedParens](../architecture/balanced-parens.md) — BP encoding with `find_close` for subtree skipping
- [LineIndex](../optimizations/line-index.md) — line/column lookup, built lazily on first use

IB is a plain `W: AsRef<[u64]>` plus a cumulative-rank `Vec<u32>`, not a
[BitVec](../architecture/bitvec.md) — see that page's *Used By* section.

## Used By

- [jq Evaluator](../reference/jq-evaluator.md) — evaluates jq expressions against the cursor API

## Academic Papers

- [Langdale & Lemire 2019](https://arxiv.org/abs/1902.08318) — simdjson, SIMD structural scanning
- Mytkowicz et al. 2014 — PFSM for parallel state machine execution
- [Ottaviano et al. 2011](https://arxiv.org/abs/1104.4892) — semi-indexing semi-structured data

## Source & Docs

- Implementation: [src/json/](../../src/json/) (mod.rs, pfsm_optimized.rs, bit_writer.rs, validate.rs)
- SIMD variants: [src/json/simd/](../../src/json/simd/) (step.rs, avx2.rs, x86.rs, neon.rs, sve2.rs)
- Parsing doc: [json.md](json.md)
- Benchmark: [benchmarks/jq.md](../benchmarks/jq.md), [benchmarks/rust-parsers.md](../benchmarks/rust-parsers.md)
