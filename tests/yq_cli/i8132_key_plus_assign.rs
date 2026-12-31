//! `(PATH | key) += "STR"` renames a key (#8132). Every expected output is yq v4.53.3's.

use anyhow::Result;

use crate::{run_yq_stdin, run_yq_stdin_with_stderr};

#[test]
fn a_string_plus_assign_renames_the_key_as_yq_does_8132() -> Result<()> {
    for (document, filter, want) in [
        ("m:\n  x: 1\n", r#"(.m.x | key) += "z""#, "m:\n  xz: 1\n"),
        ("m:\n  x: 1\n", r#"(.m.x | key) += ("z")"#, "m:\n  xz: 1\n"),
        (
            "m:\n  x: 1\n  y: 2\n",
            r#"(.m[] | key) += "z""#,
            "m:\n  xz: 1\n  yz: 2\n",
        ),
        ("m:\n  1: a\n", r#"(.m[1] | key) += "z""#, "m:\n  1z: a\n"),
        (
            "m:\n  x: 1\n",
            r#"(.m.zz | key) += "z""#,
            "m:\n  x: 1\n  zzz: null\n",
        ),
        (
            "m:\n  # c\n  \"x\": 1 # d\n",
            r#"(.m.x | key) += "z""#,
            "m:\n  # c\n  \"xz\": 1 # d\n",
        ),
        (
            "m:\n  x: 1\n",
            r#"with(.m; (.x | key) += "z")"#,
            "m:\n  xz: 1\n",
        ),
        (
            "m:\n  x: 1\n",
            r#".m |= ((.x | key) += "z")"#,
            "m:\n  xz: 1\n",
        ),
        (
            "c:\n  d: 1\n",
            r#"(.c | (.d | key)) += "z""#,
            "c:\n  dz: 1\n",
        ),
    ] {
        let (out, code) = run_yq_stdin(filter, document, &[])?;
        assert_eq!(
            (out.as_str(), code),
            (want, 0),
            "{filter} over {document:?}"
        );
    }
    Ok(())
}

/// yq errors for `-=`; a number, boolean, null or computed right side, which yq takes, is refused.
#[test]
fn other_key_operator_assignments_stay_refused_8132() -> Result<()> {
    for filter in [
        r#"(.m.x | key) -= "z""#,
        "(.m.x | key) += 1",
        "(.m.x | key) += 1.5",
        "(.m.x | key) += true",
        "(.m.x | key) += null",
        "(.m.x | key) += .m.x",
        r#"(.m.x | key) += "a" + "b""#,
    ] {
        let (out, err, code) = run_yq_stdin_with_stderr(filter, "m:\n  x: 1\n", &[])?;
        assert_ne!(code, 0, "{filter}: {out:?}");
        assert!(
            err.contains("(PATH | key) can only be assigned with"),
            "{filter}: {err}"
        );
    }
    Ok(())
}
