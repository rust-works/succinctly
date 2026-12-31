//! #9967: a list of keys written by `=` keeps each key's quoting, tag and comments (yq v4.53.3).

use crate::run_yq_stdin;
use anyhow::Result;

#[test]
fn a_written_list_of_keys_keeps_key_presentation_9967() -> Result<()> {
    for (filter, doc, want) in [
        (
            ".k = [.m[] | key]",
            "m:\n  \"y\": 1\n  'z': 2 # zz\n",
            "m:\n  \"y\": 1\n  'z': 2 # zz\nk:\n  - \"y\"\n  - 'z'\n",
        ),
        (
            ".k = ([.m[] | (key)])",
            "m:\n  \"y\": 1\n  'z': 2 # zz\n",
            "m:\n  \"y\": 1\n  'z': 2 # zz\nk:\n  - \"y\"\n  - 'z'\n",
        ),
        (
            ".a.b = [.m[] | key]",
            "m:\n  \"y\": 1\n  'z': 2 # zz\n",
            "m:\n  \"y\": 1\n  'z': 2 # zz\na:\n  b:\n    - \"y\"\n    - 'z'\n",
        ),
        (
            "(.k, .l) = [.m[] | key]",
            "m:\n  \"y\": 1\n  'z': 2 # zz\n",
            "m:\n  \"y\": 1\n  'z': 2 # zz\nk:\n  - \"y\"\n  - 'z'\nl:\n  - \"y\"\n  - 'z'\n",
        ),
        (
            ".k = [.m[] | key] | .j = 1",
            "m:\n  \"y\": 1\n  'z': 2 # zz\n",
            "m:\n  \"y\": 1\n  'z': 2 # zz\nk:\n  - \"y\"\n  - 'z'\nj: 1\n",
        ),
        (
            ".k = [.m[] | key] | del(.m)",
            "m:\n  \"y\": 1\n  'z': 2 # zz\n",
            "k:\n  - \"y\"\n  - 'z'\n",
        ),
        (
            ".k = [.m[] | key]",
            "m:\n  \"y\": 1\n  'z': 2 # zz\nk: old # tc\n",
            "m:\n  \"y\": 1\n  'z': 2 # zz\nk:\n  - \"y\"\n  - 'z'\n",
        ),
        (
            ".k = [.m[] | key]",
            "m:\n  \"y\": 1\n  'z': 2 # zz\nk: [a] # tc\n",
            "m:\n  \"y\": 1\n  'z': 2 # zz\nk: [\"y\", 'z'] # tc\n",
        ),
        (
            ".m = [.m[] | key]",
            "m:\n  \"y\": 1\n",
            "m:\n  - \"y\"\n",
        ),
        (
            ".k = [.a.m[] | key]",
            "a:\n  m:\n    \"y\": 1\n",
            "a:\n  m:\n    \"y\": 1\nk:\n  - \"y\"\n",
        ),
        (
            ".k = [.m[] | key]",
            "m:\n  # h1\n  \"y\": 1 # ly\n  # h2\n  z: 2\n  # f\nn: 0\n",
            "m:\n  # h1\n  \"y\": 1 # ly\n  # h2\n  z: 2\n  # f\nn: 0\nk:\n  # h1\n  - \"y\"\n  # h2\n  - z\n  # f\n",
        ),
        (
            ".k = [.m[] | key]",
            "m: {\"y\": 1, 'z': 2}\n",
            "m: {\"y\": 1, 'z': 2}\nk:\n  - \"y\"\n  - 'z'\n",
        ),
        (
            ".k = [.m[] | key]",
            "m:\n  !!str 1: a\n  !foo q: b\n",
            "m:\n  !!str 1: a\n  !foo q: b\nk:\n  - !!str 1\n  - !foo q\n",
        ),
        (
            ".k = [.[] | key]",
            "\"a\": 1 # ca\n'b': 3\n!!str 1: 4\n# foot\nc: 5\n",
            "\"a\": 1 # ca\n'b': 3\n!!str 1: 4\n# foot\nc: 5\nk:\n  - \"a\"\n  - 'b'\n  - !!str 1\n  # foot\n  - c\n  - k\n",
        ),
    ] {
        let (out, code) = run_yq_stdin(filter, doc, &[])?;
        assert_eq!((out.as_str(), code), (want, 0), "{filter}");
    }
    Ok(())
}

/// A later write of the listing's target leaves what that write puts there, without the keys'
/// quoting.
#[test]
fn a_later_write_over_the_list_of_keys_is_plain_9967() -> Result<()> {
    let doc = "m:\n  \"y\": 1\n  'z': 2\n";
    let want = "m:\n  \"y\": 1\n  'z': 2\nk:\n  - y\n  - z\n";
    for filter in [
        ".k = [.m[] | key] | .k = [\"y\",\"z\"]",
        ".k = [.m[] | key] | .k |= [\"y\",\"z\"]",
        ".k = [.m[] | key] | del(.k) | .k = [\"y\",\"z\"]",
    ] {
        let (out, code) = run_yq_stdin(filter, doc, &[])?;
        assert_eq!((out.as_str(), code), (want, 0), "{filter}");
    }
    Ok(())
}
