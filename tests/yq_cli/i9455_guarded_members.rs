//! #9455: `map` and `with_entries` bodies that ask a condition before they write through an alias.
//! The write reaches the anchor's node, and the members that fail are left out.
//!
//! Every row is yq v4.53.3's answer, except where a test says otherwise.

use anyhow::Result;

use crate::run_yq_stdin;

const DOC: &str = "x: &x {p: 1, q: 2}\nrefs: [{p: 0}, *x, {p: 1}, *x]\nm: {e: {p: 5}, a: *x, b: *x}\no: {k: 7, j: *x}\nms: [{x: *x, n: 3}, {x: *x, n: 4}, {x: {p: 1}, n: 5}]\n";

fn check(rows: &[(&str, &str)]) -> Result<()> {
    for (filter, out) in rows {
        let (stdout, code) = run_yq_stdin(filter, DOC, &["-o=json", "-I=0"])?;
        assert_eq!((stdout.trim_end(), code), (*out, 0), "{filter}");
    }
    Ok(())
}

#[test]
fn a_select_in_a_map_body_writes_to_the_shared_node_9455() -> Result<()> {
    #[rustfmt::skip]
    let rows: &[(&str, &str)] = &[
        (".refs |= map(select(.p == 1) | .p = 9)", r#"{"x":{"p":9,"q":2},"refs":[{"p":9,"q":2},{"p":9},{"p":9,"q":2}],"m":{"e":{"p":5},"a":{"p":9,"q":2},"b":{"p":9,"q":2}},"o":{"k":7,"j":{"p":9,"q":2}},"ms":[{"x":{"p":9,"q":2},"n":3},{"x":{"p":9,"q":2},"n":4},{"x":{"p":1},"n":5}]}"#),
        (".refs |= map(select(.p == 1) | .p += 1 | .p *= 2)", r#"{"x":{"p":12,"q":2},"refs":[{"p":12,"q":2},{"p":4},{"p":12,"q":2}],"m":{"e":{"p":5},"a":{"p":12,"q":2},"b":{"p":12,"q":2}},"o":{"k":7,"j":{"p":12,"q":2}},"ms":[{"x":{"p":12,"q":2},"n":3},{"x":{"p":12,"q":2},"n":4},{"x":{"p":1},"n":5}]}"#),
        (".refs |= map(select(.p == 1) | select(.q == 2) | .p = 9)", r#"{"x":{"p":9,"q":2},"refs":[{"p":9,"q":2},{"p":9,"q":2}],"m":{"e":{"p":5},"a":{"p":9,"q":2},"b":{"p":9,"q":2}},"o":{"k":7,"j":{"p":9,"q":2}},"ms":[{"x":{"p":9,"q":2},"n":3},{"x":{"p":9,"q":2},"n":4},{"x":{"p":1},"n":5}]}"#),
        (".refs |= map(select(.p == 1) | .p = 9 | .p)", r#"{"x":{"p":9,"q":2},"refs":[9,9,9],"m":{"e":{"p":5},"a":{"p":9,"q":2},"b":{"p":9,"q":2}},"o":{"k":7,"j":{"p":9,"q":2}},"ms":[{"x":{"p":9,"q":2},"n":3},{"x":{"p":9,"q":2},"n":4},{"x":{"p":1},"n":5}]}"#),
        (".refs |= map(select(.p == 1) | .r = .p)", r#"{"x":{"p":1,"q":2,"r":1},"refs":[{"p":1,"q":2,"r":1},{"p":1,"r":1},{"p":1,"q":2,"r":1}],"m":{"e":{"p":5},"a":{"p":1,"q":2,"r":1},"b":{"p":1,"q":2,"r":1}},"o":{"k":7,"j":{"p":1,"q":2,"r":1}},"ms":[{"x":{"p":1,"q":2,"r":1},"n":3},{"x":{"p":1,"q":2,"r":1},"n":4},{"x":{"p":1},"n":5}]}"#),
        (".refs |= map(select(.p == 1) | del(.p))", r#"{"x":{"q":2},"refs":[{"q":2},{},{"q":2}],"m":{"e":{"p":5},"a":{"q":2},"b":{"q":2}},"o":{"k":7,"j":{"q":2}},"ms":[{"x":{"q":2},"n":3},{"x":{"q":2},"n":4},{"x":{"p":1},"n":5}]}"#),
        (".refs |= map(select(.p == 1) | .p = 9) | .x.p = 77", r#"{"x":{"p":77,"q":2},"refs":[{"p":77,"q":2},{"p":9},{"p":77,"q":2}],"m":{"e":{"p":5},"a":{"p":77,"q":2},"b":{"p":77,"q":2}},"o":{"k":7,"j":{"p":77,"q":2}},"ms":[{"x":{"p":77,"q":2},"n":3},{"x":{"p":77,"q":2},"n":4},{"x":{"p":1},"n":5}]}"#),
        (".m |= map(select(.p == 1) | .p = 9)", r#"{"x":{"p":9,"q":2},"refs":[{"p":0},{"p":9,"q":2},{"p":1},{"p":9,"q":2}],"m":[{"p":9,"q":2},{"p":9,"q":2}],"o":{"k":7,"j":{"p":9,"q":2}},"ms":[{"x":{"p":9,"q":2},"n":3},{"x":{"p":9,"q":2},"n":4},{"x":{"p":1},"n":5}]}"#),
        (".ms |= map(select(.n == 3) | .x.p = 9)", r#"{"x":{"p":9,"q":2},"refs":[{"p":0},{"p":9,"q":2},{"p":1},{"p":9,"q":2}],"m":{"e":{"p":5},"a":{"p":9,"q":2},"b":{"p":9,"q":2}},"o":{"k":7,"j":{"p":9,"q":2}},"ms":[{"x":{"p":9,"q":2},"n":3}]}"#),
        (".ms |= map(select(.n < 5) | .x | .p = 9)", r#"{"x":{"p":9,"q":2},"refs":[{"p":0},{"p":9,"q":2},{"p":1},{"p":9,"q":2}],"m":{"e":{"p":5},"a":{"p":9,"q":2},"b":{"p":9,"q":2}},"o":{"k":7,"j":{"p":9,"q":2}},"ms":[{"p":9,"q":2},{"p":9,"q":2}]}"#),
        (".ms |= map(.x | select(.q == 2) | .p = 9)", r#"{"x":{"p":9,"q":2},"refs":[{"p":0},{"p":9,"q":2},{"p":1},{"p":9,"q":2}],"m":{"e":{"p":5},"a":{"p":9,"q":2},"b":{"p":9,"q":2}},"o":{"k":7,"j":{"p":9,"q":2}},"ms":[{"p":9,"q":2},{"p":9,"q":2}]}"#),
        (".ms |= map(select(.n > 3) | .x.p = .n | .y = .x.p)", r#"{"x":{"p":4,"q":2},"refs":[{"p":0},{"p":4,"q":2},{"p":1},{"p":4,"q":2}],"m":{"e":{"p":5},"a":{"p":4,"q":2},"b":{"p":4,"q":2}},"o":{"k":7,"j":{"p":4,"q":2}},"ms":[{"x":{"p":4,"q":2},"n":4,"y":4},{"x":{"p":5},"n":5,"y":5}]}"#),
        (".ms[] |= map(select(.p == 1) | .p = 9)", r#"{"x":{"p":9,"q":2},"refs":[{"p":0},{"p":9,"q":2},{"p":1},{"p":9,"q":2}],"m":{"e":{"p":5},"a":{"p":9,"q":2},"b":{"p":9,"q":2}},"o":{"k":7,"j":{"p":9,"q":2}},"ms":[[],[{"p":9,"q":2}],[{"p":9}]]}"#),
        (".refs |= map(select(.p == 7) | .p = 9)", r#"{"x":{"p":1,"q":2},"refs":[],"m":{"e":{"p":5},"a":{"p":1,"q":2},"b":{"p":1,"q":2}},"o":{"k":7,"j":{"p":1,"q":2}},"ms":[{"x":{"p":1,"q":2},"n":3},{"x":{"p":1,"q":2},"n":4},{"x":{"p":1},"n":5}]}"#),
    ];
    check(rows)
}

#[test]
fn a_select_in_a_with_entries_body_writes_to_the_shared_node_9455() -> Result<()> {
    #[rustfmt::skip]
    let rows: &[(&str, &str)] = &[
        (r#".m |= with_entries(select(.key == "a") | .value |= (.p = 9))"#, r#"{"x":{"p":9,"q":2},"refs":[{"p":0},{"p":9,"q":2},{"p":1},{"p":9,"q":2}],"m":{"a":{"p":9,"q":2}},"o":{"k":7,"j":{"p":9,"q":2}},"ms":[{"x":{"p":9,"q":2},"n":3},{"x":{"p":9,"q":2},"n":4},{"x":{"p":1},"n":5}]}"#),
        (r#".m |= with_entries(select(.key != "a") | .value.p = 9)"#, r#"{"x":{"p":9,"q":2},"refs":[{"p":0},{"p":9,"q":2},{"p":1},{"p":9,"q":2}],"m":{"e":{"p":9},"b":{"p":9,"q":2}},"o":{"k":7,"j":{"p":9,"q":2}},"ms":[{"x":{"p":9,"q":2},"n":3},{"x":{"p":9,"q":2},"n":4},{"x":{"p":1},"n":5}]}"#),
        (r#".m |= with_entries(select(.key == "a") | .value.p += 1 | .value.p *= 2)"#, r#"{"x":{"p":4,"q":2},"refs":[{"p":0},{"p":4,"q":2},{"p":1},{"p":4,"q":2}],"m":{"a":{"p":4,"q":2}},"o":{"k":7,"j":{"p":4,"q":2}},"ms":[{"x":{"p":4,"q":2},"n":3},{"x":{"p":4,"q":2},"n":4},{"x":{"p":1},"n":5}]}"#),
        (r#".m |= with_entries(select(.key == "a") | del(.value.p))"#, r#"{"x":{"q":2},"refs":[{"p":0},{"q":2},{"p":1},{"q":2}],"m":{"a":{"q":2}},"o":{"k":7,"j":{"q":2}},"ms":[{"x":{"q":2},"n":3},{"x":{"q":2},"n":4},{"x":{"p":1},"n":5}]}"#),
        (r#".m |= with_entries(select(.key == "a") | .value.p = 9) | .x.p = 77"#, r#"{"x":{"p":77,"q":2},"refs":[{"p":0},{"p":77,"q":2},{"p":1},{"p":77,"q":2}],"m":{"a":{"p":77,"q":2}},"o":{"k":7,"j":{"p":77,"q":2}},"ms":[{"x":{"p":77,"q":2},"n":3},{"x":{"p":77,"q":2},"n":4},{"x":{"p":1},"n":5}]}"#),
        (".o |= with_entries(select(.value.p == 1) | .value.p = 9)", r#"{"x":{"p":9,"q":2},"refs":[{"p":0},{"p":9,"q":2},{"p":1},{"p":9,"q":2}],"m":{"e":{"p":5},"a":{"p":9,"q":2},"b":{"p":9,"q":2}},"o":{"j":{"p":9,"q":2}},"ms":[{"x":{"p":9,"q":2},"n":3},{"x":{"p":9,"q":2},"n":4},{"x":{"p":1},"n":5}]}"#),
        (r#".ms[] |= with_entries(select(.key == "x") | .value.p = 9)"#, r#"{"x":{"p":9,"q":2},"refs":[{"p":0},{"p":9,"q":2},{"p":1},{"p":9,"q":2}],"m":{"e":{"p":5},"a":{"p":9,"q":2},"b":{"p":9,"q":2}},"o":{"k":7,"j":{"p":9,"q":2}},"ms":[{"x":{"p":9,"q":2}},{"x":{"p":9,"q":2}},{"x":{"p":9}}]}"#),
        (r#".m |= with_entries(select(.key == "z") | .value.p = 9)"#, r#"{"x":{"p":1,"q":2},"refs":[{"p":0},{"p":1,"q":2},{"p":1},{"p":1,"q":2}],"m":{},"o":{"k":7,"j":{"p":1,"q":2}},"ms":[{"x":{"p":1,"q":2},"n":3},{"x":{"p":1,"q":2},"n":4},{"x":{"p":1},"n":5}]}"#),
    ];
    check(rows)
}

/// The plain `{p: 1}` moves to where an alias was, and is not one.
#[test]
fn the_members_that_stay_keep_their_own_alias_marks_9455() -> Result<()> {
    let doc = "x: &x {p: 1}\nrefs: [{p: 0}, *x, {p: 1}, *x]\nm: {e: {p: 5}, a: *x}\n";
    #[rustfmt::skip]
    let rows: &[(&str, &str)] = &[
        (".refs |= map(select(.p == 1) | .p = 9)", "x: &x {p: 9}\nrefs: [*x, {p: 9}, *x]\nm: {e: {p: 5}, a: *x}\n"),
        (r#".m |= with_entries(select(.key == "a") | .value.p = 9)"#, "x: &x {p: 9}\nrefs: [{p: 0}, *x, {p: 1}, *x]\nm: {a: *x}\n"),
    ];
    for (filter, out) in rows {
        assert_eq!(
            run_yq_stdin(filter, doc, &[])?,
            ((*out).to_string(), 0),
            "{filter}"
        );
    }
    Ok(())
}

/// Bodies left as they were before #9455, where a write to the anchor could be one yq does not make:
/// a condition that reads an alias itself (yq drops the item of `r`), a list that is an alias, and
/// two entries that share a node, where yq asks the second after the first has written.
#[test]
fn a_body_that_cannot_be_split_does_not_reach_the_anchor_9455() -> Result<()> {
    let doc = format!("{DOC}one: &one 1\nr: [{{v: *one, x: *x}}]\nl: &l [*x, {{p: 5}}]\nk: *l\n");
    for (filter, out) in [
        (".r |= map(select(.v == 1) | .x.p = 9) | .x.p", "1"),
        (".k |= map(select(.p == 5) | .p = 9) | .l[1].p", "5"),
        (
            ".m |= with_entries(select(.value.p == 1) | .value.p += 1) | .x.p",
            "1",
        ),
    ] {
        let (stdout, code) = run_yq_stdin(filter, &doc, &["-o=json", "-I=0"])?;
        assert_eq!((stdout.trim_end(), code), (out, 0), "{filter}");
    }
    Ok(())
}
