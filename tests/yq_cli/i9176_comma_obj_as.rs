//! #9176: yq's `min().b`, `max().b` and `OP()[...]` in `as` bindings, later comma members, object
//! values, and read-only expressions with `=` or writing keywords in strings, comments, fields or
//! variables. Every expected output was captured live from yq v4.53.3.

use anyhow::Result;

use crate::run_yq_stdin_with_stderr;

fn check(doc: &str, rows: &[(&str, &str)]) -> Result<()> {
    for (filter, expected) in rows {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, doc, &["-o=json", "-I=0"])?;
        assert_eq!(
            (stdout.as_str(), code),
            (*expected, 0),
            "{filter}: {stderr}"
        );
    }
    Ok(())
}

fn one(doc: &str, filter: &str, expected: &str) -> Result<()> {
    check(doc, &[(filter, expected)])
}

/// `X | Y | min().b as $x | B` binds `(Y | .b)` to `$x` and passes `X` into `min | B`, while
/// `X | (min().b) as $x | B` binds the minimum itself.
#[test]
fn min_max_as_bindings_9176() -> Result<()> {
    let obj = "[[3,1,2],{\"b\":[3,1,2]}]\n";
    let add0 = "[[3,1,2,0],{\"b\":[3,1,2]}]\n";
    let arr_obj = "[[[3,1,2],{\"b\":[3,1,2]}]]\n";
    let pair = "[[3,1,2],[3,1,2]]\n";
    check(
        "a: {b: [3, 1, 2]}\n",
        &[
            (".a | min().b as $x | $x", "[3,1,2]\n"),
            (".a | max().b as $x | $x", "[3,1,2]\n"),
            (".a | min().b as $x | [$x, .]", obj),
            (".a | max().b as $x | [$x, .]", obj),
            (".a | min().b + [0] as $x | [$x, .]", add0),
            (".a | (min().b as $x | [$x, .])", obj),
            (".a | (min().b as $x | $x) | $x", "[3,1,2]\n"),
            (".a | [min().b as $x | [$x, .]]", arr_obj),
            (".a | min().b as $x | max().b as $y | [$x, $y]", pair),
            (".a | min().b as $x | $x | min", "1\n"),
            (".a | min().b as $x | $x, 9", "[3,1,2]\n9\n"),
            (".a = (.a | min().b as $x | $x) | .a", "[3,1,2]\n"),
        ],
    )?;
    let nested = "x: {a: {b: [3, 1, 2]}}\n";
    let seq = "s: [{b: [9, 8]}]\n";
    let seq_out = "[[9,8],[{\"b\":[9,8]}]]\n";
    one(nested, ".x | .a | min().b as $x | [$x, .]", obj)?;
    one(seq, ".s | min()[0].b as $x | [$x, .]", seq_out)?;
    one("{}\n", "1 as $y | .a | min().b as $x | $y", "1\n")?;
    one("{}\n", ".a | min().b as $x | $x", "")?;
    check(
        "a: {b: [3, 1, 2], s: 4}\ns: [{b: [9, 8]}, {b: [1, 6]}]\n",
        &[
            (".a | (min().b) as $x | [$x, .]", "[1,[3,1,2]]\n"),
            (".a | (max().b) as $x | [$x, .]", "[3,[3,1,2]]\n"),
            (".s | (min()[0].b) as $x | [$x, .]", "[8,[9,8]]\n"),
            (".a | (min().b + [0]) as $x | [$x, .]", "[0,[3,1,2,0]]\n"),
        ],
    )
}

