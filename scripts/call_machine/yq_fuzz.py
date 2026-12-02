#!/usr/bin/env python3
"""A differential fuzz of the call machine in yq mode (#7977 step 10): generated `succinctly yq`
programs that hold a recursive `def` (a `--jq-extensions` program), over YAML and JSON inputs that
carry comments, anchors, aliases, tags and multiple documents, run by one binary with
`SUCCINCTLY_CALL_MACHINE=1` and with `=0`.

    python3 scripts/call_machine/yq_fuzz.py BIN [--count N] [--seed S] [--jobs J] [--out DIR]

yq has no `def`, so there is no reference to follow: the reference is succinctly yq's own shipped
evaluator, the same binary with the switch off. A case passes when stdout, stderr and the exit
status are byte-identical between the two runs, or when the shipped route refuses with its depth
limit on a document the machine answers (the machine's purpose; counted apart, `deeper`), which
only the deep linear shape may be, and only when the same program 100 levels deep answers alike. The
programs read no environment (`env`, `$ENV`): the `=1` run's debug variables would show there. Each `=1` run
names a `SUCCINCTLY_DEBUG_CALL_MACHINE_LOG` file and a `SUCCINCTLY_DEBUG_CALL_MACHINE_DOCUMENT_LOG`
one, so the report counts the programs the machine took (`taken`) and those of which it answered
at least one document itself rather than giving it back to the shipped route (`answered`), which
the outputs alone cannot tell apart.

Each child runs in its own process group with a wall-clock cap, an output-size cap
(`RLIMIT_FSIZE`), an address-space cap on Linux (`RLIMIT_AS`) or a memory watchdog
(`--child-cap`) and no core file (`RLIMIT_CORE`); the group is killed on every exit path. A
program either arm could not finish within them is counted apart (`resource`), not compared. Mismatches are written to DIR/mismatches.jsonl.
"""
import argparse
import json
import os
import random
import resource
import signal
import subprocess
import sys
import tempfile
import time
from concurrent.futures import ThreadPoolExecutor

TIMEOUT = 20
# The shipped route's refusal at its native-stack floor.
DEPTH = "exceeded maximum recursion depth"
# The depth of the generated linear recursion past the shipped route's floor, and one within it.
DEEP, SHALLOW = "f(100000)", "f(100)"
FSIZE = 64 << 20
AS_BYTES = 2 << 30

DOCS = {
    "comments.yaml": """# head comment
a: &anc
  x: 1 # line comment
  y: [1, 2]
b: *anc
c: "quoted"
d: 'single'
e: {f: 1, g: 2}
n: ~
z: 1.50
h: 0x10
t: !!str 12
# foot comment
""",
    "multi.yaml": """a: 1
b: [1, 2, 3]
---
a: [x, y]
b: {c: 3}
---
- 1
- [2, 3]
- {k: v}
""",
    "merge.yaml": """base: &base
  p: 1
  q: [1, 2]
child:
  <<: *base
  q: 3
list: [*base, {r: 4}]
""",
    "tree.yaml": """t:
  l: {v: 1, l: {v: 2}, r: {v: 3}}
  r: {v: 4, r: {v: 5, l: {v: 6}}}
  v: 0
s: [3, 1, 2, [5, [4]]]
""",
    "scalars.yaml": """- 0
- -1
- 3.25
- true
- false
- null
- ""
- "a b"
- yes
- 1e3
- [ ]
- { }
""",
    "doc.json": """{"a": {"b": [1, {"c": null}], "d": "x"}, "e": [[], {}], "f": 2.0, "g": -0}
""",
    "tags.yaml": """t: !!str 12
i: !!int "3"
c: !foo bar
d: 2001-12-14
g: "0x10"
h: 0o17
k: +12
o: [!bar {x: 1}, !!str 3]
m: !baz
  q: ~
""",
}

