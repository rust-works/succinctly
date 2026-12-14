//! #8783: a flow collection or scalar written below its key or dash, with comment lines between,
//! places those lines where yq v4.53.3 does across `.`, `.a`, `[.a]`, `to_yaml`, writes, and
//! `head_comment`/`foot_comment`. Every expectation below was captured live from yq v4.53.3
//! (except root alias expansion under rule 4(a), noted where it applies).

use crate::run_yq_stdin;
use anyhow::Result;

fn yq(filter: &str, doc: &str) -> Result<String> {
    yq_args(filter, doc, &[])
}

fn yq_args(filter: &str, doc: &str, args: &[&str]) -> Result<String> {
    let (out, code) = run_yq_stdin(filter, doc, args)?;
    assert_eq!(code, 0, "{args:?} {filter} over {doc:?}: {out:?}");
    Ok(out)
}

#[test]
fn a_flow_value_prints_the_comment_above_it_when_it_is_the_result_8783() -> Result<()> {
    assert_eq!(yq(".a", "a:\n  # h\n  [1]\nc: 1\n")?, "# h\n[1]\n");
    assert_eq!(yq(".a", "a:\n  # h\n  {b: 1}\n")?, "# h\n{b: 1}\n");
    Ok(())
}

#[test]
fn an_anchored_or_tagged_flow_value_keeps_its_comment_once_8783() -> Result<()> {
    assert_eq!(yq(".a", "a:\n  # h\n  &x [1]\n")?, "# h\n&x [1]\n");
    assert_eq!(yq(".a", "a: &x\n  # h\n  [1]\n")?, "# h\n&x [1]\n");
    assert_eq!(yq(".a", "a:\n  # h\n  !t [1]\n")?, "# h\n!t [1]\n");
    assert_eq!(yq(".a", "a:\n  # h\n  !!seq [1]\n")?, "# h\n!!seq [1]\n");
    assert_eq!(
        yq_args(".a | to_yaml", "a:\n  # h\n  &x [1]\n", &["-o=json", "-I0"])?,
        "\"# h\\n&x [1]\\n\"\n"
    );
    assert_eq!(
        yq_args(
            ".a | to_yaml",
            "a:\n  # h\n  !!seq [1]\n",
            &["-o=json", "-I0"]
        )?,
        "\"# h\\n!!seq [1]\\n\"\n"
    );
    // Rule 4(a) (#1350): a root alias resolves to its target while keeping the alias node's own
    // head comment (never its target's). `to_yaml` encodes the alias reference itself.
    assert_eq!(yq(".a", "x: &x [1]\na:\n  # h\n  *x\n")?, "# h\n[1]\n");
    assert_eq!(
        yq(".a", "x:\n  # xh\n  &x [1]\na:\n  # h\n  *x\n")?,
        "# h\n[1]\n"
    );
    assert_eq!(
        yq_args(
            ".a | to_yaml",
            "x: &x [1]\na:\n  # h\n  *x\n",
            &["-o=json", "-I0"]
        )?,
        "\"# h\\n*x\\n\"\n"
    );
    Ok(())
}