/// Later comma members steal the immediately preceding comma member as the traversal/bracket target.
#[test]
fn later_comma_members_9176() -> Result<()> {
    check(
        "a: {b: [3, 1, 2]}\n",
        &[
            (".a | [min().b, max().b]", "[3]\n"),
            (".a | [max().b, min().b]", "[1]\n"),
            (".a | (min().b, max().b)", "3\n"),
            (".a | [min().b, max().b, 7]", "[3,7]\n"),
            (".q = (.a | [min().b, max().b]) | .q", "[3]\n"),
        ],
    )?;
    one("a: [9, 8]\n", ".a | [1, 2, min().b]", "[1,8]\n")?;
    one("a: [9, 8]\n", ".a | (1, 2, min().b)", "1\n8\n")?;
    check(
        "m: {p: {b: [10, 20]}}\n",
        &[
            (".m | [.p, min().b]", "[[10,20],{\"b\":[10,20]}]\n"),
            (".m | (.p, min().b)", "[10,20]\n{\"b\":[10,20]}\n"),
            (".m | [.p, min().b + [0]]", "[[10,20,0],{\"b\":[10,20]}]\n"),
            (".m | [.p, (min().b, 7)]", "[[10,20],{\"b\":[10,20]},7]\n"),
            (".m | [.p, min().b | length]", "[[10,20],1]\n"),
            (".m | .p, min().b | length", "[10,20]\n1\n"),
        ],
    )?;
    check(
        "m: {q: [30, 40], i: 1}\ni: 0\narr: [[3, 1, 4], [2]]\n",
        &[
            (".arr | [length()[0], length()[1]]", "[3]\n"),
            (".arr | (length()[0], length()[1])", "3\n"),
            (".arr | [9, length()[0]]", "[2]\n"),
            (".arr | (9, length()[0])", "2\n"),
            (".arr | [.[0], length()[0]]", "[3,2]\n"),
            (".arr | [.[0], length()[0] + 1]", "[3,3]\n"),
            (".arr | [.[0], length()[0] as $n | $n]", "[3,2]\n"),
            (".m | [.q, length()[.i]]", "[40,2]\n"),
            (".m | .q, length()[.i]", "30\n3\n"),
        ],
    )?;
    let p_out = "[30,{\"m\":{\"q\":[30,40]}}]\n";
    one("m: {q: [30, 40]}\n", ".m | [.q, parent()[0]]", p_out)
}

