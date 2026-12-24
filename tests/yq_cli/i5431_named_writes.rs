//! #5431: an array whose items are moved beside a write that names its nodes another way than by a
//! fixed path: a computed path, a comma, `with(P; ..)`, or both steps in one `|=`. Each item keeps its
//! own comment and quotes, where they used to stay at the slot the item had left. Every row was
//! captured live from yq v4.53.3.

use anyhow::Result;

use crate::run_yq_stdin;

const SEQ: &str = "arr:\n  - a # ca\n  - 'b' # cb\n  - \"c\" # cc\nk: arr\nz: q # cz\n";
const MAPS: &str =
    "m:\n  - k: 2 # c0\n    v: [3, 1] # v0\n  # h\n  - k: 1 # c1\n    v: [2, 5] # v1\nn: k\n";
const ROOT: &str = "- a # ca\n- b # cb\n";

fn assert_rows(rows: &[(&str, &str, &str)]) -> Result<()> {
    for &(doc, filter, expected) in rows {
        let (out, code) = run_yq_stdin(filter, doc, &[])?;
        assert_eq!((out.as_str(), code), (expected, 0), "{filter} on {doc:?}");
    }
    Ok(())
}

#[test]
fn a_computed_path_beside_a_move_5431() -> Result<()> {
    #[rustfmt::skip]
    let rows = &[
        (SEQ, r#".[.k][0] = "z" | .arr |= reverse"#, "arr:\n  - \"c\" # cc\n  - 'b' # cb\n  - z # ca\nk: arr\nz: q # cz\n"),
        (SEQ, r#".[.k][0] = "z" | .arr = ["n"] + .arr"#, "arr:\n  - n\n  - z # ca\n  - 'b' # cb\n  - \"c\" # cc\nk: arr\nz: q # cz\n"),
        (SEQ, r#".arr |= reverse | .[.k][0] = "z""#, "arr:\n  - \"z\" # cc\n  - 'b' # cb\n  - a # ca\nk: arr\nz: q # cz\n"),
        (SEQ, r#".[.k] |= reverse | .[.k][0] = "z""#, "arr:\n  - \"z\" # cc\n  - 'b' # cb\n  - a # ca\nk: arr\nz: q # cz\n"),
        (SEQ, r#".[.k] += ["m"] | .arr |= reverse"#, "arr:\n  - m\n  - \"c\" # cc\n  - 'b' # cb\n  - a # ca\nk: arr\nz: q # cz\n"),
        (SEQ, r#".x = "arr" | .arr |= reverse | .[.x][0] = "z""#, "arr:\n  - \"z\" # cc\n  - 'b' # cb\n  - a # ca\nk: arr\nz: q # cz\nx: arr\n"),
        (SEQ, r".arr |= reverse | del(.[.k][0])", "arr:\n  - 'b' # cb\n  - a # ca\nk: arr\nz: q # cz\n"),
        (MAPS, r".m |= reverse | .m[0][.n] = 7", "m:\n  # h\n  - k: 7 # c1\n    v: [2, 5] # v1\n  - k: 2 # c0\n    v: [3, 1] # v0\nn: k\n"),
        (MAPS, r".m |= sort_by(.k) | (.m[] | select(.k == 1) | .k) = 7", "m:\n  # h\n  - k: 7 # c1\n    v: [2, 5] # v1\n  - k: 2 # c0\n    v: [3, 1] # v0\nn: k\n"),
    ];
    assert_rows(rows)
}

#[test]
fn a_comma_of_paths_beside_a_move_5431() -> Result<()> {
    #[rustfmt::skip]
    let rows = &[
        (SEQ, r#".arr |= reverse | (.arr[0], .k) = "z""#, "arr:\n  - \"z\" # cc\n  - 'b' # cb\n  - a # ca\nk: z\nz: q # cz\n"),
        (SEQ, r#".arr |= reverse | (.arr[0], .arr[2]) += "q""#, "arr:\n  - \"cq\" # cc\n  - 'b' # cb\n  - aq # ca\nk: arr\nz: q # cz\n"),
        (SEQ, r#"(.[.k][0], .z) |= . + "q" | .arr |= reverse"#, "arr:\n  - \"c\" # cc\n  - 'b' # cb\n  - aq # ca\nk: arr\nz: qq # cz\n"),
        (SEQ, r".arr |= reverse | del(.arr[0], .z)", "arr:\n  - 'b' # cb\n  - a # ca\nk: arr\n"),
        (SEQ, r#".arr |= reverse | (.arr[], .z) += "q""#, "arr:\n  - \"cq\" # cc\n  - 'bq' # cb\n  - aq # ca\nk: arr\nz: qq # cz\n"),
        (MAPS, r".m |= reverse | del(.m[0].v, .m[1].k)", "m:\n  # h\n  - k: 1 # c1\n  - v: [3, 1] # v0\nn: k\n"),
    ];
    assert_rows(rows)
}

#[test]
fn a_fan_out_of_a_literal_beside_a_move_5431() -> Result<()> {
    #[rustfmt::skip]
    let rows = &[
        (SEQ, r#".arr |= reverse | .arr[] = "z""#, "arr:\n  - \"z\" # cc\n  - 'z' # cb\n  - z # ca\nk: arr\nz: q # cz\n"),
        (SEQ, r#".arr |= reverse | .arr[] |= "z""#, "arr:\n  - \"z\" # cc\n  - 'z' # cb\n  - z # ca\nk: arr\nz: q # cz\n"),
        (SEQ, r#".arr |= reverse | (.arr[] | select(. == "a")) = "z""#, "arr:\n  - \"c\" # cc\n  - 'b' # cb\n  - z # ca\nk: arr\nz: q # cz\n"),
    ];
    assert_rows(rows)
}

#[test]
fn writes_inside_with_beside_a_move_5431() -> Result<()> {
    #[rustfmt::skip]
    let rows = &[
        (SEQ, r#"with(.arr; .[0] = "z") | .arr |= reverse"#, "arr:\n  - \"c\" # cc\n  - 'b' # cb\n  - z # ca\nk: arr\nz: q # cz\n"),
        (SEQ, r#"with(.arr; .[0] = "z" | . |= reverse)"#, "arr:\n  - \"c\" # cc\n  - 'b' # cb\n  - z # ca\nk: arr\nz: q # cz\n"),
        (SEQ, r#"with(.arr; . |= reverse | .[0] = "z")"#, "arr:\n  - \"z\" # cc\n  - 'b' # cb\n  - a # ca\nk: arr\nz: q # cz\n"),
        (SEQ, r#".arr |= reverse | with(.arr[0]; . = "x" | . += "y")"#, "arr:\n  - \"xy\" # cc\n  - 'b' # cb\n  - a # ca\nk: arr\nz: q # cz\n"),
        (SEQ, r#".arr |= reverse | with(.arr[]; . |= . + "q")"#, "arr:\n  - \"cq\" # cc\n  - 'bq' # cb\n  - aq # ca\nk: arr\nz: q # cz\n"),
        (SEQ, r#".arr |= reverse | with(.arr[] | select(. == "a"); . = "z")"#, "arr:\n  - \"c\" # cc\n  - 'b' # cb\n  - z # ca\nk: arr\nz: q # cz\n"),
        (SEQ, r#"with(.arr; . = ["n"] + . | .[1] = "z")"#, "arr:\n  - n\n  - z # ca\n  - 'b' # cb\n  - \"c\" # cc\nk: arr\nz: q # cz\n"),
        (SEQ, r".arr |= reverse | with(.arr; del(.[0]))", "arr:\n  - 'b' # cb\n  - a # ca\nk: arr\nz: q # cz\n"),
        (SEQ, r#".arr |= reverse | with(.[.k]; .[0] = "z")"#, "arr:\n  - \"z\" # cc\n  - 'b' # cb\n  - a # ca\nk: arr\nz: q # cz\n"),
        (MAPS, r".m |= reverse | with(.m[]; .k = 5 | .v |= reverse)", "m:\n  # h\n  - k: 5 # c1\n    v: [5, 2] # v1\n  - k: 5 # c0\n    v: [1, 3] # v0\nn: k\n"),
        (MAPS, r".m |= reverse | with(.m[]; del(.v))", "m:\n  # h\n  - k: 1 # c1\n  - k: 2 # c0\nn: k\n"),
        (ROOT, r#"with(.; . |= reverse | .[0] = "z")"#, "- z # cb\n- a # ca\n"),
        (ROOT, r#"with(.; . += ["n"] | . |= reverse)"#, "- n\n- b # cb\n- a # ca\n"),
    ];
    assert_rows(rows)
}

#[test]
fn both_steps_in_one_update_beside_a_move_5431() -> Result<()> {
    #[rustfmt::skip]
    let rows = &[
        (SEQ, r#".arr |= (.[0] = "z" | reverse)"#, "arr:\n  - \"c\" # cc\n  - 'b' # cb\n  - z # ca\nk: arr\nz: q # cz\n"),
        (SEQ, r#".arr |= (reverse | .[0] = "z")"#, "arr:\n  - \"z\" # cc\n  - 'b' # cb\n  - a # ca\nk: arr\nz: q # cz\n"),
        (SEQ, r#".arr |= (map(. + "q") | reverse)"#, "arr:\n  - \"cq\" # cc\n  - 'bq' # cb\n  - aq # ca\nk: arr\nz: q # cz\n"),
        (SEQ, r#".arr |= (["n"] + . | .[1] += "q")"#, "arr:\n  - n\n  - aq # ca\n  - 'b' # cb\n  - \"c\" # cc\nk: arr\nz: q # cz\n"),
        (ROOT, r#". |= (reverse | .[0] = "z")"#, "- z # cb\n- a # ca\n"),
    ];
    assert_rows(rows)
}

/// yq stores the last step's value alone, so an array that is empty between two steps of one `|=`
/// keeps its flow style and its comment.
#[test]
fn an_array_empty_between_two_steps_of_one_update_5431() -> Result<()> {
    let doc = "arr: [a] # k\nk: arr # K\ni: 0\n";
    let expected = "arr: [n] # k\nk: arr # K\ni: 0\n";
    #[rustfmt::skip]
    let rows = &[
        (doc, r#".arr |= (.[1:] | .[0] = "n")"#, expected),
        (doc, r#".arr |= (.[1:] | . + ["n"])"#, expected),
        (doc, r#".arr |= (.[1:] | ["n"] + .)"#, expected),
        (doc, r#".arr |= (reverse | del(.[0]) | . += ["n"])"#, expected),
        (doc, r#".[.k] |= (.[1:] | .[0] = "n")"#, expected),
        ("arr:\n  - [a] # x\n  - [b, c] # y\n", r#".arr[] |= (.[1:] | . + ["n"])"#, "arr:\n  - [n] # x\n  - [c, n] # y\n"),
    ];
    assert_rows(rows)
}

/// Pipes that are not followed a stage at a time: too many nodes, a target inside another, a `del`
/// that renumbers the next target, a right side that reads another node, a condition on a comment.
/// The items are alike, so that matching them by slot prints what yq does.
#[test]
fn other_writes_beside_a_move_5431() -> Result<()> {
    let list = |item: &str, count: usize| vec![item; count].join(", ");
    let doc = format!("arr: [{}]\nk: arr # K\n", list("a", 33));
    let same = format!("[{}]", list("a", 33));
    let written = format!("[{}]", list("z", 33));
    let fewer = format!("[{}]", list("a", 31));
    let rows = [
        (
            r#".arr |= reverse | with(.arr[]; . = "x" | . = "z")"#,
            written.as_str(),
            "arr",
        ),
        (
            r#".arr |= reverse | (.arr[] | select(. == "a") | .) = "z""#,
            written.as_str(),
            "arr",
        ),
        (
            r".arr |= reverse | with(.arr[]; .x = .y)",
            same.as_str(),
            "arr",
        ),
        (r".arr |= reverse | sort_keys(..)", same.as_str(), "arr"),
        (r#".arr |= reverse | (.k, .k) = "z""#, same.as_str(), "z"),
        (r#".arr |= reverse | (.arr, .arr[0]) = "z""#, "z", "arr"),
        (
            r".arr |= reverse | del(.arr[0], .arr[1])",
            fewer.as_str(),
            "arr",
        ),
        (
            r#".arr |= reverse | (.arr[] | select(line_comment == "x")) = "z""#,
            same.as_str(),
            "arr",
        ),
        (
            r".arr |= reverse | with(.arr; .[0] = .[1])",
            same.as_str(),
            "arr",
        ),
    ];
    for (filter, arr, k) in rows {
        let (out, code) = run_yq_stdin(filter, &doc, &[])?;
        let expected = format!("arr: {arr}\nk: {k} # K\n");
        assert_eq!((out, code), (expected, 0), "{filter}");
    }
    // More stages than are followed.
    let stages = (0..32).fold(String::new(), |all, i| all + &format!(" | .arr[{i}] = 7"));
    let filter = format!(".arr |= reverse{stages} | with(.arr; .[32] = 7)");
    let (out, code) = run_yq_stdin(&filter, &doc, &[])?;
    let expected = format!("arr: [{}]\nk: arr # K\n", list("7", 33));
    assert_eq!((out, code), (expected, 0));
    Ok(())
}
