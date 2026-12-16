#!/usr/bin/env python3
"""Interleaved A/B timing for two `succinctly` binaries.

Implements the method in docs/guides/benchmarking.md § A/B Benchmarking Method:
the two binaries alternate *within* each repetition (rule 1), output identity and
exit status are gated before any timing is believed (rule 4), inputs below 1 MB
are called out (rule 2), and the machine is checked for idleness and mains power
(rule 6).

A command that exits non-zero is refused, not timed: when both binaries fail the
same way their output is identical, and the table would otherwise print a delta for
a parse error (#2626, #3479). `--allow-nonzero` is for a run whose point is an
error path.

    scripts/ab-cli.py --before /path/succ-base --after /path/succ-head \\
        --corpus ~/wrk/bench-scratch/mycorpus

Both sides are copied afresh at the start of every run and only the copies are
timed (#7389). On terminus (WSL2) a binary that was just copied started about 12%
faster than the same bytes on a file `strip` had rewritten minutes earlier, so two
binaries of different ages compare their ages, and a control made from one copy
read -12% for a change that did not exist. Both copies are named `succinctly`, so
that their `argv[0]`s have one length, unless a side is named for a multi-call
alias, which the binary dispatches on. They are removed when the run ends;
`TMPDIR` chooses where they go (it must allow execution).

`--control` times two such copies of the "before" binary. Run it
once per machine before trusting any result: it measures what this harness
reports for a change that does not exist, which is the bar a real delta has to
clear. On an idle M4 Pro it reads +0.09% median with a per-row range of
-1.8%..+1.5%, so a single row at +1% means nothing and twenty rows at +1% mean a
regression.

Standard library only; no third-party dependencies.
"""

import argparse
import glob
import hashlib
import os
import re
import shlex
import shutil
import statistics
import subprocess
import sys
import tempfile
import time

SPAWN_FLOOR_BYTES = 1_000_000  # rule 2: startup is ~4-6 ms, the whole runtime below this
# The names the multi-call binary dispatches on (`succinctly install-aliases`).
ALIASES = ("sjq", "syq", "sjq-locate", "syq-locate", "jq", "yq")


def parse_args(argv=None):
    p = argparse.ArgumentParser(
        description="Interleaved A/B timing for two succinctly binaries.",
        formatter_class=argparse.RawDescriptionHelpFormatter,
        epilog=__doc__.split("\n\n", 1)[1],
    )
    p.add_argument("--before", required=True, help="baseline binary")
    p.add_argument("--after", help="binary under test (omit with --control)")
    p.add_argument("--before-profile",
                   help="build profile --before was built with, e.g. 'codegen-units=1' "
                        "(recorded only, not verified — rule 9)")
    p.add_argument("--after-profile",
                   help="build profile --after was built with; a mismatch against "
                        "--before-profile is warned about (rule 9)")
    p.add_argument("--corpus", help="directory searched recursively for inputs")
    p.add_argument("--files", nargs="*", default=[], help="explicit input files or globs")
    p.add_argument("--tool", default="yq", help="succinctly subcommand (default: yq)")
    p.add_argument("--queries", nargs="*", default=[".", ".[]"], help="queries to time")
    p.add_argument("--output", default="json", help="-o format passed to the tool")
    p.add_argument("--extra-args", default=None,
                   help="extra flags passed to the tool before the query, as one "
                        "shell-quoted string. Must use the '=' form, since argparse reads a "
                        "leading '-' as a flag: --extra-args='-I2 -P'. Defaults to '-I0' for "
                        "--tool yq and nothing otherwise. For JSON output (this script's own "
                        "default), yq's -I0 drives every value down the flow-style/compact "
                        "branches, so a change that only affects block-style rendering "
                        "measures as neutral unless this is set (#1448). For YAML output "
                        "(--output yaml), -I0 is an ordinary 4-space block width (#2606), not "
                        "compact/flow, so it has no equivalent effect there")
    p.add_argument("--reps", type=int, default=7, help="repetitions per configuration")
    p.add_argument("--control", action="store_true",
                   help="time two copies of --before against each other (noise floor)")
    p.add_argument("--no-identity", action="store_true",
                   help="skip the output identity gate (rule 4) — for control runs; the "
                        "exit status gate still runs")
    p.add_argument("--allow-nonzero", action="store_true",
                   help="time commands that exit non-zero (an error path is the point of "
                        "the run); without it such a command is refused, because both "
                        "binaries failing the same way passes the identity gate (#3687)")
    p.add_argument("--force", action="store_true",
                   help="run even if the machine looks CPU-busy or has build/benchmark "
                        "processes running (does NOT waive the battery check)")
    p.add_argument("--force-battery", action="store_true",
                   help="run even on battery power — separate from --force (#1640) so "
                        "the one check that's never a false positive can't be waived by "
                        "the same flag that waives the noisy heuristics")
    return p.parse_args(argv)


