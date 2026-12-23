//! #9421: in a `|=` body where a pipe answered for an empty stage, the reads of the position around
//! it answered nothing, so `.a |= {"w": (.zz[]? | [key]), "x": key}` lost the write without an
//! error. Every expected output was captured from yq v4.53.3.

use anyhow::Result;

use crate::run_yq_stdin_with_stderr;

const DOC: &str = r#"{"a":{"n":1,"o":{"p":2}},"l":[3,4]}"#;

/// Reads of the target's own position beside the pipe that re-emitted.
#[rustfmt::skip]
const BESIDE: &[(&str, &str)] = &[
    (r#".a |= {"w": (.zz[]? | [key]), "x": key}"#, r#"{"a":{"w":[],"x":"a"},"l":[3,4]}"#),
    (r#".a |= {"x": key, "w": (.zz[]? | [key])}"#, r#"{"a":{"x":"a","w":[]},"l":[3,4]}"#),
    (r#".a |= {"w": (.zz[]? | [parent]), "x": 3, "y": path}"#, r#"{"a":{"w":[],"x":3,"y":["a"]},"l":[3,4]}"#),
    (r#".a |= {"w": (.o[]? | select(false) | [key]), "x": key}"#, r#"{"a":{"w":[],"x":"a"},"l":[3,4]}"#),
    (".a |= ((1 | select(false) | [key]) + [(. | key)])", r#"{"a":["a"],"l":[3,4]}"#),
    (".a |= [key, (1 | select(false) | [key])]", r#"{"a":["a",[]],"l":[3,4]}"#),
    (".a |= [(1 | select(false) | [key]), (path | .[0]), (key | length)]", r#"{"a":[[],"a",1],"l":[3,4]}"#),
    (r#".a |= [(1 | select(false) | [key]), (key == "a")]"#, r#"{"a":[[],true],"l":[3,4]}"#),
    (r#".a |= "\(1 | select(false) | [key])-\(key)""#, r#"{"a":"[]-a","l":[3,4]}"#),
    (".a |= ((1 | select(false) | [key][0]) // key)", r#"{"a":"a","l":[3,4]}"#),
    (".a.o |= [(1 | select(false) | [key]), (parent | key), (parent | .n)]", r#"{"a":{"n":1,"o":[[],"a",1]},"l":[3,4]}"#),
    (".l[] |= [(1 | select(false) | [key]), path]", r#"{"a":{"n":1,"o":{"p":2}},"l":[[[],["l",0]],[[],["l",1]]]}"#),
    (r#".a |= {(.n | key): (.zz[]? | [key]), "p": path}"#, r#"{"a":{"n":[],"p":["a"]},"l":[3,4]}"#),
];

/// Reads after a navigation, which stood at the value where they stand in the document.
#[rustfmt::skip]
const MOVED: &[(&str, &str)] = &[
    (".a |= [(1 | select(false) | [key]), (.n | path)]", r#"{"a":[[],["a","n"]],"l":[3,4]}"#),
    (".a |= [(select(false) | 5), (.n | path), key]", r#"{"a":[5,["a","n"],"a"],"l":[3,4]}"#),
    (r#".a |= [(select(key == "a") | [1]), (.n | key)]"#, r#"{"a":[[1],"n"],"l":[3,4]}"#),
    (".a |= [(1 | select(false) | [key]), (.n | parent | key)]", r#"{"a":[[],"a"],"l":[3,4]}"#),
    (".a |= [(1 | select(false) | [key]), (.n | (path, key))]", r#"{"a":[[],["a","n"],"n"],"l":[3,4]}"#),
    (".a |= [key, (.o | parent(2) | keys), (select(false) | 5)]", r#"{"a":["a",["a","l"],5],"l":[3,4]}"#),
    (".a |= [(1 | select(false) | [1] | path), key]", r#"{"a":[[],"a"],"l":[3,4]}"#),
    (".a |= [(1 | select(false) | [1] | key), key]", r#"{"a":["a"],"l":[3,4]}"#),
    (r#".a |= [(.o | select(false) | "x\(key)"), key]"#, r#"{"a":["x","a"],"l":[3,4]}"#),
    (".a |= [(.o[] | select(. == 9) | (key, 3)), key]", r#"{"a":[3,"a"],"l":[3,4]}"#),
    (".a |= [(.n | [(select(false) | [1]), key]), 2]", r#"{"a":[[[],"n"],2],"l":[3,4]}"#),
    (r#".a |= [(1 | select(false) | [1]), select((.n | key) == "n")]"#, r#"{"a":[[],{"n":1,"o":{"p":2}}],"l":[3,4]}"#),
    (r#".a |= (select((.n | key) == "n") | [(1 | select(false) | [key]), .n])"#, r#"{"a":[[],1],"l":[3,4]}"#),
];

/// The collection as one stage of the body, and in an update nested in it.
#[rustfmt::skip]
const STAGES: &[(&str, &str)] = &[
    (".a |= ([(1 | select(false) | [key]), key] | length)", r#"{"a":2,"l":[3,4]}"#),
    (".a |= (select(true) | [(1 | select(false) | [key]), key])", r#"{"a":[[],"a"],"l":[3,4]}"#),
    (r#".a |= (select(key == "a") | [(1 | select(false) | [key]), (.n | path)])"#, r#"{"a":[[],["a","n"]],"l":[3,4]}"#),
    (r#".a |= (select(key == "b") | [(1 | select(false) | [key]), key])"#, r#"{"a":[],"l":[3,4]}"#),
    (".a |= (.n |= [(1 | select(false) | [key]), key, (parent | keys)])", r#"{"a":{"n":[[],"n",["n","o"]],"o":{"p":2}},"l":[3,4]}"#),
    (r#".a |= (.k = key | .o |= {"w": (.zz[]? | [key]), "x": key})"#, r#"{"a":{"n":1,"o":{"w":[],"x":"o"},"k":"a"},"l":[3,4]}"#),
    (r#"with(.a.o; .p |= {"w": (.zz[]? | [key]), "x": path})"#, r#"{"a":{"n":1,"o":{"p":{"w":[],"x":["a","o","p"]}}},"l":[3,4]}"#),
];

/// A union of a read and a literal, which the walk of a union over a list re-emitted whole.
#[rustfmt::skip]
const COMMA: &[(&str, &str)] = &[
    (".l |= ([select(false) | (3, key)], .)", r#"{"a":{"n":1,"o":{"p":2}},"l":[3]}"#),
    (".a |= ((select(false) | (key, 3)), .)", r#"{"a":3,"l":[3,4]}"#),
    (".a.n |= ((select(false) | (key, 3)), key)", r#"{"a":{"n":3,"o":{"p":2}},"l":[3,4]}"#),
    (".a.n |= [select(false) | (key, key)]", r#"{"a":{"n":[],"o":{"p":2}},"l":[3,4]}"#),
    (".a.n |= [(select(false) | (3, key)), 1]", r#"{"a":{"n":[3,1],"o":{"p":2}},"l":[3,4]}"#),
    (".a.n |= [select(false) | (3, key) | . + 1]", r#"{"a":{"n":[4],"o":{"p":2}},"l":[3,4]}"#),
    (".a.n |= [select(true) | (key, 3)]", r#"{"a":{"n":["n",3],"o":{"p":2}},"l":[3,4]}"#),
    (r#".a |= [select(false) | (key + "x", {"k": key}, "k\(key)", 3)]"#, r#"{"a":["k",3],"l":[3,4]}"#),
    (".a |= [(select(.n), select(.o)) | (key, 3)]", r#"{"a":["a","a",3,3],"l":[3,4]}"#),
];

/// A union after a stage with several outputs runs each branch over them all, whatever a branch re-emits.
#[rustfmt::skip]
const ORDER: &[(&str, &str)] = &[
    (".l |= [(select(true), select(true)) | (key, [select(false) | 5])]", r#"{"a":{"n":1,"o":{"p":2}},"l":["l","l",[5],[5]]}"#),
    (".a |= [(key, 3) | (., [select(false) | 5])]", r#"{"a":["a",3,[5],[5]],"l":[3,4]}"#),
    (".a |= [(select(.n), select(.o)) | (key, [.zz[]? | 7])]", r#"{"a":["a","a",[7],[7]],"l":[3,4]}"#),
    (".a |= [(key, 3) | (., (select(false) | 5))]", r#"{"a":["a",3,5],"l":[3,4]}"#),
    (".a |= [(select(.n), select(.o)) | (key, [select(false) | (3, key)])]", r#"{"a":["a","a",[3],[3]],"l":[3,4]}"#),
];

/// What a nested update re-emitted is no answer of the filter around it, and it reads from where it stands.
#[rustfmt::skip]
const NESTED: &[(&str, &str)] = &[
    (".a |= (.o |= [(select(false) | 5), (.p | key)] | [.o, (.n | path)])", r#"{"a":[[5,"p"],["a","n"]],"l":[3,4]}"#),
    (".a |= (.o |= [(select(false) | 5), (.p | key)] | [.o, (.n | path), key])", r#"{"a":[[5,"p"],["a","n"],"a"],"l":[3,4]}"#),
    (r#".a |= (.o |= [(select(false) | 5), (.p | key)] | {"o": .o, "k": (.n | path), "me": key})"#, r#"{"a":{"o":[5,"p"],"k":["a","n"],"me":"a"},"l":[3,4]}"#),
    (".a |= [(select(false) | 5), (.n | key), (.o |= path)]", r#"{"a":[5,"n",{"n":1,"o":["a","o"]}],"l":[3,4]}"#),
];

fn check(rows: &[(&str, &str)]) -> Result<()> {
    for (filter, expected) in rows {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, DOC, &["-o=json", "-I=0"])?;
        assert_eq!(
            (stdout.trim_end(), code),
            (*expected, 0),
            "{filter}\n{stderr}"
        );
    }
    Ok(())
}

#[test]
fn a_position_read_beside_a_reemitted_stage_reads_the_target_9421() -> Result<()> {
    check(BESIDE)
}

#[test]
fn so_does_one_after_a_navigation_9421() -> Result<()> {
    check(MOVED)
}

#[test]
fn so_does_one_in_a_later_stage_or_a_nested_update_9421() -> Result<()> {
    check(STAGES)
}

#[test]
fn a_union_of_a_read_and_a_literal_reemits_the_literal_alone_9421() -> Result<()> {
    check(COMMA)
}

#[test]
fn a_union_keeps_its_branch_order_over_a_list_9421() -> Result<()> {
    check(ORDER)
}

#[test]
fn a_nested_update_that_reemitted_leaves_the_filter_around_it_alone_9421() -> Result<()> {
    check(NESTED)
}

#[test]
fn an_error_in_a_union_after_an_empty_stage_still_raises_9421() -> Result<()> {
    let filter = ".a |= [select(false) | (error(key), 3)]";
    let (stdout, _, code) = run_yq_stdin_with_stderr(filter, DOC, &["-o=json", "-I=0"])?;
    assert_eq!((stdout.as_str(), code), ("", 1));
    Ok(())
}

#[test]
fn an_error_after_a_navigation_beside_one_still_raises_9421() -> Result<()> {
    let filter = ".a |= [(1 | select(false) | [key]), (.n | error(key))]";
    let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, DOC, &["-o=json", "-I=0"])?;
    assert_eq!((stdout.as_str(), code), ("", 1), "{stderr}");
    assert!(stderr.contains("Error: n"), "{stderr}");
    Ok(())
}
