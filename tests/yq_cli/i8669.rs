//! Under `-o=json`, an alias to a node the output has not printed is written as that node is, its
//! `<<` entries unmerged and unrefused (#8669). Output is from yq v4.53.3.

use crate::run_yq_stdin;
use anyhow::Result;

const BOTH: [&[&str]; 2] = [
    &["-o=json", "-I=0"],
    &["--yaml-fix-merge-anchor-to-spec", "-o=json", "-I=0"],
];

fn written(args: &[&str], filter: &str, input: &str, want: &str) -> Result<()> {
    let (out, code) = run_yq_stdin(filter, input, args)?;
    let out = out.lines().collect::<Vec<_>>().join(" ");
    assert_eq!(
        (out.as_str(), code),
        (want, 0),
        "{args:?} {filter} {input:?}"
    );
    Ok(())
}

#[test]
fn an_alias_from_outside_the_result_is_written_as_it_is_8669() -> Result<()> {
    let plain = "s: &s {<<: {k: 1}}\na: {y: *s}\n";
    for args in BOTH {
        for (filter, input, want) in [
            (".a", plain, r#"{"y":{"<<":{"k":1}}}"#),
            (".a.y", plain, r#"{"<<":{"k":1}}"#),
            (
                ".a",
                "f: &f 1.5\nb: &b {<<: *f}\na: {y: *b}\n",
                r#"{"y":{"<<":1.5}}"#,
            ),
            (
                ".a",
                "f: &f 1.5\nb: &b {<<: *f}\na: [*b]\n",
                r#"[{"<<":1.5}]"#,
            ),
            (
                ".a",
                "b: &b {<<: true}\na: {y: *b}\n",
                r#"{"y":{"<<":true}}"#,
            ),
            // Raw all the way down: a node the aliased one names is not merged either.
            (
                ".a",
                "b: &b {<<: {k: 1}}\nc: &c {n: *b}\na: {y: *c}\n",
                r#"{"y":{"n":{"<<":{"k":1}}}}"#,
            ),
        ] {
            written(args, filter, input, want)?;
        }
    }
    // The default reading keeps a source's own `<<` as a member, and writes what its alias names.
    written(
        BOTH[0],
        ".a",
        "t: &t true\nn2: &n2 {j: {<<: *t}}\nn6: &n6 {<<: *n2}\na: {<<: *n6}\n",
        r#"{"<<":{"j":{"<<":true}}}"#,
    )
}

#[test]
fn an_alias_to_a_node_already_printed_is_merged_8669() -> Result<()> {
    let doc = "s: &s {<<: {k: 1}}\na: {y: *s}\n";
    for (args, merged) in BOTH.into_iter().zip(["{}", r#"{"k":1}"#]) {
        let later = format!(r#"{merged} {{"y":{merged}}}"#);
        // An earlier result of the document, and an earlier node of the same one.
        written(args, ".[]", doc, &later)?;
        written(args, ".s, .a", doc, &later)?;
        written(
            args,
            ".a",
            "a: {b: &b {<<: {k: 1}}, y: *b}\n",
            &format!(r#"{{"b":{merged},"y":{merged}}}"#),
        )?;
        // A later result does not reach back: `.a` is written before `.s` is.
        written(
            args,
            ".a, .s",
            doc,
            &format!(r#"{{"y":{{"<<":{{"k":1}}}}}} {merged}"#),
        )?;
        // A constructed array holds copies, so its elements do not see one another.
        for filter in ["map(.)", "[.[]]"] {
            written(
                args,
                filter,
                doc,
                &format!(r#"[{merged},{{"y":{{"<<":{{"k":1}}}}}}]"#),
            )?;
        }
        // Each document starts over.
        written(
            args,
            ".a",
            "s: &s {<<: {k: 1}}\na: {y: *s}\n---\ns: &s {<<: {k: 2}}\na: {y: *s}\n",
            r#"{"y":{"<<":{"k":1}}} {"y":{"<<":{"k":2}}}"#,
        )?;
    }
    Ok(())
}

#[test]
fn what_a_merged_source_holds_is_merged_8669() -> Result<()> {
    // By default yq merges `<<: *s` by exploding what `s` holds where it stands, so `*j` names a
    // merged node. Under the spec flag it merges copies, and `j` is still as written.
    let doc = "s: &s {j: &j {<<: {k: 1}}, i: [*j]}\na: {<<: *s}\n";
    for (args, want) in BOTH.into_iter().zip([
        r#"{"j":{},"i":[{}]}"#,
        r#"{"j":{"k":1},"i":[{"<<":{"k":1}}]}"#,
    ]) {
        written(args, ".a", doc, want)?;
        written(args, "[.a]", doc, &format!("[{want}]"))?;
    }
    Ok(())
}

#[test]
fn only_what_has_been_written_is_merged_8669() -> Result<()> {
    // The merge comes after `*j` in the mapping, so `j` is not yet exploded there.
    written(
        BOTH[0],
        ".a",
        "s: &s {j: &j {<<: {k: 1}}}\na: {i: *j, <<: *s}\n",
        r#"{"i":{"<<":{"k":1}},"j":{}}"#,
    )?;
    // `t` follows the merged source in the document, and is no part of it.
    written(
        BOTH[0],
        ".a",
        "s: &s {k: 1}\no: &o 5\nt: &t {<<: *o}\na: {m: {<<: *s}, y: *t}\n",
        r#"{"m":{"k":1},"y":{"<<":5}}"#,
    )
}