#[test]
fn whole_document_places_flow_value_comments_inside_brackets_8783() -> Result<()> {
    let cases: &[(&str, &[&str], &str, &str)] = &[
        (".", &[], "a:\n  # h\n  [1]\n", "a: [\n  # h\n  1]\n"),
        (".", &[], "a:\n  # h\n  [1, 2]\n", "a: [\n  # h\n  1, 2]\n"),
        (".", &[], "a:\n  # h\n  []\n", "a: []\n# h\n"),
        (".", &[], "a:\n  # h\n  {b: 1}\n", "a: {\n  # h\n  b: 1}\n"),
        (
            ".",
            &[],
            "a:\n  # h\n  {b: 1, c: 2}\n",
            "a: {\n  # h\n  b: 1, c: 2}\n",
        ),
        (".", &[], "a:\n  # h\n  {}\n", "a: {\n  # h\n}\n"),
        (
            ".",
            &[],
            "a:\n  # h\n  [1]\nc: 2\n",
            "a: [\n  # h\n  1]\nc: 2\n",
        ),
        (
            ".",
            &[],
            "a:\n  # h\n  {b: 1}\nc: 2\n",
            "a: {\n  # h\n  b: 1}\nc: 2\n",
        ),
        (".", &[], "a:\n  # h\n  []\nc: 2\n", "a: []\n# h\nc: 2\n"),
        (
            ".",
            &[],
            "a:\n  # h\n  {}\nc: 2\n",
            "a: {\n  # h\n}\nc: 2\n",
        ),
        (
            ".",
            &[],
            "a:\n  # h1\n\n  # h2\n  [1]\nc: 2\n",
            "a: [\n  # h1\n\n  # h2\n  1]\nc: 2\n",
        ),
        (
            ".",
            &[],
            "a:\n  # h1\n\n  # h2\n  {}\nc: 2\n",
            "a: {\n  # h1\n\n  # h2\n}\nc: 2\n",
        ),
        (
            ".",
            &[],
            "outer:\n  a:\n    # h\n    [1]\n  c: 2\n",
            "outer:\n  a: [\n    # h\n    1]\n  c: 2\n",
        ),
        (
            ".",
            &[],
            "outer:\n  a:\n    # h\n    {}\n  c: 2\n",
            "outer:\n  a: {\n    # h\n}\n  c: 2\n",
        ),
        (
            ".outer",
            &[],
            "outer:\n  a:\n    # h\n    [1]\n  c: 2\n",
            "a: [\n  # h\n  1]\nc: 2\n",
        ),
        (
            ".",
            &["-I", "4"],
            "a:\n  # h\n  [1]\n",
            "a: [\n    # h\n    1]\n",
        ),
        (".", &["-I", "4"], "a:\n  # h\n  {}\n", "a: {\n    # h\n}\n"),
        (".", &[], "a: # lc\n  # h\n  [1]\n", "a: [\n  # h\n  1]\n"),
        (
            ".",
            &[],
            "a:\n  # h\n  [1] # trail\n",
            "a: [\n  # h\n  1] # trail\n",
        ),
        (
            ".",
            &[],
            "a:\n  # h\n  [\n    # inner\n    1\n  ]\n",
            "a: [\n  # inner\n  1]\n",
        ),
        (".", &[], "a:\n  # h\n  &x [1]\n", "a: &x [\n  # h\n  1]\n"),
        (".", &[], "a: &x\n  # h\n  [1]\n", "a: &x [\n  # h\n  1]\n"),
        (".", &[], "a:\n  # h\n  !t [1]\n", "a: !t [\n  # h\n  1]\n"),
        (
            ".",
            &[],
            "a:\n  # h\n  !!seq [1]\n",
            "a: !!seq [\n  # h\n  1]\n",
        ),
        (
            ".",
            &[],
            "x: &x [1]\na:\n  # h\n  *x\n",
            "x: &x [1]\na: *x\n# h\n",
        ),
        (
            ".",
            &[],
            "x:\n  # xh\n  &x [1]\na:\n  # h\n  *x\n",
            "x: &x [\n  # xh\n  1]\na: *x\n# h\n",
        ),
        // DOM write route (`.z = 1`) and `-P`.
        (
            ".z = 1",
            &[],
            "a:\n  # h\n  [1]\n",
            "a: [\n  # h\n  1]\nz: 1\n",
        ),
        (
            ".z = 1",
            &[],
            "a:\n  # h\n  {b: 1}\n",
            "a: {\n  # h\n  b: 1}\nz: 1\n",
        ),
        (".z = 1", &[], "a:\n  # h\n  {}\n", "a: {\n  # h\n}\nz: 1\n"),
        (".z = 1", &[], "a:\n  # h\n  []\n", "a: []\n# h\nz: 1\n"),
        (".z = 1", &[], "a:\n  # h\n  x\n", "a: x\n# h\nz: 1\n"),
        (
            ".z = 1",
            &[],
            "a:\n  # h\n  &x [1]\n",
            "a: &x [\n  # h\n  1]\nz: 1\n",
        ),
        (".", &["-P"], "a:\n  # h\n  [1]\n", "a:\n  # h\n  - 1\n"),
        (".", &["-P"], "a:\n  # h\n  {b: 1}\n", "a:\n  # h\n  b: 1\n"),
        (".", &["-P"], "a:\n  # h\n  {}\n", "a: {\n  # h\n}\n"),
        (".", &["-P"], "a:\n  # h\n  []\n", "a: []\n# h\n"),
    ];
    for &(filter, args, doc, want) in cases {
        assert_eq!(
            yq_args(filter, doc, args)?,
            want,
            "{args:?} {filter} over {doc:?}"
        );
    }
    Ok(())
}

