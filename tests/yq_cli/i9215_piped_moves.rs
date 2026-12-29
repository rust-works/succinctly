//! #9215: a pipe with an append or a `del` of a sequence item (`.n += 1 | del(.d[0])`, `.n = 1 | .d += [6]`)
//! keeps the text of the mis-tagged `!!bool` and `!!null` scalars no stage writes. Every row was
//! captured from yq v4.53.3.
use crate::run_yq_stdin_with_stderr;
use anyhow::Result;

const FLOW: &str = "n: 0\nd: [!!null a, null, !!null b, !!bool c]\nz: !!null z1\n";
const BLOCK: &str = "n: 0 # cn\nd:\n  - !!null a # ca\n  - null # cp\n  - !!null b # cb\n  - k: !!bool c # cc\n    j: 1\nz: !!null z1 # cz\n";
const INT_KEY: &str = "m: {1: !!null zzz}\nd: [1, 2]\n";

#[test]
fn a_pipe_that_moves_or_appends_items_keeps_tagged_text_9215() -> Result<()> {
    #[rustfmt::skip]
    let rows: &[(&str, &str, &str)] = &[
        (FLOW, ".n += 1 | del(.d[0])", "n: 1\nd: [null, !!null b, !!bool c]\nz: !!null z1\n"),
        (FLOW, "del(.d[0]) | .n += 1", "n: 1\nd: [null, !!null b, !!bool c]\nz: !!null z1\n"),
        (FLOW, ".n += 1 | del(.d[0], .d[2])", "n: 1\nd: [null, !!bool c]\nz: !!null z1\n"),
        (FLOW, ".n += 1 | del(.d[-1])", "n: 1\nd: [!!null a, null, !!null b]\nz: !!null z1\n"),
        (FLOW, ".n += 1 | del(.d[\"0x0\"])", "n: 1\nd: [null, !!null b, !!bool c]\nz: !!null z1\n"),
        (FLOW, ".n += 1 | del(.d[] | select(. == null))", "n: 1\nd: [!!bool c]\nz: !!null z1\n"),
        (FLOW, ".n -= 1 | del(.d[1])", "n: -1\nd: [!!null a, !!null b, !!bool c]\nz: !!null z1\n"),
        (FLOW, ".n = 1 | .d += [null]", "n: 1\nd: [!!null a, null, !!null b, !!bool c, null]\nz: !!null z1\n"),
        (FLOW, ".d += [.z] | .z = 5", "n: 0\nd: [!!null a, null, !!null b, !!bool c, !!null z1]\nz: 5\n"),
        (FLOW, ".n = 1 | .d = .d + [null]", "n: 1\nd: [!!null a, null, !!null b, !!bool c, null]\nz: !!null z1\n"),
        (FLOW, ".n = 1 | .d |= . + [null, false]", "n: 1\nd: [!!null a, null, !!null b, !!bool c, null, false]\nz: !!null z1\n"),
        (FLOW, ".n *= 2 | del(.d[1])", "n: 0\nd: [!!null a, !!null b, !!bool c]\nz: !!null z1\n"),
        (FLOW, ".n += 1 | del(.d[1]) | .z = \"x\"", "n: 1\nd: [!!null a, !!null b, !!bool c]\nz: x\n"),
        (FLOW, ".z = null | .d += [.z]", "n: 0\nd: [!!null a, null, !!null b, !!bool c, !!null null]\nz: !!null null\n"),
        (FLOW, ".d += [.d[0]] | .z = 1", "n: 0\nd: [!!null a, null, !!null b, !!bool c, !!null a]\nz: 1\n"),
        (FLOW, ".d += [5] | del(.z)", "n: 0\nd: [!!null a, null, !!null b, !!bool c, 5]\n"),
        (FLOW, ".n += 1 | del(.d[1:])", "n: 1\nz: !!null z1\n"),
        (FLOW, ".x.y += 1 | del(.d[0])", "n: 0\nd: [null, !!null b, !!bool c]\nz: !!null z1\nx:\n  y: 1\n"),
        (BLOCK, ".n += 1 | del(.d[0])", "n: 1 # cn\nd:\n  - null # cp\n  - !!null b # cb\n  - k: !!bool c # cc\n    j: 1\nz: !!null z1 # cz\n"),
        (BLOCK, "del(.d[0]) | .n += 1", "n: 1 # cn\nd:\n  - null # cp\n  - !!null b # cb\n  - k: !!bool c # cc\n    j: 1\nz: !!null z1 # cz\n"),
        (BLOCK, ".n += 1 | del(.d[0], .d[2])", "n: 1 # cn\nd:\n  - null # cp\n  - k: !!bool c # cc\n    j: 1\nz: !!null z1 # cz\n"),
        (BLOCK, ".n += 1 | del(.d[-1])", "n: 1 # cn\nd:\n  - !!null a # ca\n  - null # cp\n  - !!null b # cb\nz: !!null z1 # cz\n"),
        (BLOCK, ".n += 1 | del(.d[\"0x0\"])", "n: 1 # cn\nd:\n  - null # cp\n  - !!null b # cb\n  - k: !!bool c # cc\n    j: 1\nz: !!null z1 # cz\n"),
        (BLOCK, ".n += 1 | del(.d[] | select(. == null))", "n: 1 # cn\nd:\n  - k: !!bool c # cc\n    j: 1\nz: !!null z1 # cz\n"),
        (BLOCK, ".n -= 1 | del(.d[1])", "n: -1 # cn\nd:\n  - !!null a # ca\n  - !!null b # cb\n  - k: !!bool c # cc\n    j: 1\nz: !!null z1 # cz\n"),
        (BLOCK, ".n = 1 | .d += [null]", "n: 1 # cn\nd:\n  - !!null a # ca\n  - null # cp\n  - !!null b # cb\n  - k: !!bool c # cc\n    j: 1\n  - null\nz: !!null z1 # cz\n"),
        (BLOCK, ".d += [.z] | .z = 5", "n: 0 # cn\nd:\n  - !!null a # ca\n  - null # cp\n  - !!null b # cb\n  - k: !!bool c # cc\n    j: 1\n  - !!null z1 # cz\nz: 5 # cz\n"),
        (BLOCK, ".n = 1 | .d = .d + [null]", "n: 1 # cn\nd:\n  - !!null a # ca\n  - null # cp\n  - !!null b # cb\n  - k: !!bool c # cc\n    j: 1\n  - null\nz: !!null z1 # cz\n"),
        (BLOCK, ".n = 1 | .d |= . + [null, false]", "n: 1 # cn\nd:\n  - !!null a # ca\n  - null # cp\n  - !!null b # cb\n  - k: !!bool c # cc\n    j: 1\n  - null\n  - false\nz: !!null z1 # cz\n"),
        (INT_KEY, ".m[1] = null | del(.d[0])", "m: {1: !!null null}\nd: [2]\n"),
    ];
    for &(doc, filter, expected) in rows {
        let res = run_yq_stdin_with_stderr(filter, doc, &[])?;
        assert_eq!(
            res,
            (expected.into(), String::new(), 0),
            "{filter} on {doc:?}"
        );
    }
    Ok(())
}
