#!/bin/bash
# The slowest `jq_cli_tests`, kept out of the `cli-gated` CI legs and run in their own
# `deep-recursion` leg instead (#3698, #5494).
#
# Two kinds are listed. The first two cost the native stack being filled: each takes
# ~100-150 s in a debug build and pins a core, and together they were a third of the test
# time of the ~4,500-test `cli-gated` leg on every platform. They are intrinsic to the
# check (ADR-0025's guard refuses once the registered 2 GB stack is half spent), so the
# cost is moved, not reduced.
#
# The rest are the tests that took 10 s or more each when #5494 measured them (a
# `--report-time` run of the `cli-gated` command on an M5 Max, 8 tests in parallel): 18
# tests, 554 s of the 1,263 s `jq_cli_tests` spends. The `macOS ARM64` `cli-gated` leg had
# grown from 10.6 to 15.4 min in a week (#5494) and set the merge-group wall time; the growth
# was these. Six `recurse` cap and argument-chain tests went from under 2 s to 35-70 s when #5378
# raised the node cap to 2^20, so each now walks a million-node document through a dozen
# filters. They are heavy by construction, not slow because of a fault, so the cost is moved
# here too: this leg (about 270 s of test CPU) and `cli-gated` (about 970 s) then carried
# similar amounts (#5705 has since moved `yq_cli_tests` here, below). A `yq_cli_tests` test cannot be listed: `run` lists and runs one target.
# #5782's ten-million-level drop test joined later, timed on its own rather than in that run.
#
# A test can be listed for the build instead of its time (#7373): the x86_64 and macOS `cli-gated`
# legs are built at `opt-level=1`, and the `deep-recursion` legs are unoptimised on every platform,
# so a test that holds only on the unoptimised build runs here. `i6356`'s stack-floor test was
# listed for that until it stopped fixing the length of its chain and searched for the one the
# build refuses (#7377): prefer that, since a test listed here runs on one build only. Of the
# #5554 tests below, `i5554c`'s needs this leg for its build as well as its time: its value of two
# million levels is past the floor of the unoptimised build and of the release build, and at
# `opt-level=1` it is not, so the walks it expects refused answer there (#7378 measured it, after
# removing a debug-only check that had been refusing them for another reason).
#
# All of `yq_cli_tests` (104 s of macOS test time, #5705) runs in that leg too, but not from
# here: ci.yml runs `cargo test --features cli --test yq_cli_tests` after `run`, with no skip
# list, since none of the names below is a yq test. scripts/test_deep_recursion_tests.py pins
# that it runs there once and nowhere else.
#
# The same two stack tests are also `#[ignore]`d under `cfg(coverage)` (the `cargo llvm-cov`
# runs, CI's `Coverage` job included), by `#[cfg_attr(coverage, ignore = ...)]` on the
# tests themselves, because they cover no line the rest of the suite does not
# (#3750, B2). That is not driven by this list: a test moved here is NOT skipped from
# Coverage unless it carries the attribute too, and it should only get it after the
# same with/without comparison of the lcov line sets shows nothing unique is lost. Coverage
# runs them anyway, in the `jq-cli-heavy` shard of .github/workflows/coverage.yml (#5711).
#
# This file is the single source of truth for the list, for both sides:
#
#   deep-recursion-tests.sh skip-args   prints `--exact --skip <name> ...`, which
#                                       ci.yml appends after `--` on `cli-gated`
#   deep-recursion-tests.sh run         the whole `deep-recursion` leg
#   deep-recursion-tests.sh heavy-args  prints `--exact <name> ...` for HEAVY_TESTS (not the
#                                       stack tests, which are `#[ignore]`d under coverage):
#                                       the `jq-cli-heavy` coverage shard runs exactly these
#                                       and the `jq-cli-issues`/`jq-cli-main` shards skip
#                                       `skip-args`' names, so the three together run every
#                                       `jq_cli_tests` test once (#5711, #7978)
#
# Why `run` checks more than `cargo test -- --exact <names>` does: libtest runs
# zero tests and exits 0 when a filter matches nothing (`running 0 tests`,
# `test result: ok. 0 passed`), so a renamed test would leave the new leg green
# and the test running nowhere. `run` therefore (1) fails before running anything
# if a listed name is not a test in jq_cli_tests, and (2) fails afterwards unless
# exactly as many tests passed as are listed, which also catches an `#[ignore]`.
# Because the skip list is generated from the same array, that is enough to keep
# the two legs in step: there is no second list to go stale.
#
# To move another slow test here, add its name to DEEP_RECURSION_TESTS. It must be a
# test in tests/jq_cli_tests.rs: `run` lists and runs that one target only.
#
# Calls `cargo` from PATH; scripts/test_deep_recursion_tests.py puts a fake one first
# on PATH, so its cases can never launch the real suite. Runs on macOS runners, whose
# /bin/bash is 3.2: no mapfile, no associative arrays.

