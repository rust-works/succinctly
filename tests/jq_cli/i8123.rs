//! #8123: after a byte-order mark that breaks off, a `--seq` stream's last record is read as jq
//! 1.8.2 reads it, wipe included. jq 1.7.1 ends the stream at an empty record first in its last
//! buffer (#2998); the profile reads on, as jq 1.8.2 does (#7718), but jq 1.8.2 reads on because its
//! last buffer is the empty read after that one, whose `jv_parser_next` begins with `parser_reset`
//! after a broken mark: the record the buffer leaves open is wiped and the end of input reports
//! nothing. The reader model took the reading and not the wipe, so `--seq --stream` (since #8113)
//! and the windowed `--seq` routes printed a record, or warned of one, that neither release does.
//!
//! Every row was captured from `/usr/bin/jq` 1.7.1 and `/opt/homebrew/bin/jq` 1.8.2: where they agree,
//! their answer; where the #7718 exception applies (no mark, `b`, or a mark and a last record that
//! completes, `g`), jq 1.8.2's; where jq 1.7.1 reads the record itself (no RS, `c`), jq 1.7.1's. Each
//! stream is read as a file and through a pipe, as it is and behind 3,000 (file) or 40,000 (pipe)
//! records, so that the windowed `--seq` routes read it too. Since #7987's step 10a the routes that
//! read a `--seq` stream whole, `-s` and `-n -s` included, read through the model too, so the rows
//! where jq 1.7.1 reads the record itself (`c` under `-c` and `-n`, and every stream under `-s`,
//! whose loop reads on past an empty record in jq 1.7.1 as well) are jq 1.7.1's.

use anyhow::Result;

use crate::{spawn_with_signal_retry, succinctly_bin};

/// The streams, by name; a number behind it is how many records come after the mark.
fn stream(name: &str, records: usize) -> Vec<u8> {
    let base: &[u8] = match name {
        "a" => b"\xef\xbb\x1e1\n\x1e2",
        "b" => b"\x1e1\n\x1e2",
        "c" => b"\xef\xbb1 2",
        "d" => b"\xef\xbb\x1e[1]\n\x1e{\"a\":",
        "e" => b"\xef\xbb\x1e1\n\x1e2\n",
        "f" => b"\xef\xbb\x1e[1]\n\x1e\"ab",
        "g" => b"\xef\x1e1\n\x1e[1,2]",
        _ => unreachable!("a stream of the table"),
    };
    let cut = if base.starts_with(b"\xef\xbb") {
        2
    } else {
        usize::from(base.starts_with(b"\xef"))
    };
    let mut out = base[..cut].to_vec();
    for i in 0..records {
        out.extend_from_slice(format!("\x1e{{\"id\":{i}}}\n").as_bytes());
    }
    out.extend_from_slice(&base[cut..]);
    out
}

/// (stream, records before it, through a pipe, arguments, stdout, stderr, status).
type Row = (
    &'static str,
    usize,
    bool,
    &'static [&'static str],
    &'static str,
    &'static str,
    i32,
);