def collect_inputs(args):
    paths = []
    for pattern in args.files:
        paths.extend(sorted(glob.glob(pattern)))
    if args.corpus:
        for root, _dirs, names in os.walk(args.corpus):
            paths.extend(sorted(os.path.join(root, n) for n in names
                                if n.endswith((".yaml", ".yml", ".json"))))
    seen, unique = set(), []
    for p in paths:
        if p not in seen and os.path.isfile(p):
            seen.add(p)
            unique.append(p)
    return unique


def profile_status(args):
    """Rule 9: codegen-units/LTO placement differences between two binaries can add
    noise unrelated to any code change (issue #1587), and a binary can't be
    introspected after the fact to check — this only reports what the caller asserts."""
    if args.control:
        return None  # a copy of --before always shares its own layout
    before, after = args.before_profile, args.after_profile
    if before and after:
        if before == after:
            return f"profile: {before} (matched)"
        return (f"WARNING: binaries were built with different profiles "
                f"(before={before!r}, after={after!r}) — a measured delta may include a "
                f"codegen-placement artifact, not just the code change. See "
                f"docs/guides/benchmarking.md § A/B Benchmarking Method, rule 9.")
    if before or after:
        return (f"WARNING: build profile given for only one binary "
                f"(before={before!r}, after={after!r}) — pass both or neither. See "
                f"docs/guides/benchmarking.md § A/B Benchmarking Method, rule 9.")
    return ("WARNING: build profile not specified for either binary — codegen-units/LTO "
            "differences between --before and --after can add noise unrelated to any code "
            "change (issue #1587). Pass --before-profile/--after-profile once confirmed. See "
            "docs/guides/benchmarking.md § A/B Benchmarking Method, rule 9.")


def battery_warning():
    """Rule 6: never benchmark a laptop on battery — the one check here that's never a
    false positive, so it gets its own --force-battery flag (#1640) rather than sharing
    --force with the noisier heuristics below."""
    if sys.platform != "darwin":
        return None
    batt = run_text(["pmset", "-g", "batt"])
    if "Battery Power" in batt:
        return "running on battery — never benchmark a laptop unplugged"
    return None


