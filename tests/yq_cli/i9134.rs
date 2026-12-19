//! #9134, #9169: yq decodes `-p=json` input with a JSON decoder, which has no comments, anchors,
//! aliases, tags, document markers or directives. `succinctly yq` read them as the YAML they are.
//! Every row was captured from yq v4.53.3 as `yq -p=json -o=json -I=0 <filter>`.

use anyhow::Result;

use crate::{run_yq_files, run_yq_stdin_with_stderr};

const ARGS: &[&str] = &["-p=json", "-o=json", "-I=0"];

/// Each input fails, after printing the values in front of what is refused.
fn check_refused(rows: &[(&str, &str)]) -> Result<()> {
    for (input, printed) in rows {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(".", input, ARGS)?;
        assert_eq!(
            (stdout.as_str(), code),
            (*printed, 1),
            "{input:?}: {stderr}"
        );
        assert!(stderr.contains("YAML parse error"), "{input:?}: {stderr}");
    }
    Ok(())
}

#[test]
fn a_comment_in_json_is_refused_9169() -> Result<()> {
    check_refused(&[
        ("{\"a\":1 # c\n}", ""),
        ("{\"a\": # c\n1}", ""),
        ("{# c\n\"a\":1}", ""),
        ("{\"a\":1,\n# c\n\"b\":2}", ""),
        ("[1 # c\n]", ""),
        ("[# c\n1]", ""),
        ("[1,\n# c\n2]", ""),
        ("[[1]# c\n]", ""),
        ("{\"a\":[1 # c\n]}", ""),
        ("# c\n1", ""),
        ("# c\n[1]", ""),
        ("# c", ""),
        ("[1] # c", "[1]\n"),
        ("[1] # ]", "[1]\n"),
        ("{\"a\":1}# c\n", "{\"a\":1}\n"),
    ])
}

#[test]
fn an_anchor_alias_or_tag_on_an_array_item_is_refused_9134() -> Result<()> {
    check_refused(&[
        ("[&x 1,*x]", ""),
        ("[&x [1]]", ""),
        ("[&x {\"a\":1}]", ""),
        ("[1,\n&x \n2]", ""),
        ("[*x]", ""),
        ("[!!str 2]", ""),
        ("[! 1]", ""),
        ("{\"a\":[!!int \"7\"]}", ""),
        ("{\"a\":[!secret \"pw\"]}", ""),
    ])
}

#[test]
fn a_document_marker_or_directive_is_refused_9134() -> Result<()> {
    check_refused(&[
        ("--- {\"a\":1}", ""),
        ("---\n1", ""),
        ("---", ""),
        ("...", ""),
        ("%YAML 1.2\n---\n{\"a\":1}", ""),
        ("{\"a\":1}\n---\n{\"b\":2}", "{\"a\":1}\n"),
    ])
}

/// JSON's whitespace is ASCII.
#[test]
fn a_unicode_line_break_after_an_array_item_is_refused_9134() -> Result<()> {
    check_refused(&[
        ("[1\u{85}]", ""),
        ("[1\u{2028},2]", ""),
        ("{\"a\":[1\u{2029}]}", ""),
    ])
}

/// Inside a string they are text, and values in a row are still a stream.
#[test]
fn json_that_looks_like_yaml_is_still_read_9134() -> Result<()> {
    for (input, expected) in [
        ("[\"a # b\"]", "[\"a # b\"]\n"),
        (
            "{\"a # b\":\"c & d * e ! f\"}",
            "{\"a # b\":\"c & d * e ! f\"}\n",
        ),
        (
            "[\"--- x\",\"%y\",\"\u{85}\",\"\u{2028}\"]",
            "[\"--- x\",\"%y\",\"\u{85}\",\"\\u2028\"]\n",
        ),
        ("{\"a\":1}\n\n{\"b\":2}\n", "{\"a\":1}\n{\"b\":2}\n"),
        (" [1 ,\r\n\t2 ] \n", "[1,2]\n"),
    ] {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(".", input, ARGS)?;
        assert_eq!(
            (stdout.as_str(), stderr.as_str(), code),
            (expected, "", 0),
            "{input:?}"
        );
    }
    Ok(())
}

/// A filter that computes or writes reads the input on another route than `.` does.
#[test]
fn a_computing_or_writing_filter_refuses_the_same_input_9134() -> Result<()> {
    for (filter, input, printed) in [
        (".[0]+1", "[1] # c", "2\n"),
        (".[0]+1", "# c\n[1]", ""),
        (".[0]+1", "[&x 1]", ""),
        (".x = 1", "{\"a\":1 # c\n}", ""),
        (".x = 1", "{\"a\":1} # c", "{\"a\":1,\"x\":1}\n"),
    ] {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, input, ARGS)?;
        assert_eq!(
            (stdout.as_str(), code),
            (printed, 1),
            "{filter} on {input:?}: {stderr}"
        );
    }
    Ok(())
}

/// The refusal stops the run at the file that holds it.
#[test]
fn a_refused_file_ends_the_run_9134() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let (suffix, plain, prefix) = (
        dir.path().join("suffix.json"),
        dir.path().join("plain.json"),
        dir.path().join("prefix.json"),
    );
    std::fs::write(&suffix, "[1] # c")?;
    std::fs::write(&plain, "[2]")?;
    std::fs::write(&prefix, "# c\n[2]")?;
    for (files, printed) in [
        (vec![suffix.as_path()], "[1]\n"),
        (vec![suffix.as_path(), plain.as_path()], "[1]\n"),
        (vec![plain.as_path(), prefix.as_path()], "[2]\n"),
        (vec![prefix.as_path(), plain.as_path()], ""),
    ] {
        let (stdout, stderr, code) = run_yq_files(".", &files, ARGS)?;
        assert_eq!((stdout.as_str(), code), (printed, 1), "{files:?}: {stderr}");
    }
    Ok(())
}

/// Whether one container is the whole input is read off the index's bit for its last byte, so the
/// closer is put on both sides of a 64-bit word boundary.
#[test]
fn a_container_that_ends_at_a_word_boundary_is_still_read_9134() -> Result<()> {
    let mut rows = vec![
        ("[]".to_string(), "[]\n"),
        ("{}".to_string(), "{}\n"),
        ("[[]]".to_string(), "[[]]\n"),
        ("[{}] ".to_string(), "[{}]\n"),
    ];
    for closer_at in 62..=66 {
        rows.push((format!("[{}]", " ".repeat(closer_at - 1)), "[]\n"));
        rows.push((format!("[1,{}2]", " ".repeat(closer_at - 4)), "[1,2]\n"));
        rows.push((
            format!("{{\"a\":{}1}}", " ".repeat(closer_at - 6)),
            "{\"a\":1}\n",
        ));
    }
    for (input, expected) in &rows {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(".", input, ARGS)?;
        assert_eq!(
            (stdout.as_str(), stderr.as_str(), code),
            (*expected, "", 0),
            "{input:?}"
        );
    }
    Ok(())
}
