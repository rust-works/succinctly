//! #6933: a sequence that `=` writes from another one rebuilt by `sort`, `reverse`, `unique`, a
//! slice, a list of indexes or `-` keeps the presentation yq's copy of the nodes brings: the flow
//! style and comment of the source where yq reorders the source's own node, and the quoting, style
//! and comments of every item.
//!
//! Every expected output in `ROWS` was captured live from pinned yq v4.53.3. `PLAIN` pins the
//! recorded differences (docs/compliance/yq/limitations.md), where yq keeps the presentation too.

use anyhow::Result;

use crate::run_yq_stdin_with_stderr;

const FLOW: &str = "l: [3, \"a\", 'b'] # lc\nk: old # kc\nz: 1\n";
const BLOCK: &str = "b: # bc\n  # hx\n  - 'x' # xc\n  # hy\n  - \"a\" # yc\nk: 1\nz: 2\n";
const MAPS: &str = "i:\n  - name: \"z\" # z1\n    v: 1\n  - {name: 'a', v: 2} # a1\nz: 2\n";
const TAGGED: &str = "l: !foo [2, \"b\"] # lc\ns: !!seq [\"q\", \"r\"]\nz: 1\n";
const FLOWS: &str = "m: {g: [2, 1], h: [\"y\", 'x']} # mc\nb:\n  - 'q' # qc\n  - \"p\"\n";
const ANCHORS: &str = "l: &x [\"b\", 'a'] # lc\nal: *x\nz: 1\n";
const NULLS: &str = "l: [~, \"b\", null] # lc\nz: 1\n";

const SORTED: &str = "l:\n  - \"a\" # c\n  - b\nk: 1\n";
const DEEP: &str = "l:\n  - \"a\" # c\n  - b\nm:\n  k: 1\n";

/// Document, flags, filter and whole output.
type Row = (
    &'static str,
    &'static [&'static str],
    &'static str,
    &'static str,
);