def machine_warnings():
    """Rule 6: read the signals that actually mean 'busy right now', not a proxy that
    only correlates with it. Two prior proxies were tried and rejected here (#1640):
    macOS load average counts uninterruptible-wait threads, and `ps -o pcpu` reports
    each process's *lifetime-average* CPU, not its instantaneous usage — summing that
    across a long-uptime machine gives a number that only ever grows, unrelated to
    current load (a 26-day-uptime idle Mac read 30% "busy" from iTerm2/WindowServer/
    DriverKit's accumulated CPU-seconds alone)."""
    warnings = []
    if sys.platform == "darwin":
        # Discard `top`'s first sample (itself a lifetime average since boot); the
        # second is the instantaneous delta between the two samples.
        top = run_text(["top", "-l", "2", "-n", "0"])
        idle_samples = re.findall(r"([\d.]+)%\s*idle", top)
        if len(idle_samples) >= 2:
            idle = float(idle_samples[-1])
            if idle < 75.0:
                warnings.append(f"{100.0 - idle:.0f}% CPU busy (instantaneous, `top -l 2`)")
        else:
            # `top`'s output format could drift, or the command could fail outright
            # (run_text swallows both to "") -- surface that as a warning rather than
            # silently skipping the CPU check, which would read a genuinely busy
            # machine as idle with no indication why the check found nothing.
            warnings.append("could not read instantaneous CPU usage from `top -l 2 -n 0` "
                            "-- the CPU-idleness check did not run")
    else:
        load1 = os.getloadavg()[0]
        if load1 > 1.0:
            warnings.append(f"1-minute load average is {load1:.2f}")
    # `claude` deliberately excluded: Claude Code's own background helper
    # (`--chrome-native-host`) matched the old pattern, sleeping, on any machine with the
    # CLI installed — that fired on every run regardless of load (#1640). Real build
    # tools are a reliable signal on their own; a concurrent agent that's actually
    # compiling shows up as `cargo`/`rustc` here too.
    busy = busy_processes()
    if busy:
        warnings.append("build or benchmark processes are running:\n    "
                        + "\n    ".join(busy[:5]))
    return warnings


# What `cargo bench` runs is `target/<profile>/deps/<name>-<hash> --bench` (checked with a
# bench target that only sleeps): the command line has neither `cargo` nor `rustc` in it,
# so the parent `cargo` and `rustc` are matched by process name and the bench binary by
# that shape.
BUSY_PROCESS_NAMES = ("cargo", "rustc")
BUSY_BENCH_COMMAND = r"/deps/[^ /]+ --bench( |$)"


def busy_processes():
    """`pgrep -l` lines for every build or benchmark process on the machine.

    Matches the process, not any command line that mentions a build tool: `pgrep -fl
    "cargo|rustc|criterion"` also matched every process whose path contains `.cargo/`
    (anything `cargo install`ed, such as `omni-dev claude-wrap`), so an idle machine
    read as busy and the advice was `--force`, which is also what hides a real build
    (#3695: 66 matches, 2 real)."""
    lines = []
    for name in BUSY_PROCESS_NAMES:
        lines += run_text(["pgrep", "-xl", name]).splitlines()
    lines += run_text(["pgrep", "-fl", BUSY_BENCH_COMMAND]).splitlines()
    return [ln for ln in lines if ln.strip()]


def run_text(cmd):
    try:
        return subprocess.run(cmd, capture_output=True, text=True, check=False).stdout
    except (OSError, ValueError):
        return ""


def tool_extra_args(args):
    """`--extra-args` if given, else the per-tool default (rule 4: identical on both sides)."""
    if args.extra_args is not None:
        return shlex.split(args.extra_args)
    return ["-I0"] if args.tool == "yq" else []


def command(binary, args, query, path):
    extra = tool_extra_args(args)
    if args.tool == "yq":
        return [binary, args.tool, "-o", args.output, *extra, query, path]
    return [binary, args.tool, *extra, query, path]


HEAD_BYTES = 512  # enough for the first line of any error message this tool prints


def digest(binary, args, query, path):
    """Hash stdout+stderr in a pipe; capturing 10 MB into memory costs more than the run.

    Returns `(exit status, hex digest, first line of output)`. The first line is kept only
    to name a failure, and comes from the merged stream: for a command that fails before it
    prints anything (a parse error) it is the stderr message."""
    h = hashlib.blake2b(digest_size=16)
    head = b""
    proc = subprocess.Popen(command(binary, args, query, path),
                            stdout=subprocess.PIPE, stderr=subprocess.STDOUT)
    for chunk in iter(lambda: proc.stdout.read(1 << 16), b""):
        h.update(chunk)
        if len(head) < HEAD_BYTES:
            head += chunk[:HEAD_BYTES - len(head)]
    proc.stdout.close()
    status = proc.wait()
    lines = head.decode("utf-8", "replace").splitlines()
    return status, h.hexdigest(), next((ln for ln in lines if ln.strip()), "")


