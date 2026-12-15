//! #8466: yq's `=` re-reads a dynamic left side over the document Pass 1 created/padded.
//!
//! yq's `assignUpdateOperator` (`=`) evaluates the LHS twice before running the RHS: Pass 1
//! auto-creates missing fields and pads arrays, then Pass 2 re-reads the LHS read-only over the
//! mutated document (where integer array indices still pad arrays, while missing mapping keys
//! yield zero nodes). `succinctly yq` adopts Pass 2's targets whenever all of them remain
//! reachable in that read-only pass, and keeps Pass 1's targets per ADR-0018 rule 4(b) where yq's
//! Pass 2 would discard the write. `|=`, compound assignments, and jq mode stay single-pass.
//!
//! Every yq row was captured from pinned yq v4.53.3 (`-o=json -I=0` unless noted), and the jq
//! control rows from `/usr/bin/jq` 1.7.1.

use std::io::Write;

use anyhow::Result;
use tempfile::NamedTempFile;

use crate::{run_jq_stdin_with_stderr, run_yq_files, run_yq_stdin_with_stderr};

fn check(doc: &str, rows: &[(&str, &str)]) -> Result<()> {
    for (filter, out) in rows {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, doc, &["-o=json", "-I=0"])?;
        assert_eq!(
            (stdout.as_str(), stderr.as_str(), code),
            (*out, "", 0),
            "{filter} on {doc:?}"
        );
    }
    Ok(())
}

/// Missing field on a mapping: `=` re-reads over the Pass-1-created array, `|=`/`+=`/`-=` stay
/// single-pass, and RHS reads the post-Pass-2 document.
#[test]
fn assign_rereads_created_field_lhs_8466() -> Result<()> {
    let doc = "a: 1\n";
    check(
        doc,
        &[
            (".zz[(.zz | length)] = 1", "{\"a\":1,\"zz\":[null,1]}\n"),
            (".zz[(.zz | length)] |= 1", "{\"a\":1,\"zz\":[1]}\n"),
            (".zz[(.zz | length)] += 1", "{\"a\":1,\"zz\":[1]}\n"),
            (".zz[(.zz | length)] -= 1", "{\"a\":1,\"zz\":[1]}\n"),
            (
                ".zz[(.zz | length) + 1] = 1",
                "{\"a\":1,\"zz\":[null,null,null,1]}\n",
            ),
            (
                ".zz[(.zz | length) + 2] = 1",
                "{\"a\":1,\"zz\":[null,null,null,null,null,1]}\n",
            ),
            (
                ".zz[0][(.zz[0] | length)] = 1",
                "{\"a\":1,\"zz\":[[null,1]]}\n",
            ),
            (".zz[0][(.zz[0] | length)] |= 1", "{\"a\":1,\"zz\":[[1]]}\n"),
            (
                ".zz[(.zz | length)][(.zz[0] | length)] = 1",
                "{\"a\":1,\"zz\":[[null],[null,1]]}\n",
            ),
            (
                ".p.zz[(.zz | length)] = 1",
                "{\"a\":1,\"p\":{\"zz\":[null,1]}}\n",
            ),
            (
                ".p.zz[(.p.zz | length)] = 1",
                "{\"a\":1,\"p\":{\"zz\":[]}}\n",
            ),
            (".zz[(.zz | length)] = .a", "{\"a\":1,\"zz\":[null,1]}\n"),
            (
                ".zz[(.zz | length)] = (.zz | length)",
                "{\"a\":1,\"zz\":[null,2]}\n",
            ),
            (
                ".zz[(.zz | length)] |= (.zz | length)",
                "{\"a\":1,\"zz\":[0]}\n",
            ),
            (
                ".zz[0][(.zz[0] | length)] = (.zz[0] | length)",
                "{\"a\":1,\"zz\":[[null,2]]}\n",
            ),
            (
                ".zz[(.zz | length), (.zz | length) + 1] = 1",
                "{\"a\":1,\"zz\":[null,null,1,1]}\n",
            ),
            (
                ".zz[(.zz | length), (.zz | length) + 1] |= 1",
                "{\"a\":1,\"zz\":[1,1]}\n",
            ),
            (
                ".zz[(.zz | length), (.zz | length) + 1] = (.zz | length)",
                "{\"a\":1,\"zz\":[null,null,4,4]}\n",
            ),
            (
                "(.zz[(.zz | length)], .b) = 1",
                "{\"a\":1,\"zz\":[null,1],\"b\":1}\n",
            ),
            (
                "(.b, .zz[(.zz | length)]) = 1",
                "{\"a\":1,\"b\":1,\"zz\":[null,1]}\n",
            ),
            (
                ".zz[(.zz | length)] = (1, 2)",
                "{\"a\":1,\"zz\":[null,2]}\n",
            ),
            (
                ".zz[(.zz | length)] = (1 | select(false))",
                "{\"a\":1,\"zz\":[null,null]}\n",
            ),
            ("with(.zz; .[length] = 1)", "{\"a\":1,\"zz\":[null,1]}\n"),
            ("with(.zz; .[length] |= 1)", "{\"a\":1,\"zz\":[1]}\n"),
            (
                ".zz[(.zz | length)] = 1 | .zz[(.zz | length)] = 2",
                "{\"a\":1,\"zz\":[null,1,null,2]}\n",
            ),
            (
                ".zz[(.zz | length) | select(. == 0)] = 9",
                "{\"a\":1,\"zz\":[9]}\n",
            ),
            (
                ".zz[(.zz | length) | select(. == 1)] = 9",
                "{\"a\":1,\"zz\":[]}\n",
            ),
        ],
    )?;
    // Out-of-range negative index still fails on Pass 1 as in yq.
    let (stdout, stderr, code) =
        run_yq_stdin_with_stderr(".zz[(.zz | length) - 1] = 1", doc, &["-o=json", "-I=0"])?;
    assert_eq!(
        (stdout.as_str(), stderr.as_str(), code),
        ("", "Error: index [-1] out of range, array size is 0\n", 1)
    );
    Ok(())
}

