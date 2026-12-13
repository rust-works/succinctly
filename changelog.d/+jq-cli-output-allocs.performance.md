- **jq: zero-allocation CLI formatting, SIMD string escaping, and callback streaming** (`+jq-cli-output-allocs`).
  Replaced per-scalar `indent.repeat()` allocations with static slice writes,
  streamed `OwnedValue` formatting directly into `io::Write` with single-pass
  stack integer/float formatting and canonical number fast paths, added a SIMD
  `find_json_escape_jq` scanner (NEON/AVX2/SSE2) for jq-mode string escaping,
  replaced per-item `Vec<OutputItem>` staging in generic streaming with direct
  callback emission and hoisted reusable scratch buffers, increased the output
  `BufWriter` capacity to 64 KiB, and skipped teardown drops on process exit.
  Across a 10 MB jq workload suite (interleaved A/B, byte-identical output),
  geomean wall time drops 6.3% on Apple M6 (up to 31.2% / 1.45× on
  `to_entries`, 23.4% / 1.31× on object construction, 18.8% / 1.23× on float
  arithmetic) and 7.3% on AMD Ryzen 9 7950X (up to 19.8% / 1.25× on
  `to_entries`, 17.4% / 1.21× on object construction, 17.0% / 1.21× on float
  arithmetic; Callgrind instructions drop 23.5–26.8% on `wide_to_entries`,
  `users_del_select`, `users_update_select`, `users_del_bound_select`, and
  `users_assign_scores`).