#[test]
fn collected_array_keeps_deferred_value_head_comments_8783() -> Result<()> {
    let cases: &[(&str, &str)] = &[
        ("a:\n  # h\n  [1]\n", "# h\n- [1]\n"),
        ("a:\n  # h\n  {b: 1}\n", "# h\n- {b: 1}\n"),
        ("a:\n  # h\n  []\n", "# h\n- []\n"),
        ("a:\n  # h\n  {}\n", "# h\n- {}\n"),
        ("a:\n  # h\n  x\n", "# h\n- x\n"),
        ("a:\n  # h\n  &x [1]\n", "# h\n- &x [1]\n"),
        ("a:\n  # h\n  !t [1]\n", "# h\n- !t [1]\n"),
    ];
    for &(doc, want) in cases {
        assert_eq!(yq("[.a]", doc)?, want, "[.a] over {doc:?}");
    }
    Ok(())
}

#[test]
fn dash_comment_prints_before_below_dash_comment_8783() -> Result<()> {
    let cases: &[(&str, &[&str], &str, &str)] = &[
        (".", &[], "- # d\n  # h\n  [1]\n", "# d\n# h\n- [1]\n"),
        (".[0]", &[], "- # d\n  # h\n  [1]\n", "# d\n# h\n[1]\n"),
        (
            ".[0] | to_yaml",
            &["-o=json", "-I0"],
            "- # d\n  # h\n  [1]\n",
            "\"# d\\n# h\\n[1]\\n\"\n",
        ),
        (".", &[], "-\n  # h\n  [1]\n", "# h\n- [1]\n"),
        (".[0]", &[], "-\n  # h\n  [1]\n", "# h\n[1]\n"),
        (".", &[], "- # d\n  # h\n  {b: 1}\n", "# d\n# h\n- {b: 1}\n"),
        (
            ".[0]",
            &[],
            "- # d\n  # h\n  {b: 1}\n",
            "# d\n# h\n{b: 1}\n",
        ),
        (".", &[], "- # d\n  # h\n  x\n", "# d\n# h\n- x\n"),
        (".[0]", &[], "- # d\n  # h\n  x\n", "x\n"),
        (".", &[], "- # d\n\n  # h\n  [1]\n", "# d\n\n# h\n- [1]\n"),
        (".[0]", &[], "- # d\n\n  # h\n  [1]\n", "# d\n\n# h\n[1]\n"),
        (".", &[], "- # d\n\n  # h\n  x\n", "# d\n\n# h\n- x\n"),
        (
            ".",
            &[],
            "a:\n  - # d\n    # h\n    [1]\n  - 2\n",
            "a:\n  # d\n  # h\n  - [1]\n  - 2\n",
        ),
        ("[.[0]]", &[], "- # d\n  # h\n  [1]\n", "# d\n# h\n- [1]\n"),
        (
            ".",
            &[],
            "- 0\n# above\n- # d\n  # h\n  [1]\n",
            "- 0\n# above\n# d\n# h\n- [1]\n",
        ),
        (
            ".[1]",
            &[],
            "- 0\n# above\n- # d\n  # h\n  [1]\n",
            "# above\n# d\n# h\n[1]\n",
        ),
    ];
    for &(filter, args, doc, want) in cases {
        assert_eq!(
            yq_args(filter, doc, args)?,
            want,
            "{args:?} {filter} over {doc:?}"
        );
    }
    Ok(())
}

#[test]
fn blank_lines_in_deferred_and_dash_head_comments_8783() -> Result<()> {
    // Row 1: blank line between comment and value keeps a trailing line break in head_comment.
    assert_eq!(yq(".a | head_comment", "a:\n  # h\n\n  x\n")?, "h\n\n");
    let json_cases: &[(&str, &str, &str)] = &[
        (".a | head_comment", "a:\n  # h\n\n  x\n", "\"h\\n\"\n"),
        (".a | head_comment", "a:\n  # h\n\n  [1]\n", "\"h\\n\"\n"),
        (".a | head_comment", "a:\n  # h\n\n  {b: 1}\n", "\"h\\n\"\n"),
        (".a | head_comment", "a:\n  # h\n\n  &x [1]\n", "\"h\\n\"\n"),
        (".a | head_comment", "a:\n  # h\n\n  !t [1]\n", "\"h\\n\"\n"),
        ("head_comment", "# c\r\n!!map\nk: 1\n", "\"c\\r\"\n"),
        (
            "head_comment",
            "# c\r\n\r\n!!map\nk: 1\n",
            "\"c\\r\\n\\r\"\n",
        ),
        ("head_comment", "# c\r\n[1]\n", "\"c\\r\"\n"),
        ("head_comment", "# c\n\r\n&x [1]\n", "\"c\\n\\r\"\n"),
        (
            ".b | head_comment",
            "a: &x 1\nb:\n  # h\n\n  *x\n",
            "\"h\\n\"\n",
        ),
        (
            ".a | head_comment",
            "a:\r\n  # h\r\n\r\n  x\r\n",
            "\"h\\n\"\n",
        ),
        (".a | head_comment", "a:\r\n  # h\r\n  x\r\n", "\"h\\n\"\n"),
        // Row 2: blank line right after a dash comment.
        (
            ".[0] | head_comment",
            "- # d\n\n  # h\n  x\n",
            "\"d\\n\\nh\"\n",
        ),
        (
            ".[0] | head_comment",
            "- # d\n\n  # h\n  [1]\n",
            "\"d\\n\\nh\"\n",
        ),
        (
            ".[0] | head_comment",
            "- # d\n\n\n  # h\n  x\n",
            "\"d\\n\\nh\"\n",
        ),
        (
            ".[0] | head_comment",
            "- # d\n\n  # h\n\n  x\n",
            "\"d\\n\\nh\\n\"\n",
        ),
        (".[0] | head_comment", "- # d\n\n  x\n", "\"d\\n\"\n"),
    ];
    for &(filter, doc, want) in json_cases {
        assert_eq!(
            yq_args(filter, doc, &["-o=json", "-I0"])?,
            want,
            "{filter} over {doc:?}"
        );
    }
    Ok(())
}

