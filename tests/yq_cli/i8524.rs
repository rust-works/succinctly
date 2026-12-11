//! #8524: a `!!bool` or `!!null` scalar whose text does not name its value keeps that text
//! through a write elsewhere. Expected output captured from yq v4.53.3.

use crate::run_yq_stdin;

fn assert_yq(doc: &str, filter: &str, expected: &str) {
    let (out, code) = run_yq_stdin(filter, doc, &[]).unwrap();
    assert_eq!((out.as_str(), code), (expected, 0), "{filter} on {doc:?}");
}

const DOC: &str = "c: !!bool maybe # k\nd: [!!null zzz, !!bool yes]\ne: !!bool \"maybe\"\nf: !!null \"zzz\"\nb: 1\n";

#[test]
fn a_write_elsewhere_keeps_the_text() {
    assert_yq(
        DOC,
        ".b = 2",
        "c: !!bool maybe # k\nd: [!!null zzz, !!bool yes]\ne: !!bool \"maybe\"\nf: !!null \"zzz\"\nb: 2\n",
    );
    for filter in [".c |= .", ".c = .c", ". |= .", ".[] |= ."] {
        assert_yq(DOC, filter, DOC);
    }
}

#[test]
fn a_copy_takes_the_text_along() {
    assert_yq(
        "c: !!bool maybe\nb: 1\n",
        ".b = .c",
        "c: !!bool maybe\nb: !!bool maybe\n",
    );
}

#[test]
fn a_write_of_the_node_replaces_the_text() {
    let doc = "c: !!bool maybe\nb: 1\n";
    for filter in [".c = false", ".c = (.b == 2)", "with(.c; . = false)"] {
        assert_yq(doc, filter, "c: !!bool false\nb: 1\n");
    }
    assert_yq(doc, ".c |= not", "c: !!bool true\nb: 1\n");
}

#[test]
fn a_style_or_tag_write_reads_the_text() {
    let doc = "c: !!bool maybe\n";
    assert_yq(doc, ".c style=\"double\"", "c: !!bool \"maybe\"\n");
    assert_yq(doc, ".c tag=\"!!str\"", "c: !!str maybe\n");
}

#[test]
fn a_boolean_operator_writes_a_new_node() {
    let doc = "a: True\nb: 1\n";
    for filter in [
        ".a = (.b == 1)",
        ".a = (.a and true)",
        ".a = (.b == 1 or false)",
        ".a = (.a | not | not)",
    ] {
        assert_yq(doc, filter, "a: true\nb: 1\n");
    }
    // `//` hands on the node it picked.
    assert_yq(doc, ".a = (.a // false)", doc);
}

#[test]
fn a_computed_write_of_an_equal_value_replaces_the_text() {
    let doc = "c: !!bool maybe\nb: false\n";
    for filter in [
        ".b as $x | .c = $x",
        ".c = has(\"z\")",
        ".c = (.b // false)",
        ".c = .b | select(true)",
    ] {
        assert_yq(doc, filter, "c: !!bool false\nb: false\n");
    }
}

#[test]
fn text_that_needs_quoting_is_quoted() {
    let doc = "c: !!null \"[x\"\nd: !!null ~\n";
    assert_yq(doc, ".c style=\"\"", "c: !!null '[x'\nd: !!null ~\n");
    assert_yq(doc, ".d = .c", "c: !!null \"[x\"\nd: !!null '[x'\n");
    assert_yq(
        "c: !!null a,b\nd: [1]\n",
        ".d[0] = .c",
        "c: !!null a,b\nd: [!!null 'a,b']\n",
    );
}
