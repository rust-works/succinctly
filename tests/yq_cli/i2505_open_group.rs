//! #2505: what a construction whose slots only the document can count (`[.l[]]`, `[(.b, 1)]`,
//! `{(.k): .b}`) copies from an alias joins the alias's group, so that a later write through the
//! anchor reaches the copy. Expected values are captured from yq v4.53.3 unless a row says otherwise.

use anyhow::Result;

use crate::run_yq_stdin;

const SEQ: &str = "a: &x 1\nb: *x\nl: [*x, 2]\nk: q\nm: {p: *x, q: 2}\n";
const NESTED: &str = "a: &x 1\nb: *x\ny: &y {r: *x}\nl: [*y, *x]\n";
const JSON: [&str; 2] = ["-o=json", "-I=0"];

#[test]
fn test_open_constructions_join_the_alias_group_2505() -> Result<()> {
    #[rustfmt::skip]
    let rows = [
        (SEQ, ".c = [.l[]] | .a = 5", "a: &x 5\nb: *x\nl: [*x, 2]\nk: q\nm: {p: *x, q: 2}\nc:\n  - *x\n  - 2\n", "{\"a\":5,\"b\":5,\"l\":[5,2],\"k\":\"q\",\"m\":{\"p\":5,\"q\":2},\"c\":[5,2]}\n"),
        (SEQ, ".c = [3, .l[], .b] | .a = 5", "a: &x 5\nb: *x\nl: [*x, 2]\nk: q\nm: {p: *x, q: 2}\nc:\n  - 3\n  - *x\n  - 2\n  - *x\n", "{\"a\":5,\"b\":5,\"l\":[5,2],\"k\":\"q\",\"m\":{\"p\":5,\"q\":2},\"c\":[3,5,2,5]}\n"),
        (SEQ, ".c = [.m[]] | .a = 5", "a: &x 5\nb: *x\nl: [*x, 2]\nk: q\nm: {p: *x, q: 2}\nc:\n  - *x\n  - 2\n", "{\"a\":5,\"b\":5,\"l\":[5,2],\"k\":\"q\",\"m\":{\"p\":5,\"q\":2},\"c\":[5,2]}\n"),
        (SEQ, ".c = {\"z\": [.l[]]} | .a = 5", "a: &x 5\nb: *x\nl: [*x, 2]\nk: q\nm: {p: *x, q: 2}\nc:\n  z:\n    - *x\n    - 2\n", "{\"a\":5,\"b\":5,\"l\":[5,2],\"k\":\"q\",\"m\":{\"p\":5,\"q\":2},\"c\":{\"z\":[5,2]}}\n"),
        (SEQ, ".c = [[.l[]], .b] | .a = 5", "a: &x 5\nb: *x\nl: [*x, 2]\nk: q\nm: {p: *x, q: 2}\nc:\n  - - *x\n    - 2\n  - *x\n", "{\"a\":5,\"b\":5,\"l\":[5,2],\"k\":\"q\",\"m\":{\"p\":5,\"q\":2},\"c\":[[5,2],5]}\n"),
        (SEQ, ".l = [3, .l[]] | .a = 5", "a: &x 5\nb: *x\nl: [3, *x, 2]\nk: q\nm: {p: *x, q: 2}\n", "{\"a\":5,\"b\":5,\"l\":[3,5,2],\"k\":\"q\",\"m\":{\"p\":5,\"q\":2}}\n"),
        (SEQ, ".b = [.l[]] | .a = 5", "a: &x 5\nb:\n  - *x\n  - 2\nl: [*x, 2]\nk: q\nm: {p: *x, q: 2}\n", "{\"a\":5,\"b\":[5,2],\"l\":[5,2],\"k\":\"q\",\"m\":{\"p\":5,\"q\":2}}\n"),
        (SEQ, ".c = [.zz, .b] | .a = 5", "a: &x 5\nb: *x\nl: [*x, 2]\nk: q\nm: {p: *x, q: 2}\nc:\n  - *x\n", "{\"a\":5,\"b\":5,\"l\":[5,2],\"k\":\"q\",\"m\":{\"p\":5,\"q\":2},\"c\":[5]}\n"),
        (SEQ, ".c = [(.b, 1)] | .a = 5", "a: &x 5\nb: *x\nl: [*x, 2]\nk: q\nm: {p: *x, q: 2}\nc:\n  - *x\n  - 1\n", "{\"a\":5,\"b\":5,\"l\":[5,2],\"k\":\"q\",\"m\":{\"p\":5,\"q\":2},\"c\":[5,1]}\n"),
        (SEQ, ".c = [(.b // 0), 1] | .a = 5", "a: &x 5\nb: *x\nl: [*x, 2]\nk: q\nm: {p: *x, q: 2}\nc:\n  - *x\n  - 1\n", "{\"a\":5,\"b\":5,\"l\":[5,2],\"k\":\"q\",\"m\":{\"p\":5,\"q\":2},\"c\":[5,1]}\n"),
        (SEQ, ".c = {(.k): .b, \"r\": 1} | .a = 5", "a: &x 5\nb: *x\nl: [*x, 2]\nk: q\nm: {p: *x, q: 2}\nc:\n  q: *x\n  r: 1\n", "{\"a\":5,\"b\":5,\"l\":[5,2],\"k\":\"q\",\"m\":{\"p\":5,\"q\":2},\"c\":{\"q\":5,\"r\":1}}\n"),
        (SEQ, ".c = {\"q\": .b, (.k): 1} | .a = 5", "a: &x 5\nb: *x\nl: [*x, 2]\nk: q\nm: {p: *x, q: 2}\nc:\n  q: 1\n", "{\"a\":5,\"b\":5,\"l\":[5,2],\"k\":\"q\",\"m\":{\"p\":5,\"q\":2},\"c\":{\"q\":1}}\n"),
        (SEQ, ".c = {\"q\": .b, \"q\": 1} | .a = 5", "a: &x 5\nb: *x\nl: [*x, 2]\nk: q\nm: {p: *x, q: 2}\nc:\n  q: 1\n", "{\"a\":5,\"b\":5,\"l\":[5,2],\"k\":\"q\",\"m\":{\"p\":5,\"q\":2},\"c\":{\"q\":1}}\n"),
        (SEQ, ".c = [.l[]] | .c[0] = 7 | .a = 5", "a: &x 5\nb: *x\nl: [*x, 2]\nk: q\nm: {p: *x, q: 2}\nc:\n  - 7\n  - 2\n", "{\"a\":5,\"b\":5,\"l\":[5,2],\"k\":\"q\",\"m\":{\"p\":5,\"q\":2},\"c\":[7,2]}\n"),
        (SEQ, ".c = [.l[]] | .l[0] = 7 | .a = 5", "a: &x 5\nb: *x\nl: [7, 2]\nk: q\nm: {p: *x, q: 2}\nc:\n  - *x\n  - 2\n", "{\"a\":5,\"b\":5,\"l\":[7,2],\"k\":\"q\",\"m\":{\"p\":5,\"q\":2},\"c\":[5,2]}\n"),
        (SEQ, ".c = [.l[]] | del(.l) | .a = 5", "a: &x 5\nb: *x\nk: q\nm: {p: *x, q: 2}\nc:\n  - *x\n  - 2\n", "{\"a\":5,\"b\":5,\"k\":\"q\",\"m\":{\"p\":5,\"q\":2},\"c\":[5,2]}\n"),
        (SEQ, ".c = [.l[]] | del(.c[0]) | .a = 5", "a: &x 5\nb: *x\nl: [*x, 2]\nk: q\nm: {p: *x, q: 2}\nc:\n  - 2\n", "{\"a\":5,\"b\":5,\"l\":[5,2],\"k\":\"q\",\"m\":{\"p\":5,\"q\":2},\"c\":[2]}\n"),
        (SEQ, ".c = [.l[]] | .a |= . + 1", "a: &x 2\nb: *x\nl: [*x, 2]\nk: q\nm: {p: *x, q: 2}\nc:\n  - *x\n  - 2\n", "{\"a\":2,\"b\":2,\"l\":[2,2],\"k\":\"q\",\"m\":{\"p\":2,\"q\":2},\"c\":[2,2]}\n"),
        (SEQ, ".l = [(.l[1] // 0), (.l[0] // 0)] | .a = 5", "a: &x 5\nb: *x\nl: [2, *x]\nk: q\nm: {p: *x, q: 2}\n", "{\"a\":5,\"b\":5,\"l\":[2,5],\"k\":\"q\",\"m\":{\"p\":5,\"q\":2}}\n"),
        (SEQ, ".c = [.l[]] | .a = [7] | .c[0][0] = 8", "a: &x\n  - 8\nb: *x\nl: [*x, 2]\nk: q\nm: {p: *x, q: 2}\nc:\n  - *x\n  - 2\n", "{\"a\":[8],\"b\":[8],\"l\":[[8],2],\"k\":\"q\",\"m\":{\"p\":[8],\"q\":2},\"c\":[[8],2]}\n"),
        (NESTED, ".c = [.l[]] | .a = 5", "a: &x 5\nb: *x\ny: &y {r: *x}\nl: [*y, *x]\nc:\n  - *y\n  - *x\n", "{\"a\":5,\"b\":5,\"y\":{\"r\":5},\"l\":[{\"r\":5},5],\"c\":[{\"r\":5},5]}\n"),
        (NESTED, ".c = [.l[]] | .y.r = 6", "a: &x 1\nb: *x\ny: &y {r: 6}\nl: [*y, *x]\nc:\n  - *y\n  - *x\n", "{\"a\":1,\"b\":1,\"y\":{\"r\":6},\"l\":[{\"r\":6},1],\"c\":[{\"r\":6},1]}\n"),
        (NESTED, ".c = [.l[]] | .c[0].n = 5", "a: &x 1\nb: *x\ny: &y {r: *x, n: 5}\nl: [*y, *x]\nc:\n  - *y\n  - *x\n", "{\"a\":1,\"b\":1,\"y\":{\"r\":1,\"n\":5},\"l\":[{\"r\":1,\"n\":5},1],\"c\":[{\"r\":1,\"n\":5},1]}\n"),
        (NESTED, ".c = [.l[0][]] | .a = 5", "a: &x 5\nb: *x\ny: &y {r: *x}\nl: [*y, *x]\nc:\n  - *x\n", "{\"a\":5,\"b\":5,\"y\":{\"r\":5},\"l\":[{\"r\":5},5],\"c\":[5]}\n"),
    ];
    for (input, filter, yaml, json) in rows {
        let got = run_yq_stdin(filter, input, &[])?;
        assert_eq!(got, (yaml.to_string(), 0), "{filter} on {input:?}");
        let json = (json.to_string(), 0);
        assert_eq!(run_yq_stdin(filter, input, &JSON)?, json, "json {filter}");
        assert_eq!(run_yq_stdin(".", yaml, &JSON)?, json, "reread {filter}");
    }
    Ok(())
}

