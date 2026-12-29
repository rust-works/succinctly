//! #6933: the entries `with_entries` leaves of another node keep their presentation when `=` writes
//! the result elsewhere: each key and value brings its quoting, style, tag and comments, and the
//! mapping itself is a new block one.
//!
//! Every expected output in `ROWS` was captured live from pinned yq v4.53.3. `DIFFERS` pins the
//! recorded differences (docs/compliance/yq/limitations.md).

use anyhow::Result;

use crate::run_yq_stdin_with_stderr;

const FLOW: &str = "m: {x: 1, y: \"two\", z: '3'} # mc\na: [3, 1] # ac\nk: old # kc\n";
const BLOCK: &str =
    "# above\nb: # bc\n  # hx\n  x: {p: \"1\"} # xc\n  # hy\n  y: 'q' # yc\n  s: [1, \"a\"] # sc\n  # foot\nk: {o: 1}\nz: 1\n";
const TAGGED: &str =
    "m: !foo {x: 1, \"y\": !!str 2, 'w': ~} # mc\nt: {1: \"a\", x: 3, true: 't'}\ns: [1, \"b\", 'c'] # sc\nk: !bar {o: 1}\n";
const EMPTY: &str = "m: {} # mc\nk: old\n";
const ANCHOR: &str = "m: {x: 1, y: &q \"two\"} # mc\no: {x: 1, y: *q, z: 'z'}\n";

