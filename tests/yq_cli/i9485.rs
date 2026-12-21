//! #9485: in yq an update body that folds with `ireduce` and then reads `key`, `path` or `parent`
//! stands at the fold's last accumulator (where INIT placed it, then where UPDATE's answer placed
//! it), not at the update target itself. Since #9342 such a body ran on the owned-identity route,
//! where `Expr::Reduce` kept the target's own position. Every yq expected output was captured live
//! from yq v4.53.3.

use anyhow::Result;

use crate::run_yq_stdin_with_stderr;

const DOC1: &str = r#"{"m":{"a":1,"b":2},"l":[1,2]}"#;
const DOC2: &str = r#"{"m":{"a":{"x":1},"b":{"x":2}},"l":[1,2],"e":[]}"#;
const YAML1: &str = "m:\n  a: 1\n  b: 2\nl:\n  - 1\n  - 2\n";

const JSON_FLAGS: &[&str] = &["-p=json", "-o=json", "-I0"];
const YAML_TO_JSON: &[&str] = &["-o=json", "-I0"];

#[rustfmt::skip]
const DOC1_ROWS: &[(&str, &str)] = &[
    // Issue #9485 repros, parenthesised and unparenthesised.
    (".m |= ((.[] as $z ireduce (.[0]; $z)) | key)", r#"{"m":"b","l":[1,2]}"#),
    (".l |= ((.[] as $z ireduce (.; $z)) | path)", r#"{"m":{"a":1,"b":2},"l":["l",1]}"#),
    (".m |= (.[] as $z ireduce (.[0]; $z) | key)", r#"{"m":"b","l":[1,2]}"#),
    (".l |= (.[] as $z ireduce (.; $z) | path)", r#"{"m":{"a":1,"b":2},"l":["l",1]}"#),
    // Position reads (`path`, `key`, `parent`) after a fold that returns its loop variable.
    (".m |= ((.[] as $z ireduce (0; $z)) | path)", r#"{"m":["m","b"],"l":[1,2]}"#),
    (".m |= ((.[] as $z ireduce (0; $z)) | key)", r#"{"m":"b","l":[1,2]}"#),
    (".l |= ((.[] as $z ireduce (0; $z)) | key)", r#"{"m":{"a":1,"b":2},"l":1}"#),
    (".l |= ((.[] as $z ireduce (0; $z)) | parent)", r#"{"m":{"a":1,"b":2},"l":[1,2]}"#),
    (".m |= ((.[] as $z ireduce (.; $z)) | parent | path)", r#"{"m":["m"],"l":[1,2]}"#),
    (".m |= ((.[] as $z ireduce (.; $z)) | parent | key)", r#"{"m":"m","l":[1,2]}"#),
    (".m |= ((.[] as $z ireduce (0; $z)) | parent | parent | keys)", r#"{"m":["m","l"],"l":[1,2]}"#),
    (".m |= ((.[] as $z ireduce (0; $z | parent)) | path)", r#"{"m":["m"],"l":[1,2]}"#),
    (".m |= ((.[] as $z ireduce (0; $z | parent)) | parent | path)", r#"{"m":[],"l":[1,2]}"#),
    // Literal INIT / built accumulator has no position (`path` is `[]`, `key` yields nothing).
    (".m |= ((.[] as $z ireduce (0; . + $z)) | path)", r#"{"m":[],"l":[1,2]}"#),
    (".m |= ((.[] as $z ireduce (0; . + $z)) | key)", r#"{"m":{"a":1,"b":2},"l":[1,2]}"#),
    (".m |= ((.[] as $z ireduce (0; . + $z)) | [key])", r#"{"m":[],"l":[1,2]}"#),
    (".m |= ((.[] as $z ireduce (0; . + $z)) | [path])", r#"{"m":[[]],"l":[1,2]}"#),
    // Placed INIT keeps its own position when UPDATE keeps it or the source yields nothing.
    (".m |= ((.[] as $z ireduce (.a; . + $z)) | path)", r#"{"m":["m","a"],"l":[1,2]}"#),
    (".m |= ((.[] as $z ireduce (.a; .)) | key)", r#"{"m":"a","l":[1,2]}"#),
    (".m |= ((select(false) as $z ireduce (.a; $z)) | path)", r#"{"m":["m","a"],"l":[1,2]}"#),
    (".m |= ((select(false) as $z ireduce (0; $z)) | path)", r#"{"m":[],"l":[1,2]}"#),
    (".m |= ((select(false) as $z ireduce (0; $z)) | key)", r#"{"m":{"a":1,"b":2},"l":[1,2]}"#),
    (".m |= ((select(false) as $z ireduce (0; $z)) | . |= key)", r#"{"m":0,"l":[1,2]}"#),
    (".m |= (.a | .[] as $z ireduce (0; $z) | path)", r#"{"m":[],"l":[1,2]}"#),
    // Empty INIT and empty-stage re-emit inside fold operands (#8035, #6943).
    (".m |= ((.[] as $z ireduce (select(false); $z)) | path)", r#"{"m":["m","b"],"l":[1,2]}"#),
    (".m |= ((.[] as $z ireduce (select(false); $z | parent)) | path)", r#"{"m":["m"],"l":[1,2]}"#),
    (".m |= ((.[] as $z ireduce (select(false); [.])) | [., path])", r#"{"m":[[[]],[]],"l":[1,2]}"#),
    (".m |= ((.[] as $z ireduce (0; select(false) | $z)) | path)", r#"{"m":["m","b"],"l":[1,2]}"#),
    (".m |= ((.[] as $z ireduce (0; select(false) | 5)) | [., path])", r#"{"m":[5,[]],"l":[1,2]}"#),
    (".m |= ((.[] as $z ireduce (0; select(false))) | [., path])", r#"{"m":[],"l":[1,2]}"#),
    (".m |= (((select(false) | 3) as $z ireduce (0; $z)) | [., path])", r#"{"m":[3,[]],"l":[1,2]}"#),
    (".m |= ((.[] as $z ireduce ((select(false) | 3); .)) | [., path])", r#"{"m":[3,[]],"l":[1,2]}"#),
    // Multi-target updates and `with`.
    (".[] |= ((.[] as $z ireduce (0; $z)) | key)", r#"{"m":"b","l":1}"#),
    (".[] |= ((.[] as $z ireduce (0; $z)) | path)", r#"{"m":["m","b"],"l":["l",1]}"#),
    (".[] |= ((.[] as $z ireduce (0; . + $z)) | path)", r#"{"m":[],"l":[]}"#),
    (".[] |= ((.[] as $z ireduce (0; $z | parent)) | path)", r#"{"m":["m"],"l":["l"]}"#),
    ("(.m, .l) |= ((.[] as $z ireduce (0; $z)) | path)", r#"{"m":["m","b"],"l":["l",1]}"#),
    ("with(.m; . |= ((.[] as $z ireduce (0; $z)) | path))", r#"{"m":["m","b"],"l":[1,2]}"#),
    // Node reads inside UPDATE (`$z | key`, `$z | path`, computed LHS key), `+`, `as`, INIT reads.
    (".m |= ((.[] as $z ireduce (.; .n = ($z | key))) | [path, .n])", r#"{"m":[["m"],"b"],"l":[1,2]}"#),
    (".m |= (.[] as $z ireduce (.; .n = ($z | path)))", r#"{"m":{"a":1,"b":2,"n":["m","b"]},"l":[1,2]}"#),
    (".m |= ((.[] as $z ireduce ({}; .[$z | key] = $z)) | path)", r#"{"m":[],"l":[1,2]}"#),
    (".m |= ((.[] as $z ireduce ({}; .[$z | key] = $z)) | .b | path)", r#"{"m":["b"],"l":[1,2]}"#),
    (".m |= ((.[] as $z ireduce (0; $z)) + 1 | path)", r#"{"m":["m","b"],"l":[1,2]}"#),
    (".m |= ((.[] as $z ireduce (0; . + $z)) + 1 | path)", r#"{"m":[],"l":[1,2]}"#),
    (".m |= ((.[] as $z ireduce (0; $z)) as $r | $r | path)", r#"{"m":["m","b"],"l":[1,2]}"#),
    (".m |= ((.[] as $z ireduce (path; .)) | [., path])", r#"{"m":[["m"],["m"]],"l":[1,2]}"#),
    (".m |= (((.[] | key) as $k ireduce (0; $k)) | [., key, path])", r#"{"m":["b",["m","b"]],"l":[1,2]}"#),
];

#[rustfmt::skip]
const DOC2_ROWS: &[(&str, &str)] = &[
    (".e |= ((.[] as $z ireduce (0; $z)) | [path])", r#"{"m":{"a":{"x":1},"b":{"x":2}},"l":[1,2],"e":[[]]}"#),
    (".e |= ((.[] as $z ireduce (.; $z)) | path)", r#"{"m":{"a":{"x":1},"b":{"x":2}},"l":[1,2],"e":["e"]}"#),
    (".e |= ((.[] as $z ireduce (.; $z)) | key)", r#"{"m":{"a":{"x":1},"b":{"x":2}},"l":[1,2],"e":"e"}"#),
    (".m | (.[] |= ((.[] as $z ireduce (0; $z)) | path))", r#"{"a":["m","a","x"],"b":["m","b","x"]}"#),
    (".m |= (.a |= ((.[] as $z ireduce (0; $z)) | path))", r#"{"m":{"a":["m","a","x"],"b":{"x":2}},"l":[1,2],"e":[]}"#),
    ("with(.m; .a = ((.[] as $z ireduce (0; $z)) | path))", r#"{"m":{"a":["m","b"],"b":{"x":2}},"l":[1,2],"e":[]}"#),
    (".m |= ((.[] as $z ireduce (0; ($z[] as $w ireduce (0; $w)))) | path)", r#"{"m":["m","b","x"],"l":[1,2],"e":[]}"#),
];

#[rustfmt::skip]
const YAML_ROWS: &[(&str, &str)] = &[
    (".m |= ((.[] as $z ireduce (.[0]; $z)) | key)", r#"{"m":"b","l":[1,2]}"#),
    (".l |= ((.[] as $z ireduce (.; $z)) | path)", r#"{"m":{"a":1,"b":2},"l":["l",1]}"#),
    (".[] |= ((.[] as $z ireduce (0; $z)) | path)", r#"{"m":["m","b"],"l":["l",1]}"#),
    (".m |= ((.[] as $z ireduce (.; $z)) | parent | path)", r#"{"m":["m"],"l":[1,2]}"#),
    (".m | (.[] as $z ireduce (0; $z)) | line", "3"),
    (".l | (.[] as $z ireduce (0; $z)) | line", "6"),
];

#[rustfmt::skip]
const OWNED_READ_ROWS: &[(&str, &str)] = &[
    ("(.m + {}) | (.[] as $z ireduce (0; $z)) | path", r#"["m","b"]"#),
    (
        "(.m + {}) | ((.[] as $z ireduce (0; ($z, .))) | [., path])",
        "[2,[\"m\",\"b\"]]\n[1,[\"m\",\"a\"]]\n[0,[]]",
    ),
    (
        "(.m + {}) | .a as $x | ((0, .b) | ($x, .)) | [., path]",
        "[1,[\"m\",\"a\"]]\n[0,[]]\n[2,[\"m\",\"b\"]]",
    ),
    (".m | (.a = 9 | (.[] as $z ireduce (0; $z)) | path)", r#"["m","b"]"#),
];

#[rustfmt::skip]
const ERROR_ROWS: &[(&str, &str)] = &[
    (r#".m |= ((error("s") as $z ireduce (error("i"); $z)) | path)"#, "Error: s"),
    (r#".m |= ((.[] as $z ireduce (error("i"); $z)) | path)"#, "Error: i"),
    (r#".m |= ((.[] as $z ireduce (0; error("u"))) | path)"#, "Error: u"),
    (".m |= ((.[] as $z ireduce (0; $z)) | error(key))", "Error: b"),
];

#[rustfmt::skip]
const JQ_REDUCE_ROWS: &[(&str, &str)] = &[
    (".m |= ((reduce .[] as $z (.[0]; $z)) | key)", r#"{"m":"b","l":[1,2]}"#),
    (".l |= ((reduce .[] as $z (.; $z)) | path)", r#"{"m":{"a":1,"b":2},"l":["l",1]}"#),
    (".m |= ((reduce .[] as $z (0; . + $z)) | path)", r#"{"m":[],"l":[1,2]}"#),
    (".[] |= ((reduce .[] as $z (0; $z)) | path)", r#"{"m":["m","b"],"l":["l",1]}"#),
];

fn check(doc: &str, flags: &[&str], rows: &[(&str, &str)]) -> Result<()> {
    let mut wrong = Vec::new();
    for (filter, expected) in rows {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, doc, flags)?;
        if (stdout.trim_end(), code) != (*expected, 0) {
            wrong.push(format!(
                "{filter}\n  expected: {expected:?}\n  ours:     {stdout:?} ({code}) {stderr}"
            ));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    Ok(())
}

#[test]
fn a_fold_in_an_update_body_keeps_its_last_accumulators_position_9485() -> Result<()> {
    check(DOC1, JSON_FLAGS, DOC1_ROWS)?;
    check(DOC2, JSON_FLAGS, DOC2_ROWS)
}

#[test]
fn a_fold_in_an_update_body_over_yaml_keeps_its_position_9485() -> Result<()> {
    check(YAML1, YAML_TO_JSON, YAML_ROWS)
}

#[test]
fn a_fold_on_the_owned_identity_read_route_keeps_its_position_9485() -> Result<()> {
    check(DOC1, JSON_FLAGS, OWNED_READ_ROWS)
}

#[test]
fn errors_in_a_placed_fold_keep_yq_order_and_position_9485() -> Result<()> {
    for (filter, expected) in ERROR_ROWS {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, DOC1, JSON_FLAGS)?;
        assert_eq!(
            (stdout.as_str(), stderr.trim_end(), code),
            ("", *expected, 1),
            "{filter}"
        );
    }
    Ok(())
}

#[test]
fn jq_extensions_reduce_in_an_update_body_keeps_its_position_9485() -> Result<()> {
    let ext = &["--jq-extensions", "-p=json", "-o=json", "-I0"];
    check(DOC1, ext, JQ_REDUCE_ROWS)?;
    // A destructuring fold falls back to the ordinary fold evaluator so every binding unpacks.
    let pairs = r#"{"m":[[1,2],[3,4]]}"#;
    check(
        pairs,
        ext,
        &[(
            ".m |= ((reduce .[] as [$a, $b] (0; . + $a + $b)) | [., path])",
            r#"{"m":[10,["m"]]}"#,
        )],
    )
}
