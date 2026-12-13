- **bits, trees, json: faster `select_in_word`, sequential IB select, BP navigation, and `ArrayOf` ops** (`+jq-cursor-bp-hotpath`).
  Reduced `select_in_word_pdep` (BMI2) and `select_in_word_bdep` (SVE2) to a
  3-instruction `pdep`/`bdep` + `tzcnt` sequence, replaced the looping
  broadword fallback with a branchless Vigna broadword `select_in_word`
  (`k >= 4`), added same-word/next-word fast paths and fixed-point density
  extrapolation to `JsonIndex::ib_select1_sequential` with tighter gallop
  bounds in `util::gallop::select1_from`, removed redundant cold `is_close`
  checks and fixed O(N) `rank1(len)` / routed `find_open` to `enclose_indexed`
  / added a same-word leaf fast path in `BalancedParens::next_sibling`, and
  avoided redundant `memmove`/slice shifts in `ArrayOf::into_vec`,
  `ArrayOf::push`, and `UniqueBlock::drain`/`splice`. Across 10 MB jq
  workloads (interleaved A/B, byte-identical output), geomean wall time drops
  7.0% on AMD Ryzen 9 7950X (up to 12.5% / 1.14× on `.users[].name`, 11.1% /
  1.13× on `comprehensive` identity, 10.1% / 1.11× on `select` filtering;
  Callgrind instructions drop 4.5–12.8% across 19 `perf-guard` rows) and 2.7%
  on Apple M6 (up to 9.5% / 1.11× on `comprehensive` identity, 7.1% / 1.08× on
  pretty/compact re-rendering and `wide` `keys_unsorted`).
