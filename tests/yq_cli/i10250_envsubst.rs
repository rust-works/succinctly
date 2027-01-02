//! #10250: yq's `envsubst` takes a `!!str` node only. A number, a plain date, an explicit tag
//! (a custom `!foo` on text among them) and an alias are refused, on a read and under `|=`.
//! Every row was captured from yq v4.53.3 with `SUCCINCTLY_T1=bar`.

use std::process::{Command, Stdio};

use anyhow::Result;

/// `yq filter` over `input`, with `SUCCINCTLY_T1=bar`: stdout, trimmed stderr, exit code.
fn run(args: &[&str], input: &str) -> Result<(String, String, Option<i32>)> {
    use std::io::Write as _;

    let mut child = Command::new(env!("CARGO_BIN_EXE_succinctly"))
        .arg("yq")
        .args(args)
        .env("SUCCINCTLY_T1", "bar")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    if let Some(mut stdin) = child.stdin.take() {
        // A refused flag can end the process before it reads its input.
        let _ = stdin.write_all(input.as_bytes());
    }
    let output = child.wait_with_output()?;
    Ok((
        String::from_utf8(output.stdout)?,
        String::from_utf8(output.stderr)?.trim().to_string(),
        output.status.code(),
    ))
}

fn refusal(tag: &str) -> String {
    format!(
        "Error: cannot substitute with {tag}, can only substitute strings. Hint: Most often \
         you'll want to use '|=' over '=' for this operation"
    )
}

#[test]
fn test_envsubst_refuses_a_node_that_is_not_a_string_10250() -> Result<()> {
    let rows: &[(&str, &str, &str)] = &[
        ("a: !!int $SUCCINCTLY_T1\n", ".a", "!!int"),
        ("a: !foo $SUCCINCTLY_T1\n", ".a", "!foo"),
        ("a: !!binary aGk=\n", ".a", "!!binary"),
        ("a: 2020-01-01\n", ".a", "!!timestamp"),
        ("a: 3\n", ".a", "!!int"),
        ("a: &x $SUCCINCTLY_T1\nb: *x\n", ".b", ""),
    ];
    for (input, path, tag) in rows {
        for filter in [format!("{path} | envsubst"), format!("{path} |= envsubst")] {
            let got = run(&[&filter], input)?;
            assert_eq!(
                got,
                (String::new(), refusal(tag), Some(1)),
                "{input:?} {filter}"
            );
        }
    }
    Ok(())
}

#[test]
fn test_envsubst_update_refuses_each_target_it_walks_10250() -> Result<()> {
    let rows: &[(&str, &str, &str)] = &[
        ("a: &x $SUCCINCTLY_T1\nb: *x\n", ".[] |= envsubst", ""),
        (
            "a: [$SUCCINCTLY_T1, !!int 1]\n",
            ".a[] |= envsubst",
            "!!int",
        ),
        ("a: !foo $SUCCINCTLY_T1\n", ".a |= (. | envsubst)", "!foo"),
        ("a: !foo $SUCCINCTLY_T1\n", ". |= envsubst", "!!map"),
    ];
    for (input, filter, tag) in rows {
        let got = run(&[filter], input)?;
        assert_eq!(
            got,
            (String::new(), refusal(tag), Some(1)),
            "{input:?} {filter}"
        );
    }
    Ok(())
}

#[test]
fn test_envsubst_still_substitutes_strings_10250() -> Result<()> {
    let rows: &[(&str, &str, &str)] = &[
        (
            "a: !!str $SUCCINCTLY_T1\n",
            ".a |= envsubst",
            "a: !!str bar\n",
        ),
        (
            "a: \"$SUCCINCTLY_T1\"\n",
            ".a |= envsubst(nu)",
            "a: \"bar\"\n",
        ),
        (
            "a: [$SUCCINCTLY_T1, x]\n",
            ".a[] |= envsubst",
            "a: [bar, x]\n",
        ),
        (
            "a: &x $SUCCINCTLY_T1\nb: *x\n",
            "explode(.) | .b | envsubst",
            "bar\n",
        ),
    ];
    for (input, filter, want) in rows {
        let got = run(&[filter], input)?;
        assert_eq!(
            got,
            (want.to_string(), String::new(), Some(0)),
            "{input:?} {filter}"
        );
    }
    Ok(())
}

/// `--security-disable-env-ops` is reported before the tag, as in yq.
#[test]
fn test_disabled_env_ops_are_reported_before_the_tag_10250() -> Result<()> {
    for filter in [".a | envsubst", ".a |= envsubst"] {
        let got = run(&["--security-disable-env-ops", filter], "a: 3\n")?;
        assert_eq!(
            got,
            (
                String::new(),
                "Error: env operations have been disabled".to_string(),
                Some(1)
            ),
            "{filter}"
        );
    }
    Ok(())
}
