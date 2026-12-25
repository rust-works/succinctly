#!/usr/bin/env python3
"""Which tests each `Coverage` shard runs (#5711).

.github/workflows/coverage.yml splits the instrumented test run across concurrent jobs, one per
shard below, and combines their lcov reports. This file is the single definition of the split:

    coverage-shards.py shards        the shard names, one per line
    coverage-shards.py args SHARD    the `cargo test` arguments of a shard, space separated
    coverage-shards.py run SHARD     `cargo test` with those arguments (the caller has already
                                     loaded cargo-llvm-cov's `show-env`)

The shards, and why they are cut where they are (times are the #5711 measurement, 4 CPUs):

    jq-cli-issues  the `per_issue::` tests of `jq_cli_tests` (tests/jq_cli/*.rs), without the tests
                   in scripts/deep-recursion-tests.sh
    jq-cli-main    the rest of `jq_cli_tests` (tests/jq_cli_tests.rs), without those tests
    jq-cli-heavy   exactly those tests (the 328 s `recurse` cap test is the floor)
    yq-cli-issues  the `per_issue::` tests of `yq_cli_tests` (tests/yq_cli/*.rs)
    yq-cli-main    the rest of `yq_cli_tests` (tests/yq_cli_tests.rs)
    rest           the lib, the bins and every other test target

#7978 cut the one `jq-cli` shard in two by name: it ran `jq_cli_tests` for 24 of its 27 minutes on
x86_64 and finished last in 15 of 20 pull-request runs. The 2,395 `per_issue::` tests and the
2,849 others are about half each.

#9740 split `yq_cli_tests` out of `rest` by the same `per_issue::` prefix: `rest` had grown to
about 31 minutes and finished last in 72 of 81 PR runs, with `yq_cli_tests` accounting for 1,253 s
of its 1,850 s of test time.

`jq_library_eval_nesting_depth_tests` had a shard of its own while one of its tests took 224 s;
#5844 brought that test to a few seconds and it moved back into `rest`.

The three `jq-cli*` shards all come from deep-recursion-tests.sh, so a test cannot be in two or
in none, and a heavy name that goes stale falls out of the skip list and runs in `jq-cli-issues` or
`jq-cli-main`: no test is lost to a rename. Those two match by substring, not `--exact`: libtest
applies `--exact` to every filter, and `per_issue::` is a prefix. So a skip name also skips any test
whose name contains it; scripts/test_coverage_shards.py fails when one would. `rest` is every test target under tests/ that no other shard names, so
a new test file lands in it by construction. Doctests are in no shard: stable `cargo llvm-cov`
does not instrument them (#3778 measured the 52 of them adding no covered line).

To regroup, change SHARDS and the `shard` matrix in coverage.yml together;
scripts/test_coverage_shards.py fails when they differ.
"""

import pathlib
import subprocess
import sys

SCRIPTS = pathlib.Path(__file__).resolve().parent
ROOT = SCRIPTS.parent
DEEP_RECURSION = SCRIPTS / "deep-recursion-tests.sh"

# What the old composite action passed: `test-args: --features cli,simd,regex,serde --workspace`.
COMMON = ["--features", "cli,simd,regex,serde", "--workspace"]

JQ_CLI = "jq_cli_tests"
YQ_CLI = "yq_cli_tests"

# The prefix libtest gives every test in tests/jq_cli/ and tests/yq_cli/ (`mod per_issue;`).
PER_ISSUE = "per_issue::"

SHARDS = (
    "jq-cli-issues",
    "jq-cli-main",
    "jq-cli-heavy",
    "yq-cli-issues",
    "yq-cli-main",
    "rest",
)


def test_targets():
    """Every integration-test target cargo auto-discovers: tests/*.rs and tests/*/main.rs.

    Cargo.toml has no `[[test]]` table and does not set `autotests`, which is what makes a
    glob enough; scripts/test_coverage_shards.py compares this with `cargo metadata`.
    """
    tests = ROOT / "tests"
    names = {p.stem for p in tests.glob("*.rs")}
    names |= {p.parent.name for p in tests.glob("*/main.rs")}
    return sorted(names)


def deep_recursion_args(subcommand):
    out = subprocess.run(
        [str(DEEP_RECURSION), subcommand], capture_output=True, text=True, check=True
    )
    return out.stdout.split()


def heavy_skips():
    """`--skip <name>` for every deep-recursion test, without skip-args' `--exact` (see above)."""
    args = deep_recursion_args("skip-args")
    if args[:1] != ["--exact"]:
        raise SystemExit(f"deep-recursion-tests.sh skip-args no longer starts with --exact: {args[:3]}")
    return args[1:]


def shard_args(shard):
    if shard == "jq-cli-issues":
        return COMMON + ["--test", JQ_CLI, "--", PER_ISSUE] + heavy_skips()
    if shard == "jq-cli-main":
        return COMMON + ["--test", JQ_CLI, "--", "--skip", PER_ISSUE] + heavy_skips()
    if shard == "jq-cli-heavy":
        return COMMON + ["--test", JQ_CLI, "--"] + deep_recursion_args("heavy-args")
    if shard == "yq-cli-issues":
        return COMMON + ["--test", YQ_CLI, "--", PER_ISSUE]
    if shard == "yq-cli-main":
        return COMMON + ["--test", YQ_CLI, "--", "--skip", PER_ISSUE]
    if shard == "rest":
        others = [t for t in test_targets() if t not in (JQ_CLI, YQ_CLI)]
        return COMMON + ["--lib", "--bins"] + [a for t in others for a in ("--test", t)]
    raise SystemExit(f"unknown shard '{shard}'; expected one of: {', '.join(SHARDS)}")


def main(argv):
    if len(argv) == 2 and argv[1] == "shards":
        print("\n".join(SHARDS))
        return 0
    if len(argv) == 3 and argv[1] == "args":
        print(" ".join(shard_args(argv[2])))
        return 0
    if len(argv) == 3 and argv[1] == "run":
        return subprocess.run(["cargo", "test", *shard_args(argv[2])], check=False).returncode
    print(f"usage: {argv[0]} shards | args SHARD | run SHARD", file=sys.stderr)
    return 2


if __name__ == "__main__":
    sys.exit(main(sys.argv))
