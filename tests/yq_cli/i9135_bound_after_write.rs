//! #9135: a variable bound to an anchored node writes a copy of it, also where the binding follows a
//! write or a `del` stands between the two. The evaluator left the replaced alias linked, so a later
//! write through the anchor, another alias or the copy changed them all. Every row is captured from
//! yq v4.53.3 as `yq -o=json -I0 FILTER` over the document it names.

use crate::run_yq_stdin;
use anyhow::Result;

/// The document a row names.
fn doc(name: &str) -> &'static str {
    match name {
        "two" => "b: &b\n  d: 1\n  e: 2\nc: *b\nc2: *b\n",
        "first" => "x: 0\nb: &b\n  d: 1\n  e: 2\nc: *b\nc2: *b\n",
        "seq" => "l: [0, &i {p: 1}, *i, *i]\n",
        "groups" => "a: &a {d: 1}\na2: *a\nb: &b {d: 1}\nc: *b\n",
        "null" => "b: &b null\nc: *b\nc2: *b\n",
        other => panic!("no document {other}"),
    }
}

/// `rows` holds one `document: filter -> output` a line.
fn check(rows: &str) -> Result<()> {
    for row in rows.trim().lines() {
        let (name, rest) = row.split_once(": ").expect("a document name");
        let (filter, want) = rest.rsplit_once(" -> ").expect("an output");
        let (out, code) = run_yq_stdin(filter, doc(name), &["-o=json", "-I0"])?;
        assert_eq!((out.trim_end(), code), (want, 0), "{filter} over {name}");
    }
    Ok(())
}

