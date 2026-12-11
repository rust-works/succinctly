//! A block scalar written back kept another value than it was read with (#8749): a kept (`>+`)
//! folded scalar gained a newline on every pass, a comment on its key's line or after its tag was
//! appended after its last line (where it is part of the string), and under `-0` a kept scalar
//! ending a record lost a newline. yq v4.53.3 does the first and last of these, which are not
//! followed (ADR-0018); the comment goes on the block's header, as yq writes it.

use crate::run_yq_stdin;
use anyhow::Result;

const JSON: &[&str] = &["-o=json", "-I=0"];

fn run(filter: &str, doc: &str, args: &[&str]) -> Result<String> {
    let (out, code) = run_yq_stdin(filter, doc, args)?;
    assert_eq!(code, 0, "{args:?} {filter} over {doc:?}");
    Ok(out)
}

/// What `filter` writes for `doc` reads back with `.a` unchanged.
fn keeps_value(doc: &str, filter: &str, args: &[&str]) -> Result<String> {
    let value = run(".a", doc, JSON)?;
    let written = run(filter, doc, args)?;
    let record = written.strip_suffix('\0').unwrap_or(&written);
    assert_eq!(
        run(".a", record, JSON)?,
        value,
        "{args:?} {filter} over {doc:?} wrote {written:?}"
    );
    Ok(written)
}

#[test]
fn a_kept_scalar_keeps_its_value_on_every_route_8749() -> Result<()> {
    for style in ['>', '|'] {
        for doc in [
            format!("a: {style}+\n  y\n\n"),
            format!("a: {style}+\n  y\n\nb: 1\n"),
            format!("a: {style}+\n  y\n\n\n"),
            format!("b: 1\na: {style}+\n  x\n  y\n\n"),
            format!("a: {style}+\n\n  y\n\n"),
            format!("a: # kc\n  {style}+\n    y\n\nb: 1\n"),
            format!("a: !t {style}+ # c\n  y\n\n"),
            format!("a: &q {style}+ # c\n  y\n\n# foot\n"),
        ] {
            for (filter, args) in [
                (".", &[][..]),
                (".z = 1", &[]),
                (".", &["-P"]),
                (".", &["-I4"]),
                (".", &["-0"]),
                (".z = 1", &["-0"]),
            ] {
                keeps_value(&doc, filter, args)?;
            }
        }
    }
    Ok(())
}

#[test]
fn a_kept_folded_scalar_is_written_once_8749() -> Result<()> {
    let doc = "a: >+\n  y\n\nb: 1\n";
    assert_eq!(run(".", doc, &[])?, doc);
    assert_eq!(run(".z = 1", doc, &[])?, format!("{doc}z: 1\n"));
    Ok(())
}

/// yq v4.53.3's bytes: the comment on the block's header.
#[test]
fn a_comment_goes_on_a_block_scalars_header_8749() -> Result<()> {
    for (doc, filter, args, expected) in [
        (
            "a: # kc\n  |-\n    y\nb: 1\n",
            ".",
            &[][..],
            "a: |- # kc\n  y\nb: 1\n",
        ),
        (
            "- k: # kc\n    |-\n      y\n  b: 1\n",
            ".",
            &[],
            "- k: |- # kc\n    y\n  b: 1\n",
        ),
        (
            "? a # kc\n: |-\n    y\nb: 1\n",
            ".",
            &[],
            "a: |- # kc\n  y\nb: 1\n",
        ),
        (
            "a: !foo |- # c\n  y\nb: 1\n",
            ".b = 2",
            &[],
            "a: !foo |- # c\n  y\nb: 2\n",
        ),
        (
            "- !foo |- # c\n  y\n- 1\n",
            ".[1] = 2",
            &[],
            "- !foo |- # c\n  y\n- 2\n",
        ),
        (
            "a: !foo |- # c\n  y\n",
            ".a",
            &["--unwrapScalar=false"],
            "!foo |- # c\n  y\n",
        ),
    ] {
        assert_eq!(run(filter, doc, args)?, expected, "{filter} over {doc:?}");
    }
    Ok(())
}

/// A raw scalar's own bytes are not YAML: `-0` adds nothing to them.
#[test]
fn a_raw_scalar_under_nul_output_is_unchanged_8749() -> Result<()> {
    let doc = "a: |+\n  y\n\n";
    assert_eq!(run(".a", doc, &["-0"])?, "y\n\n\0");
    assert_eq!(run(".a + \"\"", doc, &["-0"])?, "y\n\n\0");
    Ok(())
}

#[test]
fn only_a_kept_scalar_gets_a_line_before_the_nul_8749() -> Result<()> {
    // A clipped folded scalar ends in its one break as it is, and yq writes it so.
    assert_eq!(run(".", "a: >\n  x\n", &["-0"])?, "a: >\n  x\n\0");
    // Colour already holds the kept scalar's last line, so nothing is added to it: with the
    // escapes stripped, yq's bytes are the plain ones, one empty line before the NUL.
    let coloured = run(".", "a: |+\n  x\n\n", &["-0", "-C"])?;
    let mut bare = String::new();
    let mut chars = coloured.chars();
    while let Some(c) = chars.next() {
        if c == '\x1b' {
            for e in chars.by_ref() {
                if e == 'm' {
                    break;
                }
            }
        } else {
            bare.push(c);
        }
    }
    assert_eq!(bare, "a: |+\n  x\n\n\0");
    Ok(())
}