/// The values alone: in these the copy may still be printed without its alias.
#[test]
fn test_open_constructions_follow_the_anchor_2505() -> Result<()> {
    #[rustfmt::skip]
    let rows = [
        (SEQ, ".c += [.l[]] | .a = 5", "{\"a\":5,\"b\":5,\"l\":[5,2],\"k\":\"q\",\"m\":{\"p\":5,\"q\":2},\"c\":[5,2]}\n"),
        (SEQ, ".c = [0, 0] | .c += [.l[], .b] | .a = 5", "{\"a\":5,\"b\":5,\"l\":[5,2],\"k\":\"q\",\"m\":{\"p\":5,\"q\":2},\"c\":[0,0,5,2,5]}\n"),
        (SEQ, ".l += [.l[]] | .a = 5", "{\"a\":5,\"b\":5,\"l\":[5,2,5,2],\"k\":\"q\",\"m\":{\"p\":5,\"q\":2}}\n"),
        (SEQ, ".c = [.l[]] + [1] | .a = 5", "{\"a\":5,\"b\":5,\"l\":[5,2],\"k\":\"q\",\"m\":{\"p\":5,\"q\":2},\"c\":[5,2,1]}\n"),
        (SEQ, ".c = (.l // []) + [1] | .a = 5", "{\"a\":5,\"b\":5,\"l\":[5,2],\"k\":\"q\",\"m\":{\"p\":5,\"q\":2},\"c\":[5,2,1]}\n"),
        (SEQ, ".c = [.zz, .b] | .c += [1] | .a = 5", "{\"a\":5,\"b\":5,\"l\":[5,2],\"k\":\"q\",\"m\":{\"p\":5,\"q\":2},\"c\":[5,1]}\n"),
        (SEQ, ".c = {(.k + \"z\"): .b} | .a = 5", "{\"a\":5,\"b\":5,\"l\":[5,2],\"k\":\"q\",\"m\":{\"p\":5,\"q\":2},\"c\":{\"qz\":5}}\n"),
        (SEQ, ".d = 1 | .c = [.l[]] | .a = 5", "{\"a\":5,\"b\":5,\"l\":[5,2],\"k\":\"q\",\"m\":{\"p\":5,\"q\":2},\"d\":1,\"c\":[5,2]}\n"),
        (SEQ, ".a = 3 | .c = [.l[]] | .a = 5", "{\"a\":5,\"b\":5,\"l\":[5,2],\"k\":\"q\",\"m\":{\"p\":5,\"q\":2},\"c\":[5,2]}\n"),
        (SEQ, ".c = [.l[]] | .d = [.c[]] | .a = 5", "{\"a\":5,\"b\":5,\"l\":[5,2],\"k\":\"q\",\"m\":{\"p\":5,\"q\":2},\"c\":[5,2],\"d\":[5,2]}\n"),
        (SEQ, ".c = [.l[]] | .c = [.c[], 4] | .a = 5", "{\"a\":5,\"b\":5,\"l\":[5,2],\"k\":\"q\",\"m\":{\"p\":5,\"q\":2},\"c\":[5,2,4]}\n"),
        (SEQ, ".c = [.l[] | [.]] | .a = 5", "{\"a\":5,\"b\":5,\"l\":[5,2],\"k\":\"q\",\"m\":{\"p\":5,\"q\":2},\"c\":[[5],[2]]}\n"),
        (SEQ, ".c = [.l[] | select(. != 9)] | .a = 5", "{\"a\":5,\"b\":5,\"l\":[5,2],\"k\":\"q\",\"m\":{\"p\":5,\"q\":2},\"c\":[5,2]}\n"),
        (SEQ, ".c = [.k[], .b] | .a = 5", "{\"a\":5,\"b\":5,\"l\":[5,2],\"k\":\"q\",\"m\":{\"p\":5,\"q\":2},\"c\":[5]}\n"),
        (NESTED, ".c = [.l[].r] | .a = 5", "{\"a\":5,\"b\":5,\"y\":{\"r\":5},\"l\":[{\"r\":5},5],\"c\":[5]}\n"),
        (NESTED, ".c = [.y[]] | .a = 5", "{\"a\":5,\"b\":5,\"y\":{\"r\":5},\"l\":[{\"r\":5},5],\"c\":[5]}\n"),
        (NESTED, ".c += [.l[]] | .y = 6", "{\"a\":1,\"b\":1,\"y\":6,\"l\":[6,1],\"c\":[6,1]}\n"),
    ];
    for (input, filter, json) in rows {
        let json = (json.to_string(), 0);
        assert_eq!(run_yq_stdin(filter, input, &JSON)?, json, "json {filter}");
        let (yaml, code) = run_yq_stdin(filter, input, &[])?;
        assert_eq!(code, 0, "{filter}");
        assert_eq!(run_yq_stdin(".", &yaml, &JSON)?, json, "reread {filter}");
    }
    Ok(())
}