/// `.y = 1 | .b as $v | .x = 5 | .c = $v` detaches `c`, whatever is written to the anchor since.
#[test]
fn test_9135_an_anchor_bound_after_a_write_is_copied() -> Result<()> {
    check(
        r#"
two: .y = 1 | .b as $v | .x = 5 | .c = $v | .b.d = 9 -> {"b":{"d":9,"e":2},"c":{"d":1,"e":2},"c2":{"d":9,"e":2},"y":1,"x":5}
two: .y = 1 | .b as $v | .x = 5 | .c = $v | .c.d = 9 -> {"b":{"d":1,"e":2},"c":{"d":9,"e":2},"c2":{"d":1,"e":2},"y":1,"x":5}
two: .y = 1 | .b as $v | .x = 5 | .c = $v | .c2.d = 9 -> {"b":{"d":9,"e":2},"c":{"d":1,"e":2},"c2":{"d":9,"e":2},"y":1,"x":5}
two: .y = 1 | .b as $v | .x = 5 | (.c, .c2) = $v | .b.d = 9 -> {"b":{"d":9,"e":2},"c":{"d":1,"e":2},"c2":{"d":1,"e":2},"y":1,"x":5}
two: .y = 1 | .b as $v | .x = 5 | .c |= $v | .c.d = 9 -> {"b":{"d":1,"e":2},"c":{"d":9,"e":2},"c2":{"d":1,"e":2},"y":1,"x":5}
two: .y = 1 | .b as $v | .x = 5 | .c = ($v | select(.d == 1)) | .c.d = 9 -> {"b":{"d":1,"e":2},"c":{"d":9,"e":2},"c2":{"d":1,"e":2},"y":1,"x":5}
two: .y = 1 | .b as $v | .x = 5 | .c = ($v // 1) | .c.d = 9 -> {"b":{"d":1,"e":2},"c":{"d":9,"e":2},"c2":{"d":1,"e":2},"y":1,"x":5}
two: .y = 1 | .b as $v | .x = 5 | .c |= ($v + {}) | .c.d = 9 -> {"b":{"d":1,"e":2},"c":{"d":9,"e":2},"c2":{"d":1,"e":2},"y":1,"x":5}
two: .y = 1 | .b as $v | .x = 5 | .c = [$v][0] | .c.d = 9 -> {"b":{"d":1,"e":2},"c":{"d":9,"e":2},"c2":{"d":1,"e":2},"y":1,"x":5}
two: .b as $v | .b.e = 7 | .c = $v | .b.e = 2 | .c.d = 9 -> {"b":{"d":1,"e":2},"c":{"d":9,"e":2},"c2":{"d":1,"e":2}}
groups: .y = 1 | .b as $v | .b = .a2 | .c = $v | .c.d = 9 -> {"a":{"d":1},"a2":{"d":1},"b":{"d":1},"c":{"d":9},"y":1}
groups: .y = 1 | .b as $v | .x = 2 | .a2 = $v | .a2.d = 9 -> {"a":{"d":1},"a2":{"d":9},"b":{"d":1},"c":{"d":1},"y":1,"x":2}
null: .y = 1 | .b as $v | .x = 5 | .c = $v | .b = 5 -> {"b":5,"c":null,"c2":5,"y":1,"x":5}
"#,
    )
}

/// A `del` before the binding, or between it and the copy, also where it moves the anchor.
#[test]
fn test_9135_an_anchor_bound_beside_a_del_is_copied() -> Result<()> {
    check(
        r#"
first: .b as $v | del(.x) | .c = $v | .c.d = 9 -> {"b":{"d":1,"e":2},"c":{"d":9,"e":2},"c2":{"d":1,"e":2}}
first: .b as $v | del(.x) | .c = $v | .b.d = 9 -> {"b":{"d":9,"e":2},"c":{"d":1,"e":2},"c2":{"d":9,"e":2}}
first: del(.x) | .b as $v | .y = 1 | .c = $v | .c.d = 9 -> {"b":{"d":1,"e":2},"c":{"d":9,"e":2},"c2":{"d":1,"e":2},"y":1}
two: .b as $v | del(.c2) | .c = $v | .b.d = 9 -> {"b":{"d":9,"e":2},"c":{"d":1,"e":2}}
two: .b as $v | del(.b) | .c = $v | .c.d = 9 -> {"c":{"d":9,"e":2},"c2":{"d":1,"e":2}}
seq: .l[1] as $v | del(.l[0]) | .l[1] = $v | .l[1].p = 9 -> {"l":[{"p":1},{"p":9},{"p":1}]}
seq: del(.l[0]) | .l[0] as $v | .x = 1 | .l[2] = $v | .l[0].p = 9 -> {"l":[{"p":9},{"p":9},{"p":1}],"x":1}
"#,
    )
}

/// The alias stays where yq keeps it: the last output, no output, an alias's own node, and the
/// right side of `//` for a `null` anchor.
#[test]
fn test_9135_an_alias_yq_keeps_stays_linked() -> Result<()> {
    check(
        r#"
two: .y = 1 | .b as $v | .x = 5 | .c = ($v, .c2) | .c.d = 9 -> {"b":{"d":9,"e":2},"c":{"d":9,"e":2},"c2":{"d":9,"e":2},"y":1,"x":5}
two: .y = 1 | .b as $v | .x = 5 | .c = ($v | select(false)) | .c.d = 9 -> {"b":{"d":9,"e":2},"c":{"d":9,"e":2},"c2":{"d":9,"e":2},"y":1,"x":5}
two: .y = 1 | .c2 as $v | .x = 5 | .c = $v | .c.d = 9 -> {"b":{"d":9,"e":2},"c":{"d":9,"e":2},"c2":{"d":9,"e":2},"y":1,"x":5}
two: .y = 1 | .b as $v | .x = 5 | .c = $v | .c = .c2 | .c.d = 9 -> {"b":{"d":9,"e":2},"c":{"d":9,"e":2},"c2":{"d":9,"e":2},"y":1,"x":5}
null: .y = 1 | .b as $v | .x = 5 | .c = ($v // .c) | .b = 5 -> {"b":5,"c":5,"c2":5,"y":1,"x":5}
groups: .b = .a2 | .b as $v | .x = 1 | .z = $v | .z.d = 9 -> {"a":{"d":9},"a2":{"d":9},"b":{"d":9},"c":{"d":9},"x":1,"z":{"d":9}}
"#,
    )
}

/// The right side is what `//` or `+` hands on where the copy is `null` or a `select` leaves none of
/// it: an alias read there stays one.
#[test]
fn test_9135_an_alternative_or_sum_that_hands_on_the_other_side_keeps_the_link() -> Result<()> {
    check(
        r#"
two: .y = 1 | .b as $v | .x = 5 | .c = (($v | select(.d == 2)) // .c2) | .c.d = 9 -> {"b":{"d":9,"e":2},"c":{"d":9,"e":2},"c2":{"d":9,"e":2},"y":1,"x":5}
two: .y = 1 | .b as $v | .x = 5 | .c = (($v | select(.d == 2)) // .c) | .c.d = 9 -> {"b":{"d":9,"e":2},"c":{"d":9,"e":2},"c2":{"d":9,"e":2},"y":1,"x":5}
two: .y = 1 | .b as $v | .x = 5 | .c |= (($v | select(.d == 2)) // .) | .c.d = 9 -> {"b":{"d":9,"e":2},"c":{"d":9,"e":2},"c2":{"d":9,"e":2},"y":1,"x":5}
two: .y = 1 | .b as $v | .x = 5 | .c = (($v | select(.d == 2)) + .c2) | .c.d = 9 -> {"b":{"d":9,"e":2},"c":{"d":9,"e":2},"c2":{"d":9,"e":2},"y":1,"x":5}
two: .b as $v | .x = 5 | .c = (($v | select(.d == 2)) // .c2) | .c.d = 9 -> {"b":{"d":9,"e":2},"c":{"d":9,"e":2},"c2":{"d":9,"e":2},"x":5}
two: .b as $v | .x = 5 | .c = (($v | select(.d == 2)) // .c) | .c.d = 9 -> {"b":{"d":9,"e":2},"c":{"d":9,"e":2},"c2":{"d":9,"e":2},"x":5}
two: .b as $v | .x = 5 | .c |= (($v | select(.d == 2)) // .) | .c.d = 9 -> {"b":{"d":9,"e":2},"c":{"d":9,"e":2},"c2":{"d":9,"e":2},"x":5}
two: .b as $v | .x = 5 | .c = (($v | select(.d == 2)) + .c2) | .c.d = 9 -> {"b":{"d":9,"e":2},"c":{"d":9,"e":2},"c2":{"d":9,"e":2},"x":5}
first: .b as $v | del(.x) | .c = (($v | select(.d == 2)) // .c2) | .c.d = 9 -> {"b":{"d":9,"e":2},"c":{"d":9,"e":2},"c2":{"d":9,"e":2}}
first: .b as $v | del(.x) | .c = (($v | select(.d == 2)) // .c) | .c.d = 9 -> {"b":{"d":9,"e":2},"c":{"d":9,"e":2},"c2":{"d":9,"e":2}}
first: .b as $v | del(.x) | .c |= (($v | select(.d == 2)) // .) | .c.d = 9 -> {"b":{"d":9,"e":2},"c":{"d":9,"e":2},"c2":{"d":9,"e":2}}
first: .b as $v | del(.x) | .c = (($v | select(.d == 2)) + .c2) | .c.d = 9 -> {"b":{"d":9,"e":2},"c":{"d":9,"e":2},"c2":{"d":9,"e":2}}
null: .y = 1 | .b as $v | .x = 5 | .c = (($v | select(true)) // .c) | .b = 5 -> {"b":5,"c":5,"c2":5,"y":1,"x":5}
null: .y = 1 | .b as $v | .x = 5 | .c = ($v + .c) | .b = 5 -> {"b":5,"c":5,"c2":5,"y":1,"x":5}
null: .b as $v | .x = 5 | .c = ($v // .c) | .b = 5 -> {"b":5,"c":5,"c2":5,"x":5}
null: .b as $v | .x = 5 | .c = (($v | select(true)) // .c) | .b = 5 -> {"b":5,"c":5,"c2":5,"x":5}
null: .b as $v | .x = 5 | .c = ($v + .c) | .b = 5 -> {"b":5,"c":5,"c2":5,"x":5}
"#,
    )
}

/// A copy that `//` does hand on, and a right side that is no alias, detach the target.
#[test]
fn test_9135_an_alternative_that_hands_on_no_alias_is_copied() -> Result<()> {
    check(
        r#"
two: .y = 1 | .b as $v | .x = 5 | .c = (($v | select(.d == 1)) // .c2) | .c.d = 9 -> {"b":{"d":1,"e":2},"c":{"d":9,"e":2},"c2":{"d":1,"e":2},"y":1,"x":5}
two: .y = 1 | .b as $v | .x = 5 | .c = (($v | select(.d == 2)) // {"d": 1, "e": 2}) | .c.d = 9 -> {"b":{"d":1,"e":2},"c":{"d":9,"e":2},"c2":{"d":1,"e":2},"y":1,"x":5}
two: .b as $v | .x = 5 | .c = (($v | select(.d == 1)) // .c2) | .c.d = 9 -> {"b":{"d":1,"e":2},"c":{"d":9,"e":2},"c2":{"d":1,"e":2},"x":5}
two: .b as $v | .x = 5 | .c = (($v | select(.d == 2)) // {"d": 1, "e": 2}) | .c.d = 9 -> {"b":{"d":1,"e":2},"c":{"d":9,"e":2},"c2":{"d":1,"e":2},"x":5}
first: .b as $v | del(.x) | .c = (($v | select(.d == 1)) // .c2) | .c.d = 9 -> {"b":{"d":1,"e":2},"c":{"d":9,"e":2},"c2":{"d":1,"e":2}}
first: .b as $v | del(.x) | .c = (($v | select(.d == 2)) // {"d": 1, "e": 2}) | .c.d = 9 -> {"b":{"d":1,"e":2},"c":{"d":9,"e":2},"c2":{"d":1,"e":2}}
null: .y = 1 | .b as $v | .x = 5 | .c = ($v // null) | .b = 5 -> {"b":5,"c":null,"c2":5,"y":1,"x":5}
null: .y = 1 | .b as $v | .x = 5 | .c = ($v | select(true)) | .b = 5 -> {"b":5,"c":null,"c2":5,"y":1,"x":5}
null: .b as $v | .x = 5 | .c = ($v // null) | .b = 5 -> {"b":5,"c":null,"c2":5,"x":5}
null: .b as $v | .x = 5 | .c = ($v | select(true)) | .b = 5 -> {"b":5,"c":null,"c2":5,"x":5}
"#,
    )
}