#[rustfmt::skip]
const ROWS: &[Row] = &[
    (FLOW, &[], ".new = (.l | sort)", "l: [3, \"a\", 'b'] # lc\nk: old # kc\nz: 1\nnew: [3, \"a\", 'b'] # lc\n"),
    (FLOW, &[], ".new = (.l | reverse)", "l: [3, \"a\", 'b'] # lc\nk: old # kc\nz: 1\nnew: ['b', \"a\", 3] # lc\n"),
    (FLOW, &[], ".new = (.l | unique)", "l: [3, \"a\", 'b'] # lc\nk: old # kc\nz: 1\nnew: [3, \"a\", 'b'] # lc\n"),
    (FLOW, &[], ".new = .l - [\"a\"]", "l: [3, \"a\", 'b'] # lc\nk: old # kc\nz: 1\nnew: [3, 'b'] # lc\n"),
    (FLOW, &[], ".new = .l - .l", "l: [3, \"a\", 'b'] # lc\nk: old # kc\nz: 1\nnew: [] # lc\n"),
    (FLOW, &[], ".new = .l[1:]", "l: [3, \"a\", 'b'] # lc\nk: old # kc\nz: 1\nnew:\n  - \"a\"\n  - 'b'\n"),
    (FLOW, &[], ".new = .l[-2:]", "l: [3, \"a\", 'b'] # lc\nk: old # kc\nz: 1\nnew:\n  - \"a\"\n  - 'b'\n"),
    (FLOW, &[], ".new = (.l | [.[2], .[0]])", "l: [3, \"a\", 'b'] # lc\nk: old # kc\nz: 1\nnew:\n  - 'b'\n  - 3\n"),
    (FLOW, &[], ".new = (.l | sort | reverse)", "l: [3, \"a\", 'b'] # lc\nk: old # kc\nz: 1\nnew: ['b', \"a\", 3] # lc\n"),
    (FLOW, &[], ".new = (.l | sort | .[1:])", "l: [3, \"a\", 'b'] # lc\nk: old # kc\nz: 1\nnew:\n  - \"a\"\n  - 'b'\n"),
    (FLOW, &[], ".new = (.l | reverse | unique)", "l: [3, \"a\", 'b'] # lc\nk: old # kc\nz: 1\nnew: ['b', \"a\", 3] # lc\n"),
    (FLOW, &[], ".k = (.l | sort)", "l: [3, \"a\", 'b'] # lc\nk: [3, \"a\", 'b'] # lc\nz: 1\n"),
    (FLOW, &[], ".k = .l - [\"a\"]", "l: [3, \"a\", 'b'] # lc\nk: [3, 'b'] # lc\nz: 1\n"),
    (FLOW, &[], ".k = .l[1:]", "l: [3, \"a\", 'b'] # lc\nk:\n  - \"a\"\n  - 'b'\nz: 1 # kc\n"),
    (FLOW, &[], ".new.deep = (.l | reverse)", "l: [3, \"a\", 'b'] # lc\nk: old # kc\nz: 1\nnew:\n  deep: ['b', \"a\", 3] # lc\n"),
    (FLOW, &[], ".new = 1 | .k = (.l | sort)", "l: [3, \"a\", 'b'] # lc\nk: [3, \"a\", 'b'] # lc\nz: 1\nnew: 1\n"),
    (FLOW, &[], ".new = (.l | sort) | .z = 5", "l: [3, \"a\", 'b'] # lc\nk: old # kc\nz: 5\nnew: [3, \"a\", 'b'] # lc\n"),
    (FLOW, &[], ".new = (.l | sort) | .k = .new", "l: [3, \"a\", 'b'] # lc\nk: [3, \"a\", 'b'] # lc\nz: 1\nnew: [3, \"a\", 'b'] # lc\n"),
    (FLOW, &[], "(.new, .k) = (.l | reverse)", "l: [3, \"a\", 'b'] # lc\nk: ['b', \"a\", 3] # lc\nz: 1\nnew: ['b', \"a\", 3] # lc\n"),
    (FLOW, &[], ".l = (.l | reverse)", "l: ['b', \"a\", 3] # lc\nk: old # kc\nz: 1\n"),
    (FLOW, &[], ".l = .l - [\"a\"]", "l: [3, 'b'] # lc\nk: old # kc\nz: 1\n"),
    (FLOW, &["-P"], ".new = (.l | reverse)", "l:\n  - 3\n  - a\n  - b\nk: old # kc\nz: 1 # lc\nnew:\n  - b\n  - a\n  - 3\n"),
    (FLOW, &["-o=json", "-I=0"], ".new = (.l | reverse)", "{\"l\":[3,\"a\",\"b\"],\"k\":\"old\",\"z\":1,\"new\":[\"b\",\"a\",3]}\n"),
    (BLOCK, &[], ".new = (.b | sort)", "b: # bc\n  # hx\n  - 'x' # xc\n  # hy\n  - \"a\" # yc\nk: 1\nz: 2\nnew:\n  # hy\n  - \"a\" # yc\n  # hx\n  - 'x' # xc\n"),
    (BLOCK, &[], ".new = (.b | reverse)", "b: # bc\n  # hx\n  - 'x' # xc\n  # hy\n  - \"a\" # yc\nk: 1\nz: 2\nnew:\n  # hy\n  - \"a\" # yc\n  # hx\n  - 'x' # xc\n"),
    (BLOCK, &[], ".new = (.b | unique)", "b: # bc\n  # hx\n  - 'x' # xc\n  # hy\n  - \"a\" # yc\nk: 1\nz: 2\nnew:\n  # hx\n  - 'x' # xc\n  # hy\n  - \"a\" # yc\n"),
    (BLOCK, &[], ".new = .b - [\"x\"]", "b: # bc\n  # hx\n  - 'x' # xc\n  # hy\n  - \"a\" # yc\nk: 1\nz: 2\nnew:\n  # hy\n  - \"a\" # yc\n"),
    (BLOCK, &[], ".new = .b[1:]", "b: # bc\n  # hx\n  - 'x' # xc\n  # hy\n  - \"a\" # yc\nk: 1\nz: 2\nnew:\n  # hy\n  - \"a\" # yc\n"),
    (BLOCK, &[], ".new = .b[:1]", "b: # bc\n  # hx\n  - 'x' # xc\n  # hy\n  - \"a\" # yc\nk: 1\nz: 2\nnew:\n  # hx\n  - 'x' # xc\n"),
    (BLOCK, &[], ".k = (.b | reverse)", "b: # bc\n  # hx\n  - 'x' # xc\n  # hy\n  - \"a\" # yc\nk:\n  # hy\n  - \"a\" # yc\n  # hx\n  - 'x' # xc\nz: 2\n"),
    (BLOCK, &[], ".new = .b - .b", "b: # bc\n  # hx\n  - 'x' # xc\n  # hy\n  - \"a\" # yc\nk: 1\nz: 2\nnew: []\n"),
    (BLOCK, &[], ".new = (.b | sort_by(. == \"x\"))", "b: # bc\n  # hx\n  - 'x' # xc\n  # hy\n  - \"a\" # yc\nk: 1\nz: 2\nnew:\n  # hy\n  - \"a\" # yc\n  # hx\n  - 'x' # xc\n"),
    (MAPS, &[], ".new = (.i | sort_by(.name))", "i:\n  - name: \"z\" # z1\n    v: 1\n  - {name: 'a', v: 2} # a1\nz: 2\nnew:\n  - {name: 'a', v: 2} # a1\n  - name: \"z\" # z1\n    v: 1\n"),
    (MAPS, &[], ".new = (.i | unique_by(.v))", "i:\n  - name: \"z\" # z1\n    v: 1\n  - {name: 'a', v: 2} # a1\nz: 2\nnew:\n  - name: \"z\" # z1\n    v: 1\n  - {name: 'a', v: 2} # a1\n"),
    (MAPS, &[], ".new = (.i | reverse)", "i:\n  - name: \"z\" # z1\n    v: 1\n  - {name: 'a', v: 2} # a1\nz: 2\nnew:\n  - {name: 'a', v: 2} # a1\n  - name: \"z\" # z1\n    v: 1\n"),
    (MAPS, &[], ".new = .i[1:]", "i:\n  - name: \"z\" # z1\n    v: 1\n  - {name: 'a', v: 2} # a1\nz: 2\nnew:\n  - {name: 'a', v: 2} # a1\n"),
    (MAPS, &[], ".new = .i - [{\"name\": \"z\", \"v\": 1}]", "i:\n  - name: \"z\" # z1\n    v: 1\n  - {name: 'a', v: 2} # a1\nz: 2\nnew:\n  - {name: 'a', v: 2} # a1\n"),
    (MAPS, &[], ".z = (.i | sort_by(.name) | .[:1])", "i:\n  - name: \"z\" # z1\n    v: 1\n  - {name: 'a', v: 2} # a1\nz:\n  - {name: 'a', v: 2} # a1\n"),
    (TAGGED, &[], ".new = (.l | sort)", "l: !foo [2, \"b\"] # lc\ns: !!seq [\"q\", \"r\"]\nz: 1\nnew: !foo [2, \"b\"] # lc\n"),
    (TAGGED, &[], ".new = (.l | reverse)", "l: !foo [2, \"b\"] # lc\ns: !!seq [\"q\", \"r\"]\nz: 1\nnew: !!seq [\"b\", 2] # lc\n"),
    (TAGGED, &[], ".new = (.l | unique)", "l: !foo [2, \"b\"] # lc\ns: !!seq [\"q\", \"r\"]\nz: 1\nnew: !!seq [2, \"b\"] # lc\n"),
    (TAGGED, &[], ".new = .l[1:]", "l: !foo [2, \"b\"] # lc\ns: !!seq [\"q\", \"r\"]\nz: 1\nnew: !foo\n  - \"b\"\n"),
    (TAGGED, &[], ".new = (.l | [.[1]])", "l: !foo [2, \"b\"] # lc\ns: !!seq [\"q\", \"r\"]\nz: 1\nnew:\n  - \"b\"\n"),
    (TAGGED, &[], ".new = (.l | .[1:] | reverse)", "l: !foo [2, \"b\"] # lc\ns: !!seq [\"q\", \"r\"]\nz: 1\nnew:\n  - \"b\"\n"),
    (TAGGED, &[], ".new = .l - [2]", "l: !foo [2, \"b\"] # lc\ns: !!seq [\"q\", \"r\"]\nz: 1\nnew: !foo [\"b\"] # lc\n"),
    (TAGGED, &[], ".new = (.s | reverse)", "l: !foo [2, \"b\"] # lc\ns: !!seq [\"q\", \"r\"]\nz: 1\nnew: !!seq [\"r\", \"q\"]\n"),
    (TAGGED, &[], ".new = .s[1:]", "l: !foo [2, \"b\"] # lc\ns: !!seq [\"q\", \"r\"]\nz: 1\nnew:\n  - \"r\"\n"),
    (TAGGED, &[], ".z = (.l | sort)", "l: !foo [2, \"b\"] # lc\ns: !!seq [\"q\", \"r\"]\nz: !foo [2, \"b\"] # lc\n"),
    (FLOWS, &[], ".new = (.m.g | sort)", "m: {g: [2, 1], h: [\"y\", 'x']} # mc\nb:\n  - 'q' # qc\n  - \"p\"\nnew: [1, 2]\n"),
    (FLOWS, &[], ".m.g = (.m.h | sort)", "m: {g: ['x', \"y\"], h: [\"y\", 'x']} # mc\nb:\n  - 'q' # qc\n  - \"p\"\n"),
    (FLOWS, &[], ".m.new = (.m.g | reverse)", "m: {g: [2, 1], h: [\"y\", 'x'], new: [1, 2]} # mc\nb:\n  - 'q' # qc\n  - \"p\"\n"),
    (FLOWS, &[], ".b = (.m.g | sort)", "m: {g: [2, 1], h: [\"y\", 'x']} # mc\nb: [1, 2]\n"),
    (FLOWS, &[], ".m.g = (.b | sort)", "m: {g: [\"p\", 'q', # qc\n  ], h: [\"y\", 'x']} # mc\nb:\n  - 'q' # qc\n  - \"p\"\n"),
    (FLOWS, &[], ".new = (.m.h | sort) | .b = .m.g[1:]", "m: {g: [2, 1], h: [\"y\", 'x']} # mc\nb:\n  - 1\nnew: ['x', \"y\"]\n"),
    (ANCHORS, &[], ".new = (.l | sort)", "l: &x [\"b\", 'a'] # lc\nal: *x\nz: 1\nnew: ['a', \"b\"] # lc\n"),
    (ANCHORS, &[], ".l = (.l | reverse)", "l: &x ['a', \"b\"] # lc\nal: *x\nz: 1\n"),
    (ANCHORS, &[], ".new = .l - [\"a\"]", "l: &x [\"b\", 'a'] # lc\nal: *x\nz: 1\nnew: [\"b\"] # lc\n"),
    (NULLS, &[], ".new = (.l | reverse)", "l: [~, \"b\", null] # lc\nz: 1\nnew: [null, \"b\", ~] # lc\n"),
    (NULLS, &[], ".new = .l[:2]", "l: [~, \"b\", null] # lc\nz: 1\nnew:\n  - ~\n  - \"b\"\n"),
    (FLOW, &["-P"], ".k = (.l | reverse)", "l:\n  - 3\n  - a\n  - b\nk: # lc\n  - b\n  - a\n  - 3\nz: 1 # lc\n"),
    (FLOW, &[], ".new = (.l | map(select(. != \"a\")))", "l: [3, \"a\", 'b'] # lc\nk: old # kc\nz: 1\nnew: [3, 'b']\n"),
    (SORTED, &[], ".k = (.l | sort) | .k = [\"a\", \"b\"]", "l:\n  - \"a\" # c\n  - b\nk:\n  - a\n  - b\n"),
    (SORTED, &[], ".k = (.l | sort) | .k |= [\"a\", \"b\"]", "l:\n  - \"a\" # c\n  - b\nk:\n  - a\n  - b\n"),
    (SORTED, &[], ".k = (.l | sort) | .k = [\"a\", .l[1]]", "l:\n  - \"a\" # c\n  - b\nk:\n  - a\n  - b\n"),
    (SORTED, &[], ".k = (.l | sort) | .k |= [\"a\", .[1]]", "l:\n  - \"a\" # c\n  - b\nk:\n  - a\n  - b\n"),
    (SORTED, &[], ".k = (.l | sort) | .k |= map(.)", "l:\n  - \"a\" # c\n  - b\nk:\n  - \"a\" # c\n  - b\n"),
    (SORTED, &[], ".k = (.l | sort) | .k |= .[0:]", "l:\n  - \"a\" # c\n  - b\nk:\n  - \"a\" # c\n  - b\n"),
    (SORTED, &[], ".k = (.l | sort) | .k[0] = \"a\"", "l:\n  - \"a\" # c\n  - b\nk:\n  - \"a\" # c\n  - b\n"),
    (SORTED, &[], ".k = (.l | sort) | .z = [\"a\", \"b\"]", "l:\n  - \"a\" # c\n  - b\nk:\n  - \"a\" # c\n  - b\nz:\n  - a\n  - b\n"),
    (DEEP, &[], ".m.k = (.l | sort) | .m = {\"k\": [\"a\", \"b\"]}", "l:\n  - \"a\" # c\n  - b\nm:\n  k:\n    - a\n    - b\n"),
    (DEEP, &[], ".m.k = (.l | sort) | .m |= {\"k\": [\"a\", \"b\"]}", "l:\n  - \"a\" # c\n  - b\nm:\n  k:\n    - a\n    - b\n"),
    (DEEP, &[], ".m.k = (.l | sort) | .m[] = [\"a\", \"b\"]", "l:\n  - \"a\" # c\n  - b\nm:\n  k:\n    - a\n    - b\n"),
];