#[rustfmt::skip]
static ROWS: &[Row] = &[
    // releases agree
    ("a", 0, false, &["--seq", "-c", "select(type != \"object\")"], "\u{1e}1\n", "", 0),
    // releases agree
    ("a", 0, true, &["--seq", "-c", "select(type != \"object\")"], "\u{1e}1\n", "", 0),
    // releases agree
    ("a", 0, false, &["--seq", "--stream", "-c", "select(.[0][0] != \"id\")"], "\u{1e}[[],1]\n", "", 0),
    // releases agree
    ("a", 0, true, &["--seq", "--stream", "-c", "select(.[0][0] != \"id\")"], "\u{1e}[[],1]\n", "", 0),
    // releases agree
    ("a", 0, false, &["--seq", "-n", "-c", "[inputs] | [length, .[-2:]]"], "\u{1e}[1,[1]]\n", "", 0),
    // releases agree
    ("a", 0, true, &["--seq", "-n", "-c", "[inputs] | [length, .[-2:]]"], "\u{1e}[1,[1]]\n", "", 0),
    // releases agree
    ("a", 0, false, &["--seq", "--stream", "-n", "-c", "[inputs] | [length, .[-2:]]"], "\u{1e}[1,[[[],1]]]\n", "", 0),
    // releases agree
    ("a", 0, true, &["--seq", "--stream", "-n", "-c", "[inputs] | [length, .[-2:]]"], "\u{1e}[1,[[[],1]]]\n", "", 0),
    // releases agree
    ("a", 0, false, &["--seq", "--stream-errors", "-c", "select((.[0] | type) == \"string\" or .[0][0] != \"id\")"], "\u{1e}[[],1]\n", "", 0),
    // releases agree
    ("a", 0, true, &["--seq", "--stream-errors", "-c", "select((.[0] | type) == \"string\" or .[0][0] != \"id\")"], "\u{1e}[[],1]\n", "", 0),
    // jq 1.7.1; jq 1.8.2 differs
    ("a", 0, false, &["--seq", "-s", "-c", "[length, .[-2:]]"], "\u{1e}[1,[1]]\n", "jq: ignoring parse error: Potentially truncated top-level numeric value at EOF at line 2, column 2\n", 0),
    // jq 1.7.1; jq 1.8.2 differs
    ("a", 0, true, &["--seq", "-s", "-c", "[length, .[-2:]]"], "\u{1e}[1,[1]]\n", "jq: ignoring parse error: Potentially truncated top-level numeric value at EOF at line 2, column 2\n", 0),
    // jq 1.7.1; jq 1.8.2 differs
    ("a", 0, false, &["--seq", "-n", "-s", "-c", "[inputs] | [length, .[0][-2:]]"], "", "jq: error (at m.seq:1): Potentially truncated top-level numeric value at EOF at line 2, column 2\n", 5),
    // jq 1.7.1; jq 1.8.2 differs
    ("a", 0, true, &["--seq", "-n", "-s", "-c", "[inputs] | [length, .[0][-2:]]"], "", "jq: error (at <stdin>:1): Potentially truncated top-level numeric value at EOF at line 2, column 2\n", 5),
    // releases agree
    ("a", 3000, false, &["--seq", "-c", "select(type != \"object\")"], "\u{1e}1\n", "", 0),
    // releases agree
    ("a", 3000, false, &["--seq", "--stream", "-c", "select(.[0][0] != \"id\")"], "\u{1e}[[],1]\n", "", 0),
    // releases agree
    ("a", 3000, false, &["--seq", "-n", "-c", "[inputs] | [length, .[-2:]]"], "\u{1e}[3001,[{\"id\":2999},1]]\n", "", 0),
    // releases agree
    ("a", 3000, false, &["--seq", "--stream", "-n", "-c", "[inputs] | [length, .[-2:]]"], "\u{1e}[3001,[[[\"id\"],2999],[[],1]]]\n", "", 0),
    // releases agree
    ("a", 3000, false, &["--seq", "--stream-errors", "-c", "select((.[0] | type) == \"string\" or .[0][0] != \"id\")"], "\u{1e}[[],1]\n", "", 0),
    // jq 1.7.1; jq 1.8.2 differs
    ("a", 3000, false, &["--seq", "-s", "-c", "[length, .[-2:]]"], "\u{1e}[3001,[{\"id\":2999},1]]\n", "jq: ignoring parse error: Potentially truncated top-level numeric value at EOF at line 3002, column 2\n", 0),
    // jq 1.7.1; jq 1.8.2 differs
    ("a", 3000, false, &["--seq", "-n", "-s", "-c", "[inputs] | [length, .[0][-2:]]"], "", "jq: error (at m.seq:3001): Potentially truncated top-level numeric value at EOF at line 3002, column 2\n", 5),
    // releases agree
    ("a", 40000, true, &["--seq", "-c", "select(type != \"object\")"], "\u{1e}1\n", "", 0),
    // releases agree
    ("a", 40000, true, &["--seq", "--stream", "-c", "select(.[0][0] != \"id\")"], "\u{1e}[[],1]\n", "", 0),
    // releases agree
    ("a", 40000, true, &["--seq", "-n", "-c", "[inputs] | [length, .[-2:]]"], "\u{1e}[40001,[{\"id\":39999},1]]\n", "", 0),
    // releases agree
    ("a", 40000, true, &["--seq", "--stream", "-n", "-c", "[inputs] | [length, .[-2:]]"], "\u{1e}[40001,[[[\"id\"],39999],[[],1]]]\n", "", 0),
    // releases agree
    ("a", 40000, true, &["--seq", "--stream-errors", "-c", "select((.[0] | type) == \"string\" or .[0][0] != \"id\")"], "\u{1e}[[],1]\n", "", 0),
    // jq 1.7.1; jq 1.8.2 differs
    ("a", 40000, true, &["--seq", "-s", "-c", "[length, .[-2:]]"], "\u{1e}[40001,[{\"id\":39999},1]]\n", "jq: ignoring parse error: Potentially truncated top-level numeric value at EOF at line 40002, column 2\n", 0),
    // jq 1.7.1; jq 1.8.2 differs
    ("a", 40000, true, &["--seq", "-n", "-s", "-c", "[inputs] | [length, .[0][-2:]]"], "", "jq: error (at <stdin>:40001): Potentially truncated top-level numeric value at EOF at line 40002, column 2\n", 5),
    // jq 1.8.2 (#7718)
    ("b", 0, false, &["--seq", "-c", "select(type != \"object\")"], "\u{1e}1\n", "jq: ignoring parse error: Potentially truncated top-level numeric value at EOF at line 2, column 2\n", 0),
    // jq 1.8.2 (#7718)
    ("b", 0, true, &["--seq", "-c", "select(type != \"object\")"], "\u{1e}1\n", "jq: ignoring parse error: Potentially truncated top-level numeric value at EOF at line 2, column 2\n", 0),
    // jq 1.8.2 (#7718)
    ("b", 0, false, &["--seq", "--stream", "-c", "select(.[0][0] != \"id\")"], "\u{1e}[[],1]\n\u{1e}[[],2]\n", "", 0),
    // jq 1.8.2 (#7718)
    ("b", 0, true, &["--seq", "--stream", "-c", "select(.[0][0] != \"id\")"], "\u{1e}[[],1]\n\u{1e}[[],2]\n", "", 0),
    // jq 1.8.2 (#7718)
    ("b", 0, false, &["--seq", "-n", "-c", "[inputs] | [length, .[-2:]]"], "", "jq: error (at m.seq:1): Potentially truncated top-level numeric value at EOF at line 2, column 2\n", 5),
    // jq 1.8.2 (#7718)
    ("b", 0, true, &["--seq", "-n", "-c", "[inputs] | [length, .[-2:]]"], "", "jq: error (at <stdin>:1): Potentially truncated top-level numeric value at EOF at line 2, column 2\n", 5),
    // jq 1.8.2 (#7718)
    ("b", 0, false, &["--seq", "--stream", "-n", "-c", "[inputs] | [length, .[-2:]]"], "\u{1e}[2,[[[],1],[[],2]]]\n", "", 0),
    // jq 1.8.2 (#7718)
    ("b", 0, true, &["--seq", "--stream", "-n", "-c", "[inputs] | [length, .[-2:]]"], "\u{1e}[2,[[[],1],[[],2]]]\n", "", 0),
    // jq 1.8.2 (#7718)
    ("b", 0, false, &["--seq", "--stream-errors", "-c", "select((.[0] | type) == \"string\" or .[0][0] != \"id\")"], "\u{1e}[[],1]\n\u{1e}[[],2]\n", "", 0),
    // jq 1.8.2 (#7718)
    ("b", 0, true, &["--seq", "--stream-errors", "-c", "select((.[0] | type) == \"string\" or .[0][0] != \"id\")"], "\u{1e}[[],1]\n\u{1e}[[],2]\n", "", 0),
    // releases agree
    ("b", 0, false, &["--seq", "-s", "-c", "[length, .[-2:]]"], "\u{1e}[1,[1]]\n", "jq: ignoring parse error: Potentially truncated top-level numeric value at EOF at line 2, column 2\n", 0),
    // releases agree
    ("b", 0, true, &["--seq", "-s", "-c", "[length, .[-2:]]"], "\u{1e}[1,[1]]\n", "jq: ignoring parse error: Potentially truncated top-level numeric value at EOF at line 2, column 2\n", 0),
    // releases agree
    ("b", 0, false, &["--seq", "-n", "-s", "-c", "[inputs] | [length, .[0][-2:]]"], "", "jq: error (at m.seq:1): Potentially truncated top-level numeric value at EOF at line 2, column 2\n", 5),
    // releases agree
    ("b", 0, true, &["--seq", "-n", "-s", "-c", "[inputs] | [length, .[0][-2:]]"], "", "jq: error (at <stdin>:1): Potentially truncated top-level numeric value at EOF at line 2, column 2\n", 5),
    // jq 1.8.2 (#7718)
    ("b", 3000, false, &["--seq", "-c", "select(type != \"object\")"], "\u{1e}1\n", "jq: ignoring parse error: Potentially truncated top-level numeric value at EOF at line 3002, column 2\n", 0),
    // jq 1.8.2 (#7718)
    ("b", 3000, false, &["--seq", "--stream", "-c", "select(.[0][0] != \"id\")"], "\u{1e}[[],1]\n\u{1e}[[],2]\n", "", 0),
    // jq 1.8.2 (#7718)
    ("b", 3000, false, &["--seq", "-n", "-c", "[inputs] | [length, .[-2:]]"], "", "jq: error (at m.seq:3001): Potentially truncated top-level numeric value at EOF at line 3002, column 2\n", 5),
    // jq 1.8.2 (#7718)
    ("b", 3000, false, &["--seq", "--stream", "-n", "-c", "[inputs] | [length, .[-2:]]"], "\u{1e}[6002,[[[],1],[[],2]]]\n", "", 0),
    // jq 1.8.2 (#7718)
    ("b", 3000, false, &["--seq", "--stream-errors", "-c", "select((.[0] | type) == \"string\" or .[0][0] != \"id\")"], "\u{1e}[[],1]\n\u{1e}[[],2]\n", "", 0),
    // releases agree
    ("b", 3000, false, &["--seq", "-s", "-c", "[length, .[-2:]]"], "\u{1e}[3001,[{\"id\":2999},1]]\n", "jq: ignoring parse error: Potentially truncated top-level numeric value at EOF at line 3002, column 2\n", 0),
    // releases agree
    ("b", 3000, false, &["--seq", "-n", "-s", "-c", "[inputs] | [length, .[0][-2:]]"], "", "jq: error (at m.seq:3001): Potentially truncated top-level numeric value at EOF at line 3002, column 2\n", 5),
    // jq 1.8.2 (#7718)
    ("b", 40000, true, &["--seq", "-c", "select(type != \"object\")"], "\u{1e}1\n", "jq: ignoring parse error: Potentially truncated top-level numeric value at EOF at line 40002, column 2\n", 0),
    // jq 1.8.2 (#7718)
    ("b", 40000, true, &["--seq", "--stream", "-c", "select(.[0][0] != \"id\")"], "\u{1e}[[],1]\n\u{1e}[[],2]\n", "", 0),
    // jq 1.8.2 (#7718)
    ("b", 40000, true, &["--seq", "-n", "-c", "[inputs] | [length, .[-2:]]"], "", "jq: error (at <stdin>:40001): Potentially truncated top-level numeric value at EOF at line 40002, column 2\n", 5),
    // jq 1.8.2 (#7718)
    ("b", 40000, true, &["--seq", "--stream", "-n", "-c", "[inputs] | [length, .[-2:]]"], "\u{1e}[80002,[[[],1],[[],2]]]\n", "", 0),
    // jq 1.8.2 (#7718)
    ("b", 40000, true, &["--seq", "--stream-errors", "-c", "select((.[0] | type) == \"string\" or .[0][0] != \"id\")"], "\u{1e}[[],1]\n\u{1e}[[],2]\n", "", 0),
    // releases agree
    ("b", 40000, true, &["--seq", "-s", "-c", "[length, .[-2:]]"], "\u{1e}[40001,[{\"id\":39999},1]]\n", "jq: ignoring parse error: Potentially truncated top-level numeric value at EOF at line 40002, column 2\n", 0),
    // releases agree
    ("b", 40000, true, &["--seq", "-n", "-s", "-c", "[inputs] | [length, .[0][-2:]]"], "", "jq: error (at <stdin>:40001): Potentially truncated top-level numeric value at EOF at line 40002, column 2\n", 5),
    // jq 1.7.1; jq 1.8.2 differs
    ("c", 0, false, &["--seq", "-c", "select(type != \"object\")"], "\u{1e}1\n", "jq: ignoring parse error: Potentially truncated top-level numeric value at EOF at line 1, column 3\n", 0),
    // jq 1.7.1; jq 1.8.2 differs
    ("c", 0, true, &["--seq", "-c", "select(type != \"object\")"], "\u{1e}1\n", "jq: ignoring parse error: Potentially truncated top-level numeric value at EOF at line 1, column 3\n", 0),
    // jq 1.7.1; jq 1.8.2 differs
    ("c", 0, false, &["--seq", "--stream", "-c", "select(.[0][0] != \"id\")"], "\u{1e}[[],1]\n\u{1e}[[],2]\n", "", 0),
    // jq 1.7.1; jq 1.8.2 differs
    ("c", 0, true, &["--seq", "--stream", "-c", "select(.[0][0] != \"id\")"], "\u{1e}[[],1]\n\u{1e}[[],2]\n", "", 0),
    // jq 1.7.1; jq 1.8.2 differs
    ("c", 0, false, &["--seq", "-n", "-c", "[inputs] | [length, .[-2:]]"], "", "jq: error (at m.seq:0): Potentially truncated top-level numeric value at EOF at line 1, column 3\n", 5),
    // jq 1.7.1; jq 1.8.2 differs
    ("c", 0, true, &["--seq", "-n", "-c", "[inputs] | [length, .[-2:]]"], "", "jq: error (at <stdin>:0): Potentially truncated top-level numeric value at EOF at line 1, column 3\n", 5),
    // jq 1.7.1; jq 1.8.2 differs
    ("c", 0, false, &["--seq", "--stream", "-n", "-c", "[inputs] | [length, .[-2:]]"], "\u{1e}[2,[[[],1],[[],2]]]\n", "", 0),
    // jq 1.7.1; jq 1.8.2 differs
    ("c", 0, true, &["--seq", "--stream", "-n", "-c", "[inputs] | [length, .[-2:]]"], "\u{1e}[2,[[[],1],[[],2]]]\n", "", 0),
    // jq 1.7.1; jq 1.8.2 differs
    ("c", 0, false, &["--seq", "--stream-errors", "-c", "select((.[0] | type) == \"string\" or .[0][0] != \"id\")"], "\u{1e}[[],1]\n\u{1e}[[],2]\n", "", 0),
    // jq 1.7.1; jq 1.8.2 differs
    ("c", 0, true, &["--seq", "--stream-errors", "-c", "select((.[0] | type) == \"string\" or .[0][0] != \"id\")"], "\u{1e}[[],1]\n\u{1e}[[],2]\n", "", 0),
    // jq 1.7.1; jq 1.8.2 differs
    ("c", 0, false, &["--seq", "-s", "-c", "[length, .[-2:]]"], "\u{1e}[1,[1]]\n", "jq: ignoring parse error: Potentially truncated top-level numeric value at EOF at line 1, column 3\n", 0),
    // jq 1.7.1; jq 1.8.2 differs
    ("c", 0, true, &["--seq", "-s", "-c", "[length, .[-2:]]"], "\u{1e}[1,[1]]\n", "jq: ignoring parse error: Potentially truncated top-level numeric value at EOF at line 1, column 3\n", 0),
    // jq 1.7.1; jq 1.8.2 differs
    ("c", 0, false, &["--seq", "-n", "-s", "-c", "[inputs] | [length, .[0][-2:]]"], "", "jq: error (at m.seq:0): Potentially truncated top-level numeric value at EOF at line 1, column 3\n", 5),
    // jq 1.7.1; jq 1.8.2 differs
    ("c", 0, true, &["--seq", "-n", "-s", "-c", "[inputs] | [length, .[0][-2:]]"], "", "jq: error (at <stdin>:0): Potentially truncated top-level numeric value at EOF at line 1, column 3\n", 5),
    // jq 1.7.1; jq 1.8.2 differs
    ("c", 3000, false, &["--seq", "-c", "select(type != \"object\")"], "\u{1e}1\n", "jq: ignoring parse error: Potentially truncated top-level numeric value at EOF at line 3001, column 3\n", 0),
    // jq 1.7.1; jq 1.8.2 differs
    ("c", 3000, false, &["--seq", "--stream", "-c", "select(.[0][0] != \"id\")"], "\u{1e}[[],1]\n\u{1e}[[],2]\n", "", 0),
    // jq 1.7.1; jq 1.8.2 differs
    ("c", 3000, false, &["--seq", "-n", "-c", "[inputs] | [length, .[-2:]]"], "", "jq: error (at m.seq:3000): Potentially truncated top-level numeric value at EOF at line 3001, column 3\n", 5),
    // jq 1.7.1; jq 1.8.2 differs
    ("c", 3000, false, &["--seq", "--stream", "-n", "-c", "[inputs] | [length, .[-2:]]"], "\u{1e}[3002,[[[],1],[[],2]]]\n", "", 0),
    // jq 1.7.1; jq 1.8.2 differs
    ("c", 3000, false, &["--seq", "--stream-errors", "-c", "select((.[0] | type) == \"string\" or .[0][0] != \"id\")"], "\u{1e}[[],1]\n\u{1e}[[],2]\n", "", 0),
    // jq 1.7.1; jq 1.8.2 differs
    ("c", 3000, false, &["--seq", "-s", "-c", "[length, .[-2:]]"], "\u{1e}[3001,[{\"id\":2999},1]]\n", "jq: ignoring parse error: Potentially truncated top-level numeric value at EOF at line 3001, column 3\n", 0),
    // jq 1.7.1; jq 1.8.2 differs
    ("c", 3000, false, &["--seq", "-n", "-s", "-c", "[inputs] | [length, .[0][-2:]]"], "", "jq: error (at m.seq:3000): Potentially truncated top-level numeric value at EOF at line 3001, column 3\n", 5),
    // jq 1.7.1; jq 1.8.2 differs
    ("c", 40000, true, &["--seq", "-c", "select(type != \"object\")"], "\u{1e}1\n", "jq: ignoring parse error: Potentially truncated top-level numeric value at EOF at line 40001, column 3\n", 0),
    // jq 1.7.1; jq 1.8.2 differs
    ("c", 40000, true, &["--seq", "--stream", "-c", "select(.[0][0] != \"id\")"], "\u{1e}[[],1]\n\u{1e}[[],2]\n", "", 0),
    // jq 1.7.1; jq 1.8.2 differs
    ("c", 40000, true, &["--seq", "-n", "-c", "[inputs] | [length, .[-2:]]"], "", "jq: error (at <stdin>:40000): Potentially truncated top-level numeric value at EOF at line 40001, column 3\n", 5),
    // jq 1.7.1; jq 1.8.2 differs
    ("c", 40000, true, &["--seq", "--stream", "-n", "-c", "[inputs] | [length, .[-2:]]"], "\u{1e}[40002,[[[],1],[[],2]]]\n", "", 0),
    // jq 1.7.1; jq 1.8.2 differs
    ("c", 40000, true, &["--seq", "--stream-errors", "-c", "select((.[0] | type) == \"string\" or .[0][0] != \"id\")"], "\u{1e}[[],1]\n\u{1e}[[],2]\n", "", 0),
    // jq 1.7.1; jq 1.8.2 differs
    ("c", 40000, true, &["--seq", "-s", "-c", "[length, .[-2:]]"], "\u{1e}[40001,[{\"id\":39999},1]]\n", "jq: ignoring parse error: Potentially truncated top-level numeric value at EOF at line 40001, column 3\n", 0),
    // jq 1.7.1; jq 1.8.2 differs
    ("c", 40000, true, &["--seq", "-n", "-s", "-c", "[inputs] | [length, .[0][-2:]]"], "", "jq: error (at <stdin>:40000): Potentially truncated top-level numeric value at EOF at line 40001, column 3\n", 5),
    // releases agree
    ("d", 0, false, &["--seq", "-c", "select(type != \"object\")"], "\u{1e}[1]\n", "", 0),
    // releases agree
    ("d", 0, true, &["--seq", "-c", "select(type != \"object\")"], "\u{1e}[1]\n", "", 0),
    // releases agree
    ("d", 0, false, &["--seq", "--stream", "-c", "select(.[0][0] != \"id\")"], "\u{1e}[[0],1]\n", "", 0),
    // releases agree
    ("d", 0, true, &["--seq", "--stream", "-c", "select(.[0][0] != \"id\")"], "\u{1e}[[0],1]\n", "", 0),
    // releases agree
    ("d", 0, false, &["--seq", "-n", "-c", "[inputs] | [length, .[-2:]]"], "\u{1e}[1,[[1]]]\n", "", 0),
    // releases agree
    ("d", 0, true, &["--seq", "-n", "-c", "[inputs] | [length, .[-2:]]"], "\u{1e}[1,[[1]]]\n", "", 0),
    // releases agree
    ("d", 0, false, &["--seq", "--stream", "-n", "-c", "[inputs] | [length, .[-2:]]"], "\u{1e}[1,[[[0],1]]]\n", "", 0),
    // releases agree
    ("d", 0, true, &["--seq", "--stream", "-n", "-c", "[inputs] | [length, .[-2:]]"], "\u{1e}[1,[[[0],1]]]\n", "", 0),
    // releases agree
    ("d", 0, false, &["--seq", "--stream-errors", "-c", "select((.[0] | type) == \"string\" or .[0][0] != \"id\")"], "\u{1e}[[0],1]\n", "", 0),
    // releases agree
    ("d", 0, true, &["--seq", "--stream-errors", "-c", "select((.[0] | type) == \"string\" or .[0][0] != \"id\")"], "\u{1e}[[0],1]\n", "", 0),
    // jq 1.7.1; jq 1.8.2 differs
    ("d", 0, false, &["--seq", "-s", "-c", "[length, .[-2:]]"], "\u{1e}[1,[[1]]]\n", "jq: ignoring parse error: Unfinished JSON term at EOF at line 2, column 6\n", 0),
    // jq 1.7.1; jq 1.8.2 differs
    ("d", 0, true, &["--seq", "-s", "-c", "[length, .[-2:]]"], "\u{1e}[1,[[1]]]\n", "jq: ignoring parse error: Unfinished JSON term at EOF at line 2, column 6\n", 0),
    // jq 1.7.1; jq 1.8.2 differs
    ("d", 0, false, &["--seq", "-n", "-s", "-c", "[inputs] | [length, .[0][-2:]]"], "", "jq: error (at m.seq:1): Unfinished JSON term at EOF at line 2, column 6\n", 5),
    // jq 1.7.1; jq 1.8.2 differs
    ("d", 0, true, &["--seq", "-n", "-s", "-c", "[inputs] | [length, .[0][-2:]]"], "", "jq: error (at <stdin>:1): Unfinished JSON term at EOF at line 2, column 6\n", 5),
    // releases agree
    ("d", 3000, false, &["--seq", "-c", "select(type != \"object\")"], "\u{1e}[1]\n", "", 0),
    // releases agree
    ("d", 3000, false, &["--seq", "--stream", "-c", "select(.[0][0] != \"id\")"], "\u{1e}[[0],1]\n", "", 0),
    // releases agree
    ("d", 3000, false, &["--seq", "-n", "-c", "[inputs] | [length, .[-2:]]"], "\u{1e}[3001,[{\"id\":2999},[1]]]\n", "", 0),
    // releases agree
    ("d", 3000, false, &["--seq", "--stream", "-n", "-c", "[inputs] | [length, .[-2:]]"], "\u{1e}[3001,[[[\"id\"],2999],[[0],1]]]\n", "", 0),
    // releases agree
    ("d", 3000, false, &["--seq", "--stream-errors", "-c", "select((.[0] | type) == \"string\" or .[0][0] != \"id\")"], "\u{1e}[[0],1]\n", "", 0),
    // jq 1.7.1; jq 1.8.2 differs
    ("d", 3000, false, &["--seq", "-s", "-c", "[length, .[-2:]]"], "\u{1e}[3001,[{\"id\":2999},[1]]]\n", "jq: ignoring parse error: Unfinished JSON term at EOF at line 3002, column 6\n", 0),
    // jq 1.7.1; jq 1.8.2 differs
    ("d", 3000, false, &["--seq", "-n", "-s", "-c", "[inputs] | [length, .[0][-2:]]"], "", "jq: error (at m.seq:3001): Unfinished JSON term at EOF at line 3002, column 6\n", 5),
    // releases agree
    ("d", 40000, true, &["--seq", "-c", "select(type != \"object\")"], "\u{1e}[1]\n", "", 0),
    // releases agree
    ("d", 40000, true, &["--seq", "--stream", "-c", "select(.[0][0] != \"id\")"], "\u{1e}[[0],1]\n", "", 0),
    // releases agree
    ("d", 40000, true, &["--seq", "-n", "-c", "[inputs] | [length, .[-2:]]"], "\u{1e}[40001,[{\"id\":39999},[1]]]\n", "", 0),
    // releases agree
    ("d", 40000, true, &["--seq", "--stream", "-n", "-c", "[inputs] | [length, .[-2:]]"], "\u{1e}[40001,[[[\"id\"],39999],[[0],1]]]\n", "", 0),
    // releases agree
    ("d", 40000, true, &["--seq", "--stream-errors", "-c", "select((.[0] | type) == \"string\" or .[0][0] != \"id\")"], "\u{1e}[[0],1]\n", "", 0),
    // jq 1.7.1; jq 1.8.2 differs
    ("d", 40000, true, &["--seq", "-s", "-c", "[length, .[-2:]]"], "\u{1e}[40001,[{\"id\":39999},[1]]]\n", "jq: ignoring parse error: Unfinished JSON term at EOF at line 40002, column 6\n", 0),
    // jq 1.7.1; jq 1.8.2 differs
    ("d", 40000, true, &["--seq", "-n", "-s", "-c", "[inputs] | [length, .[0][-2:]]"], "", "jq: error (at <stdin>:40001): Unfinished JSON term at EOF at line 40002, column 6\n", 5),
    // releases agree
    ("e", 0, false, &["--seq", "-c", "select(type != \"object\")"], "\u{1e}1\n\u{1e}2\n", "", 0),
    // releases agree
    ("e", 0, true, &["--seq", "-c", "select(type != \"object\")"], "\u{1e}1\n\u{1e}2\n", "", 0),
    // releases agree
    ("e", 0, false, &["--seq", "--stream", "-c", "select(.[0][0] != \"id\")"], "\u{1e}[[],1]\n\u{1e}[[],2]\n", "", 0),
    // releases agree
    ("e", 0, true, &["--seq", "--stream", "-c", "select(.[0][0] != \"id\")"], "\u{1e}[[],1]\n\u{1e}[[],2]\n", "", 0),
    // releases agree
    ("e", 0, false, &["--seq", "-n", "-c", "[inputs] | [length, .[-2:]]"], "\u{1e}[2,[1,2]]\n", "", 0),
    // releases agree
    ("e", 0, true, &["--seq", "-n", "-c", "[inputs] | [length, .[-2:]]"], "\u{1e}[2,[1,2]]\n", "", 0),
    // releases agree
    ("e", 0, false, &["--seq", "--stream", "-n", "-c", "[inputs] | [length, .[-2:]]"], "\u{1e}[2,[[[],1],[[],2]]]\n", "", 0),
    // releases agree
    ("e", 0, true, &["--seq", "--stream", "-n", "-c", "[inputs] | [length, .[-2:]]"], "\u{1e}[2,[[[],1],[[],2]]]\n", "", 0),
    // releases agree
    ("e", 0, false, &["--seq", "--stream-errors", "-c", "select((.[0] | type) == \"string\" or .[0][0] != \"id\")"], "\u{1e}[[],1]\n\u{1e}[[],2]\n", "", 0),
    // releases agree
    ("e", 0, true, &["--seq", "--stream-errors", "-c", "select((.[0] | type) == \"string\" or .[0][0] != \"id\")"], "\u{1e}[[],1]\n\u{1e}[[],2]\n", "", 0),
    // releases agree
    ("e", 0, false, &["--seq", "-s", "-c", "[length, .[-2:]]"], "\u{1e}[2,[1,2]]\n", "", 0),
    // releases agree
    ("e", 0, true, &["--seq", "-s", "-c", "[length, .[-2:]]"], "\u{1e}[2,[1,2]]\n", "", 0),
    // releases agree
    ("e", 0, false, &["--seq", "-n", "-s", "-c", "[inputs] | [length, .[0][-2:]]"], "\u{1e}[1,[1,2]]\n", "", 0),
    // releases agree
    ("e", 0, true, &["--seq", "-n", "-s", "-c", "[inputs] | [length, .[0][-2:]]"], "\u{1e}[1,[1,2]]\n", "", 0),
    // releases agree
    ("e", 3000, false, &["--seq", "-c", "select(type != \"object\")"], "\u{1e}1\n\u{1e}2\n", "", 0),
    // releases agree
    ("e", 3000, false, &["--seq", "--stream", "-c", "select(.[0][0] != \"id\")"], "\u{1e}[[],1]\n\u{1e}[[],2]\n", "", 0),
    // releases agree
    ("e", 3000, false, &["--seq", "-n", "-c", "[inputs] | [length, .[-2:]]"], "\u{1e}[3002,[1,2]]\n", "", 0),
    // releases agree
    ("e", 3000, false, &["--seq", "--stream", "-n", "-c", "[inputs] | [length, .[-2:]]"], "\u{1e}[3002,[[[],1],[[],2]]]\n", "", 0),
    // releases agree
    ("e", 3000, false, &["--seq", "--stream-errors", "-c", "select((.[0] | type) == \"string\" or .[0][0] != \"id\")"], "\u{1e}[[],1]\n\u{1e}[[],2]\n", "", 0),
    // releases agree
    ("e", 3000, false, &["--seq", "-s", "-c", "[length, .[-2:]]"], "\u{1e}[3002,[1,2]]\n", "", 0),
    // releases agree
    ("e", 3000, false, &["--seq", "-n", "-s", "-c", "[inputs] | [length, .[0][-2:]]"], "\u{1e}[1,[1,2]]\n", "", 0),
    // releases agree
    ("e", 40000, true, &["--seq", "-c", "select(type != \"object\")"], "\u{1e}1\n\u{1e}2\n", "", 0),
    // releases agree
    ("e", 40000, true, &["--seq", "--stream", "-c", "select(.[0][0] != \"id\")"], "\u{1e}[[],1]\n\u{1e}[[],2]\n", "", 0),
    // releases agree
    ("e", 40000, true, &["--seq", "-n", "-c", "[inputs] | [length, .[-2:]]"], "\u{1e}[40002,[1,2]]\n", "", 0),
    // releases agree
    ("e", 40000, true, &["--seq", "--stream", "-n", "-c", "[inputs] | [length, .[-2:]]"], "\u{1e}[40002,[[[],1],[[],2]]]\n", "", 0),
    // releases agree
    ("e", 40000, true, &["--seq", "--stream-errors", "-c", "select((.[0] | type) == \"string\" or .[0][0] != \"id\")"], "\u{1e}[[],1]\n\u{1e}[[],2]\n", "", 0),
    // releases agree
    ("e", 40000, true, &["--seq", "-s", "-c", "[length, .[-2:]]"], "\u{1e}[40002,[1,2]]\n", "", 0),
    // releases agree
    ("e", 40000, true, &["--seq", "-n", "-s", "-c", "[inputs] | [length, .[0][-2:]]"], "\u{1e}[1,[1,2]]\n", "", 0),
    // releases agree
    ("f", 0, false, &["--seq", "-c", "select(type != \"object\")"], "\u{1e}[1]\n", "", 0),
    // releases agree
    ("f", 0, true, &["--seq", "-c", "select(type != \"object\")"], "\u{1e}[1]\n", "", 0),
    // releases agree
    ("f", 0, false, &["--seq", "--stream", "-c", "select(.[0][0] != \"id\")"], "\u{1e}[[0],1]\n", "", 0),
    // releases agree
    ("f", 0, true, &["--seq", "--stream", "-c", "select(.[0][0] != \"id\")"], "\u{1e}[[0],1]\n", "", 0),
    // releases agree
    ("f", 0, false, &["--seq", "-n", "-c", "[inputs] | [length, .[-2:]]"], "\u{1e}[1,[[1]]]\n", "", 0),
    // releases agree
    ("f", 0, true, &["--seq", "-n", "-c", "[inputs] | [length, .[-2:]]"], "\u{1e}[1,[[1]]]\n", "", 0),
    // releases agree
    ("f", 0, false, &["--seq", "--stream", "-n", "-c", "[inputs] | [length, .[-2:]]"], "\u{1e}[1,[[[0],1]]]\n", "", 0),
    // releases agree
    ("f", 0, true, &["--seq", "--stream", "-n", "-c", "[inputs] | [length, .[-2:]]"], "\u{1e}[1,[[[0],1]]]\n", "", 0),
    // releases agree
    ("f", 0, false, &["--seq", "--stream-errors", "-c", "select((.[0] | type) == \"string\" or .[0][0] != \"id\")"], "\u{1e}[[0],1]\n", "", 0),
    // releases agree
    ("f", 0, true, &["--seq", "--stream-errors", "-c", "select((.[0] | type) == \"string\" or .[0][0] != \"id\")"], "\u{1e}[[0],1]\n", "", 0),
    // jq 1.7.1; jq 1.8.2 differs
    ("f", 0, false, &["--seq", "-s", "-c", "[length, .[-2:]]"], "\u{1e}[1,[[1]]]\n", "jq: ignoring parse error: Unfinished string at EOF at line 2, column 4\n", 0),
    // jq 1.7.1; jq 1.8.2 differs
    ("f", 0, true, &["--seq", "-s", "-c", "[length, .[-2:]]"], "\u{1e}[1,[[1]]]\n", "jq: ignoring parse error: Unfinished string at EOF at line 2, column 4\n", 0),
    // jq 1.7.1; jq 1.8.2 differs
    ("f", 0, false, &["--seq", "-n", "-s", "-c", "[inputs] | [length, .[0][-2:]]"], "", "jq: error (at m.seq:1): Unfinished string at EOF at line 2, column 4\n", 5),
    // jq 1.7.1; jq 1.8.2 differs
    ("f", 0, true, &["--seq", "-n", "-s", "-c", "[inputs] | [length, .[0][-2:]]"], "", "jq: error (at <stdin>:1): Unfinished string at EOF at line 2, column 4\n", 5),
    // releases agree
    ("f", 3000, false, &["--seq", "-c", "select(type != \"object\")"], "\u{1e}[1]\n", "", 0),
    // releases agree
    ("f", 3000, false, &["--seq", "--stream", "-c", "select(.[0][0] != \"id\")"], "\u{1e}[[0],1]\n", "", 0),
    // releases agree
    ("f", 3000, false, &["--seq", "-n", "-c", "[inputs] | [length, .[-2:]]"], "\u{1e}[3001,[{\"id\":2999},[1]]]\n", "", 0),
    // releases agree
    ("f", 3000, false, &["--seq", "--stream", "-n", "-c", "[inputs] | [length, .[-2:]]"], "\u{1e}[3001,[[[\"id\"],2999],[[0],1]]]\n", "", 0),
    // releases agree
    ("f", 3000, false, &["--seq", "--stream-errors", "-c", "select((.[0] | type) == \"string\" or .[0][0] != \"id\")"], "\u{1e}[[0],1]\n", "", 0),
    // jq 1.7.1; jq 1.8.2 differs
    ("f", 3000, false, &["--seq", "-s", "-c", "[length, .[-2:]]"], "\u{1e}[3001,[{\"id\":2999},[1]]]\n", "jq: ignoring parse error: Unfinished string at EOF at line 3002, column 4\n", 0),
    // jq 1.7.1; jq 1.8.2 differs
    ("f", 3000, false, &["--seq", "-n", "-s", "-c", "[inputs] | [length, .[0][-2:]]"], "", "jq: error (at m.seq:3001): Unfinished string at EOF at line 3002, column 4\n", 5),
    // releases agree
    ("f", 40000, true, &["--seq", "-c", "select(type != \"object\")"], "\u{1e}[1]\n", "", 0),
    // releases agree
    ("f", 40000, true, &["--seq", "--stream", "-c", "select(.[0][0] != \"id\")"], "\u{1e}[[0],1]\n", "", 0),
    // releases agree
    ("f", 40000, true, &["--seq", "-n", "-c", "[inputs] | [length, .[-2:]]"], "\u{1e}[40001,[{\"id\":39999},[1]]]\n", "", 0),
    // releases agree
    ("f", 40000, true, &["--seq", "--stream", "-n", "-c", "[inputs] | [length, .[-2:]]"], "\u{1e}[40001,[[[\"id\"],39999],[[0],1]]]\n", "", 0),
    // releases agree
    ("f", 40000, true, &["--seq", "--stream-errors", "-c", "select((.[0] | type) == \"string\" or .[0][0] != \"id\")"], "\u{1e}[[0],1]\n", "", 0),
    // jq 1.7.1; jq 1.8.2 differs
    ("f", 40000, true, &["--seq", "-s", "-c", "[length, .[-2:]]"], "\u{1e}[40001,[{\"id\":39999},[1]]]\n", "jq: ignoring parse error: Unfinished string at EOF at line 40002, column 4\n", 0),
    // jq 1.7.1; jq 1.8.2 differs
    ("f", 40000, true, &["--seq", "-n", "-s", "-c", "[inputs] | [length, .[0][-2:]]"], "", "jq: error (at <stdin>:40001): Unfinished string at EOF at line 40002, column 4\n", 5),
    // jq 1.8.2 (#7718)
    ("g", 0, false, &["--seq", "-c", "select(type != \"object\")"], "\u{1e}1\n\u{1e}[1,2]\n", "", 0),
    // jq 1.8.2 (#7718)
    ("g", 0, true, &["--seq", "-c", "select(type != \"object\")"], "\u{1e}1\n\u{1e}[1,2]\n", "", 0),
    // jq 1.8.2 (#7718)
    ("g", 0, false, &["--seq", "--stream", "-c", "select(.[0][0] != \"id\")"], "\u{1e}[[],1]\n\u{1e}[[0],1]\n", "jq: ignoring parse error: Unmatched ']' at the top-level at line 2, column 6 (need RS to resync)\n", 0),
    // jq 1.8.2 (#7718)
    ("g", 0, true, &["--seq", "--stream", "-c", "select(.[0][0] != \"id\")"], "\u{1e}[[],1]\n\u{1e}[[0],1]\n", "jq: ignoring parse error: Unmatched ']' at the top-level at line 2, column 6 (need RS to resync)\n", 0),
    // jq 1.8.2 (#7718)
    ("g", 0, false, &["--seq", "-n", "-c", "[inputs] | [length, .[-2:]]"], "\u{1e}[2,[1,[1,2]]]\n", "", 0),
    // jq 1.8.2 (#7718)
    ("g", 0, true, &["--seq", "-n", "-c", "[inputs] | [length, .[-2:]]"], "\u{1e}[2,[1,[1,2]]]\n", "", 0),
    // jq 1.8.2 (#7718)
    ("g", 0, false, &["--seq", "--stream", "-n", "-c", "[inputs] | [length, .[-2:]]"], "", "jq: error (at m.seq:1): Unmatched ']' at the top-level at line 2, column 6 (need RS to resync)\n", 5),
    // jq 1.8.2 (#7718)
    ("g", 0, true, &["--seq", "--stream", "-n", "-c", "[inputs] | [length, .[-2:]]"], "", "jq: error (at <stdin>:1): Unmatched ']' at the top-level at line 2, column 6 (need RS to resync)\n", 5),
    // jq 1.8.2 (#7718)
    ("g", 0, false, &["--seq", "--stream-errors", "-c", "select((.[0] | type) == \"string\" or .[0][0] != \"id\")"], "\u{1e}[[],1]\n\u{1e}[[0],1]\n\u{1e}[\"Unmatched ']' at the top-level at line 2, column 6 (need RS to resync)\",[]]\n", "", 0),
    // jq 1.8.2 (#7718)
    ("g", 0, true, &["--seq", "--stream-errors", "-c", "select((.[0] | type) == \"string\" or .[0][0] != \"id\")"], "\u{1e}[[],1]\n\u{1e}[[0],1]\n\u{1e}[\"Unmatched ']' at the top-level at line 2, column 6 (need RS to resync)\",[]]\n", "", 0),
    // releases agree
    ("g", 0, false, &["--seq", "-s", "-c", "[length, .[-2:]]"], "\u{1e}[2,[1,[1,2]]]\n", "", 0),
    // releases agree
    ("g", 0, true, &["--seq", "-s", "-c", "[length, .[-2:]]"], "\u{1e}[2,[1,[1,2]]]\n", "", 0),
    // releases agree
    ("g", 0, false, &["--seq", "-n", "-s", "-c", "[inputs] | [length, .[0][-2:]]"], "\u{1e}[1,[1,[1,2]]]\n", "", 0),
    // releases agree
    ("g", 0, true, &["--seq", "-n", "-s", "-c", "[inputs] | [length, .[0][-2:]]"], "\u{1e}[1,[1,[1,2]]]\n", "", 0),
    // jq 1.8.2 (#7718)
    ("g", 3000, false, &["--seq", "-c", "select(type != \"object\")"], "\u{1e}1\n\u{1e}[1,2]\n", "", 0),
    // jq 1.8.2 (#7718)
    ("g", 3000, false, &["--seq", "--stream", "-c", "select(.[0][0] != \"id\")"], "\u{1e}[[],1]\n\u{1e}[[0],1]\n", "jq: ignoring parse error: Unmatched ']' at the top-level at line 3002, column 6 (need RS to resync)\n", 0),
    // jq 1.8.2 (#7718)
    ("g", 3000, false, &["--seq", "-n", "-c", "[inputs] | [length, .[-2:]]"], "\u{1e}[3002,[1,[1,2]]]\n", "", 0),
    // jq 1.8.2 (#7718)
    ("g", 3000, false, &["--seq", "--stream", "-n", "-c", "[inputs] | [length, .[-2:]]"], "", "jq: error (at m.seq:3001): Unmatched ']' at the top-level at line 3002, column 6 (need RS to resync)\n", 5),
    // jq 1.8.2 (#7718)
    ("g", 3000, false, &["--seq", "--stream-errors", "-c", "select((.[0] | type) == \"string\" or .[0][0] != \"id\")"], "\u{1e}[[],1]\n\u{1e}[[0],1]\n\u{1e}[\"Unmatched ']' at the top-level at line 3002, column 6 (need RS to resync)\",[]]\n", "", 0),
    // releases agree
    ("g", 3000, false, &["--seq", "-s", "-c", "[length, .[-2:]]"], "\u{1e}[3002,[1,[1,2]]]\n", "", 0),
    // releases agree
    ("g", 3000, false, &["--seq", "-n", "-s", "-c", "[inputs] | [length, .[0][-2:]]"], "\u{1e}[1,[1,[1,2]]]\n", "", 0),
    // jq 1.8.2 (#7718)
    ("g", 40000, true, &["--seq", "-c", "select(type != \"object\")"], "\u{1e}1\n\u{1e}[1,2]\n", "", 0),
    // jq 1.8.2 (#7718)
    ("g", 40000, true, &["--seq", "--stream", "-c", "select(.[0][0] != \"id\")"], "\u{1e}[[],1]\n\u{1e}[[0],1]\n", "jq: ignoring parse error: Unmatched ']' at the top-level at line 40002, column 6 (need RS to resync)\n", 0),
    // jq 1.8.2 (#7718)
    ("g", 40000, true, &["--seq", "-n", "-c", "[inputs] | [length, .[-2:]]"], "\u{1e}[40002,[1,[1,2]]]\n", "", 0),
    // jq 1.8.2 (#7718)
    ("g", 40000, true, &["--seq", "--stream", "-n", "-c", "[inputs] | [length, .[-2:]]"], "", "jq: error (at <stdin>:40001): Unmatched ']' at the top-level at line 40002, column 6 (need RS to resync)\n", 5),
    // jq 1.8.2 (#7718)
    ("g", 40000, true, &["--seq", "--stream-errors", "-c", "select((.[0] | type) == \"string\" or .[0][0] != \"id\")"], "\u{1e}[[],1]\n\u{1e}[[0],1]\n\u{1e}[\"Unmatched ']' at the top-level at line 40002, column 6 (need RS to resync)\",[]]\n", "", 0),
    // releases agree
    ("g", 40000, true, &["--seq", "-s", "-c", "[length, .[-2:]]"], "\u{1e}[40002,[1,[1,2]]]\n", "", 0),
    // releases agree
    ("g", 40000, true, &["--seq", "-n", "-s", "-c", "[inputs] | [length, .[0][-2:]]"], "\u{1e}[1,[1,[1,2]]]\n", "", 0),
];

#[test]
fn a_seq_streams_last_record_after_a_broken_mark_is_read_as_jq_1_8_2_reads_it_8123() -> Result<()> {
    let dir = tempfile::tempdir()?;
    for &(name, records, pipe, args, stdout, stderr, status) in ROWS {
        let bytes = stream(name, records);
        let path = dir.path().join("m.seq");
        std::fs::write(&path, &bytes)?;
        let (output, code) = spawn_with_signal_retry(
            || {
                let mut command = std::process::Command::new(succinctly_bin());
                command.arg("jq").args(args).current_dir(dir.path());
                if !pipe {
                    command.arg("m.seq");
                }
                command
            },
            pipe.then_some(&bytes[..]),
        )?;
        assert_eq!(
            (
                String::from_utf8(output.stdout)?,
                String::from_utf8(output.stderr)?,
                code
            ),
            (stdout.to_string(), stderr.to_string(), status),
            "{name} {records} pipe={pipe} {args:?}"
        );
    }
    Ok(())
}
