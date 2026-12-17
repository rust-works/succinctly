//! #4749: a `del()` of several plain array indices, one of them past the end. yq handles the
//! highest first and pads the array to an index it reaches past the end of, so
//! `del(.[5], .[0])` on three elements is `[20,30,null,null]` whatever order the paths come in;
//! `succinctly yq` dropped the padding for a batch of two or more (a single index already
//! padded, #2305). Every row's answer was captured from yq v4.53.3 (`-p=json -o=json -I0`).
//!
//! Part two: a negative index and a repeated index. yq evaluates the paths left to right into
//! nodes (a past-the-end index grows the array as it is evaluated, a negative one counts from the
//! length at that moment), then deletes them from the back, each by the key it holds then; a node
//! already deleted keeps its old key, so naming it twice deletes what moved into its place.
//!
//! Part three: a slice in the batch. A slice is a copy that keeps the slot of the array it slices,
//! so a slice of the root has no parent and stops yq's back-to-front loop, while what the paths
//! before it padded stays padded (`del(.[5], .[0:2])` pads to six and deletes nothing).

use anyhow::Result;

use crate::run_yq_stdin;

fn del(doc: &str, filter: &str) -> Result<String> {
    let (stdout, code) = run_yq_stdin(filter, doc, &["-p=json", "-o=json", "-I=0"])?;
    assert_eq!(code, 0, "{filter}");
    Ok(stdout)
}

#[test]
fn test_multi_key_del_past_the_end_pads_to_the_highest_index_4749() -> Result<()> {
    for (filter, want) in [
        ("del(.[5], .[0])", "[20,30,null,null]\n"),
        ("del(.[0], .[5])", "[20,30,null,null]\n"),
        ("del(.[3], .[0])", "[20,30]\n"),
        ("del(.[4], .[1])", "[10,30,null]\n"),
        ("del(.[5], .[7])", "[10,20,30,null,null,null]\n"),
        ("del(.[7], .[5])", "[10,20,30,null,null,null]\n"),
        ("del(.[1], .[5], .[0])", "[30,null,null]\n"),
        ("del(.[5], .[1], .[0])", "[30,null,null]\n"),
        ("del(.[6], .[5], .[0])", "[20,30,null,null]\n"),
        ("del(.[5], .[4])", "[10,20,30,null]\n"),
    ] {
        assert_eq!(del("[10,20,30]", filter)?, want, "{filter}");
    }
    Ok(())
}

#[test]
fn test_multi_key_del_pads_each_array_of_a_nested_batch_4749() -> Result<()> {
    assert_eq!(
        del(
            r#"{"a":[1,2,3],"b":[4]}"#,
            "del(.a[5], .a[0], .b[3], .b[0])"
        )?,
        "{\"a\":[2,3,null,null],\"b\":[null,null]}\n"
    );
    Ok(())
}

#[test]
fn test_batches_that_already_agreed_still_do_4749() -> Result<()> {
    for (filter, want) in [
        // In range, or a single past-the-end index (#2305).
        ("del(.[0], .[2])", "[20]\n"),
        ("del(.[5])", "[10,20,30,null,null]\n"),
        ("del(.[3])", "[10,20,30]\n"),
    ] {
        assert_eq!(del("[10,20,30]", filter)?, want, "{filter}");
    }
    Ok(())
}

#[test]
fn test_multi_key_del_with_a_negative_index_resolves_in_path_order_4749() -> Result<()> {
    for (filter, want) in [
        // `.[-1]` is the last of three before `.[5]` grows the array, the sixth after.
        ("del(.[-1], .[5])", "[10,20,null,null]\n"),
        ("del(.[5], .[-1])", "[10,20,30,null,null]\n"),
        ("del(.[-2], .[7])", "[10,30,null,null,null,null]\n"),
        ("del(.[7], .[-2])", "[10,20,30,null,null,null]\n"),
        ("del(.[2], .[-1])", "[10,20]\n"),
        ("del(.[-1], .[-1])", "[10,20]\n"),
    ] {
        assert_eq!(del("[10,20,30]", filter)?, want, "{filter}");
    }
    Ok(())
}

