- **jq: zero-alloc truthiness, direct field-compare `select`, owned `tojson`/`fromjson`/`join`, and single-object fast path** (`+jq-eval-hotpath`).
  Eliminated per-item `Vec<bool>` allocations in `generic_item_truthiness` and
  `Builtin::Select`, dropped redundant `outer_val.clone()` on `Expr::Compare`
  in `binary_fanout_each_generic`, extended `direct_cond_verdict` to evaluate
  jq-mode `.field`/`.a.b` comparisons and truthiness directly on document
  cursors without `OwnedValue` construction (with jq short-circuiting on
  `and`/`or`), wired `tojson`, `fromjson`, and `join(sep)` into
  `eval_on_owned_over` to skip serialize-and-reindex round trips, and added a
  zero-clone single-object fast path for literal-keyed jq object construction.
  Across 10 MB jq workloads (interleaved A/B, byte-identical output), wall time
  drops up to 44.5% (1.80×) on `tojson | fromjson`, 34.5% (1.53×) on
  `select(.age > 30 and .score < 100)`, 20.3% (1.25×) on `select(.age > 50)`,
  and 17.7% (1.21×) on object construction on AMD Ryzen 9 7950X (Callgrind
  instructions drop 28.5% on `doc_select_and_or`, 24.4% on `nd_select_and_or`,
  14.3% on `doc_and_def`, 12.7% on `nd_select_name`, and 12.2% on
  `nd_two_defs`), and up to 20.9% (1.26×) on object construction and 19.1%
  (1.24×) on `select` on Apple M6.
