//! #9005: `-o=json` of a `load`ed file expands its `<<` merges at every level, as
//! `yq v4.53.3` does, whatever the input document holds. Every expected output is yq's.

use std::process::Command;

use anyhow::Result;
use tempfile::TempDir;

const NESTED: &str =
    "base: &base\n  p: 1\nmid: &mid\n  <<: *base\n  q: 2\nd:\n  <<: *mid\n  r: 3\n";

const THREE: &str = "b: &b\n  p: 1\nm: &m\n  <<: *b\nn: &n\n  <<: *m\nd:\n  <<: [*n]\n  r: 3\n";

/// `succinctly yq -n -o=json -I=0 FILTER` beside `nested.yaml` and `three.yaml`.
fn json(filter: &str) -> Result<(String, i32)> {
    let dir = TempDir::new()?;
    std::fs::write(dir.path().join("nested.yaml"), NESTED)?;
    std::fs::write(dir.path().join("three.yaml"), THREE)?;
    let output = Command::new(env!("CARGO_BIN_EXE_succinctly"))
        .args(["yq", "-n", "-o=json", "-I=0", filter])
        .current_dir(dir.path())
        .output()?;
    Ok((
        String::from_utf8(output.stdout)?,
        output.status.code().unwrap_or(-1),
    ))
}

#[test]
fn a_loaded_nested_merge_expands_at_every_level() -> Result<()> {
    let expanded =
        "{\"base\":{\"p\":1},\"mid\":{\"p\":1,\"q\":2},\"d\":{\"p\":1,\"q\":2,\"r\":3}}\n";
    assert_eq!(json("load(\"nested.yaml\")")?, (expanded.into(), 0));
    assert_eq!(json("load(\"nested.yaml\") | .")?, (expanded.into(), 0));
    assert_eq!(
        json("load(\"three.yaml\")")?,
        (
            "{\"b\":{\"p\":1},\"m\":{\"p\":1},\"n\":{\"p\":1},\"d\":{\"p\":1,\"r\":3}}\n".into(),
            0
        )
    );
    Ok(())
}

#[test]
fn a_write_to_a_loaded_nested_merge_expands_at_every_level() -> Result<()> {
    let written =
        "{\"base\":{\"p\":9},\"mid\":{\"p\":9,\"q\":2},\"d\":{\"p\":9,\"q\":2,\"r\":3}}\n";
    for filter in [
        "load(\"nested.yaml\") | .base.p = 9",
        "load(\"nested.yaml\") | .base.p |= 9",
    ] {
        assert_eq!(json(filter)?, (written.into(), 0), "{filter}");
    }
    Ok(())
}

/// Where the loaded file is only part of the result, yq keeps the inner `<<` as an entry.
#[test]
fn a_loaded_file_inside_the_result_keeps_the_inner_merge_key() -> Result<()> {
    let kept =
        "{\"base\":{\"p\":1},\"mid\":{\"p\":1,\"q\":2},\"d\":{\"<<\":{\"p\":1},\"q\":2,\"r\":3}}";
    assert_eq!(
        json(".x = load(\"nested.yaml\")")?,
        (format!("{{\"x\":{kept}}}\n"), 0)
    );
    assert_eq!(json(". * load(\"nested.yaml\")")?, (format!("{kept}\n"), 0));
    assert_eq!(
        json("load(\"nested.yaml\") | .d")?,
        ("{\"<<\":{\"p\":1},\"q\":2,\"r\":3}\n".into(), 0)
    );
    assert_eq!(
        json("load(\"nested.yaml\") | to_entries | .[2].value")?,
        ("{\"<<\":{\"p\":1},\"q\":2,\"r\":3}\n".into(), 0)
    );
    Ok(())
}