LEAVES = [
    ".", ".a", ".b", ".[]", ".[0]", ".[]?", ".a?", "keys", "length", "type", ". + 1", "tostring",
    ".a // 1", "select(. != null)", "map(.)", "to_entries", "has(\"a\")", "[.[]?]", "{a: .}",
    "\"x\\(.)\"", "empty", "1, 2", "$nope", "null", "try error(\"x\") catch .", ".zz", ". * 2",
    "-.", "select(type == \"number\")", "(.a, .b)", "[.[]?] | length", "add", "error(\"e\")",
    ".[1:]", "not", "{(.a // \"k\" | tostring): 1}", "values", "arrays", "objects", "scalars",
    "length > 1", "type == \"object\"", "tojson", "[.]", "keys_unsorted? // []", ".x.y",
    ".. | numbers", "first(.[]?)", "[limit(2; .[]?)]", "with_entries(.)", "del(.a)?", ". == null",
    "if . then 1 else 2 end", "ascii_downcase? // .", "reduce .[]? as $x (0; . + 1)",
    "path(..)", "[paths]", "getpath([\"a\"])", ".a = 1", ".[]? |= 1", "tostream", "split(\"a\")?",
    "$__loc__", "@base64? // .", "test(\"a\")? // false",
    "tostring", "ascii_downcase", "test(\"a\")", "tonumber", "tag", "to_yaml", "@yaml",
    "any", "map(.)", ".[] | type", "[.[] | type]", "{a: .a}", "[.a, .b]", ".a + \"x\"",
    "keys | .[0]", "to_entries | .[0].value", ". as $v | $v", "@json", "tojson", "length?",
    "type", "kind", "pivot?", ". == \"12\"", "split(\"1\")", "ltrimstr(\"1\")",
]

CONDS = ["type == \"object\"", "type == \"array\"", "length > 1", ". == null", "$d > 2", "$d >= 1",
         "type == \"number\"", "(. | tostring | length) > 2", "true", "false", "has(\"a\")? // false"]


def leaf(rng):
    return rng.choice(LEAVES)


def native(rng, call, depth):
    """A node over `call`, the recursive call, of one of the shapes the machine runs or declines."""
    if depth <= 0:
        return call
    sub = lambda: native(rng, call, depth - 1)  # noqa: E731
    shapes = [
        lambda: f"{leaf(rng)} | {sub()}",
        lambda: f"{sub()} | {leaf(rng)}",
        lambda: f"{leaf(rng)}, {sub()}",
        lambda: f"{sub()}, {leaf(rng)}",
        lambda: f"[{sub()}]",
        lambda: f"if {rng.choice(CONDS)} then {sub()} else {leaf(rng)} end",
        lambda: f"if {sub()} then {leaf(rng)} else {leaf(rng)} end",
        lambda: f"{sub()} as $x | {rng.choice(['$x', '[$x, .]', '$x | ' + leaf(rng)])}",
        lambda: f"{leaf(rng)} as $x | {sub()}",
        lambda: f"({sub()})",
        # Declined shapes: their rule differs in yq mode.
        lambda: f"{sub()} + 1",
        lambda: f"{sub()} // {leaf(rng)}",
        lambda: f"{{k: {sub()}}}",
        lambda: f"try {sub()} catch .",
        lambda: f"first({sub()})",
        lambda: f"select({sub()})",
        lambda: f"{sub()} == 1",
        lambda: f"reduce {sub()} as $y (0; . + 1)",
        lambda: f"{sub()}?",
        lambda: f"[{sub()}] | length",
        # Errors on both sides of a call (#8293's review): yq collects a stage before the next
        # one runs, so an earlier stage's error wins over a later one's.
        lambda: f"({leaf(rng)}, error(\"e1\")) | {sub()}",
        lambda: f"{sub()} | ({leaf(rng)}, error(\"e2\"))",
        lambda: f"{sub()} | if . == 1 then error(\"e3\") else . end",
        lambda: f"[{sub()}] | (.[], error(\"e4\"))",
        lambda: f"({sub()}), error(\"e5\")",
        lambda: f"(error(\"e6\"), {sub()})",
        # Earlier stages the shipped route streams or collects (#8293's re-review): a sub-pipe, an
        # `as`, an `if`, `select`, `//`, `limit` and a union, each raising after an output.
        lambda: f"(.[]? | . * 2) | {sub()}",
        lambda: f"(.[]? as $x | $x * 2) | {sub()}",
        lambda: f"(if {rng.choice(CONDS)} then .[]? | . * 2 else error(\"e7\") end) | {sub()}",
        lambda: f"(.[]? | select(true) | . * 2) | {sub()}",
        lambda: f"((.[]? | . * 2) // 0) | {sub()}",
        lambda: f"[limit(2; .[]? | . * 2)][] | {sub()}",
        lambda: f"(.zz // (1, error(\"e8\"))) | {sub()}",
        lambda: f"({leaf(rng)}, (.[]? | . * 2)) | {sub()}",
        lambda: f"{sub()} | (.[]? | . * 2)",
        lambda: f"{sub()} | u",
        lambda: f"u | {sub()}",
    ]
    return rng.choice(shapes)()