#[test]
fn complex_key_comments_before_colon_attach_to_value_head_8783() -> Result<()> {
    let json_cases: &[(&str, &str, &str)] = &[
        (
            ".[\"a b\"] | head_comment",
            "? a b\n# h\n:\n  # i\n  x\n",
            "\"h\\ni\"\n",
        ),
        (".[\"a b\"] | head_comment", "? a b\n# h\n: x\n", "\"h\"\n"),
        (
            ".[\"a b\"] | head_comment",
            "? a b\n# h\n:\n  # i\n  [1]\n",
            "\"h\\ni\"\n",
        ),
        (
            ".[\"a b\"] | head_comment",
            "? a b\n# h\n: [1]\n",
            "\"h\"\n",
        ),
        (
            ".[\"a b\"] | head_comment",
            "? a b\n# h\n\n:\n  # i\n  x\n",
            "\"i\"\n",
        ),
        (
            ".[\"a b\"] | key | foot_comment",
            "? a b\n# h\n\n:\n  # i\n  x\n",
            "\"h\"\n",
        ),
        (".[\"a b\"] | head_comment", "? a b\n# h\n\n: x\n", "\"\"\n"),
        (
            ".[\"a b\"] | key | foot_comment",
            "? a b\n# h\n\n: x\n",
            "\"h\"\n",
        ),
    ];
    for &(filter, doc, want) in json_cases {
        assert_eq!(
            yq_args(filter, doc, &["-o=json", "-I0"])?,
            want,
            "{filter} over {doc:?}"
        );
    }
    assert_eq!(
        yq(".", "? a b\n# h\n:\n  # i\n  [1]\n")?,
        "a b: [\n  # h\n  # i\n  1]\n"
    );
    assert_eq!(
        yq(".[\"a b\"]", "? a b\n# h\n:\n  # i\n  [1]\n")?,
        "# h\n# i\n[1]\n"
    );
    assert_eq!(yq(".", "? a b\n# h\n: [1]\n")?, "a b: [\n  # h\n  1]\n");
    assert_eq!(yq(".[\"a b\"]", "? a b\n# h\n: [1]\n")?, "# h\n[1]\n");
    Ok(())
}

#[test]
fn deferred_value_comment_does_not_leak_to_next_key_or_foot_8783() -> Result<()> {
    let json_cases: &[(&str, &str, &str)] = &[
        (
            ".c | key | head_comment",
            "a:\n  # h\n  x\nc: 1\n",
            "\"\"\n",
        ),
        (".a | foot_comment", "a:\n  # h\n  x\nc: 1\n", "\"\"\n"),
        (
            ".a | key | foot_comment",
            "a:\n  # h\n  x\nc: 1\n",
            "\"\"\n",
        ),
        (".a | key | foot_comment", "a:\n  # h\n  x\n", "\"\"\n"),
        (
            ".c | key | head_comment",
            "a:\n  # h\n  [1]\nc: 1\n",
            "\"\"\n",
        ),
        (".a | foot_comment", "a:\n  # h\n  [1]\nc: 1\n", "\"\"\n"),
        (".a | key | foot_comment", "a:\n  # h\n  [1]\n", "\"\"\n"),
        (
            ".c | key | head_comment",
            "x: &x 1\na:\n  # h\n  *x\nc: 1\n",
            "\"\"\n",
        ),
        (
            ".c | key | head_comment",
            "a:\n  # h\n  x\n# c-head\nc: 1\n",
            "\"c-head\"\n",
        ),
        // A tag-only value still lets the comment flow onto the next key, matching yq.
        (
            ".c | key | head_comment",
            "a:\n  # h\n  !!str\nc: 1\n",
            "\"h\"\n",
        ),
    ];
    for &(filter, doc, want) in json_cases {
        assert_eq!(
            yq_args(filter, doc, &["-o=json", "-I0"])?,
            want,
            "{filter} over {doc:?}"
        );
    }
    assert_eq!(yq(".", "a:\n  # h\n  x\nc: 1\n")?, "a: x\n# h\nc: 1\n");
    assert_eq!(yq(".", "a:\n  # h\n  x\n")?, "a: x\n# h\n");
    assert_eq!(
        yq(".", "a:\n  # h\n  x\n# c-head\nc: 1\n")?,
        "a: x\n# c-head\nc: 1\n"
    );
    assert_eq!(
        yq(".", "a:\n  # h\n  x\n# f\n\nc: 1\n")?,
        "a: x\n# f\n\n# h\nc: 1\n"
    );
    Ok(())
}