def gate_commands(args, inputs):
    """Rule 4: a faster binary that changed behaviour is not a win, and a command that
    fails is not a benchmark.

    Runs every configuration once per binary and checks two things. Output identity
    (skipped under `--no-identity`): the merged stdout+stderr must hash the same. And exit
    status (skipped for a command under `--allow-nonzero`): the two binaries must agree, and
    neither may be non-zero. The second is not implied by the first: two binaries that
    fail the same way hash the same, and the table would print a delta for the time each
    took to say so (#2626 timed a 3.5 ms parse error, #3479 a 2.8 ms one).

    Under `--control` the "after" side is a copy of "before", so only "before" runs.

    Returns None when every row may be timed, else the reason none may."""
    identity = not args.no_identity
    sides = [("before", args.before)]
    if not args.control:
        sides.append(("after", args.after))
    checked = differences = failures = clean = 0
    for path in inputs:
        for query in args.queries:
            checked += 1
            results = {name: digest(binary, args, query, path) for name, binary in sides}
            statuses = {name: r[0] for name, r in results.items()}
            if len(set(statuses.values())) > 1:
                differences += 1
                shown = ", ".join(f"{name} {st}" for name, st in statuses.items())
                print(f"  DIFF  {path}  query={query!r}  exit status differs: {shown}")
                continue
            if identity and len({r[1] for r in results.values()}) > 1:
                differences += 1
                print(f"  DIFF  {path}  query={query!r}")
                continue
            status = next(iter(statuses.values()))
            if status == 0:
                clean += 1
                continue
            first = next(iter(results.values()))[2]
            if args.allow_nonzero:
                print(f"  NONZERO (allowed)  {path}  query={query!r}  exit {status}: {first}")
            else:
                failures += 1
                print(f"  FAIL  {path}  query={query!r}  every binary exited {status}: {first}")
    if identity:
        print(f"  identity: {checked} configurations, {differences} differences")
    print(f"  exit status: {clean} of {checked} configurations exited 0"
          + (" (non-zero allowed)" if args.allow_nonzero else ""))
    if differences:
        return "outputs or exit statuses differ — fix that before believing any timing (rule 4)"
    if failures:
        return (f"{failures} configuration(s) exited non-zero, so the timing would be of an "
                f"error path (rule 4); fix the query or the input, or pass --allow-nonzero "
                f"if the error path is the point")
    return None


def time_once(binary, args, query, path):
    t0 = time.perf_counter()
    done = subprocess.run(command(binary, args, query, path),
                          stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, check=False)
    elapsed = (time.perf_counter() - t0) * 1000.0
    if done.returncode != 0 and not args.allow_nonzero:
        # The gate ran this command once and it passed; a later failure (an OOM kill, a
        # flaky input) would otherwise enter min-of-N as a fast sample.
        sys.exit(f"{args.origins.get(binary, binary)} exited {done.returncode} "
                 f"while being timed on {path} "
                 f"query={query!r}; the sample is not a measurement")
    return elapsed


def measure(args, query, path):
    """Rule 1: alternate the binaries within each repetition, never in halves."""
    time_once(args.before, args, query, path)  # warm the page cache, discarded
    time_once(args.after, args, query, path)
    before, after = [], []
    for i in range(args.reps):
        if i % 2 == 0:
            before.append(time_once(args.before, args, query, path))
            after.append(time_once(args.after, args, query, path))
        else:
            after.append(time_once(args.after, args, query, path))
            before.append(time_once(args.before, args, query, path))
    return before, after


def stage_binaries(sources, work):
    """Copy each side's binary into `work`, both at the same moment, and return the copies.

    How long ago a binary's file was written moves its startup time (#7389), so neither
    side may run from the file the caller named. The directory names are one letter each
    and both copies are named `succinctly`, so that the two `argv[0]`s have one length;
    a side named for a multi-call alias keeps its name, which the binary dispatches on."""
    copies = []
    for side, source in zip("ab", sources):
        # A bare command name is the one on PATH, as it was when the file itself was run.
        found = source if os.path.dirname(source) else shutil.which(source)
        name = os.path.basename(source)
        directory = os.path.join(work, side)
        os.mkdir(directory)
        copy = os.path.join(directory, name if name in ALIASES else "succinctly")
        try:
            shutil.copy2(found or source, copy)
        except OSError as e:
            sys.exit(f"cannot copy {source} to time it: {e}")
        copies.append(copy)
    return copies


