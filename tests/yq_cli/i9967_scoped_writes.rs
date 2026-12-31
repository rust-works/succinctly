//! #9967: a copy written in a `with` or `|=` body keeps its node's comment and quoting, as the same
//! write spelled from the document does (yq v4.53.3).

use crate::run_yq_stdin;
use anyhow::Result;

const DOC: &str = r#"d: "s" # dc
bl:
  # hp
  p: "1" # pc
  q: [a, "b"] # qc
  r: 2
g:
  # hk
  k: 1 # kc
s:
  - name: a # an
    k: 'z' # kz
  - name: b
last: 1
"#;

const R: &str = "  r: 2\n";
const K: &str = "  k: 1 # kc\n";
const AN: &str = "    k: 'z' # kz\n";
const B: &str = "  - name: b\n";
const LAST: (&str, &str) = ("last: 1", "last: 2");

/// Runs each filter on [`DOC`] and expects it with each text replaced once, which has to read back.
fn check(rows: &[(&str, &[(&str, &str)])]) -> Result<()> {
    for (filter, edits) in rows {
        let mut want = DOC.to_string();
        for (old, new) in *edits {
            assert_eq!(want.matches(old).count(), 1, "{filter}: {old}");
            want = want.replacen(old, new, 1);
        }
        let (out, code) = run_yq_stdin(filter, DOC, &[])?;
        assert_eq!((out, code), (want.clone(), 0), "{filter}");
        let (_, code) = run_yq_stdin(".", &want, &["-o=json"])?;
        assert_eq!(code, 0, "{filter}: read back");
    }
    Ok(())
}

#[test]
fn a_copy_of_a_node_below_the_target() -> Result<()> {
    const N: &str = "  r: 2\n  n: \"1\" # pc\n";
    check(&[
        ("with(.bl; .n = .p)", &[(R, N)]),
        (".bl |= (.n = .p)", &[(R, N)]),
        ("with(.bl; .r = .q)", &[(R, "  r: [a, \"b\"] # qc\n")]),
        (
            "with(.bl; .n = .p | .o = .q)",
            &[(R, "  r: 2\n  n: \"1\" # pc\n  o: [a, \"b\"] # qc\n")],
        ),
        (
            "with(.bl; .n = .p | del(.p))",
            &[(R, N), ("  # hp\n  p: \"1\" # pc\n", "")],
        ),
        (
            r#"with(.bl; .n = {"k": .p})"#,
            &[(R, "  r: 2\n  n:\n    k: \"1\" # pc\n")],
        ),
        (
            "with(.bl; .n = [.p])",
            &[(R, "  r: 2\n  n:\n    - \"1\" # pc\n")],
        ),
        (
            r#"with(.s[0]; .n = .k | .k = "t")"#,
            &[(AN, "    k: 't' # kz\n    n: 'z' # kz\n")],
        ),
        ("with(.bl; .n = .p) | .last = 2", &[(R, N), LAST]),
    ])
}

#[test]
fn a_copy_of_a_variable() -> Result<()> {
    const N: &str = "  k: 1 # kc\n  n: \"s\" # dc\n";
    check(&[
        (".d as $x | with(.g; .n = $x)", &[(K, N)]),
        (
            ". as $r | with(.g; .n = $r.bl.p)",
            &[(K, "  k: 1 # kc\n  n: \"1\" # pc\n")],
        ),
        (".d as $x | with(.g; .k = $x)", &[(K, "  k: \"s\" # dc\n")]),
        (
            ".d as $x | with(.g; .n = $x | .o = .n)",
            &[(K, "  k: 1 # kc\n  n: \"s\" # dc\n  o: \"s\" # dc\n")],
        ),
        (".d as $x | with(.g; .n = $x) | .last = 2", &[(K, N), LAST]),
        (
            ".d as $x | with(.s; . += [$x])",
            &[(B, "  - name: b\n  - \"s\" # dc\n")],
        ),
        (
            r#".d as $x | with(.g; .n = {"k": $x})"#,
            &[(K, "  k: 1 # kc\n  n:\n    k: \"s\" # dc\n")],
        ),
        (
            ".d as $x | .bl.p |= . + $x",
            &[("\"1\" # pc", "\"1s\" # pc")],
        ),
    ])
}

#[test]
fn a_merge_that_reads_a_variable() -> Result<()> {
    const N: &str = "  k: 1 # kc\n  n: \"s\" # dc\n";
    const EACH: &[(&str, &str)] = &[
        (AN, "    k: 'z' # kz\n    n: \"s\" # dc\n"),
        (B, "  - name: b\n    n: \"s\" # dc\n"),
    ];
    check(&[
        (r#".d as $x | with(.g; . *= {"n": $x})"#, &[(K, N)]),
        (r#".d as $x | .g |= . * {"n": $x}"#, &[(K, N)]),
        (r#".d as $x | .g |= . + {"n": $x}"#, &[(K, N)]),
        (
            r#".d as $x | .g *= {"o": [$x]}"#,
            &[(K, "  k: 1 # kc\n  o:\n    - \"s\" # dc\n")],
        ),
        (r#".d as $x | with(.s[]; . *= {"n": $x})"#, EACH),
        (r#".d as $x | .s[] |= . * {"n": $x}"#, EACH),
    ])
}
