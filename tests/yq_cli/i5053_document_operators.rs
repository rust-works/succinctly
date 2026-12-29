//! #5053: `+`, `-` and `*` with the document on the left, `pick`, `omit`, `map_values`, `explode`, a
//! binding, a write to the root and one through `..` answer the document's own node in yq, so a pipe
//! of them with a reorder or an entries operator keeps the comments above and below the document.
//!
//! Every expected output was captured live from pinned `yq` v4.53.3.

use anyhow::Result;

use crate::run_yq_stdin;

/// `(document, flags, filter, expected output)`.
type Row = (
    &'static str,
    &'static [&'static str],
    &'static str,
    &'static str,
);

const MAP: &str = "# h\n\na: 1\nb: 2\n\n# F1\n# F2\n";
const SEQ: &str = "# h\n- 3\n- 1\n\n# F\n";

#[rustfmt::skip]
const KEPT: &[Row] = &[
    (MAP, &[], ". * {\"q\": 1} | with_entries(.)", "# h\n\na: 1\nb: 2\nq: 1\n# F1\n# F2\n"),
    (MAP, &[], ". *= {\"q\": 1} | with_entries(.)", "# h\n\na: 1\nb: 2\nq: 1\n# F1\n# F2\n"),
    (MAP, &[], ". + {\"q\": 1} | to_entries", "# h\n\n- key: a\n  value: 1\n- key: b\n  value: 2\n- key: q\n  value: 1\n# F1\n# F2\n"),
    (MAP, &[], ". += {\"q\": 1} | to_entries | from_entries", "# h\n\na: 1\nb: 2\nq: 1\n# F1\n# F2\n"),
    (MAP, &[], "with_entries(.) | . * {\"q\": 1}", "# h\n\na: 1\nb: 2\nq: 1\n# F1\n# F2\n"),
    (MAP, &[], "with_entries(.) | . + {\"q\": 1}", "# h\n\na: 1\nb: 2\nq: 1\n# F1\n# F2\n"),
    (MAP, &[], "(. * {\"q\": 1}) * {\"r\": .a} | with_entries(.)", "# h\n\na: 1\nb: 2\nq: 1\nr: 1\n# F1\n# F2\n"),
    (MAP, &[], ". *n {\"b\": 9} | with_entries(.)", "# h\n\na: 1\nb: 2\n# F1\n# F2\n"),
    (MAP, &[], "pick([\"a\"]) | with_entries(.)", "# h\n\na: 1\n# F1\n# F2\n"),
    (MAP, &[], "with_entries(.) | pick([\"a\"])", "# h\n\na: 1\n# F1\n# F2\n"),
    (MAP, &[], "with_entries(.) | omit([\"a\"])", "# h\n\nb: 2\n# F1\n# F2\n"),
    (MAP, &[], ".z = 1 | omit([\"a\"])", "# h\n\nb: 2\nz: 1\n# F1\n# F2\n"),
    (MAP, &[], "map_values(. + 1) | to_entries", "# h\n\n- key: a\n  value: 2\n- key: b\n  value: 3\n# F1\n# F2\n"),
    (MAP, &[], "explode(.) | with_entries(.)", "# h\n\na: 1\nb: 2\n# F1\n# F2\n"),
    (MAP, &[], "explode(.) | to_entries", "# h\n\n- key: a\n  value: 1\n- key: b\n  value: 2\n# F1\n# F2\n"),
    (MAP, &[], "(.. | select(. == 1)) = 5 | with_entries(.)", "# h\n\na: 5\nb: 2\n# F1\n# F2\n"),
    (MAP, &[], "with(.a; . = 3) | with_entries(.)", "# h\n\na: 3\nb: 2\n# F1\n# F2\n"),
    (MAP, &[], ". = {\"c\": 3} | to_entries", "# h\n\n- key: c\n  value: 3\n# F1\n# F2\n"),
    (MAP, &[], ". as $x | with_entries(.)", "# h\n\na: 1\nb: 2\n# F1\n# F2\n"),
    (SEQ, &[], ". + [\"x\"] | unique", "# h\n- 3\n- 1\n- x\n# F\n"),
    (SEQ, &[], ". += [\"x\"] | unique", "# h\n- 3\n- 1\n- x\n# F\n"),
    (SEQ, &[], ". += [2] | sort", "# h\n- 1\n- 2\n- 3\n# F\n"),
    (SEQ, &[], ". + [2] | sort | reverse", "# h\n- 3\n- 2\n- 1\n# F\n"),
    (SEQ, &[], ". *+ [2] | sort", "# h\n- 1\n- 2\n- 3\n# F\n"),
    (SEQ, &[], ". *=+ [2] | sort", "# h\n- 1\n- 2\n- 3\n# F\n"),
    (SEQ, &[], "reverse | . + [2]", "# h\n- 1\n- 3\n- 2\n# F\n"),
    (SEQ, &[], "reverse | . += [2]", "# h\n- 1\n- 3\n- 2\n# F\n"),
    (SEQ, &[], ". - [1]", "# h\n- 3\n# F\n"),
    (SEQ, &[], ". - [\"zz\"]", "# h\n- 3\n- 1\n# F\n"),
    (SEQ, &[], ". - [3, 1]", "# h\n[]\n# F\n"),
    (SEQ, &[], ". - [3, 1] | map(.)", "# h\n[]\n# F\n"),
    (SEQ, &[], ". -= [1] | reverse", "# h\n- 3\n# F\n"),
    (SEQ, &[], "reverse | . - [1]", "# h\n- 3\n# F\n"),
    (SEQ, &[], ". - [1] | . + [4]", "# h\n- 3\n- 4\n# F\n"),
    (SEQ, &[], ". + [.[0]]", "# h\n- 3\n- 1\n- 3\n# F\n"),
    (SEQ, &[], ". + .[0] | reverse", "# h\n- 3\n- 1\n- 3\n# F\n"),
    (SEQ, &[], "explode(.) | sort", "# h\n- 1\n- 3\n# F\n"),
    (SEQ, &[], "map_values(. + 1) | reverse", "# h\n- 2\n- 4\n# F\n"),
    (SEQ, &[], "(.. | select(. == 1)) = 5 | sort", "# h\n- 3\n- 5\n# F\n"),
    (SEQ, &[], ". = [2, 1] | sort", "# h\n- 1\n- 2\n# F\n"),
    (SEQ, &[], ".[0] as $x | reverse", "# h\n- 1\n- 3\n# F\n"),
    (SEQ, &[], "shuffle | sort", "# h\n- 1\n- 3\n# F\n"),
    (SEQ, &[], "with(.[0]; . = 5) | sort", "# h\n- 1\n- 5\n# F\n"),
    ("# c\n---\n- 3\n- 1\n\n# F\n", &[], ". + [\"x\"] | unique", "# c\n---\n- 3\n- 1\n- x\n# F\n"),
    ("# c\n---\n- 3\n- 1\n\n# F\n", &[], ". - [1]", "# c\n---\n- 3\n# F\n"),
    ("# c\n---\n- 3\n- 1\n\n# F\n", &["-N"], ". - [1]", "# c\n- 3\n# F\n"),
    ("- 3\n- 1\n\n# F1\n---\n- 4\n- 1\n\n# F2\n", &[], ". - [1]", "- 3\n# F1\n---\n- 4\n# F2\n"),
    ("- 3\n- 1\n\n# F1\n---\n- 4\n- 1\n\n# F2\n", &[], ". += [2] | sort", "- 1\n- 2\n- 3\n# F1\n---\n- 1\n- 2\n- 4\n# F2\n"),
    (SEQ, &["-P"], ". - [1]", "# h\n- 3\n# F\n"),
    (MAP, &["-P"], ". * {\"q\": 1} | with_entries(.)", "# h\n\na: 1\nb: 2\nq: 1\n# F1\n# F2\n"),
    (SEQ, &["-o=json", "-I=0"], ". - [1]", "[3]\n"),
    (SEQ, &[], ". - [1], 1", "# h\n- 3\n# F\n1\n"),
    ("# h\n- 3\n- 1\n", &[], ". - [1]", "# h\n- 3\n"),
    ("- 3\n- 1\n\n# F\n", &[], ". - [1]", "- 3\n# F\n"),
    (SEQ, &[], ". |= reverse | unique", "# h\n- 1\n- 3\n# F\n"),
];

