//! #8797: under `--tab`, an explicit key (`? key`, for a key with a line break or over 128 bytes)
//! whose value is a block sequence or mapping used to write its first entry glued onto the `:`
//! (`:- x` / `:x: 1`), because the 1-tab indent step gave `pad = 0` while both the streaming and
//! DOM writers still entered the same-line branch. Starting the block value on the next line at
//! `child_indent` (`:\n\t- x\n\t- y` / `:\n\tx: 1\n\ty: 2`) aligns every entry with its
//! continuations across both routes, and a block-collection explicit key (`? - a` / `  - b`) does
//! the same (`?\n\t- a\n\t- b`).
//!
//! Nested `--tab` YAML output is write-only by design (#1684: YAML forbids literal tab
//! indentation), so round-trip checks replace each `\t` step with one ASCII space (matching
//! `--tab`'s 1-character step) and verify `succinctly yq` reads the structure back unchanged.

use anyhow::Result;

use crate::run_yq_stdin;

const KEY: &str = "\" q\\nr\"";

fn yq(input: &str, filter: &str, args: &[&str]) -> Result<String> {
    let (out, code) = run_yq_stdin(filter, input, args)?;
    assert_eq!(code, 0, "{filter} {args:?}: {out}");
    Ok(out)
}

fn read_back_json(tab_yaml: &str) -> Result<String> {
    let spaced = tab_yaml.replace('\t', " ");
    yq(&spaced, ".", &["-o", "json", "-I", "0"])
}

#[test]
fn explicit_key_block_collections_under_tab_8797() -> Result<()> {
    let long_key = "k".repeat(130);
    let long_seq = format!("{{\"{long_key}\":[\"x\",\"y\"]}}");
    let long_map = format!("{{\"{long_key}\":{{\"x\":1,\"y\":2}}}}");
    let top_seq = format!("{{{KEY}:[\"x\",\"y\"]}}");
    let top_map = format!("{{{KEY}:{{\"x\":1,\"y\":2}}}}");
    let nested_seq = format!("[{{\"b\":[{{{KEY}:[\"x\",\"y\"]}}]}}]");
    let nested_map = format!("[{{\"b\":[{{{KEY}:{{\"x\":1,\"y\":2}}}}]}}]");
    let nested_explicit = format!("{{{KEY}:{{\" a\\nb\":[\"x\",\"y\"]}}}}");

    let rows: [(&str, String); 7] = [
        (&top_seq, "? |1-\n\t q\n\tr\n:\n\t- x\n\t- y\n".to_string()),
        (
            &top_map,
            "? |1-\n\t q\n\tr\n:\n\tx: 1\n\ty: 2\n".to_string(),
        ),
        (
            &nested_seq,
            "- b:\n  \t- ? |1-\n  \t  \t q\n  \t  \tr\n  \t  :\n  \t  \t- x\n  \t  \t- y\n"
                .to_string(),
        ),
        (
            &nested_map,
            "- b:\n  \t- ? |1-\n  \t  \t q\n  \t  \tr\n  \t  :\n  \t  \tx: 1\n  \t  \ty: 2\n"
                .to_string(),
        ),
        (&long_seq, format!("? {long_key}\n:\n\t- x\n\t- y\n")),
        (&long_map, format!("? {long_key}\n:\n\tx: 1\n\ty: 2\n")),
        (
            &nested_explicit,
            "? |1-\n\t q\n\tr\n:\n\t? |1-\n\t\t a\n\t\tb\n\t:\n\t\t- x\n\t\t- y\n".to_string(),
        ),
    ];

    let routes: [(&str, &[&str]); 4] = [
        (".", &["-p", "json", "--tab"]),
        (
            "(.. | select(tag == \"!!str\")) |= .",
            &["-p", "json", "--tab"],
        ),
        (".", &["-p", "json", "-P", "--tab"]),
        (".", &["-p", "json", "--tab", "-c"]),
    ];

    for (input, want) in rows {
        for (filter, args) in routes {
            let out = yq(input, filter, args)?;
            assert_eq!(out, want, "{filter} {args:?} {input}");
            assert_eq!(
                read_back_json(&out)?,
                format!("{input}\n"),
                "readback {filter} {args:?} {input}"
            );
        }
    }
    Ok(())
}

