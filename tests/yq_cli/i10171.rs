//! #10171: yq's slice of a null is a new sequence node that keeps the `!!null` tag, so `//`, `not`,
//! `and`, `or`, `==` and `!=` read it as a null, whether the null is a node of the document or a
//! missing member. The slice of an alias to a null or of a `~` under a custom tag is truthy. Every
//! expected value was captured from yq v4.53.3, except in `gaps_10171`; rows that print the slice
//! itself are left out, since this prints `[]` where yq prints `!!null []`.

use anyhow::Result;

use crate::run_yq_stdin_with_stderr;

const DOC: &str = "a: ~\nb: []\nc: [1, 2]\nm: {k: 1}\n";

fn check(doc: &str, args: &[&str], rows: &[(&str, &str)]) -> Result<()> {
    let mut wrong = Vec::new();
    for (filter, want) in rows {
        let (out, err, code) = run_yq_stdin_with_stderr(filter, doc, args)?;
        if (code, out.trim_end()) != (0, *want) {
            wrong.push(format!("{filter}: {out:?}, expected {want:?} {err}"));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    Ok(())
}

#[test]
#[rustfmt::skip]
fn a_slice_of_a_null_node_reads_as_null_10171() -> Result<()> {
    check(DOC, &[], &[
        (r#".a[1:] // "d""#, "d"),
        (r#".a[:] // "d""#, "d"),
        (r#"(.a[1:] | .) // "d""#, "d"),
        (r#"(.a[1:], .m.k) // "d""#, "d\n1"),
        (".a[1:] // .m.k", "1"),
        (".a[1:] // (.a[:1] // 4)", "4"),
        (r#".a[1:] | . // "d""#, "d"),
        (".a[1:] | not", "true"),
        ("(.a[1:] | not) | not", "false"),
        (".a[1:] and true", "false"),
        ("true and .a[1:]", "false"),
        (".a[1:] or false", "false"),
        ("false or .a[1:]", "false"),
        (r#".a[1:] and error("x")"#, "false"),
        (".a[1:] | . and true", "false"),
        (".a[1:] == null", "true"),
        ("null == .a[1:]", "true"),
        (".a[1:] != null", "false"),
        (".a[1:] | . == null", "true"),
        (".a[1:] == (null)", "true"),
        ("null != .a[1:]", "false"),
        ("(.a[1:], .b) == null", "true\nfalse"),
        (".a[1:] | null == .", "true"),
        (".a[1:] | . == .", "true"),
        (".a[1:] == .a[:1]", "true"),
        (".a[1:] != .a[:1]", "false"),
        (".a[1:] == .zz[1:]", "true"),
        ("select(.a[1:])", ""),
        ("select(.a[1:] == null) | .m.k", "1"),
    ])?;
    check(DOC, &["-o=json", "-I=0"], &[(r#"[.a[1:] // "d"]"#, r#"["d"]"#)])?;
    for null in ["a:\n", "a: null\n", "a: !!null x\n", "a: !!null [1]\n"] {
        check(null, &[], &[(r#".a[1:] // "d""#, "d"), (".a[1:] | not", "true")])?;
    }
    check("~\n", &[], &[(".[1:] // 3", "3"), (".[1:] | not", "true")])?;
    check("[~]\n", &[], &[(".[] | .[1:] | not", "true"), (".[0][1:] // 3", "3")])
}

/// A missing member has no node, and its slice is a null all the same.
#[test]
#[rustfmt::skip]
fn a_slice_of_a_missing_member_reads_as_null_10171() -> Result<()> {
    check("b: 1\n", &[], &[(r#".a[0:1] // ["d"]"#, "- d")])?;
    check(DOC, &[], &[
        (r#".zz[1:] // "d""#, "d"),
        (r#"(.zz | .[1:]) // "d""#, "d"),
        (".zz[1:] // false", "false"),
        (".zz[1:] | not", "true"),
        (".zz[1:] == null", "true"),
        ("null == .zz[1:]", "true"),
        (".m.q[1:] | not", "true"),
        (".m.q.r[1:] | not", "true"),
        (".m | .q[1:] | not", "true"),
        (".m.q[1:] | . // 2", "2"),
        (".m.q[1:] | . == null", "true"),
        (".m.q[1:] == null", "true"),
        (".m.q[1:] // 2", "2"),
        (".m.q[1:] | map(.) | not", "false"),
        (".m.q.r[1:] // 2", "2"),
        (".a.b[1:] // 2", "2"),
        (".c[7][1:] | not", "true"),
        (".zz[1:] | length", "0"),
    ])
}

/// A slice of a null equals no alias to a null and no `~` under a custom tag, nor do their slices.
#[test]
#[rustfmt::skip]
fn an_alias_or_a_custom_tag_is_not_equal_10171() -> Result<()> {
    check("x: &x ~\na: ~\nfo: !foo ~\nal: *x\n", &[], &[
        (".fo == .a[1:]", "false"),
        (".a[1:] == .fo", "false"),
        (".fo != .a[1:]", "true"),
        (".al == .a[1:]", "false"),
        (".a[1:] == .al", "false"),
        (".al != .a[1:]", "true"),
        (".a[1:] != .al", "true"),
        (".fo[1:] == .a[1:]", "false"),
        (".al[1:] == .a[1:]", "false"),
        (".al[1:] == null", "false"),
        ("null == .fo[1:]", "false"),
        (".fo[1:] | null == .", "false"),
        (".x[1:] == null", "true"),
    ])
}

/// The slice of any other node is a sequence, and so is what a builtin or an operator makes of the
/// slice of a null.
#[test]
#[rustfmt::skip]
fn another_slice_stays_truthy_10171() -> Result<()> {
    for doc in ["a: !foo ~\n", "x: &x ~\na: *x\n", "a: 5\n", "a: false\n", "a: []\n", "a: [1]\n"] {
        check(doc, &[], &[
            (".a[1:] | not", "false"),
            (".a[1:] and true", "true"),
            (".a[1:] or false", "true"),
            (".a[1:] == null", "false"),
            (".a[1:] != null", "true"),
        ])?;
    }
    check("x: &x ~\na: *x\n", &[], &[(r#".a[1:] // "d""#, "[]")])?;
    check("a: [1]\n", &[], &[(r#".a[1:] // "d""#, "[]")])?;
    check(DOC, &[], &[
        (".a[1:] == []", "false"),
        ("[] == .a[1:]", "false"),
        (r#".a[1:] == """#, "false"),
        (r#""null" == .a[1:]"#, "false"),
        (".a[1:] == false", "false"),
        ("(.a[1:] + .b) | not", "false"),
        ("(.b + .a[1:]) | not", "false"),
        ("(.b * .a[1:]) | not", "false"),
        ("(.a[1:] * .b) | not", "false"),
        (".a[1:] | reverse | not", "false"),
        (".a[1:] | map(.) | not", "false"),
        (".a[1:] | unique | not", "false"),
        (".a[1:] | del(.[0]) | not", "false"),
    ])
}

/// Left as they were: yq prints nothing for the `select`, `true` for each `==`, and `d` for the
/// slice of the slice and for `ea`.
#[test]
fn gaps_10171() -> Result<()> {
    check(
        DOC,
        &[],
        &[
            (".a[1:] | select(.)", "[]"),
            (r#".a[1:][1:] // "d""#, "[]"),
            (".a[1:] == .a", "false"),
            (".a == .a[1:]", "false"),
            (".zz == .a[1:]", "false"),
        ],
    )?;
    check(DOC, &["ea"], &[(r#".a[1:] // "d""#, "[]")])
}