set -euo pipefail

TEST_TARGET=jq_cli_tests

# The two whose cost is the native stack (#3698).
STACK_TESTS=(
  test_recursion_refuses_before_the_native_stack_runs_out_3262
  test_composed_recursion_across_two_defs_errors_not_aborts_1371
)

# 10 s or more each, in the order of the #5494 measurement (seconds, M5 Max, in parallel), then
# the #5554 tests.
HEAVY_TESTS=(
  test_fused_slice_read_equals_the_unfused_spelling_4195 # 72
  test_recurse_cap_raises_instead_of_ending_silently_3716 # 68
  test_fused_literal_slice_read_equals_the_unfused_spelling_4323 # 61
  test_argument_chain_refuses_on_the_path_routes_3262 # 61
  test_recurse_cap_stopping_consumers_and_boundary_3716 # 44
  test_fused_slice_key_equals_the_unfused_spelling_4286 # 43
  per_issue::i5782::a_ten_million_level_array_is_dropped_without_overflowing_the_stack_5782 # 28 (#5782, measured alone; peaks near 790 MB RSS)
  test_owned_array_slice_read_equals_the_unfused_spelling_4286 # 25
  test_fused_navigated_literal_slice_read_equals_the_unfused_spelling_4406 # 25
  test_recurse_cap_retry_and_null_loop_3716 # 23
  test_linked_dependency_keeps_jq_scoping_2955 # 21
  per_issue::i5379::test_every_tail_position_loops_in_place_5379 # 18
  test_recursion_reaches_depth_far_past_expansion_era_1371 # 17
  per_issue::i5023::test_5023_foreach_update_pipe_of_no_ops_over_an_untracked_state # 16
  test_pure_chain_links_recurse_deep_3287 # 15
  test_duplicate_keys_collapse_past_the_probe_ceiling_1588 # 13
  test_tree_recursion_stack_follows_depth_not_calls_3296 # 12
  test_path_try_equals_the_question_mark_spelling_4412 # 11
  test_type_selectors_equal_their_definition_3690 # 11
  # #5554: each builds a value two million levels deep, past the debug thread's native-stack floor
  # (seconds, M5 Max, one at a time).
  per_issue::i5526::test_refusal_is_per_document_and_try_cannot_swallow_it_5526 # 33
  per_issue::i5526::test_built_value_past_the_native_stack_floor_is_a_refusal_not_a_panic_5526 # 25
  per_issue::i5554c::a_walk_past_the_native_stack_floor_refuses_at_exit_5_5554 # 17
  per_issue::i5526::test_built_value_past_the_native_stack_floor_on_document_input_5526 # 17
  # #7856: about thirty runs, each climbing to three quarters of the debug thread's native stack.
  per_issue::i7856::a_recursion_climbing_through_an_object_refuses_instead_of_aborting_7856
  # The same climb on the shipped evaluators (`run_jq_shipped`, the machine off; #7977 step 11).
  per_issue::i7856::a_climb_on_the_shipped_evaluators_is_refused_not_aborted_7856
  # The depth-capacity gauge: about sixty runs, each to the floor of the debug thread's native stack or
  # to the frame count. Listed for its build as much as its time (#7373, above): its floors are the
  # unoptimised build's, which every `deep-recursion` leg is, and an `opt-level=1` build clears them
  # by so much that a frame could grow there unseen.
  per_issue::i3260_depth_capacity::recursion_depth_capacity_stays_above_its_floor
  # #7977 step 2: the call machine's loop caps, each a 2^24-round loop run with the switch on and
  # off (seconds, M5 Max, unoptimised, one at a time).
  per_issue::i7977_budget::a_loop_that_never_deepens_is_refused_as_the_shipped_evaluators_refuse_it_7977 # 148
  per_issue::i7977_budget::the_machine_answers_what_the_shipped_evaluators_answer_7977 # 141
  # #8060: the call machine's round and segment caps, each row a loop of 2^24 rounds or more on
  # the machine (seconds, M5 Max, unoptimised, one at a time).
  per_issue::i8060::a_plain_tail_loop_keeps_the_round_cap_8060 # 27
  per_issue::i8060::a_loop_that_crosses_at_every_round_meets_the_segment_cap_8060 # 25
  per_issue::i8060::a_stage_past_the_shipped_loops_budget_starts_a_segment_8060 # 21
  per_issue::i8060::a_loop_that_nests_on_the_shipped_route_answers_on_the_machine_8060 # 11
  # #7977 step 6: #1371's composed recursion on the machine, quadratic through its bare parameters
  # (seconds, M5 Max, unoptimised, one at a time).
  per_issue::i7977_step6::composed_recursion_across_two_defs_answers_by_default_1371_7977 # 40
)