#[test]
fn trailing_nav_after_write_and_kind_changing_write_preserve_value_head_8783() -> Result<()> {
    let cases: &[(&str, &[&str], &str, &str)] = &[
        // Trailing static navigation after write prints value_head above the root container, not
        // inside its flow brackets.
        (".z = 1 | .a", &[], "a:\n  # h\n  [1]\n", "# h\n[1]\n"),
        (".z = 1 | .a", &["-P"], "a:\n  # h\n  [1]\n", "# h\n- 1\n"),
        (".z = 1 | .a", &[], "# kh\na:\n  # h\n  [1]\n", "# h\n[1]\n"),
        (
            ".z = 1 | .a",
            &["-P"],
            "# kh\na:\n  # h\n  [1]\n",
            "# h\n- 1\n",
        ),
        (".z = 1 | .a", &[], "a:\n  # h\n  {b: 1}\n", "# h\n{b: 1}\n"),
        (
            ".z = 1 | .a",
            &["-P"],
            "a:\n  # h\n  {b: 1}\n",
            "# h\nb: 1\n",
        ),
        (".z = 1 | .a", &[], "a:\n  # h\n  {}\n", "# h\n{}\n"),
        (".z = 1 | .a", &[], "a:\n  # h\n  []\n", "# h\n[]\n"),
        (".z = 1 | .a", &[], "a:\n  # h\n  - 1\n", "# h\n- 1\n"),
        (".z = 1 | .a", &[], "a:\n  # h\n  b: 1\n", "# h\nb: 1\n"),
        (".z = 1 | .a", &[], "a:\n  # h\n  x\n", "x\n"),
        (".z = 1 | .a", &[], "a:\n  # h\n  &x [1]\n", "# h\n&x [1]\n"),
        (
            ".z = 1 | .a",
            &["-P"],
            "a:\n  # h\n  &x [1]\n",
            "# h\n&x\n- 1\n",
        ),
        (".z = 1 | .a", &[], "a:\n  # h\n  !t [1]\n", "# h\n!t [1]\n"),
        (
            ".z = 1 | .a",
            &["-P"],
            "a:\n  # h\n  !t [1]\n",
            "# h\n!t\n- 1\n",
        ),
        // Kind-changing writes preserve value_head on the rewritten mapping entry.
        (".a = 99", &[], "a:\n  # h\n  [1]\n", "a: 99\n# h\n"),
        (
            ".a = 99",
            &[],
            "# kh\na:\n  # h\n  [1]\n",
            "# kh\na: 99\n# h\n",
        ),
        (
            ".a = 99",
            &[],
            "a:\n  # h\n  [1]\nc: 2\n",
            "a: 99\n# h\nc: 2\n",
        ),
        (".a = 99", &[], "a:\n  # h\n  {b: 1}\n", "a: 99\n# h\n"),
        (".a = 99", &[], "a:\n  # h\n  x\n", "a: 99\n# h\n"),
        (".a = [99]", &[], "a:\n  # h\n  x\n", "a:\n  # h\n  - 99\n"),
        (
            ".a = [99]",
            &[],
            "a:\n  # h\n  [1]\n",
            "a: [\n  # h\n  99]\n",
        ),
        (
            ".a = {\"b\": 2}",
            &[],
            "a:\n  # h\n  [1]\n",
            "a:\n  # h\n  b: 2\n",
        ),
    ];
    for &(filter, args, doc, want) in cases {
        assert_eq!(
            yq_args(filter, doc, args)?,
            want,
            "{args:?} {filter} over {doc:?}"
        );
    }
    Ok(())
}