#[rustfmt::skip]
const PLAIN: &[Row] = &[
    (ANCHORS, &[], ".new = (.al | [.[1]])", "l: &x [\"b\", 'a'] # lc\nal: *x\nz: 1\nnew:\n  - a\n"),
    (NULLS, &[], ".new = (.l | sort)", "l: [~, \"b\", null] # lc\nz: 1\nnew:\n  - null\n  - ~\n  - b\n"),
    (FLOW, &[], ".new = (.l | map(select(. != \"a\")) | reverse)", "l: [3, \"a\", 'b'] # lc\nk: old # kc\nz: 1\nnew:\n  - b\n  - 3\n"),
    (FLOW, &[], ".new = (.l - [\"a\"] | sort)", "l: [3, \"a\", 'b'] # lc\nk: old # kc\nz: 1\nnew:\n  - 3\n  - b\n"),
    (FLOW, &[], ".z |= 2 | .new = (.l | reverse)", "l: [3, \"a\", 'b'] # lc\nk: old # kc\nz: 2\nnew:\n  - b\n  - a\n  - 3\n"),
];

#[test]
fn a_rebuilt_sequence_written_elsewhere_keeps_presentation_6933() -> Result<()> {
    check(ROWS)
}

#[test]
fn a_rebuilt_sequence_the_copy_does_not_follow_is_plain_6933() -> Result<()> {
    check(PLAIN)
}

fn check(rows: &[Row]) -> Result<()> {
    let mut wrong = Vec::new();
    for (doc, flags, filter, expected) in rows {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, doc, flags)?;
        if (stdout.as_str(), code) != (*expected, 0) {
            wrong.push(format!(
                "{flags:?} {filter} over {doc:?}\n  expected: {expected:?}\n  ours:     {stdout:?} ({code}) {stderr}"
            ));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    Ok(())
}