# What the `deep-recursion` leg runs, and every other leg skips.
DEEP_RECURSION_TESTS=("${STACK_TESTS[@]}" "${HEAVY_TESTS[@]}")

usage() {
  echo "usage: $0 skip-args|heavy-args|run" >&2
}

# `--exact --skip <name> ...` for the names given.
skip_args_of() {
  local args="--exact" name
  for name in "$@"; do
    args="$args --skip $name"
  done
  echo "$args"
}

run() {
  local expected="${#DEEP_RECURSION_TESTS[@]}"
  local listing output name missing=0 passed
  # Not `local`: the EXIT trap fires after this function has returned, when a
  # local would be unset (and `set -u` would turn that into a failure).
  workdir="$(mktemp -d)"
  trap 'rm -rf "$workdir"' EXIT
  listing="$workdir/listing"
  output="$workdir/output"

  cargo test --features cli --test "$TEST_TARGET" -- --list > "$listing"
  for name in "${DEEP_RECURSION_TESTS[@]}"; do
    # grep reads the file, not a pipe: with `pipefail`, `grep -q` exiting on its
    # first match could SIGPIPE a producer and read as "not found".
    if ! grep -Fxq "$name: test" "$listing"; then
      echo "::error::$name is not a test in tests/$TEST_TARGET.rs; rename it in scripts/deep-recursion-tests.sh too (#3698)"
      missing=1
    fi
  done
  if [ "$missing" -ne 0 ]; then
    exit 1
  fi

  # `pipefail` makes this pipeline's status cargo's, so a failing test fails the leg.
  # `--color never`: libtest wraps `ok` in escape codes when told to colour (and
  # ci.yml sets CARGO_TERM_COLOR=always), which would hide the result line below.
  cargo test --features cli --test "$TEST_TARGET" -- --color never --exact "${DEEP_RECURSION_TESTS[@]}" 2>&1 | tee "$output"

  passed="$(sed -n 's/^test result: ok\. \([0-9][0-9]*\) passed.*/\1/p' "$output")"
  if [ "$passed" != "$expected" ]; then
    echo "::error::expected $expected deep-recursion tests to pass, the harness reported ${passed:-none}; is one #[ignore]d or cfg'd out? (cargo llvm-cov ignores them on purpose, #3750; #3698)"
    exit 1
  fi
}

case "${1:-}" in
  heavy-args) echo "--exact ${HEAVY_TESTS[*]}" ;;
  skip-args) skip_args_of "${DEEP_RECURSION_TESTS[@]}" ;;
  run) run ;;
  *) usage; exit 2 ;;
esac