#[test]
fn explicit_key_yaml_input_and_write_under_tab_8797() -> Result<()> {
    let long_key = "k".repeat(130);

    // YAML input with >128-byte key, plain / anchored / tagged / commented block value.
    let yaml_rows: [(String, String); 5] = [
        (
            format!("{long_key}:\n  - x\n  - y\n"),
            format!("? {long_key}\n:\n\t- x\n\t- y\n"),
        ),
        (
            format!("{long_key}:\n  a: 1\n  b: 2\n"),
            format!("? {long_key}\n:\n\ta: 1\n\tb: 2\n"),
        ),
        (
            format!("{long_key}: &a\n  - x\n  - y\n"),
            format!("? {long_key}\n: &a\n\t- x\n\t- y\n"),
        ),
        (
            format!("{long_key}: !mytag\n  - x\n  - y\n"),
            format!("? {long_key}\n: !mytag\n\t- x\n\t- y\n"),
        ),
        (
            format!("{long_key}: # note\n  - x\n  - y\n"),
            format!("? {long_key}\n: # note\n\t- x\n\t- y\n"),
        ),
    ];
    let yaml_routes: [(&str, &[&str]); 3] = [
        (".", &["--tab"]),
        (".", &["-P", "--tab"]),
        ("(.. | select(tag == \"!!str\")) |= .", &["--tab"]),
    ];
    for (input, want) in yaml_rows {
        let want_json = yq(&input, ".", &["-o", "json", "-I", "0"])?;
        for (filter, args) in yaml_routes {
            let out = yq(&input, filter, args)?;
            assert_eq!(out, want, "{filter} {args:?} {input:?}");
            assert_eq!(
                read_back_json(&out)?,
                want_json,
                "readback {filter} {args:?}"
            );
        }
    }

    // DOM write route adding a sibling field alongside an explicit key under `--tab`.
    let input = format!("{{{KEY}:[\"x\",\"y\"]}}");
    let out = yq(&input, ".z = 1", &["-p", "json", "--tab"])?;
    assert_eq!(out, "? |1-\n\t q\n\tr\n:\n\t- x\n\t- y\nz: 1\n");
    assert_eq!(
        read_back_json(&out)?,
        format!("{{{KEY}:[\"x\",\"y\"],\"z\":1}}\n")
    );

    // Block-collection and flow-collection explicit keys under `--tab` (streaming route).
    let complex_key_rows = [
        (
            "? - a\n  - b\n: - 1\n  - 2\n",
            "?\n\t- a\n\t- b\n:\n\t- 1\n\t- 2\n",
            "? - a\n  - b\n: - 1\n  - 2\n",
        ),
        (
            "? x: 1\n  y: 2\n: a: 3\n  b: 4\n",
            "?\n\tx: 1\n\ty: 2\n:\n\ta: 3\n\tb: 4\n",
            "? x: 1\n  y: 2\n: a: 3\n  b: 4\n",
        ),
        (
            "? [a, b]\n: - 1\n  - 2\n",
            "? [a, b]\n:\n\t- 1\n\t- 2\n",
            "? [a, b]\n: - 1\n  - 2\n",
        ),
    ];
    for (input, want_tab, want_canonical) in complex_key_rows {
        let out = yq(input, ".", &["--tab"])?;
        assert_eq!(out, want_tab, "{input:?}");
        let readback = yq(&out.replace('\t', " "), ".", &[])?;
        assert_eq!(readback, want_canonical, "readback {input:?}");
    }

    Ok(())
}

#[test]
fn explicit_key_scalar_and_empty_containers_under_tab_8797() -> Result<()> {
    let rows = [
        (format!("{{{KEY}:\"v\"}}"), "? |1-\n\t q\n\tr\n: v\n"),
        (format!("{{{KEY}:[]}}"), "? |1-\n\t q\n\tr\n: []\n"),
        (format!("{{{KEY}:{{}}}}"), "? |1-\n\t q\n\tr\n: {}\n"),
    ];
    for (input, want) in rows {
        for (filter, args) in [
            (".", &["-p", "json", "--tab"][..]),
            (".", &["-p", "json", "-P", "--tab"]),
            (
                "(.. | select(tag == \"!!str\")) |= .",
                &["-p", "json", "--tab"],
            ),
        ] {
            let out = yq(&input, filter, args)?;
            assert_eq!(out, want, "{filter} {args:?} {input}");
            assert_eq!(
                read_back_json(&out)?,
                format!("{input}\n"),
                "readback {filter} {args:?} {input}"
            );
        }
    }
    // `--tab -I 2` still uses the tab step and keeps block values on the next line on both routes.
    let seq = format!("{{{KEY}:[\"x\",\"y\"]}}");
    for filter in [".", "(.. | select(tag == \"!!str\")) |= ."] {
        let out = yq(&seq, filter, &["-p", "json", "--tab", "-I", "2"])?;
        assert_eq!(
            out, "? |1-\n\t q\n\tr\n:\n\t- x\n\t- y\n",
            "--tab -I 2 {filter}"
        );
        assert_eq!(
            read_back_json(&out)?,
            format!("{seq}\n"),
            "readback --tab -I 2 {filter}"
        );
    }
    Ok(())
}

#[test]
fn space_indented_explicit_keys_stay_unchanged_8797() -> Result<()> {
    let seq = format!("{{{KEY}:[\"x\",\"y\"]}}");
    let map = format!("{{{KEY}:{{\"x\":1,\"y\":2}}}}");
    let rows = [
        ("1", &seq, "? |2-\n   q\n  r\n: - x\n  - y\n"),
        ("2", &seq, "? |2-\n   q\n  r\n: - x\n  - y\n"),
        ("3", &seq, "? |3-\n    q\n   r\n:  - x\n   - y\n"),
        ("4", &seq, "? |4-\n     q\n    r\n:   - x\n    - y\n"),
        ("1", &map, "? |2-\n   q\n  r\n: x: 1\n  y: 2\n"),
        ("2", &map, "? |2-\n   q\n  r\n: x: 1\n  y: 2\n"),
        ("3", &map, "? |3-\n    q\n   r\n:  x: 1\n   y: 2\n"),
        ("4", &map, "? |4-\n     q\n    r\n:   x: 1\n    y: 2\n"),
    ];
    for (step, input, want) in rows {
        for filter in [".", "(.. | select(tag == \"!!str\")) |= ."] {
            let out = yq(input, filter, &["-p", "json", "-I", step])?;
            assert_eq!(out, want, "-I {step} {filter} {input}");
            assert_eq!(
                yq(&out, ".", &["-o", "json", "-I", "0"])?,
                format!("{input}\n"),
                "readback -I {step} {filter}"
            );
        }
    }
    Ok(())
}
