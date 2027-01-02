//! #10230: a first file that yq would not read as YAML is refused under `-p auto`, where `-i`
//! rewrote it as YAML.
//!
//! Captured from yq v4.53.3: the shell messages, that only the first file decides, and that
//! `-p yaml` and standard input read as YAML. yq reads the HCL and Lua files; succinctly refuses.

use crate::run_yq_stdin;
use anyhow::Result;
use std::path::Path;
use std::process::{Command, Stdio};
use tempfile::TempDir;

const SCRIPT: &str = "#!/bin/sh\nset -e\necho hi\n";

/// (file name, stderr).
#[rustfmt::skip]
const REFUSED: &[(&str, &str)] = &[
    ("run.sh", "no support for sh input format"),
    ("run.shell", "no support for shell input format"),
    ("run.s", "no support for s input format"),
    ("RUN.SH", "no support for sh input format"),
    (".sh", "no support for sh input format"),
    ("main.hcl", "no support for hcl input format; pass -p yaml"),
    ("main.tf", "no support for hcl input format; pass -p yaml"),
    ("main.H", "no support for hcl input format; pass -p yaml"),
    ("init.lua", "no support for lua input format; pass -p yaml"),
    ("scan.l", "no support for lua input format; pass -p yaml"),
];

/// Run `succinctly yq ARGS` in `dir` with no input on stdin.
fn run(dir: &Path, args: &[&str]) -> Result<(String, String, i32)> {
    let output = Command::new(env!("CARGO_BIN_EXE_succinctly"))
        .current_dir(dir)
        .arg("yq")
        .args(args)
        .stdin(Stdio::null())
        .output()?;
    Ok((
        String::from_utf8(output.stdout)?,
        String::from_utf8(output.stderr)?,
        output.status.code().unwrap_or(-1),
    ))
}

#[test]
fn test_unreadable_extension_is_refused_and_left_alone_10230() -> Result<()> {
    for &(name, message) in REFUSED {
        let dir = TempDir::new()?;
        std::fs::write(dir.path().join(name), SCRIPT)?;
        for args in [&["."][..], &["-i", "."], &["ea", "."], &["-o=json", "."]] {
            let mut args = args.to_vec();
            args.push(name);
            let (out, err, code) = run(dir.path(), &args)?;
            assert_eq!((code, out.as_str()), (1, ""), "{args:?}: {err}");
            assert!(err.contains(message), "{args:?}: {err}");
        }
        assert_eq!(std::fs::read_to_string(dir.path().join(name))?, SCRIPT);
    }
    Ok(())
}

#[test]
fn test_unreadable_extension_is_read_where_yq_reads_yaml_10230() -> Result<()> {
    let dir = TempDir::new()?;
    std::fs::write(dir.path().join("a.yml"), "a: 1\n")?;
    std::fs::write(dir.path().join("b.sh"), "a: 2\n")?;
    let rows: &[(&[&str], &str)] = &[
        (&["-p", "yaml", "-o", "yaml", ".a", "b.sh"], "2\n"),
        (&[".a", "a.yml", "b.sh"], "1\n---\n2\n"),
    ];
    for &(args, expected) in rows {
        let (out, err, code) = run(dir.path(), args)?;
        assert_eq!((code, out.as_str()), (0, expected), "{args:?}: {err}");
    }
    assert_eq!(run_yq_stdin(".a", "a: 3\n", &[])?, ("3\n".to_string(), 0));
    Ok(())
}