def program(rng):
    # A definition whose body is a union, which the shipped route splices into a pipe it walks.
    u = rng.choice(['def u: (., error("eu")); ', 'def u: (.[]? | . * 2); ', 'def u: .; '])
    return u + program_body(rng)


def program_body(rng):
    kind = rng.randrange(5)
    if kind == 0:
        # Bounded by a depth parameter.
        body = native(rng, "f($d + 1)", rng.randint(1, 3))
        base = leaf(rng)
        return f"def f($d): if $d > {rng.randint(1, 4)} then {base} else {body} end; f(0)"
    if kind == 1:
        # Bounded by the input's structure: recursion into the children.
        body = native(rng, "(.[]? | f)", rng.randint(1, 3))
        return f"def f: if (type == \"array\" or type == \"object\") then {body} else {leaf(rng)} end; f"
    if kind == 2:
        # A closure parameter and a nested definition.
        body = native(rng, "f($d + 1; g)", rng.randint(1, 2))
        arg = rng.choice([leaf(rng), f"({leaf(rng)}, error(\"ea\"))", f"(error(\"eb\"), {leaf(rng)})"])
        return (f"def f($d; g): if $d > {rng.randint(1, 3)} then g else {body} end; "
                f"f(0; {arg})")
    if kind == 3:
        # A program around the call.
        body = native(rng, "f($d - 1)", rng.randint(1, 2))
        call = native(rng, f"f({rng.randint(0, 3)})", rng.randint(0, 2))
        return f"def f($d): if $d <= 0 then {leaf(rng)} else {body} end; {call}"
    # Mutual recursion by nesting, and a deep linear recursion.
    if rng.random() < 0.3:
        return f"def f($n): if $n <= 0 then {leaf(rng)} else f($n - 1) end; {rng.choice(['f(10)', 'f(1000)', DEEP])}"
    body = native(rng, "g($d + 1)", rng.randint(1, 2))
    return (f"def f($d): def g($e): f($e); if $d > 2 then {leaf(rng)} else {body} end; "
            f"f(0)")


def flags(rng):
    out = ["-o", "json"]
    out += rng.choice([["-I0"], [], ["-I4"], ["-I0", "-r"], ["-r"]])
    if rng.random() < 0.1:
        out.append("-e")
    if rng.random() < 0.05:
        out += ["--arg", "v", "1"]
    return out


def limit_child():
    os.setpgrp()
    resource.setrlimit(resource.RLIMIT_CORE, (0, 0))
    resource.setrlimit(resource.RLIMIT_FSIZE, (FSIZE, FSIZE))
    if sys.platform.startswith("linux"):
        resource.setrlimit(resource.RLIMIT_AS, (AS_BYTES, AS_BYTES))


# A per-child memory watchdog (`memcap.py --cap-mb N -- cmd`), for macOS, which has no RLIMIT_AS.
WATCHDOG = []


def run(cmd, env):
    cmd = WATCHDOG + cmd
    p = subprocess.Popen(cmd, stdin=subprocess.DEVNULL, stdout=subprocess.PIPE,
                         stderr=subprocess.PIPE, env=env, preexec_fn=limit_child)
    try:
        out, err = p.communicate(timeout=TIMEOUT)
        return dict(stdout=out.decode("utf-8", "replace")[:20000],
                    stderr=err.decode("utf-8", "replace")[:5000], exit=p.returncode)
    except subprocess.TimeoutExpired:
        return dict(stdout="", stderr="TIMEOUT", exit=None)
    finally:
        try:
            os.killpg(p.pid, signal.SIGKILL)
        except (ProcessLookupError, PermissionError):
            pass
        p.wait()


def one(bin_path, docs_dir, case, max_load=None):
    # On a shared machine, start no new case while the 1-minute load is past `max_load`.
    while max_load is not None and os.getloadavg()[0] > max_load:
        time.sleep(5)
    r = compare(bin_path, docs_dir, case)
    if r["verdict"] == "deeper" and DEEP in case["program"]:
        # A refusal can hide a difference: the same program, shallow enough for the shipped
        # route, must answer alike.
        shallow = compare(bin_path, docs_dir, dict(case, program=case["program"].replace(DEEP, SHALLOW)))
        if shallow["verdict"] != "same":
            r = dict(shallow, verdict="DIFF", deep_program=case["program"])
    elif r["verdict"] == "deeper":
        r["verdict"] = "DIFF"  # only the deep linear shape may be refused
    return r


