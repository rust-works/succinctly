//! #2883: `-i`, `--eval-all` and `--slurp` read a `-p json` value with a strict reader, which
//! refused objects yq pairs (`{"a":1 "b":2}`) that the streaming route already read (#2777).
//! Expected outputs are yq v4.53.3's.

use anyhow::Result;
use tempfile::TempDir;

use crate::{run_yq_files, run_yq_stdin};

/// Runs `yq -i -p json FILTER` over a file holding `input`, and returns its status and what the file
/// holds afterwards.
fn in_place(filter: &str, input: &str) -> Result<(i32, String)> {
    let dir = TempDir::new()?;
    let path = dir.path().join("in.json");
    std::fs::write(&path, input)?;
    let (stdout, _, code) = run_yq_files(filter, &[&path], &["-i", "-p", "json"])?;
    assert_eq!(stdout, "", "{input:?}");
    Ok((code, std::fs::read_to_string(&path)?))
}

#[test]
fn in_place_rewrites_the_objects_yq_pairs_2883() -> Result<()> {
    for (input, expected) in [
        (r#"{"a":1 "b":2}"#, "a: 1\nb: 2\nx: 1\n"),
        (r#"{"a":1 "b":{"c",2,}}"#, "a: 1\nb:\n  c: 2\nx: 1\n"),
        (
            "{\"a\":1 \"b\":2}\n{\"c\" 3}\n",
            "a: 1\nb: 2\nx: 1\n---\nc: 3\nx: 1\n",
        ),
    ] {
        let (code, after) = in_place(".x = 1", input)?;
        assert_eq!((code, after.as_str()), (0, expected), "{input:?}");
    }
    Ok(())
}

/// A paired object's numbers are read as any `-p json` value's are: exact past 2^53 (#3605). An
/// integer past `i64` would be clamped, so it is not retried and the file is left as it was.
#[test]
fn numbers_in_a_paired_object_2883() -> Result<()> {
    let (code, after) = in_place(
        ".x = 1",
        r#"{"a":-1.50e+1 "b":9223372036854775807 "c":true "d":null}"#,
    )?;
    assert_eq!(
        (code, after.as_str()),
        (
            0,
            "a: -15\nb: 9223372036854775807\nc: true\nd: null\nx: 1\n"
        )
    );
    for input in [
        r#"{"a":9223372036854775808 "b":1}"#,
        r#"{"a":-9223372036854775809 "b":1}"#,
    ] {
        let (code, after) = in_place(".x = 1", input)?;
        assert_ne!(code, 0, "{input:?}");
        assert_eq!(after, input, "{input:?}");
    }
    Ok(())
}

#[test]
fn eval_all_and_slurp_pair_them_too_2883() -> Result<()> {
    for flags in [
        &["ea", "-p", "json", "-o", "json", "-I", "0"][..],
        &["--slurp", "-p", "json", "-o", "json", "-I", "0"][..],
    ] {
        let (stdout, code) = run_yq_stdin(".", r#"{,"a" 1,,"b":[{"c" "d"}],}"#, flags)?;
        let object = r#"{"a":1,"b":[{"c":"d"}]}"#;
        let expected = if flags[0] == "ea" {
            format!("{object}\n")
        } else {
            format!("[{object}]\n")
        };
        assert_eq!((stdout, code), (expected, 0), "{flags:?}");
    }
    Ok(())
}

/// What yq refuses is still refused, and the file is left as it was: a comment, a second separator,
/// an array missing its comma, and the YAML the pairing grammar would otherwise read (anchors,
/// aliases, tags, document markers, directives, a next-line character).
#[test]
fn what_yq_refuses_leaves_the_file_alone_2883() -> Result<()> {
    for input in [
        "# c\n{\"a\":1}",
        "{\"a\": # c\n1}",
        "{\"a\" 1 # c\n}",
        r#"{"a"::1}"#,
        r#"{"a":[1 2]}"#,
        "[a]",
        r#"{"a": &x 1}"#,
        r#"{"a":1 "b":2} x"#,
        r#"{"a":1 "b":"x"#,
        r#"{"a":1 "b":"x\"#,
        r#"{"a":1e400 "b":1}"#,
        "[&x 1,*x]",
        r#"{"a":[&keep 1]}"#,
        r#"{"a":1 "b":[!secret "pw"]}"#,
        r#"{"a":[!!int "7"],}"#,
        "--- {\"a\":1}",
        "---\n{\"a\":1 \"b\":2}\n",
        "%YAML 1.2\n---\n{\"a\":1}\n",
        "---\n",
        "[1\u{85}]",
        "{\"a\" 1,\"b\":[2\u{2028}]}",
    ] {
        let (code, after) = in_place(".x = 1", input)?;
        assert_ne!(code, 0, "{input:?}");
        assert_eq!(after, input, "{input:?}");
    }
    Ok(())
}

/// A `base64` input shares the reader's arm and is not retried, and a byte outside any string that
/// is not UTF-8 keeps the refusal.
#[test]
fn other_inputs_on_the_same_arm_2883() -> Result<()> {
    let flags = &["--slurp", "-p", "base64", "-o", "json", "-I", "0"];
    let (stdout, code) = run_yq_stdin(".", "aGVsbG8=", flags)?;
    assert_eq!((stdout.as_str(), code), ("[\"hello\"]\n", 0));

    let dir = TempDir::new()?;
    let path = dir.path().join("in.json");
    let input: &[u8] = b"{\"a\":1 \"b\":2\xff}";
    std::fs::write(&path, input)?;
    let (_, _, code) = run_yq_files(".x = 1", &[&path], &["-i", "-p", "json"])?;
    assert_ne!(code, 0);
    assert_eq!(std::fs::read(&path)?, input);
    Ok(())
}

/// Blanks after the last token are no error (`{"a" 1}` / `\t`), and a number may be written
/// `-.5`, as yq's reader takes both; `.5` and `-.` it still refuses.
#[test]
fn blanks_after_a_paired_object_and_a_signed_point_number_2883() -> Result<()> {
    for (input, expected) in [
        ("{\"a\" 1}\n\t\n", "a: 1\nx: 1\n"),
        (r#"{"a":-.5 "b":1}"#, "a: -0.5\nb: 1\nx: 1\n"),
        (r#"{"a":-.5e1 "b":1}"#, "a: -5\nb: 1\nx: 1\n"),
    ] {
        let (code, after) = in_place(".x = 1", input)?;
        assert_eq!((code, after.as_str()), (0, expected), "{input:?}");
    }
    for input in [r#"{"a":.5 "b":1}"#, r#"{"a":-. "b":1}"#] {
        let (code, after) = in_place(".x = 1", input)?;
        assert_ne!(code, 0, "{input:?}");
        assert_eq!(after, input, "{input:?}");
    }
    Ok(())
}
