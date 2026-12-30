//! #9969: a variable bound to an alias holds the alias node, so a write of it links the target to the
//! anchor, also where the anchor was written or lost its other aliases since; and an expression over
//! a variable bound to the anchor, which can hand on no alias, cuts the link. A later write reached
//! the wrong positions. Every row is captured from yq v4.53.3 as `yq -o=json -I0 FILTER` over the
//! document it names.

use crate::run_yq_stdin;
use anyhow::Result;

/// The document a row names.
fn doc(name: &str) -> &'static str {
    match name {
        "two" => "b: &b\n  d: 1\n  e: 2\nc: *b\nc2: *b\n",
        "one" => "x-b: &b {d: 1, e: 2}\nweb: *b\n",
        "null" => "b: &b null\nc: *b\nc2: *b\n",
        "groups" => "a: &a {d: 1}\na2: *a\nb: &b {d: 1}\nc: *b\n",
        "nest" => "p:\n  b: &b {d: 1}\nc: *b\n",
        "root" => "- &b {d: 1}\n- *b\n- 5\n",
        other => panic!("no document {other}"),
    }
}

/// `rows` holds one `document: filter -> output` a line. The YAML output has to read back as the
/// same value.
fn check(rows: &str) -> Result<()> {
    for row in rows.trim().lines() {
        let (name, rest) = row.split_once(": ").expect("a document name");
        let (filter, want) = rest.rsplit_once(" -> ").expect("an output");
        let json = ["-o=json", "-I0"];
        let (out, code) = run_yq_stdin(filter, doc(name), &json)?;
        assert_eq!((out.trim_end(), code), (want, 0), "{filter} over {name}");
        let (yaml, code) = run_yq_stdin(filter, doc(name), &[])?;
        assert_eq!(code, 0, "{filter} over {name}, as YAML");
        let (back, code) = run_yq_stdin(".", &yaml, &json)?;
        assert_eq!((back.trim_end(), code), (want, 0), "{filter}: {yaml}");
    }
    Ok(())
}

/// Every alias of the anchor was replaced or deleted before the variable is written.
#[test]
fn test_9969_an_anchor_without_an_alias_left_is_linked_again() -> Result<()> {
    check(
        r#"
two: .c = 5 | .c2 as $x | .c2 = 8 | .c = $x | .c.d = 9 -> {"b":{"d":9,"e":2},"c":{"d":9,"e":2},"c2":8}
two: .c = 5 | .c2 as $x | .c2 = 8 | .c = $x | .b.d = 9 -> {"b":{"d":9,"e":2},"c":{"d":9,"e":2},"c2":8}
two: .c2 as $v | (.c, .c2) = 0 | (.c, .y) = $v | .y.d = 9 -> {"b":{"d":9,"e":2},"c":{"d":9,"e":2},"c2":0,"y":{"d":9,"e":2}}
two: .c2 as $v | (.c, .c2) = 0 | .c |= $v | .c.d = 9 -> {"b":{"d":9,"e":2},"c":{"d":9,"e":2},"c2":0}
two: .c2 as $v | .c2 = 8 | .c = 7 | .b.e = 6 | .y = $v | .b.d = 9 -> {"b":{"d":9,"e":6},"c":7,"c2":8,"y":{"d":9,"e":6}}
two: .c2 as $v | (.c, .c2) = 0 | .y = $v | .y.d = 9 | .y = 1 | .z = $v | .z.d = 7 -> {"b":{"d":7,"e":2},"c":0,"c2":0,"y":1,"z":{"d":7,"e":2}}
two: .c as $v | .c2 as $w | (.c, .c2) = 0 | .y = $v | .z = $w | .y.d = 9 -> {"b":{"d":9,"e":2},"c":0,"c2":0,"y":{"d":9,"e":2},"z":{"d":9,"e":2}}
one: .web as $v | del(.web) | .api = $v | .api.d = 9 -> {"x-b":{"d":9,"e":2},"api":{"d":9,"e":2}}
one: .web as $v | .web = 1 | del(.web) | .api = $v | .x-b.d = 9 -> {"x-b":{"d":9,"e":2},"api":{"d":9,"e":2}}
one: .web as $v | explode(.) | .api = $v | .api.d = 9 -> {"x-b":{"d":9,"e":2},"web":{"d":1,"e":2},"api":{"d":9,"e":2}}
groups: .c as $v | .c = 5 | .a2 = $v | .a2.d = 9 -> {"a":{"d":1},"a2":{"d":9},"b":{"d":9},"c":5}
root: .[1] as $v | .[1] = 0 | .[2] = $v | .[2].d = 9 -> [{"d":9},0,{"d":9}]
"#,
    )
}

/// The anchor no longer holds the value it had at the binding.
#[test]
fn test_9969_an_anchor_written_since_the_binding_is_linked() -> Result<()> {
    check(
        r#"
two: .c2 as $v | .b.e = 7 | .c = 5 | .c = $v | .c.d = 9 -> {"b":{"d":9,"e":7},"c":{"d":9,"e":7},"c2":{"d":9,"e":7}}
two: .c2 as $v | .b.e = 7 | .y = $v | .y.d = 9 -> {"b":{"d":9,"e":7},"c":{"d":9,"e":7},"c2":{"d":9,"e":7},"y":{"d":9,"e":7}}
two: .c2 as $v | .c.e = 7 | .y = $v | .b.d = 9 -> {"b":{"d":9,"e":7},"c":{"d":9,"e":7},"c2":{"d":9,"e":7},"y":{"d":9,"e":7}}
two: .c2 as $v | .c2.e = 7 | .c2 = $v | .c2.d = 9 -> {"b":{"d":9,"e":7},"c":{"d":9,"e":7},"c2":{"d":9,"e":7}}
two: .c2 as $v | .b = {"d": 3} | .y |= $v | .y.d = 9 -> {"b":{"d":9},"c":{"d":9},"c2":{"d":9},"y":{"d":9}}
two: .c2 as $v | del(.b.e) | .y = $v | .b.d = 9 -> {"b":{"d":9},"c":{"d":9},"c2":{"d":9},"y":{"d":9}}
null: .c2 as $v | .b = 7 | .y = $v | .b = 9 -> {"b":9,"c":9,"c2":9,"y":9}
"#,
    )
}

