//! #10087: `pick` and `omit` with a key list that selects nodes by their metadata and names them with
//! `key` or `path` (`pick([.[]|select(style=="double")|key])`). The list was evaluated over a copy
//! that has no style, comment, anchor or line, so it was empty and the filter still exited 0.
//!
//! Every row was captured from yq v4.53.3 with `-o=json -I=0`.

use crate::run_yq_stdin_with_stderr;
use anyhow::Result;

const DOC: &str = r#"a: x # keep
"b": "y"
c: {p: 1, "q": "2"}
r: &r
  m: "1"
  n: 2 # keep
s: [1, "2", 3]
t: *r
v: !cust 5
0x1: hex # keep
"#;

/// (filter, the lines of yq's stdout).
#[rustfmt::skip]
const ROWS: &[(&str, &[&str])] = &[
    // The rows of the issue, and the other getters.
    (r#"pick([.[]|select(style=="double")|key])"#, &[r#"{"b":"y"}"#]),
    (r#"omit([.[]|select(line_comment=="keep")|key])"#, &[r#"{"b":"y","c":{"p":1,"q":"2"},"r":{"m":"1","n":2},"s":[1,"2",3],"t":{"m":"1","n":2},"v":5}"#]),
    (r#"pick([.[]|select(line_comment=="keep")|key])"#, &[r#"{"a":"x","0x1":"hex"}"#]),
    (r#"omit([.[]|select(style=="double")|key])"#, &[r#"{"a":"x","c":{"p":1,"q":"2"},"r":{"m":"1","n":2},"s":[1,"2",3],"t":{"m":"1","n":2},"v":5,"0x1":"hex"}"#]),
    (r#"pick([.[]|select(style=="flow")|key])"#, &[r#"{"c":{"p":1,"q":"2"},"s":[1,"2",3]}"#]),
    ("pick([.[]|select(line>5)|key])", &[r#"{"s":[1,"2",3],"t":{"m":"1","n":2},"v":5,"0x1":"hex"}"#]),
    (r#"pick([.[]|select(anchor=="r")|key])"#, &[r#"{"r":{"m":"1","n":2}}"#]),
    (r#"pick([.[]|select(alias=="r")|key])"#, &[r#"{"t":{"m":"1","n":2}}"#]),
    (r#"pick([.[]|select(tag=="!cust")|key])"#, &[r#"{"v":5}"#]),
    (r#"omit([.[]|select(kind=="alias")|key])"#, &[r#"{"a":"x","b":"y","c":{"p":1,"q":"2"},"r":{"m":"1","n":2},"s":[1,"2",3],"v":5,"0x1":"hex"}"#]),
    // Below the root, and with the position read some other way.
    (r#".r | pick([.[]|select(style=="double")|key])"#, &[r#"{"m":"1"}"#]),
    (r#".r | omit([.[]|select(line_comment=="keep")|key])"#, &[r#"{"m":"1"}"#]),
    (r#".r | pick([.[]|select(style=="double")|path|.[-1]])"#, &[r#"{"m":"1"}"#]),
    (r#".r | pick([.[]|select(style=="double" and key=="m")|key])"#, &[r#"{"m":"1"}"#]),
    (r#".r | omit([.[]|select(style=="double" and (parent|key)=="r")|key])"#, &[r#"{"n":2}"#]),
    (r#".r | pick([key, (.[]|select(style=="double")|key)])"#, &[r#"{"m":"1"}"#]),
    (r#".r | pick([.[]|select(style=="nope")|key])"#, &["{}"]),
    (r#".r | select(has("m")) | pick([.[]|select(style=="double")|key])"#, &[r#"{"m":"1"}"#]),
    (r#". as $d | pick([$d[]|select(style=="double")|key])"#, &[r#"{"b":"y"}"#]),
    (r#"[.r | pick([.[]|select(style=="double")|key])]"#, &[r#"[{"m":"1"}]"#]),
    // Only the first list counts, a sum of lists is one, and a mapping lists its keys and values.
    (r#".r | pick([.[]|select(style=="double")|key], ["n"])"#, &[r#"{"m":"1"}"#]),
    (r#".r | pick(["n"] + [.[]|select(style=="double")|key])"#, &[r#"{"n":2,"m":"1"}"#]),
    (r#".r | pick({"n": (.[]|select(style=="double")|key)})"#, &[r#"{"n":2,"m":"1"}"#]),
    // A sequence takes indices.
    (r#".s | pick([.[]|select(style=="double")|key])"#, &[r#"["2"]"#]),
    (r#".s | omit([.[]|select(style=="double")|key])"#, &["[1,3]"]),
    (r#".s | pick([.[]|select(style=="double" and key==1)|key])"#, &[r#"["2"]"#]),
    (r#".s | pick([.[]|select(style=="double")|key, 5, -1])"#, &[r#"["2"]"#]),
    (r#".s | pick([.[]|select(style=="double")])"#, &["[3]"]),
    (r#".s | pick(.[]|select(style=="double")|key)"#, &["[]"]),
    (r#".s | pick(select(style=="flow")|[.[]|key])"#, &[r#"[1,"2",3]"#]),
    // `omit` leaves an alias as it is.
    (r#".t | omit([.[]|select(style=="double")|key])"#, &[r#"{"m":"1","n":2}"#]),
    // Several nodes share the list of the first one, unless a later stage reads where a node stands.
    (r#"(.r, .c) | pick([.[]|select(style=="double")|key])"#, &[r#"{"m":"1"}"#, "{}"]),
    (r#"(.r, .c) | omit([.[]|select(style=="double")|key])"#, &[r#"{"n":2}"#, r#"{"p":1,"q":"2"}"#]),
    (r#".[] | select(kind=="map") | pick([.[]|select(style=="double")|key])"#, &[r#"{"q":"2"}"#, "{}"]),
    (r#".[] | select(kind=="map") | pick([.[]|select(style=="double")|key]) | path"#, &[r#"["c"]"#, r#"["r"]"#]),
    // So does a reader after the union, or in the `ireduce`, that holds the pipe.
    (r#"((.[]|select(kind=="map")|pick([.[]|select(style=="double")|key])), .s) | path"#, &[r#"["c"]"#, r#"["r"]"#, r#"["s"]"#]),
    (r#"((.[]|select(kind=="map")|pick([.[]|select(style=="double")|key])), .s) | key"#, &[r#""c""#, r#""r""#, r#""s""#]),
    (r#"((.[]|select(kind=="map")|pick([.[]|select(style=="double")|key])), .s) | line"#, &["3", "4", "7"]),
    (r#"((.[]|select(kind=="map")|omit([.[]|select(style=="double")|key])), .s) | key"#, &[r#""c""#, r#""r""#, r#""s""#]),
    (r#"((.[]|select(kind=="map")|omit([.[]|select(style=="double")|key])), .s) | line"#, &["3", "4", "7"]),
    (r#"((.[]|select(kind=="map")|pick([.[]|select(style=="double")|key])), .s) | select(key=="c")"#, &[r#"{"q":"2"}"#]),
    (r#"((.[]|select(kind=="map")|pick([.[]|select(style=="double")|key])), .s) | select(line>3) | key"#, &[r#""r""#, r#""s""#]),
    (r#"(.[]|select(kind=="map")|pick([.[]|select(style=="double")|key])) as $i ireduce([]; . + [$i|path])"#, &[r#"[["c"],["r"]]"#]),
    (r#"(.[]|select(kind=="map")|pick([.[]|select(style=="double")|key])) as $i ireduce([]; . + [$i|key])"#, &[r#"["c","r"]"#]),
    (r#"(.[]|select(kind=="map")|omit([.[]|select(style=="double")|key])) as $i ireduce([]; . + [$i|key])"#, &[r#"["c","r"]"#]),
    (r#"(.[]|select(kind=="map")|pick([.[]|select(style=="double")|key])) as $i ireduce([]; . + [$i|line])"#, &["[3,4]"]),
    (r#"(.[]|select(kind=="map")|pick([.[]|select(style=="double")|key])) as $i ireduce([]; . + [$i|select(key=="c")])"#, &[r#"[{"q":"2"}]"#]),
    (r#"(.[]|select(kind=="map")|pick([.[]|select(style=="double")|key])) | path"#, &[r#"["c"]"#, r#"["r"]"#]),
    (r#"(.[]|select(kind=="map")|pick([.[]|select(style=="double")|key])) | line"#, &["3", "4"]),
    (r#"(.[]|select(kind=="map")|pick([.[]|select(style=="double")|key])) | [key]"#, &[r#"["c"]"#, r#"["r"]"#]),
];

#[test]
fn key_lists_read_node_metadata_10087() -> Result<()> {
    for &(filter, expected) in ROWS {
        let (stdout, stderr, status) = run_yq_stdin_with_stderr(filter, DOC, &["-o=json", "-I=0"])?;
        let lines: Vec<&str> = stdout.lines().collect();
        assert_eq!(
            (lines.as_slice(), stderr.as_str(), status),
            (expected, "", 0),
            "{filter}"
        );
    }
    Ok(())
}

/// yq refuses an alias, and a key no sequence has, once the list is evaluated.
#[test]
fn key_lists_read_by_metadata_still_raise_10087() -> Result<()> {
    for (filter, message) in [
        // yq: `cannot pick indices from type  (t)`.
        (
            r#".t | pick([.[]|select(style=="double")|key])"#,
            "pick: input must be an object or array",
        ),
        (
            r#".s | pick([.[]|select(style=="double")|key|"a"])"#,
            "cannot index array with a",
        ),
    ] {
        let (stdout, stderr, status) = run_yq_stdin_with_stderr(filter, DOC, &["-o=json", "-I=0"])?;
        assert_eq!((stdout.as_str(), status), ("", 1), "{filter}: {stderr}");
        assert!(stderr.contains(message), "{filter}: {stderr}");
    }
    Ok(())
}
