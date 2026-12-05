#!/usr/bin/env python3
"""Run `succinctly jq` in a real memory-limited cgroup and check that the call machine's memory
limit follows it (#8131).

The call machine refuses a collector past a limit it computes once per process; on Linux one of
its terms is half the cgroup's memory limit (`process_memory::cgroup_limit`, #8064, #8128). The
unit tests cover the parsing on literal files; this runs the binary inside a cgroup whose
`memory.max` is set, so the cgroup term is the one that decides:

- `systemd`: a transient user scope (`systemd-run --user --scope -p MemoryMax=...`), a nested
  cgroup v2 path whose limit sits on the scope itself.
- `docker`: `docker run --memory=...` with Docker's default private cgroup namespace on v2, so
  `/proc/self/cgroup` reads `0::/` and the container's cgroup is the mount's root.
- `docker-hostns`: the same with `--cgroupns=host`, so the path is the host's full path.

Each case runs twice:

- **Positive:** the computed limit applies, so the run must end with exit 5 and `memory limit
  exceeded`, with no OOM kill in the cgroup.
- **Negative control:** `SUCCINCTLY_DEBUG_CALL_MACHINE_MEMORY_LIMIT` sets the limit past the
  cgroup's, so the same collector must be OOM-killed (or at least must not be refused). This shows
  the test can fail, and that a pass is not the binary refusing for some other reason.

Each run also reads `memory.max` from inside the cgroup, so a pass cannot come from a limit that
was never applied. The binary does not report the limit it computed. That the positive run is
refused, below the cgroup's limit, while the control is killed at it, is what shows the cgroup term
decided. So that no other term of the limit can refuse first, every case is skipped when half the
physical memory is below the cgroup's limit, and a case is skipped when `ulimit -v` is set where
the binary runs.

Needs Linux with cgroup v2, and a user systemd with the memory controller delegated (for
`systemd`) or a docker daemon the user may reach (for the docker cases). CI does not run it yet.
GitHub's Ubuntu runners have Docker on cgroup v2, so the docker cases could run there: the limit
is the container's own, so a failing case is OOM-killed inside its container and does not take the
runner's memory. A runner has no user systemd manager to delegate memory to, so the `systemd`
case would report SKIP there. Usage:

    scripts/cgroup_limit_check.py --bin target/release/succinctly
    scripts/cgroup_limit_check.py --bin target/release/succinctly --cases docker --image alpine:3.20

The binary must run in the image: a glibc build needs a glibc image of the host's architecture at
least as new as the build host's (`ubuntu:24.04` for an Ubuntu 22.04 build; a cached image of
another architecture fails with `exec format error`, reported as SKIP). Images are never pulled
(`--pull=never`).
Exit status 0 when every case passes, 1 when one fails, 2 when one cannot run.
"""

import argparse
import os
import shlex
import signal
import subprocess
import sys
import threading

# A collector whose values hold heap of their own, refused at the limit in #8064's tests.
PROGRAM = "[def f: {a: [range(100)]}, (.+1|f); 0|f] | length"
OVERRIDE = "SUCCINCTLY_DEBUG_CALL_MACHINE_MEMORY_LIMIT"
CASES = ("systemd", "docker", "docker-hostns")

# Run inside the cgroup: report its `memory.max`, run the binary, then report the exit status,
# the end of stderr, the cgroup's peak and its OOM kills. `$1` is the binary.
INNER = r"""
cg=$(sed -n 's/^0:://p' /proc/self/cgroup)
d=/sys/fs/cgroup${cg%/}
echo "memory.max=$(cat "$d/memory.max" 2>/dev/null)"
echo "ulimit_v=$(ulimit -v)"
err=$("$1" jq -nc "$2" 2>&1 >/dev/null)
echo "rc=$?"
echo "stderr=$(printf '%s' "$err" | tail -c 200 | tr '\n' ' ')"
echo "memory.peak=$(cat "$d/memory.peak" 2>/dev/null)"
echo "oom_kill=$(sed -n 's/^oom_kill //p' "$d/memory.events" 2>/dev/null)"
"""


def run(argv, wall, name=None, env=None):
    """`argv` in its own process group, killed with it (and the container `name`, if given) after
    `wall` seconds: `(exit status, stdout, stderr, timed out)`."""
    proc = subprocess.Popen(argv, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True,
                            start_new_session=True, env=env)
    timed_out = threading.Event()

    def kill():
        timed_out.set()
        if name:
            subprocess.run(["docker", "kill", name], capture_output=True)
        try:
            os.killpg(proc.pid, signal.SIGKILL)
        except ProcessLookupError:
            pass

    timer = threading.Timer(wall, kill)
    timer.start()
    try:
        out, err = proc.communicate()
    finally:
        timer.cancel()
    return proc.returncode, out, err, timed_out.is_set()


def report(out):
    """The `key=value` lines `INNER` printed."""
    fields = {}
    for line in out.splitlines():
        key, sep, value = line.partition("=")
        if sep:
            fields[key] = value
    return fields


