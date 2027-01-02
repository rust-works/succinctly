//! #10244: the body of an update that reads a `tag`, `type` or `kind` reads the node's. It read the
//! value's, `!!str` for `!Ref A` and for a plain date, so `.R |= unique_by(tag)` dropped nodes at
//! exit 0. Every row was captured from yq v4.53.3.

use anyhow::Result;

use crate::run_yq_stdin;

const CF: &str = "R:\n  - !Ref A\n  - !GetAtt B\n  - !Sub \"x\"\n  - plain\n";
const TYPES: &str = "R: [!Ref A, 3, !t {b: 2}, [1], plain, 2020-01-01]\nM: {x: !Ref A, y: 2}\n";
const DATES: &str = "d: [2020-01-01, x, \"2020-01-01\", 3]\n";
const ALIAS: &str = "a: &q str\nR:\n  - *q\n  - 3\n  - foo\n  - bar\nn: *q\n";
const SHARED: &str = "L: &l [1, !Ref x]\nM: *l\nP: {l: *l}\nR: [1, 2, 3, *l]\n";
const PLAIN: &str = "a: [x, 3, {b: 1}]\nm: {x: 1}\n";

/// (input, filter, yq's output).
type Row = (&'static str, &'static str, &'static str);

const READS_THE_NODE: &[Row] = &[
    (
        CF,
        ".R |= unique_by(tag)",
        "R:\n  - !Ref A\n  - !GetAtt B\n  - !Sub \"x\"\n  - plain\n",
    ),
    (
        CF,
        ".R |= unique_by(type)",
        "R:\n  - !Ref A\n  - !GetAtt B\n  - !Sub \"x\"\n  - plain\n",
    ),
    (
        CF,
        "with(.R; . |= unique_by(tag))",
        "R:\n  - !Ref A\n  - !GetAtt B\n  - !Sub \"x\"\n  - plain\n",
    ),
    (
        CF,
        ".R |= (unique_by(tag) | .[1:])",
        "R:\n  - !GetAtt B\n  - !Sub \"x\"\n  - plain\n",
    ),
    (
        CF,
        ".R |= (sort_by(tag) | reverse)",
        "R:\n  - !Sub \"x\"\n  - !Ref A\n  - !GetAtt B\n  - plain\n",
    ),
    (CF, ".R |= (group_by(tag) | length)", "R: 4\n"),
    (CF, ".R |= (.[0] | tag)", "R: '!Ref'\n"),
    (
        CF,
        ".R |= (. + [\"z\"] | unique_by(tag))",
        "R:\n  - !Ref A\n  - !GetAtt B\n  - !Sub \"x\"\n  - plain\n",
    ),
    (
        CF,
        ".R[1] |= type",
        "R:\n  - !Ref A\n  - !GetAtt '!GetAtt'\n  - !Sub \"x\"\n  - plain\n",
    ),
    (
        TYPES,
        ".R |= sort_by(tag)",
        "R: [3, [1], plain, 2020-01-01, !Ref A, !t {b: 2}]\nM: {x: !Ref A, y: 2}\n",
    ),
    (
        TYPES,
        ".R |= unique_by(tag)",
        "R: [!Ref A, 3, !t {b: 2}, [1], plain, 2020-01-01]\nM: {x: !Ref A, y: 2}\n",
    ),
    (
        TYPES,
        ".M |= map_values(tag)",
        "R: [!Ref A, 3, !t {b: 2}, [1], plain, 2020-01-01]\nM: {x: !Ref '!Ref', y: '!!int'}\n",
    ),
    (
        TYPES,
        ".M |= map_values(type)",
        "R: [!Ref A, 3, !t {b: 2}, [1], plain, 2020-01-01]\nM: {x: !Ref '!Ref', y: '!!int'}\n",
    ),
    (
        TYPES,
        ".M.x |= tag",
        "R: [!Ref A, 3, !t {b: 2}, [1], plain, 2020-01-01]\nM: {x: !Ref '!Ref', y: 2}\n",
    ),
    (
        TYPES,
        ".R |= unique_by(tag) | .R |= length",
        "R: 6\nM: {x: !Ref A, y: 2}\n",
    ),
    (DATES, ".d |= unique_by(tag)", "d: [2020-01-01, x, 3]\n"),
    (
        DATES,
        ".d[0] |= tag",
        "d: ['!!timestamp', x, \"2020-01-01\", 3]\n",
    ),
    (
        "L:\n  - k: !x a\n  - k: !y b\n  - k: !x c\n",
        ".L |= unique_by(.k | tag)",
        "L:\n  - k: !x a\n  - k: !y b\n",
    ),
    (
        "L:\n  - k: !x a\n  - k: !y b\n  - k: !x c\n",
        ".L |= sort_by(.k | tag)",
        "L:\n  - k: !x a\n  - k: !x c\n  - k: !y b\n",
    ),
];

/// Updates that matched yq before: overlapping targets, and a target that is an alias or a value
/// computed from one, must not be given the tag of the node the document had there.
const STILL_MATCHES: &[Row] = &[
    (
        PLAIN,
        ".a |= unique_by(tag)",
        "a: [x, 3, {b: 1}]\nm: {x: 1}\n",
    ),
    (PLAIN, ".. |= map(tag)", "- '!!seq'\n- '!!seq'\n"),
    (
        TYPES,
        "(.R, .R) |= tag",
        "R: '!!str'\nM: {x: !Ref A, y: 2}\n",
    ),
    (
        TYPES,
        "(.R, .R) |= unique_by(kind)",
        "R: [!Ref A, !t {b: 2}, [1]]\nM: {x: !Ref A, y: 2}\n",
    ),
    (
        TYPES,
        ".R |= unique_by(kind)",
        "R: [!Ref A, !t {b: 2}, [1]]\nM: {x: !Ref A, y: 2}\n",
    ),
    (
        TYPES,
        ".R |= map(select(tag != \"!Ref\"))",
        "R: [3, !t {b: 2}, [1], plain, 2020-01-01]\nM: {x: !Ref A, y: 2}\n",
    ),
    (
        TYPES,
        ".M.x |= (\"q\" | tag)",
        "R: [!Ref A, 3, !t {b: 2}, [1], plain, 2020-01-01]\nM: {x: !Ref '!!str', y: 2}\n",
    ),
    (
        TYPES,
        ".M.x |= (tostring | tag)",
        "R: [!Ref A, 3, !t {b: 2}, [1], plain, 2020-01-01]\nM: {x: !Ref '!!str', y: 2}\n",
    ),
    (
        ALIAS,
        ".n |= (3 | tag)",
        "a: &q str\nR:\n  - *q\n  - 3\n  - foo\n  - bar\nn: '!!int'\n",
    ),
    (
        ALIAS,
        ".n |= (length | tag)",
        "a: &q str\nR:\n  - *q\n  - 3\n  - foo\n  - bar\nn: '!!int'\n",
    ),
    (
        ALIAS,
        ".R[] |= (tostring | tag)",
        "a: &q str\nR:\n  - '!!str'\n  - '!!str'\n  - '!!str'\n  - '!!str'\nn: *q\n",
    ),
    (
        ALIAS,
        ".n |= tag",
        "a: &q str\nR:\n  - *q\n  - 3\n  - foo\n  - bar\nn: \"\"\n",
    ),
    (
        ALIAS,
        ".R |= (.[0] = 1 | unique_by(tag))",
        "a: &q str\nR:\n  - 1\n  - foo\nn: *q\n",
    ),
    (
        ALIAS,
        ".n |= ((. = 3) | tag)",
        "a: &q str\nR:\n  - *q\n  - 3\n  - foo\n  - bar\nn: '!!int'\n",
    ),
    (
        ALIAS,
        "(.R, .R) |= map(tag)",
        "a: &q str\nR:\n  - '!!str'\n  - '!!str'\n  - '!!str'\n  - '!!str'\nn: *q\n",
    ),
    (
        SHARED,
        ".M |= (map(tag) | length)",
        "L: &l [1, !Ref x]\nM: 2\nP: {l: *l}\nR: [1, 2, 3, *l]\n",
    ),
    (
        SHARED,
        ".M |= (to_json | from_json | map(tag))",
        "L: &l [1, !Ref x]\nM: ['!!int', '!!str']\nP: {l: *l}\nR: [1, 2, 3, *l]\n",
    ),
    (
        SHARED,
        ".P.l |= (map(tag) | length)",
        "L: &l [1, !Ref x]\nM: *l\nP: {l: 2}\nR: [1, 2, 3, *l]\n",
    ),
    (
        SHARED,
        ".R[3] |= (map(tag) | length)",
        "L: &l [1, !Ref x]\nM: *l\nP: {l: *l}\nR: [1, 2, 3, 2]\n",
    ),
];

fn check(rows: &[Row]) -> Result<()> {
    for (input, filter, expected) in rows {
        let (stdout, exit_code) = run_yq_stdin(filter, input, &[])?;
        assert_eq!(exit_code, 0, "{filter} over {input:?}");
        assert_eq!(stdout, *expected, "{filter} over {input:?}");
    }
    Ok(())
}

#[test]
fn an_update_body_reads_the_tag_of_the_node_10244() -> Result<()> {
    check(READS_THE_NODE)
}

#[test]
fn an_update_body_keeps_the_tag_of_a_computed_value_10244() -> Result<()> {
    check(STILL_MATCHES)
}