/// Existing sequences, empty sequences, explicit `null`, nested sequences, and root sequences.
#[test]
fn assign_rereads_padded_sequence_lhs_8466() -> Result<()> {
    check(
        "zz: [10, 20]\n",
        &[
            (".zz[(.zz | length)] = 99", "{\"zz\":[10,20,null,99]}\n"),
            (".zz[(.zz | length)] |= 99", "{\"zz\":[10,20,99]}\n"),
            (".zz[(.zz | length)] += 99", "{\"zz\":[10,20,99]}\n"),
            (
                ".zz[(.zz | length) + 1] = 99",
                "{\"zz\":[10,20,null,null,null,99]}\n",
            ),
            (
                ".zz[(.zz | length) + 2] = 99",
                "{\"zz\":[10,20,null,null,null,null,null,99]}\n",
            ),
            (".zz[(.zz | length) - 1] = 99", "{\"zz\":[10,99]}\n"),
            (
                ".zz[(.zz | length)] = (.zz | length)",
                "{\"zz\":[10,20,null,4]}\n",
            ),
            (
                ".zz[(.zz | length)] |= (.zz | length)",
                "{\"zz\":[10,20,0]}\n",
            ),
            (
                ".zz[(.zz | length) + 1] = (.zz | length)",
                "{\"zz\":[10,20,null,null,null,6]}\n",
            ),
            (
                ".zz[(.zz | length), (.zz | length) + 1] = 99",
                "{\"zz\":[10,20,null,null,99,99]}\n",
            ),
            (
                ".zz[(.zz | length) - 1, (.zz | length)] = 99",
                "{\"zz\":[10,20,99,99]}\n",
            ),
            (
                ".zz[(.zz | length) - 1, (.zz | length)] |= 99",
                "{\"zz\":[10,99,99]}\n",
            ),
            (
                ".zz[(.zz | length | tostring)] = 99",
                "{\"zz\":[10,20,null,99]}\n",
            ),
            (
                ".zz[(.zz | length | tostring)] |= 99",
                "{\"zz\":[10,20,99]}\n",
            ),
            (
                ".zz[(.zz | length) | select(. == 2)] = 99",
                "{\"zz\":[99,99,99]}\n",
            ),
            (
                ".zz[(.zz | length)] = (1 | select(false))",
                "{\"zz\":[10,20,null,null]}\n",
            ),
            (
                "(.zz[(.zz | length)] // .other) = 99",
                "{\"zz\":[10,20,null,null],\"other\":99}\n",
            ),
            (
                "((.zz | length) as $n | .zz[$n]) = 99",
                "{\"zz\":[10,20,null,99]}\n",
            ),
            ("with(.zz; .[length] = 99)", "{\"zz\":[10,20,null,99]}\n"),
            ("with(.zz; .[length] |= 99)", "{\"zz\":[10,20,99]}\n"),
        ],
    )?;
    check(
        "zz: []\n",
        &[
            (".zz[(.zz | length)] = 99", "{\"zz\":[null,99]}\n"),
            (".zz[(.zz | length)] |= 99", "{\"zz\":[99]}\n"),
            (
                ".zz[(.zz | length) + 1] = 99",
                "{\"zz\":[null,null,null,99]}\n",
            ),
            (
                ".zz[(.zz | length)] = (.zz | length)",
                "{\"zz\":[null,2]}\n",
            ),
            (
                ".zz[(.zz | length | tostring)] = 99",
                "{\"zz\":[null,99]}\n",
            ),
        ],
    )?;
    check(
        "zz: null\n",
        &[
            (".zz[(.zz | length)] = 99", "{\"zz\":[null,99]}\n"),
            (".zz[(.zz | length)] |= 99", "{\"zz\":[99]}\n"),
            (
                ".zz[(.zz | length) + 1] = 99",
                "{\"zz\":[null,null,null,99]}\n",
            ),
            (
                ".zz[(.zz | length)] = (.zz | length)",
                "{\"zz\":[null,2]}\n",
            ),
        ],
    )?;
    check(
        "zz: [[1]]\n",
        &[
            (
                ".zz[(.zz | length)][0] = 99",
                "{\"zz\":[[1],[null],[99]]}\n",
            ),
            (".zz[(.zz | length)][0] |= 99", "{\"zz\":[[1],[99]]}\n"),
            (".zz[0][(.zz[0] | length)] = 99", "{\"zz\":[[1,null,99]]}\n"),
        ],
    )?;
    check(
        "[10, 20]\n",
        &[
            (".[length] = 99", "[10,20,null,99]\n"),
            (".[length] |= 99", "[10,20,99]\n"),
            (".[length] = length", "[10,20,null,4]\n"),
        ],
    )?;
    check(
        "[]\n",
        &[
            (".[length] = 99", "[null,99]\n"),
            (".[length] |= 99", "[99]\n"),
        ],
    )?;
    check(
        "null\n",
        &[
            (".[length] = 99", "[null,99]\n"),
            (".[length] |= 99", "[99]\n"),
            (".zz[(.zz | length)] = 1", "{\"zz\":[null,1]}\n"),
        ],
    )
}