def main(argv=None):
    args = parse_args(argv)
    if args.control:
        if args.after:
            sys.exit("--control replaces --after with a copy of --before; pass only one")
        args.no_identity = True
    elif not args.after:
        sys.exit("--after is required (or use --control)")

    inputs = collect_inputs(args)
    if not inputs:
        sys.exit("no inputs: pass --corpus and/or --files")

    battery = battery_warning()
    if battery:
        print(f"WARNING: {battery}")
        if not args.force_battery:
            sys.exit("machine is on battery; plug in or pass --force-battery")

    warnings = machine_warnings()
    for w in warnings:
        print(f"WARNING: {w}")
    if warnings and not args.force:
        sys.exit("machine does not look idle; fix the above or pass --force")

    small = [p for p in inputs if os.path.getsize(p) < SPAWN_FLOOR_BYTES]
    if small:
        print(f"WARNING: {len(small)} input(s) below 1 MB — process spawn is ~4-6 ms, "
              f"which is most of the runtime at that size (rule 2)")

    after_source = args.before if args.control else args.after
    print(f"before={args.before}")
    print(f"after ={after_source}" + ("  (copy of --before: noise floor)" if args.control else ""))
    status = profile_status(args)
    if status:
        print(status)
    print(f"inputs={len(inputs)} queries={args.queries} reps={args.reps}")
    print(f"tool={args.tool} -o {args.output} extra-args={tool_extra_args(args)}")
    with tempfile.TemporaryDirectory(prefix="ab-cli-") as work:
        sources = (args.before, after_source)
        args.before, args.after = stage_binaries(sources, work)
        args.origins = {args.before: f"before ({sources[0]})", args.after: f"after ({sources[1]})"}
        print(f"timing fresh copies of both, made under {work}")
        print()
        try:
            return gate_and_time(args, inputs)
        except PermissionError as e:
            sys.exit(f"cannot run {args.origins.get(e.filename, e.filename)}: {e.strerror}. "
                     f"If {work} does not allow execution, set TMPDIR to a directory that does.")


def gate_and_time(args, inputs):
    """The identity and exit-status gate, then the timing table."""
    print("output identity gate:" if not args.no_identity
          else "exit status gate (identity skipped):")
    refusal = gate_commands(args, inputs)
    if refusal:
        sys.exit(refusal)
    print()

    header = (f"{'workload':<44} {'before min':>11} {'after min':>11} {'min d':>7} "
              f"{'before med':>11} {'after med':>11} {'med d':>7}")
    print(header)
    print("-" * len(header))
    deltas = []
    for path in inputs:
        for query in args.queries:
            before, after = measure(args, query, path)
            bmin, amin = min(before), min(after)
            bmed, amed = statistics.median(before), statistics.median(after)
            dmin = (amin / bmin - 1) * 100
            dmed = (amed / bmed - 1) * 100
            deltas.append(dmed)
            label = f"{os.path.basename(path)} {query}"
            print(f"{label:<44} {bmin:>10.1f}m {amin:>10.1f}m {dmin:>+6.1f}% "
                  f"{bmed:>10.1f}m {amed:>10.1f}m {dmed:>+6.1f}%")
            sys.stdout.flush()

    print()
    print(f"median of medians: {statistics.median(deltas):+.2f}%   "
          f"mean: {statistics.mean(deltas):+.2f}%   "
          f"range: {min(deltas):+.1f}%..{max(deltas):+.1f}%   "
          f"({sum(1 for d in deltas if d > 0)}/{len(deltas)} rows slower)")
    print("A single row inside the control's range is noise; a consistent sign across "
          "every row is not.")
    return 0


if __name__ == "__main__":
    sys.exit(main())