def compare(bin_path, docs_dir, case):
    files = [os.path.join(docs_dir, f) for f in case["files"]]
    cmd = [bin_path, "yq", "--jq-extensions"] + case["flags"] + [case["program"]] + files
    if case["null_input"]:
        cmd = [bin_path, "yq", "--jq-extensions", "-n"] + case["flags"] + [case["program"]]
    with tempfile.NamedTemporaryFile(prefix="cmlog", delete=False) as log:
        log_path = log.name
    with tempfile.NamedTemporaryFile(prefix="cmdoc", delete=False) as log:
        doc_path = log.name
    try:
        on = run(cmd, dict(os.environ, SUCCINCTLY_CALL_MACHINE="1",
                           SUCCINCTLY_DEBUG_CALL_MACHINE_LOG=log_path,
                           SUCCINCTLY_DEBUG_CALL_MACHINE_DOCUMENT_LOG=doc_path))
        with open(log_path) as f:
            decisions = f.read().split()
        with open(doc_path) as f:
            documents = f.read().split()
    finally:
        os.unlink(log_path)
        os.unlink(doc_path)
    off = run(cmd, dict(os.environ, SUCCINCTLY_CALL_MACHINE="0"))
    taken = "taken" in decisions
    if any(r["exit"] is None or "memcap: KILLED" in r["stderr"] for r in (on, off)):
        # A program the generator made too large to finish (a fan-out compounded per level), on
        # either arm: no answer to compare.
        verdict = "resource"
    elif on == off:
        verdict = "same"
    elif (on["stderr"].count(DEPTH) < off["stderr"].count(DEPTH)):
        # The shipped route refused at its depth floor, which the machine does not have, on a
        # document the machine answered (a document it gave back is refused as before).
        verdict = "deeper"
    else:
        verdict = "DIFF"
    # A document the machine answered: run over and not given back to the shipped route.
    answered = documents.count("document") - documents.count("given-back")
    return dict(case, verdict=verdict, taken=taken, answered=answered, on=on, off=off)


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("bin")
    ap.add_argument("--count", type=int, default=500)
    ap.add_argument("--seed", type=int, default=7977)
    ap.add_argument("--jobs", type=int, default=4)
    ap.add_argument("--out", default="yq-fuzz-out")
    ap.add_argument("--child-cap", default=None, metavar="MEMCAP_PY:MB",
                    help="run each child under memcap.py with this cap (macOS has no RLIMIT_AS)")
    ap.add_argument("--max-load", type=float, default=None,
                    help="start no case while the 1-minute load average is above this")
    a = ap.parse_args()
    if a.child_cap:
        memcap, mb = a.child_cap.rsplit(":", 1)
        WATCHDOG[:] = [sys.executable, memcap, "--cap-mb", mb, "--timeout", str(TIMEOUT - 2), "--"]
    os.makedirs(a.out, exist_ok=False)
    docs_dir = os.path.join(a.out, "docs")
    os.makedirs(docs_dir)
    for name, text in DOCS.items():
        with open(os.path.join(docs_dir, name), "w") as f:
            f.write(text)
    rng = random.Random(a.seed)
    cases = []
    for i in range(a.count):
        cases.append(dict(id=i, program=program(rng), flags=flags(rng),
                          files=rng.sample(sorted(DOCS), rng.choice([1, 1, 1, 2])),
                          null_input=rng.random() < 0.1))
    counts = dict(same=0, deeper=0, resource=0, DIFF=0, taken=0, answered=0)
    with open(os.path.join(a.out, "mismatches.jsonl"), "w") as bad, \
            open(os.path.join(a.out, "results.jsonl"), "w") as every, \
            ThreadPoolExecutor(a.jobs) as pool:
        for r in pool.map(lambda c: one(os.path.abspath(a.bin), docs_dir, c, a.max_load), cases):
            counts[r["verdict"]] += 1
            counts["taken"] += r["taken"]
            counts["answered"] += r["answered"] > 0
            every.write(json.dumps(dict(id=r["id"], verdict=r["verdict"], taken=r["taken"],
                                        answered=r["answered"], program=r["program"])) + "\n")
            if r["verdict"] == "DIFF":
                bad.write(json.dumps(r) + "\n")
                bad.flush()
    print(json.dumps(dict(counts, count=a.count, seed=a.seed)))
    return 1 if counts["DIFF"] else 0


if __name__ == "__main__":
    sys.exit(main())
