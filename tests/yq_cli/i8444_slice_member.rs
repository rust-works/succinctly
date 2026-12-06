//! #8444 (part C1): a yq slice is a new sequence whose members are the original element nodes,
//! under the slice's own indices. A member read through the path-context walk (`key`, `path`,
//! `parent` beside a node read, `select(key == ...)`, `key as $k`) now reads the element's comments,
//! line, anchor, alias, kind, tag and style from its node, and its key and path from the slice:
//! over `SEQ`, `.a[1:] | .[1] | [path, anchor, alias, kind, line, line_comment]` is
//! `[["a",1],"","one","alias",7,"line of alias"]` in yq and here, where it was
//! `[["a",1],"","","map",0,""]` (the element read as a plain value). Every row was captured from yq
//! v4.53.3 (Homebrew, `-o=json -I=0`).

use anyhow::Result;

use crate::run_yq_stdin_with_stderr;

/// Comments, an anchor, an alias, a tag and a flow sequence among the elements of `a`.
const SEQ: &str = "k: 1\nj: 3\na: &arr\n  - &one {p: 1} # line of one\n  # head of two\n  - two # line of two\n  - *one # line of alias\n  - !!str 3 # tagged\n  - [3, 4]\n  # foot of a\nc: *arr\n";
/// Commented flow sequences and a mapping under `x`.
const NESTED: &str = "x:\n  - [1, 2] # one\n  - [3, 4] # two\n  - k: v # three\n";

#[test]
fn a_slice_member_reads_its_node_at_the_slice_position_8444() -> Result<()> {
    for (doc, filter, out) in [
        (SEQ, ".a[1:] | .[] | [key, tag, line_comment, alias, kind, style, line]", "[0,\"!!str\",\"line of two\",\"two\",\"scalar\",\"\",6]\n[1,\"\",\"line of alias\",\"one\",\"alias\",\"\",7]\n[2,\"!!str\",\"tagged\",\"3\",\"scalar\",\"tagged\",8]\n[3,\"!!seq\",\"\",\"\",\"seq\",\"flow\",9]\n"),
        (SEQ, ".a[1:] | .[] | select(key == 1) | line_comment", "\"line of alias\"\n"),
        (SEQ, ".a[1:] | .[] | select(key == 1) | [kind, alias, line]", "[\"alias\",\"one\",7]\n"),
        (SEQ, ".a[1:] | .[1] | [path, anchor, alias, kind, line, line_comment]", "[[\"a\",1],\"\",\"one\",\"alias\",7,\"line of alias\"]\n"),
        (SEQ, ".a[1:] | .[0] | [path, head_comment, line_comment, line]", "[[\"a\",0],\"head of two\",\"line of two\",6]\n"),
        (SEQ, ".a[1:] | .[-1] | [path, foot_comment, style, line]", "[[\"a\",3],\"foot of a\",\"flow\",9]\n"),
        (SEQ, ".k as $i | .a[$i:] | .[] | [key, line_comment, kind, line]", "[0,\"line of two\",\"scalar\",6]\n[1,\"line of alias\",\"alias\",7]\n[2,\"tagged\",\"scalar\",8]\n[3,\"\",\"seq\",9]\n"),
        (SEQ, ".a[1:][1:] | .[] | [key, line_comment, kind, line]", "[0,\"line of alias\",\"alias\",7]\n[1,\"tagged\",\"scalar\",8]\n[2,\"\",\"seq\",9]\n"),
        (SEQ, ".a[1:] | .[1:] | .[] | [path, line_comment, line]", "[[\"a\",0],\"line of alias\",7]\n[[\"a\",1],\"tagged\",8]\n[[\"a\",2],\"\",9]\n"),
        (SEQ, ".a[1:] | .[2] | [key, tag, style]", "[2,\"!!str\",\"tagged\"]\n"),
        (SEQ, ".a[1:] | .[3] | [key, style, (.[] | line)]", "[3,\"flow\",9,9]\n"),
        (SEQ, ".a[1:] | .[3] | .[] | [path, line]", "[[\"a\",3,0],9]\n[[\"a\",3,1],9]\n"),
        (SEQ, ".a[0:] | .[] | [key, line_comment, kind]", "[0,\"line of one\",\"map\"]\n[1,\"line of two\",\"scalar\"]\n[2,\"line of alias\",\"alias\"]\n[3,\"tagged\",\"scalar\"]\n[4,\"\",\"seq\"]\n"),
        (SEQ, ".a[:2] | .[] | [key, line_comment, line]", "[0,\"line of one\",4]\n[1,\"line of two\",6]\n"),
        (SEQ, ".a[1:] | .[] | key as $k | [$k, line_comment]", "[0,\"line of two\"]\n[1,\"line of alias\"]\n[2,\"tagged\"]\n[3,\"\"]\n"),
        (SEQ, "[.a[1:] | .[] | [key, line_comment]]", "[[0,\"line of two\"],[1,\"line of alias\"],[2,\"tagged\"],[3,\"\"]]\n"),
        (SEQ, ".a[1:] | .[] | select(kind == \"alias\") | [key, alias]", "[1,\"one\"]\n"),
        (SEQ, ".a[1:] | .[] | [path, line_comment] | @json", "\"[[\\\"a\\\",0],\\\"line of two\\\"]\"\n\"[[\\\"a\\\",1],\\\"line of alias\\\"]\"\n\"[[\\\"a\\\",2],\\\"tagged\\\"]\"\n\"[[\\\"a\\\",3],\\\"\\\"]\"\n"),
        (SEQ, ".a[1:] | .[1] | parent | .[0] | [key, line_comment]", "[0,\"line of two\"]\n"),
        (SEQ, ".a[1:][1:][1:] | .[] | [path, line_comment]", "[[\"a\",0],\"tagged\"]\n[[\"a\",1],\"\"]\n"),
        (SEQ, ".a[-2:] | .[] | [key, line]", "[0,8]\n[1,9]\n"),
        (SEQ, ".a[1:-1] | .[] | [key, line_comment]", "[0,\"line of two\"]\n[1,\"line of alias\"]\n[2,\"tagged\"]\n"),
        (SEQ, ".a[1:] | .[] | select(tag == \"!!str\") | [key, line_comment]", "[0,\"line of two\"]\n[2,\"tagged\"]\n"),
        (SEQ, ".a[1:] | .[] | (key | tostring) + \":\" + line_comment", "\"0:line of two\"\n\"1:line of alias\"\n\"2:tagged\"\n\"3:\"\n"),
        (NESTED, ".x[1:] | .[] | [key, line_comment, (.[0] | line)]", "[0,\"two\",3]\n[1,\"\",0]\n"),
        (NESTED, ".x[1:] | .[0][1:] | .[] | [path, line]", "[[\"x\",0,0],3]\n"),
        (NESTED, ".x[1:] | .[1].k | [path, line, key]", "[[\"x\",1,\"k\"],4,\"k\"]\n"),
        (NESTED, ".x[:1] | .[0] | [key, line_comment, style]", "[0,\"one\",\"flow\"]\n"),
        (NESTED, ".x[1:] | .[] | [key, style]", "[0,\"flow\"]\n[1,\"\"]\n"),
    ] {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, doc, &["-o=json", "-I=0"])?;
        assert_eq!(
            (stdout.as_str(), stderr.as_str(), code),
            (out, "", 0),
            "{filter}"
        );
    }
    Ok(())
}
