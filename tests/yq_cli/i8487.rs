//! #8487: `to_yaml`, `@yaml` and `tostring` of an alias node are the reference `*name` (#6901), with
//! the alias node's own comments: its line comment after the reference, and, for a sequence item,
//! the comment lines above and below it.
//!
//! Expected values are captured from yq v4.53.3 (Homebrew) with `-o=json -I=0`.

use anyhow::Result;

use crate::run_yq_stdin;

const ITEMS: &str = "a: &x {p: 1}\nb: *x # line b\nc:\n  # head c\n  - *x # line c\n  # foot c\n  - *x\nd: [*x, *x] # flow\ne: *x    #nospace\n";

#[test]
fn an_alias_node_is_encoded_with_its_own_comments_8487() -> Result<()> {
    for (input, filter, expected) in [
        (ITEMS, ".b | to_yaml", r#""*x # line b\n""#),
        (ITEMS, ".b | @yaml", r#""*x # line b\n""#),
        (ITEMS, ".b | tostring", r#""*x # line b""#),
        (ITEMS, ".b | to_yaml(4)", r#""*x # line b\n""#),
        (ITEMS, ".c[0] | to_yaml", r##""# head c\n*x # line c\n""##),
        (ITEMS, ".c[1] | to_yaml", r##""# foot c\n*x\n""##),
        // The flow sequence's comment is not its element's.
        (ITEMS, ".d[1] | to_yaml", r#""*x\n""#),
        (ITEMS, ".e | to_yaml", r#""*x #nospace\n""#),
        (
            "- &x 1\n# above map\n- *x\n# tail\n",
            ".[1] | to_yaml",
            r##""# above map\n*x\n# tail\n""##,
        ),
        // The lines around a mapping value's alias are the key's.
        (
            "a: &x 1\n# head b\nb: *x # lb\n# foot b\n\nc: 2\n",
            ".b | to_yaml",
            r#""*x # lb\n""#,
        ),
    ] {
        let (out, code) = run_yq_stdin(filter, input, &["-o=json", "-I=0"])?;
        assert_eq!(
            (out.trim_end_matches('\n'), code),
            (expected, 0),
            "{filter} over {input:?}"
        );
    }
    Ok(())
}
