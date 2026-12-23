//! #6933: yq's `@props` / `to_props` of a copied or constructed value write the comments of the
//! nodes it was made from.
//!
//! Every expected output was captured live from pinned yq v4.53.3.

use anyhow::Result;

use crate::run_yq_stdin_with_stderr;

const DOC: &str =
    "a: 1 # c\nb:\n  # hb\n  d: 2 # cd\ne: True # ce\nf:\n  - x # cx\n  # hy\n  - y\nn: ~ # cn\n";

#[rustfmt::skip]
const ROWS: &[(&[&str], &str, &str)] = &[
    (&[], "{\"z\": .a} | @props", "# c\nz = 1\n\n"),
    (&[], "{\"z\": .a} | to_props", "# c\nz = 1\n\n"),
    (&["-o=json"], "{\"z\": .a} | @props", "\"# c\\nz = 1\\n\"\n"),
    (&[], "[.a] | @props", "# c\n0 = 1\n\n"),
    (&[], "{\"z\": .b} | @props", "# hb cd\nz.d = 2\n\n"),
    (&[], "{\"z\": .b} | .z | @props", "# hb cd\nd = 2\n\n"),
    (&[], "[.b.d, .a] | @props", "# cd\n0 = 2\n\n# c\n1 = 1\n\n"),
    (&[], "{\"z\": .a, \"w\": 5} | @props", "# c\nz = 1\nw = 5\n\n"),
    (&[], "{\"z\": .a} + {\"y\": .b} | @props", "# c\nz = 1\n\n# hb cd\ny.d = 2\n\n"),
    (&[], "{\"k\": .f} | @props", "# cx\nk.0 = x\n\n# hy\nk.1 = y\n\n"),
    (&["--properties-array-brackets"], "{\"k\": .f} | @props", "# cx\nk[0] = x\n\n# hy\nk[1] = y\n\n"),
    (&[], ".f | reverse | @props", "# hy\n0 = y\n\n# cx\n1 = x\n\n"),
    (&[], "{\"z\": .e, \"y\": .n} | @props", "# ce\nz = True\n\n# cn\ny = ~\n\n"),
];

#[test]
fn props_of_copied_values_keeps_source_comments_6933() -> Result<()> {
    let mut wrong = Vec::new();
    for (flags, filter, expected) in ROWS {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, DOC, flags)?;
        if (stdout.as_str(), code) != (*expected, 0) {
            wrong.push(format!(
                "{flags:?} {filter}\n  yq:   {expected:?}\n  ours: {stdout:?} ({code}) {stderr}"
            ));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    Ok(())
}
