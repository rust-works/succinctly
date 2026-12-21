//! #9446: `group_by`, `unique_by` and `sort_by` over a list the filter built read their key where
//! each element stands, as `map` does over the same list. The key had no position there, so every
//! element had the same one. Every expected output was captured from yq v4.53.3.

use anyhow::Result;

use crate::run_yq_stdin_with_stderr;

const DOC: &str = "l: [{v: 3}, {v: 1}, {v: 3}]\nm: {b: 2, a: 1, c: 2}\nn: [5, 4, 6]\n";

/// The filter and yq's output.
#[rustfmt::skip]
const ROWS: &[(&str, &str)] = &[
    ("[.l[] | .v] | group_by(key) | length", "3\n"),
    ("[.l[] | .v] | unique_by(key)", "[3,1,3]\n"),
    ("[.l[] | .v] | sort_by(key == 0)", "[1,3,3]\n"),
    (".m | to_entries | unique_by(key) | length", "3\n"),
    (".m | to_entries | group_by(key == 1)", "[[{\"key\":\"b\",\"value\":2},{\"key\":\"c\",\"value\":2}],[{\"key\":\"a\",\"value\":1}]]\n"),
    (".m | to_entries | sort_by(key == 0) | map(.key)", "[\"a\",\"c\",\"b\"]\n"),
    (".l |= group_by(key)", "{\"l\":[[{\"v\":3}],[{\"v\":1}],[{\"v\":3}]],\"m\":{\"b\":2,\"a\":1,\"c\":2},\"n\":[5,4,6]}\n"),
    (".l |= unique_by(key)", "{\"l\":[{\"v\":3},{\"v\":1},{\"v\":3}],\"m\":{\"b\":2,\"a\":1,\"c\":2},\"n\":[5,4,6]}\n"),
    (".n |= sort_by(key == 0)", "{\"l\":[{\"v\":3},{\"v\":1},{\"v\":3}],\"m\":{\"b\":2,\"a\":1,\"c\":2},\"n\":[4,6,5]}\n"),
    (".n |= (map(. + 1) | sort_by(key == 0))", "{\"l\":[{\"v\":3},{\"v\":1},{\"v\":3}],\"m\":{\"b\":2,\"a\":1,\"c\":2},\"n\":[5,7,6]}\n"),
    ("[4, 6] | map(.) | group_by(key == 0)", "[[4],[6]]\n"),
    ("[4, 6] | map(.) | sort_by(key == 0)", "[6,4]\n"),
    (".n[1:] | group_by(key)", "[[4],[6]]\n"),
    (".n[1:] | unique_by(path | join(\".\"))", "[4,6]\n"),
    (".n[1:] | group_by(line)", "[[4,6]]\n"),
    (".n as $x | $x | group_by(key)", "[[5],[4],[6]]\n"),
    (".n | map(. + 1) | group_by(parent | length)", "[[6,5,7]]\n"),
    (".n | map(. + 1) | unique_by(path | length)", "[6]\n"),
    (".n | map(. + 1) | group_by(key) | .[1] | path", "[1]\n"),
    (".n | map(. + 1) | sort_by(key == 0) | .[0] | key", "0\n"),
    (".n | sort | group_by(key)", "[[4],[5],[6]]\n"),
    (".n | reverse | unique_by(key)", "[6,4,5]\n"),
    (".n | reverse | sort_by(key == 0)", "[4,5,6]\n"),
    ("[.n[] | select(. > 4)] | group_by(key)", "[[5],[6]]\n"),
    ("{\"q\": .n} | .q | group_by(key)", "[[5],[4],[6]]\n"),
    ("[[1, 2], [3]] | map(group_by(key) | length)", "[2,1]\n"),
    ("[[1, 2], [3]] | .[] | unique_by(key)", "[1,2]\n[3]\n"),
    (".n | map(. + 1) | group_by(select(key == 0) | key)", "[[6],[5,7]]\n"),
    (".n | map(. + 1) | sort_by(key, .)", "[6,5,7]\n"),
    (".n | map(. + 1) | group_by(key | tostring)", "[[6],[5],[7]]\n"),
    (".n | sort_by(key == 0)", "[4,6,5]\n"),
    ("[.n[] | . + 1] | group_by(. > 5)", "[[6,7],[5]]\n"),
];

/// The filter and yq's error.
#[rustfmt::skip]
const ERRORS: &[(&str, &str)] = &[
    (".zz | group_by(key)", "only arrays are supported for group by"),
    (".m | map_values(. + 1) | group_by(key)", "only arrays are supported for group by"),
    ("[.l[] | .v] | group_by(error(\"no\"), key)", "no"),
    ("[.l[] | .v] | sort_by(key, error(\"no\"))", "no"),
];

#[test]
fn a_by_key_filter_reads_the_position_of_a_built_element_9446() -> Result<()> {
    let mut wrong = Vec::new();
    for (filter, expected) in ROWS {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, DOC, &["-o=json", "-I=0"])?;
        if (stdout.as_str(), code) != (*expected, 0) {
            wrong.push(format!(
                "{filter}\n  yq:   {expected:?}\n  ours: {stdout:?} ({code}) {stderr}"
            ));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    Ok(())
}

#[test]
fn a_by_key_filter_over_a_built_value_still_raises_9446() -> Result<()> {
    for (filter, expected) in ERRORS {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, DOC, &["-o=json", "-I=0"])?;
        assert_eq!((stdout.as_str(), code), ("", 1), "{filter}: {stderr}");
        assert!(stderr.contains(expected), "{filter}: {stderr}");
    }
    Ok(())
}
