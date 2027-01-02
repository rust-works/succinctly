//! #10244: the body of an update that reads a `tag`, `type` or `kind` reads the node's. It read the
//! value's, `!!str` for `!Ref A` and for a plain date, so `.R |= unique_by(tag)` dropped nodes at
//! exit 0. Every row was captured from yq v4.53.3.

use anyhow::Result;

use crate::run_yq_stdin;

const CF: &str = "R:\n  - !Ref A\n  - !GetAtt B\n  - !Sub \"x\"\n  - plain\n";
const TYPES: &str = "R: [!Ref A, 3, !t {b: 2}, [1], plain, 2020-01-01]\nM: {x: !Ref A, y: 2}\n";
const DATES: &str = "d: [2020-01-01, x, \"2020-01-01\", 3]\n";
const ALIAS: &str = "a: &q str\nR:\n  - *q\n  - 3\n  - foo\n  - bar\nn: *q\n";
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
    (CF, ".R |= any_c(tag == \"!Sub\")", "R: true\n"),
    (CF, ".R |= (group_by(tag) | length)", "R: 4\n"),
    (CF, ".R |= (.[0] | tag)", "R: '!Ref'\n"),
    (
        CF,
        ".R |= ((.[0] | tag) as $t | map(select(tag == $t)))",
        "R:\n  - !Ref A\n",
    ),
    (
        CF,
        ".R |= (. + [\"z\"] | unique_by(tag))",
        "R:\n  - !Ref A\n  - !GetAtt B\n  - !Sub \"x\"\n  - plain\n",
    ),
    (
        CF,
        ".R[] |= tag",
        "R:\n  - !Ref '!Ref'\n  - !GetAtt '!GetAtt'\n  - !Sub \"!Sub\"\n  - '!!str'\n",
    ),
    (
        CF,
        ".R[1] |= type",
        "R:\n  - !Ref A\n  - !GetAtt '!GetAtt'\n  - !Sub \"x\"\n  - plain\n",
    ),
    (
        CF,
        ".R[] |= (tag == \"!!str\")",
        "R:\n  - !Ref false\n  - !GetAtt false\n  - !Sub false\n  - true\n",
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
        ".R |= sort_by(tag == \"!Ref\")",
        "R: [3, !t {b: 2}, [1], plain, 2020-01-01, !Ref A]\nM: {x: !Ref A, y: 2}\n",
    ),
    (
        TYPES,
        ".M |= map_values(tag)",
        "R: [!Ref A, 3, !t {b: 2}, [1], plain, 2020-01-01]\nM: {x: !Ref '!Ref', y: '!!int'}\n",
    ),
    (
        TYPES,
        ".M |= with_entries(.value |= tag)",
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
        ".d[] |= tag",
        "d: ['!!timestamp', '!!str', \"!!str\", '!!int']\n",
    ),
    (
        ALIAS,
        ".R |= sort_by(tag)",
        "a: &q str\nR:\n  - *q\n  - 3\n  - foo\n  - bar\nn: *q\n",
    ),
    (
        ALIAS,
        ".R |= unique_by(tag)",
        "a: &q str\nR:\n  - *q\n  - 3\n  - foo\nn: *q\n",
    ),
    (
        ALIAS,
        ".R |= map(tag)",
        "a: &q str\nR:\n  - \"\"\n  - '!!int'\n  - '!!str'\n  - '!!str'\nn: *q\n",
    ),
];

/// Updates that matched yq before: targets that hold one another, and a value computed from an
/// alias, must not be given the tag of the node the document had there.
const STILL_MATCHES: &[Row] = &[
    (
        PLAIN,
        ".a |= unique_by(tag)",
        "a: [x, 3, {b: 1}]\nm: {x: 1}\n",
    ),
    (PLAIN, ".. |= map(tag)", "- '!!seq'\n- '!!seq'\n"),
    (PLAIN, "(.a, .a[0]) |= (sort_by(tag) | reverse)", ""),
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
        ALIAS,
        "with(.R; .[0] = 1 | . |= unique_by(tag))",
        "a: &q str\nR:\n  - 1\n  - foo\nn: *q\n",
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
