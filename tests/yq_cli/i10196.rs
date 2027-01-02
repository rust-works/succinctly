//! #10196: `key` in the filter of an update, or in the body of a `with`, is the number of a member
//! whose key is a number. The filter stands at its target, and `key` there was the last component of
//! the target's path, which is the key's text: `.ports[] |= .port = key` wrote `port: "80"` and
//! `.m[] |= key + 1` wrote `801`.
//!
//! Every row was captured from yq v4.53.3.

use anyhow::Result;

use crate::{run_yq_stdin, run_yq_stdin_with_stderr};

const PORTS: &str =
    "ports:\n  80: {n: http}\n  \"81\": {n: q}\n  1.5: {n: f}\n  0x10: {n: h}\n  a: {n: s}\n";
const NUMS: &str = "m: {80: 1, 443: 2}\nl: {7: {8: {n: 1}}}\n";
const ALIAS: &str = "a: &x {n: 1}\nm:\n  80: *x\n  b: *x\n  9: &y {k: 2}\nc: *y\n";
const TAGGED: &str = "t: {!!float \"5\": {n: 1}, !!str 6: {n: 2}}\n";
const STRINGS: &str = r#"{"m":{"80":{"n":1},"1.5":{"n":2}}}"#;

/// `(input, filter, output with -o=json -I=0)`.
#[rustfmt::skip]
const ROWS: &[(&str, &str, &str)] = &[
    // The issue's rows.
    (PORTS, ".ports[] |= .port = key", r#"{"ports":{"80":{"n":"http","port":80},"81":{"n":"q","port":"81"},"1.5":{"n":"f","port":1.5},"0x10":{"n":"h","port":16},"a":{"n":"s","port":"a"}}}"#),
    (NUMS, ".m[] |= key + 1", r#"{"m":{"80":81,"443":444},"l":{"7":{"8":{"n":1}}}}"#),
    // The value itself, its tag, and a collection or string made of it.
    (PORTS, ".ports[] |= key", r#"{"ports":{"80":80,"81":"81","1.5":1.5,"0x10":16,"a":"a"}}"#),
    (PORTS, ".ports[] |= (key | tag)", r#"{"ports":{"80":"!!int","81":"!!str","1.5":"!!float","0x10":"!!int","a":"!!str"}}"#),
    (PORTS, ".ports[] |= [key, 1]", r#"{"ports":{"80":[80,1],"81":["81",1],"1.5":[1.5,1],"0x10":[16,1],"a":["a",1]}}"#),
    (PORTS, r#".ports[] |= {"k": key}"#, r#"{"ports":{"80":{"k":80},"81":{"k":"81"},"1.5":{"k":1.5},"0x10":{"k":16},"a":{"k":"a"}}}"#),
    (PORTS, r#".ports[] |= . + {"p": key}"#, r#"{"ports":{"80":{"n":"http","p":80},"81":{"n":"q","p":"81"},"1.5":{"n":"f","p":1.5},"0x10":{"n":"h","p":16},"a":{"n":"s","p":"a"}}}"#),
    (NUMS, ".m[] |= . + key", r#"{"m":{"80":81,"443":445},"l":{"7":{"8":{"n":1}}}}"#),
    (NUMS, ".m[] |= (key * 2)", r#"{"m":{"80":160,"443":886},"l":{"7":{"8":{"n":1}}}}"#),
    (PORTS, r#".ports[] |= "p-" + key"#, r#"{"ports":{"80":"p-80","81":"p-81","1.5":"p-1.5","0x10":"p-0x10","a":"p-a"}}"#),
    (PORTS, ".ports[] |= (key | tostring)", r#"{"ports":{"80":"80","81":"81","1.5":"1.5","0x10":"0x10","a":"a"}}"#),
    (PORTS, ".ports[] |= (key as $k | .x = $k)", r#"{"ports":{"80":{"n":"http","x":80},"81":{"n":"q","x":"81"},"1.5":{"n":"f","x":1.5},"0x10":{"n":"h","x":16},"a":{"n":"s","x":"a"}}}"#),
    (PORTS, ".ports[] |= (.x = 1 | key)", r#"{"ports":{"80":80,"81":"81","1.5":1.5,"0x10":16,"a":"a"}}"#),
    (TAGGED, ".t[] |= .k = key", r#"{"t":{"5":{"n":1,"k":5.0},"6":{"n":2,"k":"6"}}}"#),
    // `with`, whose body writes the node or a member of it, and one nested in another.
    (PORTS, "with(.ports[]; .port = key)", r#"{"ports":{"80":{"n":"http","port":80},"81":{"n":"q","port":"81"},"1.5":{"n":"f","port":1.5},"0x10":{"n":"h","port":16},"a":{"n":"s","port":"a"}}}"#),
    (PORTS, "with(.ports[]; . = key)", r#"{"ports":{"80":80,"81":"81","1.5":1.5,"0x10":16,"a":"a"}}"#),
    (PORTS, "with(.ports; with(.[]; .p = key))", r#"{"ports":{"80":{"n":"http","p":80},"81":{"n":"q","p":"81"},"1.5":{"n":"f","p":1.5},"0x10":{"n":"h","p":16},"a":{"n":"s","p":"a"}}}"#),
    (NUMS, "with(.m[]; . += key)", r#"{"m":{"80":81,"443":445},"l":{"7":{"8":{"n":1}}}}"#),
    // Named targets, a list of them, `[]?` and a `.` behind the `[]`.
    (PORTS, ".ports[80] |= key", r#"{"ports":{"80":80,"81":{"n":"q"},"1.5":{"n":"f"},"0x10":{"n":"h"},"a":{"n":"s"}}}"#),
    (PORTS, r#".ports."80" |= key"#, r#"{"ports":{"80":80,"81":{"n":"q"},"1.5":{"n":"f"},"0x10":{"n":"h"},"a":{"n":"s"}}}"#),
    (PORTS, r#".ports["1.5"] |= key"#, r#"{"ports":{"80":{"n":"http"},"81":{"n":"q"},"1.5":1.5,"0x10":{"n":"h"},"a":{"n":"s"}}}"#),
    (PORTS, r#".ports["81"] |= key"#, r#"{"ports":{"80":{"n":"http"},"81":"81","1.5":{"n":"f"},"0x10":{"n":"h"},"a":{"n":"s"}}}"#),
    (PORTS, "(.ports[80], .ports.a) |= key", r#"{"ports":{"80":80,"81":{"n":"q"},"1.5":{"n":"f"},"0x10":{"n":"h"},"a":"a"}}"#),
    (PORTS, ".ports[]? |= key", r#"{"ports":{"80":80,"81":"81","1.5":1.5,"0x10":16,"a":"a"}}"#),
    (PORTS, "(.ports[] | .) |= key", r#"{"ports":{"80":80,"81":"81","1.5":1.5,"0x10":16,"a":"a"}}"#),
    (NUMS, ".l[][] |= .k = key", r#"{"m":{"80":1,"443":2},"l":{"7":{"8":{"n":1,"k":8}}}}"#),
    (NUMS, ".l[] |= (.[] |= key)", r#"{"m":{"80":1,"443":2},"l":{"7":{"8":8}}}"#),
    // A nested update of the node itself.
    (PORTS, "with(.ports[]; . |= key)", r#"{"ports":{"80":80,"81":"81","1.5":1.5,"0x10":16,"a":"a"}}"#),
    (PORTS, ".ports[] |= (.x = 1 | . |= key)", r#"{"ports":{"80":80,"81":"81","1.5":1.5,"0x10":16,"a":"a"}}"#),
    (NUMS, ".m[] |= (. |= key | . |= key + 1)", r#"{"m":{"80":81,"443":444},"l":{"7":{"8":{"n":1}}}}"#),
    (PORTS, ".ports[] | . |= key", "80\n\"81\"\n1.5\n16\n\"a\""),
    // The key of a mapping climbed to.
    (PORTS, ".ports[].n |= (parent | key)", r#"{"ports":{"80":{"n":80},"81":{"n":"81"},"1.5":{"n":1.5},"0x10":{"n":16},"a":{"n":"a"}}}"#),
    (NUMS, ".l[][] |= .k = (parent | key)", r#"{"m":{"80":1,"443":2},"l":{"7":{"8":{"n":1,"k":7}}}}"#),
    // A filter that also navigates.
    (PORTS, ".ports[] |= [key, (.n | key)]", r#"{"ports":{"80":[80,"n"],"81":["81","n"],"1.5":[1.5,"n"],"0x10":[16,"n"],"a":["a","n"]}}"#),
    (PORTS, ".ports[] |= [(.n | key), (.n | parent | key)]", r#"{"ports":{"80":["n",80],"81":["n","81"],"1.5":["n",1.5],"0x10":["n",16],"a":["n","a"]}}"#),
    // An alias target reads the key it stands at, and an anchor its own.
    (ALIAS, ".m[] |= key", r#"{"a":{"n":1},"m":{"80":80,"b":"b","9":9},"c":9}"#),
    // A comparison goes by the text, and a key no number needs asks nothing new.
    (PORTS, ".ports[] |= (select(key == 80) | .x = 1)", r#"{"ports":{"80":{"n":"http","x":1},"81":{"n":"q"},"1.5":{"n":"f"},"0x10":{"n":"h"},"a":{"n":"s"}}}"#),
    (PORTS, r#".ports[] |= (select(key == "80") | .x = 1)"#, r#"{"ports":{"80":{"n":"http","x":1},"81":{"n":"q"},"1.5":{"n":"f"},"0x10":{"n":"h"},"a":{"n":"s"}}}"#),
    (STRINGS, ".m[] |= key", r#"{"m":{"80":"80","1.5":"1.5"}}"#),
    (STRINGS, ".m[] |= .k = key", r#"{"m":{"80":{"n":1,"k":"80"},"1.5":{"n":2,"k":"1.5"}}}"#),
    // An absent string key stays a string.
    (PORTS, r#".ports."99" |= key"#, r#"{"ports":{"80":{"n":"http"},"81":{"n":"q"},"1.5":{"n":"f"},"0x10":{"n":"h"},"a":{"n":"s"},"99":"99"}}"#),
];

#[test]
fn test_yq_update_filter_reads_a_number_key_as_the_number_10196() -> Result<()> {
    for (input, filter, want) in ROWS {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, input, &["-o=json", "-I=0"])?;
        assert_eq!(
            (code, stdout.trim_end_matches('\n')),
            (0, *want),
            "{filter} over {input}: {stderr}"
        );
    }
    Ok(())
}

/// The YAML keeps the key's own spelling.
#[test]
fn test_yq_update_filter_keeps_the_spelling_of_a_number_key_10196() -> Result<()> {
    for (filter, want) in [
        (
            ".ports[] |= key",
            "ports:\n  80: 80\n  \"81\": \"81\"\n  1.5: 1.5\n  0x10: 0x10\n  a: a\n",
        ),
        (
            "with(.ports[]; .n = key)",
            "ports:\n  80: {n: 80}\n  \"81\": {n: \"81\"}\n  1.5: {n: 1.5}\n  0x10: {n: 0x10}\n  a: {n: a}\n",
        ),
    ] {
        let (stdout, code) = run_yq_stdin(filter, PORTS, &[])?;
        assert_eq!((code, stdout.as_str()), (0, want), "{filter}");
    }
    Ok(())
}