#[test]
fn test_multi_key_del_of_a_repeated_index_deletes_again_4749() -> Result<()> {
    for (filter, want) in [
        ("del(.[0], .[0])", "[30]\n"),
        ("del(.[1], .[1], .[0])", "[]\n"),
        ("del(.[0], .[1], .[0])", "[]\n"),
        ("del(.[1], .[0], .[1])", "[30]\n"),
        // A repeat past the end finds nothing the second time.
        ("del(.[5], .[5])", "[10,20,30,null,null]\n"),
        // A string spelling an index names the same node.
        ("del(.[0], .[\"0\"])", "[30]\n"),
        ("del(.[\"5\"], .[0])", "[20,30,null,null]\n"),
    ] {
        assert_eq!(del("[10,20,30]", filter)?, want, "{filter}");
    }
    assert_eq!(
        del(
            r#"{"a":[1,2,3],"b":[4]}"#,
            "del(.a[0], .a[0], .b[-1], .b[2])"
        )?,
        "{\"a\":[3],\"b\":[null]}\n"
    );
    Ok(())
}

#[test]
fn test_a_repeated_index_of_a_yaml_sequence_deletes_again_4749() -> Result<()> {
    let (stdout, code) = run_yq_stdin("del(.a[0], .a[0])", "a:\n  - x\n  - y\n  - z\n", &[])?;
    assert_eq!(code, 0);
    assert_eq!(stdout, "a:\n  - z\n");
    Ok(())
}

#[test]
fn test_multi_key_del_vivifies_a_null_target_for_the_batch_4749() -> Result<()> {
    for (doc, filter, want) in [
        ("null", "del(.[2], .[3])", "[null,null]\n"),
        ("null", "del(.[0], .[1])", "[]\n"),
        ("{\"a\":null}", "del(.a[0], .a[0], .a[1])", "{\"a\":[]}\n"),
        ("{\"a\":null}", "del(.a[2], .a[0])", "{\"a\":[null]}\n"),
        // An absent key is not written.
        ("{\"b\":1}", "del(.a[2], .a[0])", "{\"b\":1}\n"),
        // A terminal batch beside a continuation through the same node.
        ("[[1,2],[3]]", "del(.[0][0], .[0], .[0])", "[]\n"),
        ("null", "del(.[2], .[3].a)", "[null,null,null]\n"),
    ] {
        assert_eq!(del(doc, filter)?, want, "{filter} on {doc}");
    }
    Ok(())
}

#[test]
fn test_multi_key_del_of_signed_string_spellings_4749() -> Result<()> {
    for (filter, want) in [
        ("del(.[\"-1\"], .[0])", "[20]\n"),
        ("del(.[\"+1\"], .[0])", "[30]\n"),
    ] {
        assert_eq!(del("[10,20,30]", filter)?, want, "{filter}");
    }
    Ok(())
}

#[test]
fn test_multi_key_del_negative_index_raises_on_the_entry_length_4749() -> Result<()> {
    // yq counts the length after the earlier `.[5]` grew the array (6); the read side here still
    // reports the length the array entered with. Both raise, with different sizes.
    let (_, code) = run_yq_stdin(
        "del(.[5], .[-9])",
        "[10,20,30]",
        &["-p=json", "-o=json", "-I=0"],
    )?;
    assert_ne!(code, 0);
    let (_, code) = run_yq_stdin(
        "del(.a[-1], .a[0])",
        "{\"a\":null}",
        &["-p=json", "-o=json", "-I=0"],
    )?;
    assert_ne!(code, 0);
    Ok(())
}

