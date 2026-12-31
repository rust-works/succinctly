//! #8132: `key += "STR"` in the body of a `with` or `|=` was dropped. It is `key |= . + "STR"` there.

use anyhow::Result;

use crate::run_yq_stdin;

const DOC: &str = "# h\nm:\n  x: 1 # cx\n  \"y\": 2\n  w: {a: 1}\nn: 3\n";
const LIST: &str = "l:\n  - a: 1 # c\n  - 2\n";
const X: &str = "# h\nm:\n  xz: 1 # cx\n  \"y\": 2\n  w: {a: 1}\nn: 3\n";

/// The rows are live yq v4.53.3 captures, the same for both spellings.
#[test]
fn a_string_plus_assign_renames_the_key_of_the_node_8132() -> Result<()> {
    for (input, before, want) in [
        (DOC, "with(.m.x; ", X),
        (DOC, "with(.m; .x | ", X),
        (DOC, ".m.x |= (", X),
        (
            DOC,
            "with(.m[]; ",
            "# h\nm:\n  xz: 1 # cx\n  \"yz\": 2\n  wz: {a: 1}\nn: 3\n",
        ),
        // The root and the items of a sequence have no key.
        (DOC, "with(.; ", DOC),
        (LIST, "with(.l[]; ", LIST),
    ] {
        for write in [r#"key += "z""#, r#"key += ("z")"#, r#"key |= . + "z""#] {
            let filter = format!("{before}{write})");
            let (out, code) = run_yq_stdin(&filter, input, &[])?;
            assert_eq!((out.as_str(), code), (want, 0), "{filter}");
        }
    }
    Ok(())
}

/// yq renames the key to `x1`; the write is dropped here, as before.
#[test]
fn a_number_plus_assign_is_still_dropped_8132() -> Result<()> {
    let (out, code) = run_yq_stdin("with(.m.x; key += 1)", DOC, &[])?;
    assert_eq!((out.as_str(), code), (DOC, 0));
    Ok(())
}