/// Mappings: when Pass 2 lands on an already-existing key, `=` writes there as yq does; when yq's
/// read-only Pass 2 would miss a mapping key or hit `null` before a field step and discard the
/// write, `succinctly yq` keeps Pass 1's target per ADR-0018 rule 4(b).
#[test]
fn assign_rereads_mapping_existing_key_and_keeps_adr0018_non_discard_8466() -> Result<()> {
    // Pass 2 lands on existing key `"2"` after Pass 1 created `"1": null` (matches yq v4.53.3).
    check(
        "zz: {\"2\": 10}\n",
        &[
            (
                ".zz[(.zz | length | tostring)] = 99",
                "{\"zz\":{\"2\":99,\"1\":null}}\n",
            ),
            (
                ".zz[(.zz | length | tostring)] |= 99",
                "{\"zz\":{\"2\":10,\"1\":99}}\n",
            ),
            (
                ".zz[(.zz | length | tostring)] = (.zz | length)",
                "{\"zz\":{\"2\":2,\"1\":null}}\n",
            ),
        ],
    )?;
    // ADR-0018 rule 4(b): yq's Pass 2 finds zero nodes and discards these writes; keep Pass 1.
    check(
        "a: 1\n",
        &[
            (".zz[(.zz | tag)] = 1", "{\"a\":1,\"zz\":{\"!!null\":1}}\n"),
            (".zz[(.zz | type)] = 1", "{\"a\":1,\"zz\":{\"!!null\":1}}\n"),
            (".zz[.zz // \"d\"] = 1", "{\"a\":1,\"zz\":{\"d\":1}}\n"),
            (".zz[(.zz | tag)] = .a", "{\"a\":1,\"zz\":{\"!!null\":1}}\n"),
            (
                ".zz[(.zz | length | tostring)] = 1",
                "{\"a\":1,\"zz\":{\"0\":1}}\n",
            ),
            (
                ".zz[(.zz | length)].k = 1",
                "{\"a\":1,\"zz\":[{\"k\":1}]}\n",
            ),
            (
                "(.zz[(.zz | tag)], .b) = 1",
                "{\"a\":1,\"zz\":{\"!!null\":1},\"b\":1}\n",
            ),
        ],
    )?;
    check(
        "zz: {x: 1}\n",
        &[
            (
                ".zz[(.zz | length | tostring)] = 99",
                "{\"zz\":{\"x\":1,\"1\":99}}\n",
            ),
            (
                ".zz[(.zz | length | tostring)] |= 99",
                "{\"zz\":{\"x\":1,\"1\":99}}\n",
            ),
            (".zz[(.zz | length)] = 99", "{\"zz\":{\"x\":1,\"1\":99}}\n"),
        ],
    )?;
    check(
        "zz: null\n",
        &[
            (".zz[(.zz | tag)] = 99", "{\"zz\":{\"!!null\":99}}\n"),
            (".zz[.zz // \"d\"] = 99", "{\"zz\":{\"d\":99}}\n"),
        ],
    )?;
    // Float indices (`NumberKey`, `key: Some(_)`) are mapping keys on `null` in yq, so yq's Pass 2
    // leaves `{}` and discards the write; ADR-0018 rule 4(b) keeps Pass 1's target (matching `|=`).
    check(
        "zz: [10]\n",
        &[
            (
                ".zz[(.zz | length)][0.5] = 99",
                "{\"zz\":[10,{\"0.5\":99}]}\n",
            ),
            (
                ".zz[(.zz | length)][0.0] = 99",
                "{\"zz\":[10,{\"0.0\":99}]}\n",
            ),
            (
                ".zz[(.zz | length)][0.5] |= 99",
                "{\"zz\":[10,{\"0.5\":99}]}\n",
            ),
            (
                ".zz[(.zz | length)][0.0] |= 99",
                "{\"zz\":[10,{\"0.0\":99}]}\n",
            ),
        ],
    )?;
    // Partial write discard on comma + `select(...)`: Pass 2 drops the first branch so yq discards
    // its write; requiring non-shrinking target counts keeps Pass 1 per ADR-0018 rule 4(b).
    check(
        "a: {}\n",
        &[
            (
                "(.a | select(has(\"x\") | not)).x = 1",
                "{\"a\":{\"x\":1}}\n",
            ),
            (
                "((.a | select(has(\"x\") | not)).x, .b) = 1",
                "{\"a\":{\"x\":1},\"b\":1}\n",
            ),
        ],
    )?;
    check(
        "zz: []\n",
        &[
            ("(.zz | select(length == 0))[0] = 1", "{\"zz\":[1]}\n"),
            (
                "((.zz | select(length == 0))[0], .b) = 1",
                "{\"zz\":[1],\"b\":1}\n",
            ),
        ],
    )
}