#[test]
fn test_a_slice_in_the_batch_stops_the_delete_and_keeps_the_padding_4749() -> Result<()> {
    for (doc, filter, want) in [
        (
            "[10,20,30]",
            "del(.[5], .[0:2])",
            "[10,20,30,null,null,null]\n",
        ),
        (
            "[10,20,30]",
            "del(.[5], .[0:2], .[1])",
            "[10,30,null,null,null]\n",
        ),
        ("[10,20,30]", "del(.[0:2], .[5])", "[10,20,30,null,null]\n"),
        ("[10,20,30]", "del(.[1], .[0:2])", "[10,20,30]\n"),
        ("[10,20,30]", "del(.[0:2], .[1])", "[10,30]\n"),
        (
            "[10,20,30]",
            "del(.[-1], .[0:1], .[5])",
            "[10,20,30,null,null]\n",
        ),
        (
            "[10,20,30]",
            "del(.[5], .[0:2], .[-1])",
            "[10,20,30,null,null]\n",
        ),
        (
            "[10,20,30]",
            "del(.[5], .[0:2], .[7])",
            "[10,20,30,null,null,null,null]\n",
        ),
        // A slice below the root keeps its array's slot, and deletes that array.
        (
            r#"{"a":1,"b":[10,20,30]}"#,
            "del(.b[5], .b[1:])",
            "{\"a\":1}\n",
        ),
        (
            r#"{"a":1,"b":[10,20,30]}"#,
            "del(.b[0:1], .a, .b[0])",
            "{}\n",
        ),
        (
            r#"{"x":[1],"c":9}"#,
            "del(.x[3], .[0:1], .c)",
            "{\"x\":[1,null,null,null]}\n",
        ),
        (
            r#"{"m":null,"c":9}"#,
            "del(.m[0], .[2:3], .c)",
            "{\"m\":[null]}\n",
        ),
    ] {
        assert_eq!(del(doc, filter)?, want, "{doc} | {filter}");
    }
    Ok(())
}

#[test]
fn test_a_slice_stop_keeps_the_padding_when_a_later_target_is_not_walked_in_place_4749(
) -> Result<()> {
    // A metadata reader (`line`, `tag`, `key`) is its input's slot as a `del()` target, and takes
    // the route that resolves every target first, where the stop used to be given up whenever a
    // path before it could pad: `.x[3]` was padded and then deleted.
    let doc = r#"{"x":[1],"c":9}"#;
    for (filter, want) in [
        (
            "del(.x[3], .[0:1], (.c | line))",
            "{\"x\":[1,null,null,null]}\n",
        ),
        (
            "del(.x[3], .[0:1], (.c | tag))",
            "{\"x\":[1,null,null,null]}\n",
        ),
        (
            "del(.x[3], .[0:1], (.c | key))",
            "{\"x\":[1,null,null,null]}\n",
        ),
        (
            "del(.x[3], .[0:1], .c | line)",
            "{\"x\":[1,null,null,null]}\n",
        ),
        (
            "del(.x[5], .x[3], .[0:1], (.c | line))",
            "{\"x\":[1,null,null,null,null,null]}\n",
        ),
        (
            "del(.x[3], .[0:1], (.c | line), .x[0])",
            "{\"x\":[null,null,null]}\n",
        ),
        (
            "del(.x[3], (.c | line), .[0:1])",
            "{\"x\":[1,null,null,null],\"c\":9}\n",
        ),
        (
            "del(.x[3], .[0:1], (.c | line), .[1:2])",
            "{\"x\":[1,null,null,null],\"c\":9}\n",
        ),
        (
            "del(.x[.c], .[0:1], (.c | line))",
            "{\"x\":[1,null,null,null,null,null,null,null,null,null]}\n",
        ),
        (
            "del(.x[3][0], .[0:1], (.c | line))",
            "{\"x\":[1,null,null,[null]]}\n",
        ),
        (
            "del(.x[3].k, .[0:1], (.c | line))",
            "{\"x\":[1,null,null,null]}\n",
        ),
        (
            "del(.x | .[3], .[0:1], (.c | line))",
            "{\"x\":[1,null,null,null]}\n",
        ),
        (
            "del(.x[3]?, .[0:1], (.c | line))",
            "{\"x\":[1,null,null,null]}\n",
        ),
        (
            "del((.x[3], .[0:1]), (.c | line))",
            "{\"x\":[1,null,null,null]}\n",
        ),
        (
            "del(.x[3], .[(1+1):3], (.c | line))",
            "{\"x\":[1,null,null,null]}\n",
        ),
        (
            "del(1, .x[3], .[0:1], (.c | line))",
            "{\"x\":[1,null,null,null]}\n",
        ),
        ("del(.zz[3], .[0:1], (.c | line))", "{\"x\":[1]}\n"),
        (
            "del(.x[] | select(. == 1), .[0:1], (.c | line))",
            "{\"x\":[1]}\n",
        ),
        (
            "del(.. | select(. == 1), .[0:1], (.c | line))",
            "{\"x\":[1]}\n",
        ),
    ] {
        assert_eq!(del(doc, filter)?, want, "{filter}");
    }
    for (doc, filter, want) in [
        (
            r#"{"x":[[1]],"c":9}"#,
            "del(.x[][3], .[0:1], (.c | line))",
            "{\"x\":[[1,null,null,null]]}\n",
        ),
        (
            r#"{"m":null,"c":9}"#,
            "del(.m[0], .[2:3], (.c | line))",
            "{\"m\":[null]}\n",
        ),
        (
            r#"{"m":null,"c":9}"#,
            "del(.m[], .[2:3], (.c | line))",
            "{\"m\":[]}\n",
        ),
        (
            r#"{"x":1,"c":9}"#,
            "del(.x.y, .[0:1], (.c | line))",
            "{\"x\":1}\n",
        ),
        (
            r#"{"x":"s","c":9}"#,
            "del(.x[0], .[0:1], (.c | line))",
            "{\"x\":\"s\"}\n",
        ),
        (
            "[10,20,30]",
            "del(.[5], .[0:2], (.[0] | line))",
            "[20,30,null,null,null]\n",
        ),
        (
            "[10,20,30]",
            "del(.[5], .[0:2], .[1] | tag)",
            "[10,30,null,null,null]\n",
        ),
        (
            "[10,20,30]",
            "del(.[5], .[0:2], (.[-1] | line))",
            "[10,20,30,null,null]\n",
        ),
        (
            "[10,20,30]",
            "del(.[-1], .[5], .[0:1], (.[0] | line))",
            "[20,30,null,null,null]\n",
        ),
        ("[]", "del(.[2], .[0:1], (.[0] | line))", "[null,null]\n"),
    ] {
        assert_eq!(del(doc, filter)?, want, "{doc} | {filter}");
    }
    Ok(())
}