#[test]
fn test_9969_an_expression_that_hands_on_no_alias_cuts_the_link() -> Result<()> {
    check(
        r#"
two: .y = 1 | .b as $v | .x = 5 | .c = ($v // 1) | .c.d = 9 -> {"b":{"d":1,"e":2},"c":{"d":9,"e":2},"c2":{"d":1,"e":2},"y":1,"x":5}
two: .y = 1 | .b as $v | .x = 5 | .c = ($v + {}) | .c.d = 9 -> {"b":{"d":1,"e":2},"c":{"d":9,"e":2},"c2":{"d":1,"e":2},"y":1,"x":5}
two: .y = 1 | .b as $v | .x = 5 | .c = ($v + {"q": 1}) | .c.d = 9 -> {"b":{"d":1,"e":2},"c":{"d":9,"e":2,"q":1},"c2":{"d":1,"e":2},"y":1,"x":5}
two: .y = 1 | .b as $v | .x = 5 | .c = (($v * {}) // 1) | .b.d = 9 -> {"b":{"d":9,"e":2},"c":{"d":1,"e":2},"c2":{"d":9,"e":2},"y":1,"x":5}
two: .y = 1 | .b as $v | .x = 5 | .c |= ($v // {}) | .c.d = 9 -> {"b":{"d":1,"e":2},"c":{"d":9,"e":2},"c2":{"d":1,"e":2},"y":1,"x":5}
two: .b as $v | .c = (.c2, $v) | .c.d = 9 -> {"b":{"d":1,"e":2},"c":{"d":9,"e":2},"c2":{"d":1,"e":2}}
two: .y = 1 | .b as $v | .x = 5 | .c = (.c2, ($v // 1)) | .b.d = 9 -> {"b":{"d":9,"e":2},"c":{"d":1,"e":2},"c2":{"d":9,"e":2},"y":1,"x":5}
null: .y = 1 | .b as $v | .x = 5 | .c = ($v // {"d": 1}) | .b = 5 -> {"b":5,"c":{"d":1},"c2":5,"y":1,"x":5}
null: .y = 1 | .b as $v | .x = 5 | .c = ($v + 3) | .b = 5 -> {"b":5,"c":3,"c2":5,"y":1,"x":5}
"#,
    )
}

/// The anchor's node is gone, though an equal value stands in its place, or the last output is an
/// alias, or `//` hands on its right side.
#[test]
fn test_9969_rows_that_already_matched_still_match() -> Result<()> {
    check(
        r#"
two: .c2 as $w | .b as $v | .c |= ($w, $v) | .c.d = 9 -> {"b":{"d":9,"e":2},"c":{"d":9,"e":2},"c2":{"d":9,"e":2}}
two: .b as $v | .c |= (select(.d == 1), $v) | .c.d = 9 -> {"b":{"d":9,"e":2},"c":{"d":9,"e":2},"c2":{"d":9,"e":2}}
two: .c2 as $v | (.c, .c2) = 0 | . += {} | .y = $v | .y.d = 9 -> {"b":{"d":1,"e":2},"c":0,"c2":0,"y":{"d":9,"e":2}}
two: .c2 as $v | (.c, .c2) = 0 | . = {"b": {"d": 1, "e": 2}, "c": 0, "c2": 0} | .y = $v | .y.d = 9 -> {"b":{"d":1,"e":2},"c":0,"c2":0,"y":{"d":9,"e":2}}
two: .c2 as $v | (.c, .c2) = 0 | . *= {"q": 1} | .y = $v | .y.d = 9 -> {"b":{"d":1,"e":2},"c":0,"c2":0,"q":1,"y":{"d":9,"e":2}}
two: .c2 as $v | (.c, .c2) = 0 | with_entries(.) | .y = $v | .y.d = 9 -> {"b":{"d":1,"e":2},"c":0,"c2":0,"y":{"d":9,"e":2}}
two: .c2 as $v | (.c, .c2) = 0 | del(.b) | .b = {"d": 1, "e": 2} | .y = $v | .y.d = 9 -> {"c":0,"c2":0,"b":{"d":1,"e":2},"y":{"d":9,"e":2}}
nest: .c as $v | .c = 0 | .p = {"b": {"d": 1}} | .y = $v | .y.d = 9 -> {"p":{"b":{"d":1}},"c":0,"y":{"d":9}}
two: .y = 1 | .b as $v | .x = 5 | .c = (($v // 1), .c2) | .c.d = 9 -> {"b":{"d":9,"e":2},"c":{"d":9,"e":2},"c2":{"d":9,"e":2},"y":1,"x":5}
null: .y = 1 | .b as $v | .x = 5 | .c = ($v // .c2) | .b = 5 -> {"b":5,"c":5,"c2":5,"y":1,"x":5}
two: .b as $v | .x = 5 | .y = $v | .y.d = 9 -> {"b":{"d":1,"e":2},"c":{"d":1,"e":2},"c2":{"d":1,"e":2},"x":5,"y":{"d":9,"e":2}}
"#,
    )
}