/// Multi-document streams under both `e` and `ea` (`--eval-all`).
#[test]
fn assign_rereads_lhs_across_multidoc_eval_and_eval_all_8466() -> Result<()> {
    // Plain `e` evaluates each document on its own.
    check(
        "a: 1\n---\na: 2\n",
        &[
            (
                ".zz[(.zz | length)] = 1",
                "{\"a\":1,\"zz\":[null,1]}\n{\"a\":2,\"zz\":[null,1]}\n",
            ),
            (
                ".zz[(.zz | length)] |= 1",
                "{\"a\":1,\"zz\":[1]}\n{\"a\":2,\"zz\":[1]}\n",
            ),
        ],
    )?;
    check(
        "zz: [1]\n---\nzz: [1, 2]\n",
        &[(
            ".zz[(.zz | length)] = 99",
            "{\"zz\":[1,null,99]}\n{\"zz\":[1,2,null,99]}\n",
        )],
    )?;

    // `--eval-all` evaluates the computed key across the whole document list on Pass 1 and Pass 2.
    let ea = ["--eval-all", "-o=json", "-I=0"];
    for (doc, filter, want) in [
        (
            "a: 1\n---\na: 2\n",
            ".zz[(.zz | length)] = 1",
            "{\"a\":1,\"zz\":[null,1]}\n{\"a\":2,\"zz\":[null,1]}\n",
        ),
        (
            "a: 1\n---\na: 2\n",
            ".zz[(.zz | length)] |= 1",
            "{\"a\":1,\"zz\":[1]}\n{\"a\":2,\"zz\":[1]}\n",
        ),
        (
            "a: 1\n---\na: 2\n",
            ".zz[(.zz | length)] = (.zz | length)",
            "{\"a\":1,\"zz\":[null,2]}\n{\"a\":2,\"zz\":[null,2]}\n",
        ),
        // ADR-0018 rule 4(b) under `--eval-all` too: never discard the write.
        (
            "a: 1\n---\na: 2\n",
            ".zz[(.zz | tag)] = 1",
            "{\"a\":1,\"zz\":{\"!!null\":1}}\n{\"a\":2,\"zz\":{\"!!null\":1}}\n",
        ),
        (
            "zz: [1]\n---\nzz: [1, 2]\n",
            ".zz[(.zz | length)] = 99",
            "{\"zz\":[1,null,null,99]}\n{\"zz\":[1,2,null,99]}\n",
        ),
        (
            "zz: [1]\n---\nzz: [1, 2]\n",
            ".zz[(.zz | length)] |= 99",
            "{\"zz\":[1,99,99]}\n{\"zz\":[1,99,99]}\n",
        ),
        (
            "zz: [1]\n---\nzz: [1, 2]\n",
            ".zz[(.zz | length)] = (.zz | length)",
            "{\"zz\":[1,null,null,4]}\n{\"zz\":[1,2,null,4]}\n",
        ),
        (
            "zz: [1]\n---\nzz: [1, 2]\n",
            ".zz[(.zz | length) + 1] = 99",
            "{\"zz\":[1,null,null,null,null,99]}\n{\"zz\":[1,2,null,null,null,99]}\n",
        ),
        (
            "a: [1, 2]\n---\na: 5\n",
            ".a[(.a | length)] = 99",
            "{\"a\":[1,99,null,99]}\n{\"a\":5}\n",
        ),
        // `//` left-side vivification under `--eval-all`: Pass 2 checks `alt_vivify_paths` so no
        // phantom `"!!map"` key is created when `(.zz | tag)` changes, and avoids a 3rd pass when
        // `(.yy | length)` stays unresolved inside `//`.
        (
            "a: 1\n---\na: 2\n",
            "(.xx[(.xx | length)], (.zz[(.zz | tag)] // .other)) = 99",
            "{\"a\":1,\"xx\":[99],\"zz\":{\"!!null\":null},\"other\":99}\n\
             {\"a\":2,\"xx\":[99],\"zz\":{\"!!null\":null},\"other\":99}\n",
        ),
        (
            "a: 1\n---\na: 2\n",
            "(.xx[(.xx | length)], (.yy[(.yy | length)] // .other)) = 99",
            "{\"a\":1,\"xx\":[null,99],\"yy\":[null,null],\"other\":99}\n\
             {\"a\":2,\"xx\":[null,99],\"yy\":[null,null],\"other\":99}\n",
        ),
        (
            "a: 1\n---\na: 2\n",
            "(.xx[(.xx | length)], (.yy[(.yy | length)] // .other)) = (.yy | length)",
            "{\"a\":1,\"xx\":[null,2],\"yy\":[null,null],\"other\":2}\n\
             {\"a\":2,\"xx\":[null,2],\"yy\":[null,null],\"other\":2}\n",
        ),
        (
            "a: 1\n---\na: 2\n",
            "(.xx[(.xx | length)], (.yy[(.yy | length)] // .other)) = 99 | .zz[(.zz | length)] = 1",
            "{\"a\":1,\"xx\":[null,99],\"yy\":[null,null],\"other\":99,\"zz\":[null,1]}\n\
             {\"a\":2,\"xx\":[null,99],\"yy\":[null,null],\"other\":99,\"zz\":[null,1]}\n",
        ),
    ] {
        let mut file = NamedTempFile::new()?;
        write!(file, "{doc}")?;
        let (stdout, stderr, code) = run_yq_files(filter, &[file.path()], &ea)?;
        assert_eq!(
            (stdout.as_str(), stderr.as_str(), code),
            (want, "", 0),
            "ea {filter} on {doc:?}"
        );
    }
    Ok(())
}