/// Object values steal the entry's key expression as the traversal/bracket target.
#[test]
fn object_values_9176() -> Result<()> {
    let mp_a = "{\"hi\":{\"b\":\"hi\"},\"a\":1}\n";
    let mp_7 = "{\"hi\":{\"b\":\"hi\"}}\n{\"hi\":7}\n";
    let p_out = "{\"k1\":{\"m\":{\"q\":[\"k1\",\"k2\"]}}}\n";
    check(
        "a: {b: [3, 1, 2]}\narr: [[3, 1, 4], [2]]\n",
        &[
            (r#".a | {"k": min().b}"#, ""),
            (r#".a | {"lo": min().b, "hi": max().b}"#, ""),
            (r#".a | {"lo": min().b, "a": 1}"#, "{\"a\":1}\n"),
            (r#"{"k": min().b, "j": 1}"#, "{\"j\":1}\n"),
            (r#".q = (.a | {"lo": min().b, "a": 1}) | .q"#, "{\"a\":1}\n"),
            (r#".arr | {"k": length()[0]}"#, ""),
            (r#".arr | {"k": length()[0], "j": 1}"#, "{\"j\":1}\n"),
        ],
    )?;
    check(
        "m: {p: {b: \"hi\"}}\n",
        &[
            (".m | {(.p): min().b}", "{\"hi\":{\"b\":\"hi\"}}\n"),
            (r#".m | {(.p): min().b, "a": 1}"#, mp_a),
            (".m | {(.p): (min().b, 7)}", mp_7),
            (".m | {(.p): min().b | length}", "{\"hi\":1}\n"),
        ],
    )?;
    let mqi = "m: {q: [\"k1\", \"k2\"], i: 1}\ni: 0\n";
    one(mqi, ".m | {(.q): length()[.i]}", "{\"k2\":2}\n")?;
    check(
        "m: {q: [\"k1\", \"k2\"]}\n",
        &[
            (".m | {(.q): length()[0]}", "{\"k1\":1}\n"),
            (".m | {(.q): length()[0] + 1}", "{\"k1\":2}\n"),
            (".m | {(.q): length()[0] as $n | $n}", "{\"k1\":1}\n"),
            (".m | {(.q): parent()[0]}", p_out),
        ],
    )
}

/// Lexical write-guard accuracy: ignore `=` and writing words in strings, comments, `.field`, and
/// `$var` names, while still refusing genuine writes (including inside `\(... )` interpolations).
#[test]
fn lexical_write_guard_9176() -> Result<()> {
    let doc = concat!(
        "a: {b: [3, 1, 2], s: 4, with: {b: [5, 2]}}\n",
        "with: {b: [10, 20]}\ndel: {b: [30, 40]}\na-with: {b: [5, 2]}\n",
        "arr: [[3, 1, 4], [2]]\n",
    );
    let esc_q = "\"with \\\" = del\"\n1\n";
    check(
        doc,
        &[
            (r#"{"a=b": .a | min().b}"#, "{\"a=b\":1}\n"),
            (r#"{"with": .a | min().b}"#, "{\"with\":1}\n"),
            (r#"{"del": .a | min().b}"#, "{\"del\":1}\n"),
            (r#"{"eval": .a | min().b}"#, "{\"eval\":1}\n"),
            (".with | min().b", "10\n"),
            (".del | min().b", "30\n"),
            (".a.with | min().b", "2\n"),
            (".a-with | min().b", "2\n"),
            (".a as $with | $with | min().b", "1\n"),
            (".a as $with-x | $with-x | min().b", "1\n"),
            (".a | min().b # = with del", "1\n"),
            (".a | min().b # = with\n| . + 1", "2\n"),
            (r#""with", (.a | min().b)"#, "\"with\"\n1\n"),
            (r#""a=b", (.a | min().b)"#, "\"a=b\"\n1\n"),
            (r#""with \" = del", (.a | min().b)"#, esc_q),
            (r#""\\", (.a | min().b)"#, "\"\\\\\"\n1\n"),
            (r#""a=b \(.a | min().b) with""#, "\"a=b 1 with\"\n"),
            (r#""\((.a | min().b)) = with""#, "\"1 = with\"\n"),
            (".a.b[0]<=4, (.a | min().b)", "true\n1\n"),
            (r#"{"a=b": .arr | length()[0]}"#, "{\"a=b\":3}\n"),
            (r#"{"with": .a | root().a.s}"#, "{\"with\":4}\n"),
            (".with | root().a.s", "4\n"),
            (".q = (.with | min().b) | .q", "10\n"),
        ],
    )?;
    let dd = r#"(.a | min().b), (.. | select(tag == "!!int"))"#;
    one("a: {b: [3, 1]}\n", dd, "1\n3\n1\n")?;
    one("with: [[3, 1, 4], [2]]\n", ".with | length()[0]", "3\n")?;
    for filter in [
        r#""a=b \((.a | min().b) = 9)", .a.b"#,
        r#""a=b \(with(.a; . | min().b | . = 0))", .a.b"#,
        "(.a | min().b) # comment\n= 5",
        "(.a | [min().b, max().b]) = 9",
        r#"(.a | {"lo": min().b, "a": 1}) = 9"#,
        ".a | min().b as $x | $x = 5",
        "(.a | min().b), (.. | with(.; .))",
        ".a | min().b, (.a.s\t<= 4)",
        ".a | min().b as [$x] | $x",
        ".a | min().b as $x ireduce (0; . + $x)",
        ".a | min().b + min as $x | $x",
        ".a | min().b == 1 as $x | $x",
        ".m | [.q, length()[:1]]",
        ".m | {(.q): length()[:1]}",
        ".m | [.p, min().b as $x | $x]",
        ".m | {(.p): min().b as $x | $x}",
    ] {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, doc, &[])?;
        assert_eq!((stdout.as_str(), code), ("", 1), "{filter}: {stderr}");
    }
    Ok(())
}