/// yq reads the right side again for each of several targets, so an equal value may be another
/// node's: no copy is linked then, and a write below one never reaches the anchor.
#[test]
fn test_open_constructions_at_several_targets_link_nothing_2505() -> Result<()> {
    #[rustfmt::skip]
    let rows = [
        ("a: &x {r: 1}\nl: [*x, {r: 1}]\n", "(.l, .c) = [(.l[1] // 0), (.l[0] // 0)] | .c[1].r = 9", "{\"a\":{\"r\":1},\"l\":[{\"r\":1},{\"r\":1}],\"c\":[{\"r\":1},{\"r\":9}]}\n"),
        ("a: &x {r: 1}\nl: [*x, {r: 1}]\n", "(.l, .c) = [(.l[1] | select(true)), (.l[0] | select(true))] | .c[1].r = 9", "{\"a\":{\"r\":1},\"l\":[{\"r\":1},{\"r\":1}],\"c\":[{\"r\":1},{\"r\":9}]}\n"),
        ("a: &x {r: 1}\nl: [*x, {r: 1}]\n", "(.l, .c) = [(.l[1] // 0), (.l[0] // 0)] + [] | .c[1].r = 9", "{\"a\":{\"r\":1},\"l\":[{\"r\":1},{\"r\":1}],\"c\":[{\"r\":1},{\"r\":9}]}\n"),
        // yq has "l":[1,9],"c":[9,1] here: the copies keep the old value (limitations.md).
        ("a: &x 1\nl: [*x, 1]\n", "(.l, .c) = [(.l[1] // 0), (.l[0] // 0)] | .a = 9", "{\"a\":9,\"l\":[1,1],\"c\":[1,1]}\n"),
        ("a: &x 1\nl: [*x, 1]\n", "(.l, .c) = [(.l[1] // 0), (.l[0] // 0)] + [] | .a = 9", "{\"a\":9,\"l\":[1,1],\"c\":[1,1]}\n"),
    ];
    for (input, filter, json) in rows {
        let json = (json.to_string(), 0);
        assert_eq!(run_yq_stdin(filter, input, &JSON)?, json, "json {filter}");
    }
    Ok(())
}

/// An anchor that is given aliases of itself, which overflows yq's stack, is read once and not once
/// for each alias at every level: with four of them the first form never returned.
#[test]
fn test_anchor_holding_its_own_aliases_is_copied_2505() -> Result<()> {
    for count in [4, 8] {
        let input = format!("a: &x {{r: 1}}\nl: [{}]\n", vec!["*x"; count].join(", "));
        let spelled: Vec<String> = (0..count).map(|at| format!(".l[{at}]")).collect();
        let spelled = format!("[{}]", spelled.join(", "));
        for value in [spelled.as_str(), ".l", "[.l[]]"] {
            for (write, read) in [
                (".a = ", ".c = .a | .c"),
                (".a = ", ".c = [.a] | .c[0]"),
                (".a = ", ".a as $v | .c = $v | .c"),
                (".c = ", ".a = .c | .d = .a | .d"),
                (".a.all = ", ".c = .a | .c.all"),
                (".a.all += ", ".c = .a | .c.all"),
            ] {
                let filter = format!("{write}{value} | {read} | length");
                let got = run_yq_stdin(&filter, &input, &JSON)?;
                assert_eq!(got, (format!("{count}\n"), 0), "{filter}");
            }
        }
    }
    Ok(())
}
