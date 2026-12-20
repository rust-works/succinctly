//! #9290: a comma of write targets whose first member stepped to a missing node and then
//! selected nothing (`((.x.zz | select(false)), .y) |= null`) did not create that node, where yq
//! creates it as it walks. With a `tag` selection of a plain timestamp the same comma also lost the
//! node, or stopped on `Cannot iterate over null`. Every expected output was captured from yq
//! v4.53.3.

use anyhow::Result;

use crate::run_yq_stdin_with_stderr;

const PLAIN: &str = "x: {a: s, b: t}\ny: 1\n";
const TIMESTAMP: &str = "x: {a: 2001-12-14, b: s}\ny: 1\n";

/// (filter, stdout).
#[rustfmt::skip]
const PLAIN_ROWS: &[(&str, &str)] = &[
    ("((.x.zz | select(false)), .y) |= null", "{\"x\":{\"a\":\"s\",\"b\":\"t\",\"zz\":null},\"y\":null}\n"),
    ("((.x.zz | select(false)), .y) = 9", "{\"x\":{\"a\":\"s\",\"b\":\"t\",\"zz\":null},\"y\":9}\n"),
    ("((.x.zz | select(. == 5)), .y) |= 3", "{\"x\":{\"a\":\"s\",\"b\":\"t\",\"zz\":null},\"y\":3}\n"),
    ("((.x.zz | select(false)), .y) += 1", "{\"x\":{\"a\":\"s\",\"b\":\"t\",\"zz\":null},\"y\":2}\n"),
    ("((.x.zz | select(false)), .y) style=\"double\"", "{\"x\":{\"a\":\"s\",\"b\":\"t\",\"zz\":null},\"y\":1}\n"),
    ("((.x.zz | select(false) | .k), .y) |= 7", "{\"x\":{\"a\":\"s\",\"b\":\"t\",\"zz\":null},\"y\":7}\n"),
    ("((.x.q[] | select(false)), .y) |= 1", "{\"x\":{\"a\":\"s\",\"b\":\"t\",\"q\":[]},\"y\":1}\n"),
    ("(.y, (.x.zz | select(false))) |= 7", "{\"x\":{\"a\":\"s\",\"b\":\"t\",\"zz\":null},\"y\":7}\n"),
    ("((.zz | select(false)), .x.a, (.ww | select(false))) |= 7", "{\"x\":{\"a\":7,\"b\":\"t\"},\"y\":1,\"zz\":null,\"ww\":null}\n"),
];

/// (filter, stdout).
#[rustfmt::skip]
const TIMESTAMP_ROWS: &[(&str, &str)] = &[
    ("((.x.zz | select(tag == \"!!timestamp\")), (.y | select(tag == \"!!timestamp\"))) |= null", "{\"x\":{\"a\":\"2001-12-14\",\"b\":\"s\",\"zz\":null},\"y\":1}\n"),
    ("((.x.q[] | select(tag == \"!!timestamp\")), (.y | select(tag == \"!!timestamp\"))) |= 1", "{\"x\":{\"a\":\"2001-12-14\",\"b\":\"s\",\"q\":[]},\"y\":1}\n"),
    ("((.x.zz | select(tag == \"!!timestamp\")), .y) |= null", "{\"x\":{\"a\":\"2001-12-14\",\"b\":\"s\",\"zz\":null},\"y\":null}\n"),
    ("((.x.zz | select(tag == \"!!timestamp\")), (.x.a | select(tag == \"!!timestamp\"))) |= null", "{\"x\":{\"a\":null,\"b\":\"s\",\"zz\":null},\"y\":1}\n"),
    ("((.x.zz | select(tag == \"!!timestamp\")), .x.a | select(tag == \"!!timestamp\")) |= null", "{\"x\":{\"a\":null,\"b\":\"s\",\"zz\":null},\"y\":1}\n"),
    ("((.x.zz | select(tag == \"!!timestamp\")), (.y | select(tag == \"!!timestamp\"))) = null", "{\"x\":{\"a\":\"2001-12-14\",\"b\":\"s\",\"zz\":null},\"y\":1}\n"),
    ("((.x.zz | select(tag == \"!!timestamp\")), (.x[] | select(tag == \"!!timestamp\"))) |= \"w\"", "{\"x\":{\"a\":\"w\",\"b\":\"s\",\"zz\":null},\"y\":1}\n"),
];

#[test]
fn a_dropped_first_member_still_creates_its_node_9290() -> Result<()> {
    for (input, rows) in [(PLAIN, PLAIN_ROWS), (TIMESTAMP, TIMESTAMP_ROWS)] {
        for (filter, expected) in rows {
            let (stdout, stderr, code) =
                run_yq_stdin_with_stderr(filter, input, &["-o=json", "-I=0"])?;
            assert_eq!(
                (stdout.as_str(), code),
                (*expected, 0),
                "{filter}: {stderr}"
            );
        }
    }
    Ok(())
}