def command(case, binary, limit, name, control):
    """The argv that runs `INNER` in `case`'s cgroup, and the environment it runs with."""
    env = dict(os.environ)
    env.pop(OVERRIDE, None)
    extra = {OVERRIDE: str(64 << 30)} if control else {}
    inner = ["sh", "-c", INNER, "inner"]
    if case == "systemd":
        env.update(extra)
        return ["systemd-run", "--user", "--scope", "--quiet", f"--unit={name}",
                "-p", f"MemoryMax={limit}", "-p", "MemorySwapMax=0", "--",
                *inner, binary, PROGRAM], env
    docker = ["docker", "run", "--rm", "--pull=never", f"--name={name}", "--network=none",
              f"--memory={limit}", f"--memory-swap={limit}",
              "-v", f"{os.path.abspath(binary)}:/succinctly:ro"]
    if case == "docker-hostns":
        docker.append("--cgroupns=host")
    for key, value in extra.items():
        docker += ["-e", f"{key}={value}"]
    return docker + [ARGS.image, *inner, "/succinctly", PROGRAM], env


def check(case, binary, limit, control):
    """Run one case; print its verdict and return 0 (pass), 1 (fail) or 2 (could not run)."""
    name = f"{ARGS.name_prefix}-{case}{'-control' if control else ''}-{os.getpid()}"
    argv, env = command(case, binary, limit, name, control)
    status, out, err, timed_out = run(argv, ARGS.wall, name if case != "systemd" else None, env)
    fields = report(out)
    label = f"{case}{' (control)' if control else ''}"
    detail = (f"status={status} memory.max={fields.get('memory.max')} rc={fields.get('rc')} "
              f"peak={fields.get('memory.peak')} oom_kill={fields.get('oom_kill')} "
              f"stderr={fields.get('stderr', '')[-120:]!r}")
    if timed_out:
        print(f"FAIL {label}: timed out after {ARGS.wall}s; {detail}")
        return 1
    if "memory.max" not in fields:
        print(f"SKIP {label}: the cgroup could not be entered: {err.strip()[-300:]}")
        return 2
    if fields.get("ulimit_v") != "unlimited":
        print(f"SKIP {label}: `ulimit -v` is {fields.get('ulimit_v')!r} where the binary runs, "
              f"so the address-space term could refuse first; {detail}")
        return 2
    if fields["memory.max"] != str(limit):
        print(f"FAIL {label}: memory.max inside is {fields['memory.max']!r}, not {limit}; {detail}")
        return 1
    stderr = fields.get("stderr", "")
    refused = fields.get("rc") == "5" and stderr.rstrip().endswith("memory limit exceeded")
    killed = fields.get("oom_kill", "0") not in ("", "0") or status in (137, -9) \
        or fields.get("rc") in ("137", None)
    if control:
        ok = not refused and killed
        why = "killed by the OOM killer, not refused" if ok else "expected an OOM kill"
    else:
        ok = refused and not killed
        why = "refused before the OOM killer" if ok else "expected `memory limit exceeded`"
    print(f"{'PASS' if ok else 'FAIL'} {label}: {why}; {detail}")
    return 0 if ok else 1


def main():
    global ARGS
    parser = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    parser.add_argument("--bin", required=True, help="the succinctly binary to run")
    parser.add_argument("--cases", default=",".join(CASES),
                        help=f"comma-separated, of {', '.join(CASES)} (default: all)")
    parser.add_argument("--limit-mib", type=int, default=256, help="the cgroup's memory.max")
    parser.add_argument("--image", default="ubuntu:24.04", help="a local image for docker cases")
    parser.add_argument("--name-prefix", default="succinctly-cg",
                        help="prefix of the scope and container names")
    parser.add_argument("--wall", type=int, default=120, help="seconds before a run is killed")
    parser.add_argument("--no-control", action="store_true", help="skip the negative controls")
    ARGS = parser.parse_args()
    if not os.path.exists("/sys/fs/cgroup/cgroup.controllers"):
        sys.exit("needs Linux with cgroup v2 (no /sys/fs/cgroup/cgroup.controllers)")
    limit = ARGS.limit_mib << 20
    physical = os.sysconf("SC_PHYS_PAGES") * os.sysconf("SC_PAGE_SIZE")
    if physical // 2 < limit:
        print(f"SKIP all: half the physical memory ({physical // 2}) is below the cgroup limit "
              f"({limit}), so that term could refuse first")
        print("incomplete")
        return 2
    worst = 0
    for case in filter(None, ARGS.cases.split(",")):
        if case not in CASES:
            sys.exit(f"unknown case {case!r}; known: {', '.join(CASES)}")
        for control in (False,) if ARGS.no_control else (False, True):
            worst = max(worst, check(case, ARGS.bin, limit, control))
    print("ok" if worst == 0 else "failed" if worst == 1 else "incomplete")
    return worst


if __name__ == "__main__":
    print(" ".join(shlex.quote(a) for a in sys.argv), flush=True)
    sys.exit(main())
