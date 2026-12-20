//! #9398: the result of `SRC as $x ireduce (INIT; UPDATE)` stands where its last accumulator stands:
//! where INIT found it, and then where UPDATE's answer stands. It stood where the fold ran. Every
//! expected output was captured from yq v4.53.3 and is joined with spaces.

use anyhow::Result;

use crate::run_yq_stdin_with_stderr;

const DOC: &str = "l: [1, 2]\nm: {a: {x: 1}, b: {x: 2}}\ns: hi\ne: []\n";

#[rustfmt::skip]
const LOOP_VARIABLE: &[(&str, &str)] = &[
    (".l | (.[] as $z ireduce (0; $z)) | path", r#"["l",1]"#),
    (".l | (.[] as $z ireduce (0; $z)) | key", "1"),
    ("(.m[] as $z ireduce (null; $z | .x)) | path", r#"["m","b","x"]"#),
    ("(.l[] as $z ireduce (0; $z)) | line", "1"),
    ("(.l[] as $z ireduce (0; $z)) | parent", "[1,2]"),
    (".l | (.[] as $z ireduce (0; $z | parent)) | path", r#"["l"]"#),
    (".m | (.[] as $z ireduce (0; $z | parent)) | [key]", r#"["m"]"#),
    (".l | (.[] as $z ireduce (0; $z | parent | .[0])) | path", r#"["l",0]"#),
    (".l | (.[] as $z ireduce (0; [$z | parent | path]))", r#"[["l"]]"#),
    (".l | (.[] as $z ireduce (0; $z | parent)) | parent | path", "[]"),
    (r#"(.l[] as $z ireduce (0; $z)) | {"k": path}"#, r#"{"k":["l",1]}"#),
    (r#".m[] | (. as $z ireduce (""; $z.x)) | path"#, r#"["m","b","x"]"#),
];

#[rustfmt::skip]
const INIT_NODE: &[(&str, &str)] = &[
    (".l | (select(false) as $z ireduce (.[0]; .)) | path", r#"["l",0]"#),
    (".l | (.[] as $z ireduce (.[0]; .)) | path", r#"["l",0]"#),
    (".l | (.[] as $z ireduce (.[0]; . + $z)) | [path, .]", r#"[["l",0],4]"#),
    ("(.l[] as $z ireduce (.m.b; .a = $z)) | path", r#"["m","b"]"#),
    ("(.l[] as $z ireduce (.m; .b)) | path", r#"["m","b","b"]"#),
    (".m[] | ((1, 2) as $z ireduce (.x; . + $z)) | path", r#"["m","a","x"] ["m","b","x"]"#),
    ("(.l[] as $z ireduce (.m; .n = ($z | key))) | [path, .n]", r#"[["m"],1]"#),
    ("(.l[] as $z ireduce ((.m.a, .m.b); .x += $z)) | [key, .x]", r#"["a",4] ["b",5]"#),
];

#[rustfmt::skip]
const BUILT: &[(&str, &str)] = &[
    (".l | (.[] as $z ireduce (0; . + $z)) | [path]", "[[]]"),
    (".l | (.[] as $z ireduce ({}; .a = $z)) | [key]", "[]"),
    (".l | (.[] as $z ireduce ({}; .a = $z)) | .a | path", r#"["a"]"#),
    (".l[] | ((1, 2) as $z ireduce (0; $z)) | [key]", "[]"),
    (".l[] | ((1, 2) as $z ireduce (0; . + $z)) | [key, .]", "[6] [6]"),
    (r#".l | (.[] as $z ireduce (0; "s")) | [parent]"#, "[]"),
    (".l[] | (.. as $z ireduce (0; . + $z)) | [path, .]", "[[],3] [[],3]"),
];

fn check(rows: &[(&str, &str)]) -> Result<()> {
    for (filter, expected) in rows {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, DOC, &["-o=json", "-I=0"])?;
        let got = stdout.trim_end().replace('\n', " ");
        assert_eq!((got.as_str(), code), (*expected, 0), "{filter}\n{stderr}");
    }
    Ok(())
}

#[test]
fn a_fold_that_answers_its_loop_variable_stands_at_that_node_9398() -> Result<()> {
    check(LOOP_VARIABLE)
}

#[test]
fn a_fold_from_a_node_stands_at_it_or_where_update_moved_9398() -> Result<()> {
    check(INIT_NODE)
}

/// A literal INIT stands nowhere, and over several nodes yq folds the whole list once.
#[test]
fn a_fold_from_a_literal_stands_nowhere_9398() -> Result<()> {
    check(BUILT)
}