/// Anchors, aliases, and comments survive the two-pass `=` re-read in YAML output and `-i`.
#[test]
fn assign_reread_keeps_aliases_and_comments_8466() -> Result<()> {
    let aliased = "b: &b [1, 2]\nc: *b\n";
    for (filter, want) in [
        (".b[(.b | length)] = 99", "b: &b [1, 2, null, 99]\nc: *b\n"),
        (".b[(.b | length)] |= 99", "b: &b [1, 2, 99]\nc: *b\n"),
        (
            "with(.b; .[length] = 99)",
            "b: &b [1, 2, null, 99]\nc: *b\n",
        ),
    ] {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, aliased, &[])?;
        assert_eq!(
            (stdout.as_str(), stderr.as_str(), code),
            (want, "", 0),
            "{filter}"
        );
    }

    let commented = "# head\nzz:\n  - 10 # ten\n  - 20 # twenty\n";
    let mut file = NamedTempFile::new()?;
    write!(file, "{commented}")?;
    let (stdout, stderr, code) = run_yq_files(".zz[(.zz | length)] = 99", &[file.path()], &["-i"])?;
    assert_eq!((stdout.as_str(), stderr.as_str(), code), ("", "", 0));
    assert_eq!(
        std::fs::read_to_string(file.path())?,
        "# head\nzz:\n  - 10 # ten\n  - 20 # twenty\n  - null\n  - 99\n"
    );
    Ok(())
}