/// Results that are new nodes in yq, a part of the document, or the right operand of a `+` or `-`
/// whose left one is null.
#[rustfmt::skip]
const DROPPED: &[Row] = &[
    (SEQ, &[], "[\"x\"] + . | reverse", "- 1\n- 3\n- x\n"),
    (SEQ, &[], ". - [1] | .[0]", "3\n"),
    (SEQ, &[], ". - [1] | length", "1\n"),
    (SEQ, &[], ". - [1] | map(.)", "- 3\n"),
    (SEQ, &[], ". - [1] | map(. + 1)", "- 4\n"),
    (SEQ, &[], ". + [2] | map(.)", "- 3\n- 1\n- 2\n"),
    (SEQ, &[], ". + [2] | map(select(. != 3))", "- 1\n- 2\n"),
    ("- 3\n- 1\n\n# F\n", &[], ". - [1] | map(.)", "- 3\n"),
    ("# h\n\n# h2\n- 3 # c\n- 1\n# foot\n", &[], ". - [9] | map(.)", "- 3 # c\n- 1\n# foot\n"),
    (MAP, &[], ". + {\"q\": 1} | map(.)", "- 1\n- 2\n- 1\n"),
    ("# h\nnull\n\n# f\n", &[], ". + [1]", "- 1\n"),
    ("# h\nnull\n\n# f\n", &[], ". - [1]", "- 1\n"),
    ("# h\nnull\n\n# f\n", &[], ". + {\"a\": 1}", "a: 1\n"),
    ("# h\nnull\n\n# f\n", &[], ". + {\"a\": 1} | with_entries(.)", "a: 1\n"),
    (SEQ, &[], ". = null | . + [1]", "- 1\n"),
    (SEQ, &[], ". |= null | . - [1]", "- 1\n"),
    (SEQ, &[], "(.) = null | . + [1]", "- 1\n"),
    (SEQ, &[], "(. = null) + [1]", "- 1\n"),
    (SEQ, &[], ".. |= null | . + [1]", "- 1\n"),
    (SEQ, &[], "(.. | select(tag == \"!!seq\")) = null | . + [1]", "- 1\n"),
    (SEQ, &[], ". as $x | . = null | . + [1]", "- 1\n"),
    (SEQ, &[], ". = null | . + [1] | sort", "- 1\n"),
    (MAP, &[], "{\"q\": 1} + . | with_entries(.)", "q: 1\na: 1\nb: 2\n"),
    (MAP, &[], "with_entries(.) | . + {\"q\": 1} | .q", "1\n"),
];

fn check(rows: &[Row]) -> Result<()> {
    let mut wrong = Vec::new();
    for &(doc, flags, filter, expected) in rows {
        let (stdout, code) = run_yq_stdin(filter, doc, flags)?;
        if (stdout.as_str(), code) != (expected, 0) {
            wrong.push(format!(
                "{doc:?} {flags:?} {filter}\n  yq:   {expected:?}\n  ours: {stdout:?} ({code})"
            ));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    Ok(())
}

#[test]
fn a_pipe_with_an_operator_on_the_document_keeps_its_comments_5053() -> Result<()> {
    check(KEPT)
}

#[test]
fn a_new_node_from_an_operator_does_not_take_the_comments_5053() -> Result<()> {
    check(DROPPED)
}
