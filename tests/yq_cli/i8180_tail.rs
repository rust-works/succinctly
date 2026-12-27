//! #8180: empty-list metadata-write tails inside collects, union branches, left-empty binary
//! chains, and literal-piped / left-raising binary right sides (verified live on yq v4.53.3).

use anyhow::Result;
use std::io::Write;
use tempfile::NamedTempFile;

use crate::{run_yq_files, run_yq_stdin_with_stderr};

const ONE: &str = "b: 2\nv: m\n";
const TWO: &str = "b: 2\nv: m\n---\nb: 3\nv: n\n";

fn check_err(f: &str, inp: &str, args: &[&str], msg: &str) -> Result<()> {
    let (o, e, c) = run_yq_stdin_with_stderr(f, inp, args)?;
    let want = format!("Error: {msg}");
    assert_eq!((o.as_str(), e.trim_end(), c), ("", want.as_str(), 1), "{f}");
    Ok(())
}

fn check_ok(f: &str, inp: &str, args: &[&str], want: &str) -> Result<()> {
    let (o, e, c) = run_yq_stdin_with_stderr(f, inp, args)?;
    assert_eq!((o.as_str(), e.as_str(), c), (want, "", 0), "{f}");
    Ok(())
}

#[test]
fn empty_list_meta_tails_raise_in_both_modes_8180() -> Result<()> {
    let rhs_raises = [
        (r#"("a" | error("x"))"#, "x"),
        (r#"("a" | error(.))"#, "a"),
        ("(1 | error(.))", "1"),
        ("(true | error(.))", "true"),
        ("(null | error(.))", "null"),
        (r#"("a" | "b" | error(.))"#, "b"),
        (r#"("a" | select(true) | error("x"))"#, "x"),
        (r#"("a" | select(false) | error(.v))"#, "aborted"),
        (r#"(error("x") + .b)"#, "x"),
        (r#"(error("x") / .b)"#, "x"),
        (r#"(error("x") == .b)"#, "x"),
        (r#"(error("x") and .b)"#, "x"),
        (r#"(error("x") or .b)"#, "x"),
        ("(error(.v) + .b)", "aborted"),
        (r#"(1 == error("x"))"#, "x"),
        (r#"(true and error("x"))"#, "x"),
        (r#"(false or error("x"))"#, "x"),
        (r#"(null or error("x"))"#, "x"),
    ];
    let mid_raises = [
        "(.c // 1)",
        r#"(.c // error("r"))"#,
        "(.c == 1)",
        "(.c and true)",
        "(.c or true)",
        "(.c + 1)",
        "not",
    ];
    let direct_x = [
        r#"[select(.z) | .b line_comment = error("x")]"#,
        r#"[select(.z) | .b = 1 | .d line_comment = error("x")]"#,
        r#"[.z[] | .b line_comment = error("x")]"#,
        r#"[select(.z) | (.c // 1) | .b line_comment = error("x")]"#,
        r#"[select(.z) | .b line_comment = error("x") + .b]"#,
        r#"[select(false) | (.b line_comment = error("x"), 1)]"#,
        r#"select(false) | (.b line_comment = error("x"), 1)"#,
        r#"select(false) | (1, .b line_comment = error("x"))"#,
        r#"select(.z) | (.b = 1 | .c line_comment = error("x"), 1)"#,
        r#"select(false) | (del(.b) | .c line_comment = error("x"), 1)"#,
        r#"select(false) | ((.b line_comment = error("x"), 1), 2)"#,
        r#"select(false) | (.b line_comment = (.c line_comment = error("x")), 1)"#,
        r#"select(false) | ((.b, .c) | .d line_comment = error("x"), 1)"#,
        r#"select(.z) | .b line_comment = ("a" | error("x")) | 1"#,
        r#"select(.z) | .b line_comment = error("x") + .b | 1"#,
    ];
    let ea = &["--eval-all"][..];
    for args in [&[][..], ea] {
        for (rhs, msg) in rhs_raises {
            let f = format!("select(.z) | .b line_comment = {rhs}");
            check_err(&f, TWO, args, msg)?;
        }
        for mid in mid_raises {
            let f = format!(r#"select(.z) | {mid} | .b line_comment = error("x")"#);
            check_err(&f, TWO, args, "x")?;
        }
        for f in direct_x {
            check_err(f, TWO, args, "x")?;
        }
        for (f, msg) in [
            ("[select(.z) | .b line_comment = error(.v)]", "aborted"),
            (r#"[select(.z) | .b line_comment = error("x" + "y")]"#, "xy"),
            ("select(.z) | (.b line_comment = error(.v), 1)", "aborted"),
        ] {
            check_err(f, TWO, args, msg)?;
        }
    }
    let ea_x = [
        r#".z[] | (.c // 1) | .b line_comment = error("x")"#,
        r#".z[] | (.b line_comment = error("x"), 1)"#,
    ];
    for f in ea_x {
        check_err(f, TWO, ea, "x")?;
    }
    Ok(())
}

/// Soundness guards: shapes where yq v4.53.3 exits 0 or raises an earlier error.
#[test]
fn empty_list_meta_tails_soundness_guards_8180() -> Result<()> {
    let ea = &["--eval-all"][..];
    for args in [&[][..], ea] {
        for rhs in [
            r#"(.b + error("x"))"#,
            r#"(false and error("x"))"#,
            r#"(null and error("x"))"#,
            r#"(true or error("x"))"#,
            r#"("a" | select(. == "b") | "q")"#,
            r#"("a" | "b")"#,
        ] {
            let f = format!("select(.z) | .b line_comment = {rhs}");
            check_ok(&f, ONE, args, "")?;
        }
        for f in [
            r#"select(false) | [.b line_comment = error("x")]"#,
            r#"[select(.z) | .b line_comment = "q"]"#,
            r#"[select(.z) | .b line_comment |= error("x")]"#,
            r#"[select(.z) | (.b | key) = error("x")]"#,
            r#"[select(.z) | select(.b line_comment = (1 // error("x")))]"#,
        ] {
            check_ok(f, ONE, args, "[]\n")?;
        }
        for f in [
            r#"select(false) | (.b line_comment = "q", 1)"#,
            r#"select(false) | ((.b | key) = error("x"), 1)"#,
            r#"select(false) | (.b line_comment |= error("x"), 1)"#,
        ] {
            check_ok(f, ONE, args, "1\n")?;
        }
        let c1 = r#"[1 | .b line_comment = (1 // error("x"))]"#;
        let u1 = r#"select(false) | (.b line_comment = (1 // error("x")) | 1, 2)"#;
        check_ok(c1, ONE, args, "- 1\n")?;
        check_ok(u1, ONE, args, "1\n2\n")?;
    }
    let tagged = "v: !foo hi\nb: 2\n";
    let t1 = r#"[select(.v | tag == "!foo" and error("s")) | .b line_comment = error("x")]"#;
    let t2 = r#"select(.v | tag == "!foo" and error("s")) | (.b line_comment = error("x"), 1)"#;
    check_err(t1, tagged, &[], "s")?;
    check_err(t2, tagged, &[], "s")?;
    let ne = r#"[select(.b == 3) | .b line_comment = (.b // error("x"))]"#;
    check_ok(ne, TWO, ea, "- b: 3\n  v: n\n")?;
    let bogus = r#"select(false) | .b line_comment = (1 // error("x")) | .b style = "bogus" | .c line_comment = error("x")"#;
    check_err(bogus, ONE, ea, "unknown style bogus")?;
    Ok(())
}

/// Under `-i`, raising inside a collect, union branch, or left-empty chain keeps the file.
#[test]
fn empty_list_meta_tails_in_place_keeps_file_8180() -> Result<()> {
    for f in [
        r#"[select(.z) | .b line_comment = error("x")]"#,
        r#"select(false) | (.b line_comment = error("x"), 1)"#,
        r#"select(.z) | (.c // 1) | .b line_comment = error("x")"#,
        r#"select(.z) | .b line_comment = error("x") + .b"#,
    ] {
        for args in [&["-i"][..], &["--eval-all", "-i"][..]] {
            let mut file = NamedTempFile::new()?;
            file.write_all(ONE.as_bytes())?;
            let (o, e, c) = run_yq_files(f, &[file.path()], args)?;
            let kept = std::fs::read_to_string(file.path())?;
            assert_eq!(
                (o.as_str(), e.trim_end(), c, kept.as_str()),
                ("", "Error: x", 1, ONE)
            );
        }
    }
    Ok(())
}