/// Document, filter and whole output.
type Row = (&'static str, &'static str, &'static str);

#[rustfmt::skip]
const ROWS: &[Row] = &[
    (FLOW, ".n = (.m | with_entries(select(.key != \"x\")))", "m: {x: 1, y: \"two\", z: '3'} # mc\na: [3, 1] # ac\nk: old # kc\nn:\n  y: \"two\"\n  z: '3'\n"),
    (FLOW, ".k = (.m | with_entries(select(.key != \"x\")))", "m: {x: 1, y: \"two\", z: '3'} # mc\na: [3, 1] # ac\nk:\n  y: \"two\"\n  z: '3'\n"),
    (FLOW, ".n = (.m | with_entries(.))", "m: {x: 1, y: \"two\", z: '3'} # mc\na: [3, 1] # ac\nk: old # kc\nn:\n  x: 1\n  y: \"two\"\n  z: '3'\n"),
    (FLOW, ".n = (.m | with_entries(select(.value == \"two\")))", "m: {x: 1, y: \"two\", z: '3'} # mc\na: [3, 1] # ac\nk: old # kc\nn:\n  y: \"two\"\n"),
    (FLOW, ".n = (.m | with_entries(select(.key == \"q\")))", "m: {x: 1, y: \"two\", z: '3'} # mc\na: [3, 1] # ac\nk: old # kc\nn: {}\n"),
    (FLOW, ".n = (.m | with_entries(.key |= \"a_\" + .))", "m: {x: 1, y: \"two\", z: '3'} # mc\na: [3, 1] # ac\nk: old # kc\nn:\n  a_x: 1\n  a_y: \"two\"\n  a_z: '3'\n"),
    (FLOW, ".n.deep = (.m | with_entries(select(.key != \"x\")))", "m: {x: 1, y: \"two\", z: '3'} # mc\na: [3, 1] # ac\nk: old # kc\nn:\n  deep:\n    y: \"two\"\n    z: '3'\n"),
    (FLOW, "(.n, .o) = (.m | with_entries(select(.key != \"x\")))", "m: {x: 1, y: \"two\", z: '3'} # mc\na: [3, 1] # ac\nk: old # kc\nn:\n  y: \"two\"\n  z: '3'\no:\n  y: \"two\"\n  z: '3'\n"),
    (FLOW, ".n = (.m | with_entries(select(.key != \"x\"))) | .o = .n", "m: {x: 1, y: \"two\", z: '3'} # mc\na: [3, 1] # ac\nk: old # kc\nn:\n  y: \"two\"\n  z: '3'\no:\n  y: \"two\"\n  z: '3'\n"),
    (FLOW, ".n = (.m | with_entries(select(.key != \"x\"))) | .m.y = 9", "m: {x: 1, y: 9, z: '3'} # mc\na: [3, 1] # ac\nk: old # kc\nn:\n  y: \"two\"\n  z: '3'\n"),
    (FLOW, ".n = (.m | with_entries(select(.key != \"x\"))) | .o = (.a | sort)", "m: {x: 1, y: \"two\", z: '3'} # mc\na: [3, 1] # ac\nk: old # kc\nn:\n  y: \"two\"\n  z: '3'\no: [1, 3] # ac\n"),
    (FLOW, ".q = 1 | .n = (.m | with_entries(select(.key != \"x\")))", "m: {x: 1, y: \"two\", z: '3'} # mc\na: [3, 1] # ac\nk: old # kc\nq: 1\nn:\n  y: \"two\"\n  z: '3'\n"),
    (FLOW, ".n = (.m | with_entries(select(.key != \"x\"))) | .n = {\"y\": \"two\", \"z\": \"3\"}", "m: {x: 1, y: \"two\", z: '3'} # mc\na: [3, 1] # ac\nk: old # kc\nn:\n  y: two\n  z: \"3\"\n"),
    (FLOW, ".n = (.m | with_entries(select(.key != \"x\")) | del(.y))", "m: {x: 1, y: \"two\", z: '3'} # mc\na: [3, 1] # ac\nk: old # kc\nn:\n  z: '3'\n"),
    (FLOW, ".n = (.m | del(.y) | with_entries(select(.key != \"x\")))", "m: {x: 1, z: '3'} # mc\na: [3, 1] # ac\nk: old # kc\nn:\n  z: '3'\n"),
    (FLOW, ".n = (.m | omit([\"y\"]) | with_entries(select(.key != \"x\")))", "m: {x: 1, y: \"two\", z: '3'} # mc\na: [3, 1] # ac\nk: old # kc\nn:\n  z: '3'\n"),
    (FLOW, ".n = (.m | with_entries(select(.key != \"x\")) | with_entries(.key |= \"a_\" + .))", "m: {x: 1, y: \"two\", z: '3'} # mc\na: [3, 1] # ac\nk: old # kc\nn:\n  a_y: \"two\"\n  a_z: '3'\n"),
    (FLOW, ".m = (.m | with_entries(select(.key != \"x\")))", "m: {y: \"two\", z: '3'} # mc\na: [3, 1] # ac\nk: old # kc\n"),
    (BLOCK, ".n = (.b | with_entries(select(.key != \"x\")))", "# above\nb: # bc\n  # hx\n  x: {p: \"1\"} # xc\n  # hy\n  y: 'q' # yc\n  s: [1, \"a\"] # sc\n  # foot\nk: {o: 1}\nz: 1\nn:\n  # hy\n  y: 'q' # yc\n  s: [1, \"a\"] # sc\n  # foot\n"),
    (BLOCK, ".z = (.b | with_entries(select(.key != \"x\")))", "# above\nb: # bc\n  # hx\n  x: {p: \"1\"} # xc\n  # hy\n  y: 'q' # yc\n  s: [1, \"a\"] # sc\n  # foot\nk: {o: 1}\nz:\n  # hy\n  y: 'q' # yc\n  s: [1, \"a\"] # sc\n  # foot\n"),
    (BLOCK, ".k = (.b | with_entries(select(.key != \"x\")))", "# above\nb: # bc\n  # hx\n  x: {p: \"1\"} # xc\n  # hy\n  y: 'q' # yc\n  s: [1, \"a\"] # sc\n  # foot\nk: {\n  # hy\n  y: 'q', # yc\n  s: [1, \"a\"] # sc\n,\n  # foot\n}\nz: 1\n"),
    (BLOCK, ".n = (.b | with_entries(select(.key != \"s\")))", "# above\nb: # bc\n  # hx\n  x: {p: \"1\"} # xc\n  # hy\n  y: 'q' # yc\n  s: [1, \"a\"] # sc\n  # foot\nk: {o: 1}\nz: 1\nn:\n  # hx\n  x: {p: \"1\"} # xc\n  # hy\n  y: 'q' # yc\n"),
    (BLOCK, ".n = (.b | with_entries(.key |= \"a_\" + .))", "# above\nb: # bc\n  # hx\n  x: {p: \"1\"} # xc\n  # hy\n  y: 'q' # yc\n  s: [1, \"a\"] # sc\n  # foot\nk: {o: 1}\nz: 1\nn:\n  # hx\n  a_x: {p: \"1\"} # xc\n  # hy\n  a_y: 'q' # yc\n  a_s: [1, \"a\"] # sc\n  # foot\n"),
    (BLOCK, ".n = (.b | with_entries(.value = 1))", "# above\nb: # bc\n  # hx\n  x: {p: \"1\"} # xc\n  # hy\n  y: 'q' # yc\n  s: [1, \"a\"] # sc\n  # foot\nk: {o: 1}\nz: 1\nn:\n  # hx\n  x: 1 # xc\n  # hy\n  y: 1 # yc\n  s: 1 # sc\n  # foot\n"),
    (BLOCK, ".n = (.b | with_entries(select(.key == \"x\")))", "# above\nb: # bc\n  # hx\n  x: {p: \"1\"} # xc\n  # hy\n  y: 'q' # yc\n  s: [1, \"a\"] # sc\n  # foot\nk: {o: 1}\nz: 1\nn:\n  # hx\n  x: {p: \"1\"} # xc\n"),
    (BLOCK, ".n = (.b.x | with_entries(.key = \"r\"))", "# above\nb: # bc\n  # hx\n  x: {p: \"1\"} # xc\n  # hy\n  y: 'q' # yc\n  s: [1, \"a\"] # sc\n  # foot\nk: {o: 1}\nz: 1\nn:\n  r: \"1\"\n"),
    (TAGGED, ".n = (.m | with_entries(select(.key != \"x\")))", "m: !foo {x: 1, \"y\": !!str 2, 'w': ~} # mc\nt: {1: \"a\", x: 3, true: 't'}\ns: [1, \"b\", 'c'] # sc\nk: !bar {o: 1}\nn:\n  \"y\": !!str 2\n  'w': ~\n"),
    (TAGGED, ".k = (.m | with_entries(select(.key != \"x\")))", "m: !foo {x: 1, \"y\": !!str 2, 'w': ~} # mc\nt: {1: \"a\", x: 3, true: 't'}\ns: [1, \"b\", 'c'] # sc\nk: !bar\n  \"y\": !!str 2\n  'w': ~\n"),
    (TAGGED, ".n = (.t | with_entries(select(.key != \"x\")))", "m: !foo {x: 1, \"y\": !!str 2, 'w': ~} # mc\nt: {1: \"a\", x: 3, true: 't'}\ns: [1, \"b\", 'c'] # sc\nk: !bar {o: 1}\nn:\n  1: \"a\"\n  true: 't'\n"),
    (TAGGED, ".n = (.s | with_entries(select(.value != 1)))", "m: !foo {x: 1, \"y\": !!str 2, 'w': ~} # mc\nt: {1: \"a\", x: 3, true: 't'}\ns: [1, \"b\", 'c'] # sc\nk: !bar {o: 1}\nn:\n  1: \"b\"\n  2: 'c'\n"),
    (EMPTY, ".k = (.m | with_entries(.))", "m: {} # mc\nk: {}\n"),
];

/// An anchor inside the copy, and a rebuilt node written after a copy whose body writes.
#[rustfmt::skip]
const DIFFERS: &[Row] = &[
    (ANCHOR, ".n = (.m | with_entries(select(.key != \"x\")))", "m: {x: 1, y: &q \"two\"} # mc\no: {x: 1, y: *q, z: 'z'}\nn:\n  y: \"two\"\n"),
    (FLOW, ".n = (.m | with_entries(.key |= \"a_\" + .)) | .o = (.a | sort)", "m: {x: 1, y: \"two\", z: '3'} # mc\na: [3, 1] # ac\nk: old # kc\nn:\n  a_x: 1\n  a_y: \"two\"\n  a_z: '3'\no:\n  - 1\n  - 3\n"),
];

#[test]
fn what_with_entries_leaves_keeps_presentation_when_written_elsewhere_6933() -> Result<()> {
    check(ROWS)
}

#[test]
fn what_the_with_entries_copy_does_not_follow_6933() -> Result<()> {
    check(DIFFERS)
}

fn check(rows: &[Row]) -> Result<()> {
    let mut wrong = Vec::new();
    for (doc, filter, expected) in rows {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, doc, &[])?;
        if (stdout.as_str(), code) != (*expected, 0) {
            wrong.push(format!(
                "{filter} over {doc:?}\n  expected: {expected:?}\n  ours:     {stdout:?} ({code}) {stderr}"
            ));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    Ok(())
}