#[test]
fn test_a_path_before_a_slice_stop_that_raises_still_raises_4749() -> Result<()> {
    // yq raises `index [-3] out of range, array size is 1` while it resolves the paths.
    let (_, code) = run_yq_stdin(
        "del(.x[-3], .[0:1], (.c | line))",
        r#"{"x":[1],"c":9}"#,
        &["-p=json", "-o=json", "-I=0"],
    )?;
    assert_ne!(code, 0);
    // A path that meets what an earlier one vivified raises in yq (`cannot index array with 'a'`),
    // before or after the stop.
    for (doc, filter) in [
        ("null", "del(.[3], .a, .[0:1], (.c | line))"),
        ("null", "del(.[3], .[-1], .[0:1], (.c | line))"),
        ("null", "del(.[3], .[1], .[0:1], (.c | line))"),
        (
            r#"{"m":null,"c":9}"#,
            "del(.m[2], .m.k, .[0:1], (.c | line))",
        ),
    ] {
        let (_, code) = run_yq_stdin(filter, doc, &["-p=json", "-o=json", "-I=0"])?;
        assert_ne!(code, 0, "{doc} | {filter}");
    }
    assert_eq!(
        del(
            r#"{"m":null,"c":9}"#,
            "del(.m[2], .m[0], .[0:1], (.c | line))"
        )?,
        "{\"m\":[null,null,null]}\n"
    );
    Ok(())
}

#[test]
fn test_a_slice_of_a_node_with_a_parent_stops_nothing_when_a_path_pads_4749() -> Result<()> {
    // Below the root, a slice of `.` keeps its node's slot, so it is no stop: yq pads `.x` and then
    // deletes `.x[3]` and `.c` as well. Under `|=` that slot is the update's own target, which goes.
    let doc = r#"{"a":{"x":[1],"c":9}}"#;
    for (filter, want) in [
        (
            ".a | del(.x[3], .[0:1], (.c | line))",
            "{\"x\":[1,null,null]}\n",
        ),
        (".a |= del(.x[3], .[0:1], .c)", "{}\n"),
    ] {
        assert_eq!(del(doc, filter)?, want, "{filter}");
    }
    Ok(())
}
