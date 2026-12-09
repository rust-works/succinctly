//! #8285: `-S` sorts a mapping's keys when it prints, which can move an alias above its anchor. The
//! soundness pass (#763) drops an alias with no earlier declaration, but over a `load` replay (#8273) a
//! kept alias skipped that rule, so `-S -n 'load("z.yaml")'` printed `a: *a` above `z: &a 1`, YAML that
//! does not parse. The rule now applies to a replayed alias too, and it prints as the plain input does
//! under `-S`. `-S` is a succinctly flag: yq has none, and its `sort_keys(..)` prints the invalid order.

use anyhow::Result;
use std::process::{Command, Stdio};
use tempfile::TempDir;

/// `(file, text, printed under -S)`: an alias key or value that sorts above its anchor.
const ROWS: &[(&str, &str, &str)] = &[
    ("z.yaml", "z: &a 1\na: *a\n", "a: 1\nz: &a 1\n"),
    ("k.yaml", "z: &v v\n*v : 2\n", "v: 2\nz: &v v\n"),
    // An anchor that sorts first keeps its alias.
    ("ok.yaml", "a: &a 1\nz: *a\n", "a: &a 1\nz: *a\n"),
];

fn run(dir: &TempDir, args: &[&str]) -> Result<(String, String, bool)> {
    let output = Command::new(env!("CARGO_BIN_EXE_succinctly"))
        .arg("yq")
        .args(args)
        .current_dir(dir.path())
        .stdin(Stdio::null())
        .output()?;
    Ok((
        String::from_utf8(output.stdout)?,
        String::from_utf8(output.stderr)?,
        output.status.success(),
    ))
}

#[test]
fn a_loaded_alias_sorted_above_its_anchor_is_written_as_its_value_8285() -> Result<()> {
    let dir = TempDir::new()?;
    for (name, text, printed) in ROWS {
        std::fs::write(dir.path().join(name), text)?;
        let (loaded, _, ok) = run(&dir, &["-S", "-n", &format!("load(\"{name}\")")])?;
        assert!(ok, "{name}");
        assert_eq!(loaded, *printed, "{name}: load");
        // The same as the plain input prints, and it reads back.
        let (plain, _, _) = run(&dir, &["-S", ".", name])?;
        assert_eq!(plain, *printed, "{name}: plain input");
        std::fs::write(dir.path().join("printed.yaml"), &loaded)?;
        let (_, stderr, ok) = run(&dir, &["-o", "json", ".", "printed.yaml"])?;
        assert!(ok, "{name}: {loaded:?} does not read back: {stderr}");
    }
    Ok(())
}

/// An alias the replay keeps loses its mark where no anchor is written before it: the anchor was
/// picked away, or sorts after it. Each printed text reads back.
#[test]
fn a_loaded_alias_with_no_anchor_before_it_prints_its_value_8285() -> Result<()> {
    let dir = TempDir::new()?;
    std::fs::write(dir.path().join("f.yaml"), "b: &a 1\nc: *a\n")?;
    for (filter, printed) in [
        ("load(\"f.yaml\") | pick([\"c\"])", "c: 1\n"),
        ("load(\"f.yaml\") | pick([\"c\", \"b\"])", "c: 1\nb: &a 1\n"),
        ("load(\"f.yaml\") | del(.b)", "c: 1\n"),
    ] {
        let (out, _, ok) = run(&dir, &["-n", filter])?;
        assert!(ok, "{filter}");
        assert_eq!(out, printed, "{filter}");
        std::fs::write(dir.path().join("printed.yaml"), &out)?;
        let (_, stderr, ok) = run(&dir, &["-o", "json", ".", "printed.yaml"])?;
        assert!(ok, "{filter}: {out:?} does not read back: {stderr}");
    }
    Ok(())
}