/// jq mode keeps single-pass assignment semantics untouched (`/usr/bin/jq` 1.7.1).
#[test]
fn jq_mode_keeps_single_pass_assign_8466() -> Result<()> {
    for (json, filter, want) in [
        (
            "{\"a\":1}",
            ".zz[(.zz | length)] = 1",
            "{\"a\":1,\"zz\":[1]}\n",
        ),
        (
            "{\"zz\":[10,20]}",
            ".zz[(.zz | length)] = 99",
            "{\"zz\":[10,20,99]}\n",
        ),
        ("{\"zz\":[]}", ".zz[(.zz | length)] = 99", "{\"zz\":[99]}\n"),
        (
            "{\"zz\":{\"x\":1}}",
            ".zz[(.zz | length | tostring)] = 99",
            "{\"zz\":{\"x\":1,\"1\":99}}\n",
        ),
        (
            "{\"zz\":null}",
            ".zz[(.zz | length)] = 99",
            "{\"zz\":[99]}\n",
        ),
        ("[10,20]", ".[length] = 99", "[10,20,99]\n"),
    ] {
        let (stdout, stderr, code) = run_jq_stdin_with_stderr(filter, json, &["-c"])?;
        assert_eq!(
            (stdout.as_str(), stderr.as_str(), code),
            (want, "", 0),
            "jq {filter} on {json}"
        );
    }
    Ok(())
}
