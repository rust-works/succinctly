//! `--csv-separator` reads `\n`, `\t`, `\r`, `\f` and `\v` before its one-byte check (#10277).
//! Every answer was captured from yq v4.53.3.

use anyhow::Result;

use crate::run_yq_stdin_with_stderr;

/// (separator flag value, the character it names).
const ESCAPES: &[(&str, char)] = &[("\\t", '\t'), ("\\v", '\u{b}'), ("\\f", '\u{c}')];

#[test]
fn an_escaped_separator_is_read_10277() -> Result<()> {
    for &(escape, separator) in ESCAPES {
        let flag = format!("--csv-separator={escape}");
        let table = format!("a{separator}b\n1{separator}\"x,y\"\n");
        let line = format!("a{separator}b\n");
        let rows: [(&str, &[&str], &str, &str); 4] = [
            (
                "[[a, b], [c, d]]\n",
                &["-o=csv"],
                ".",
                &format!("a{separator}b\nc{separator}d\n"),
            ),
            ("[a, b]\n", &[], "@csv", &line),
            ("[a, b]\n", &[], "to_csv", &line),
            (
                &table,
                &["-p=csv", "-o=json", "-I0"],
                ".",
                "[{\"a\":1,\"b\":\"x,y\"}]\n",
            ),
        ];
        for (input, args, filter, expected) in rows {
            let mut args = args.to_vec();
            args.push(&flag);
            let (stdout, stderr, status) = run_yq_stdin_with_stderr(filter, input, &args)?;
            assert_eq!(
                (stdout.as_str(), status),
                (expected, 0),
                "{escape} {filter}: {stderr}"
            );
        }
    }
    Ok(())
}

#[test]
fn an_escaped_line_break_is_refused_by_the_csv_codec_10277() -> Result<()> {
    for flag in ["--csv-separator=\\n", "--csv-separator=\\r"] {
        for (input, args, filter) in [
            ("[a, b]\n", &["-o=csv"][..], "."),
            ("[a, b]\n", &[][..], "@csv"),
            ("a,b\n", &["-p=csv"][..], "."),
        ] {
            let mut args = args.to_vec();
            args.push(flag);
            let (stdout, stderr, status) = run_yq_stdin_with_stderr(filter, input, &args)?;
            assert_eq!((stdout.as_str(), status), ("", 1), "{flag} {filter}");
            assert!(
                stderr.contains("csv: invalid field or comment delimiter"),
                "{flag} {filter}: {stderr}"
            );
        }
    }
    Ok(())
}

/// (flag value, yq's Go-quoted form of it, the text it is read as, that text's length).
const REFUSED: &[(&str, &str, &str, usize)] = &[
    ("\\a", r#""\\a""#, "\\a", 2),
    ("\\\\t", r#""\\\\t""#, "\\\t", 2),
    ("x\\t", r#""x\\t""#, "x\t", 2),
    ("ab\t", r#""ab\t""#, "ab\t", 3),
    ("a\"b", r#""a\"b""#, "a\"b", 3),
];

#[test]
fn a_refused_separator_reports_both_readings_10277() -> Result<()> {
    for &(value, quoted, read, length) in REFUSED {
        let flag = format!("--csv-separator={value}");
        let (stdout, stderr, status) =
            run_yq_stdin_with_stderr(".", "[a, b]\n", &["-o=csv", &flag])?;
        assert_eq!((stdout.as_str(), status), ("", 1), "{value:?}");
        assert!(
            stderr.starts_with(&format!(
                "Error: invalid argument {quoted} for \"--csv-separator\" flag: [{read}] is not a valid character. Must be length 1 was {length}"
            )),
            "{value:?}: {stderr}"
        );
    }
    Ok(())
}
