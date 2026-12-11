//! #6996: a block scalar under `--- - x: >` takes the lines yq gives it, and none of them is read
//! a second time as an entry. Expected output captured from yq v4.53.3.

use crate::run_yq_stdin;

fn read(doc: &str) -> (String, i32) {
    run_yq_stdin(".", doc, &["-o=json", "-I=0"]).unwrap()
}

#[test]
fn a_deeper_line_is_only_the_scalars_text() {
    for (doc, expected) in [
        ("--- - x: >\n\n      b: 2\n", "[{\"x\":\"b: 2\\n\"}]\n"),
        ("--- - x: |\n\n      b: 2\n", "[{\"x\":\"b: 2\\n\"}]\n"),
        (
            "--- - - x: >\n\n        b: 2\n",
            "[[{\"x\":\"b: 2\\n\"}]]\n",
        ),
        ("--- - &a x: >\n\n      b: 2\n", "[{\"x\":\"b: 2\\n\"}]\n"),
        ("--- - x: >\n\n   b: 2\n", "[{\"x\":\"b: 2\\n\"}]\n"),
        ("---   - x: >\n\n      b: 2\n", "[{\"x\":\"b: 2\\n\"}]\n"),
        (
            "--- - x: >\n\n      b: 2\n      c: 3\n",
            "[{\"x\":\"b: 2 c: 3\\n\"}]\n",
        ),
        (
            "--- - x: >\n\n      b: 2\n- y\n",
            "[{\"x\":\"b: 2\\n\"},\"y\"]\n",
        ),
    ] {
        assert_eq!(read(doc), (expected.to_string(), 0), "{doc:?}");
    }
}

#[test]
fn the_neighbouring_shapes_are_unchanged() {
    for (doc, expected) in [
        ("--- x: >\n\n  b: 2\n", "{\"x\":\"b: 2\\n\"}\n"),
        ("--- x: >\n\nb: 2\n", "{\"x\":\"\",\"b\":2}\n"),
        ("--- - >\n\n  b: 2\n", "[\"b: 2\\n\"]\n"),
    ] {
        assert_eq!(read(doc), (expected.to_string(), 0), "{doc:?}");
    }
}

#[test]
fn a_mapping_on_the_marker_line_still_refuses_a_dedented_list() {
    // yq refuses this document too.
    let (_, code) = read("--- k:\n  - x: >\n       b: 2\n");
    assert_ne!(code, 0);
}

#[test]
fn an_explicit_indent_is_counted_from_the_same_column() {
    for (doc, expected) in [
        ("--- - x: |2\n\n    b: 2\n", "[{\"x\":\"b: 2\\n\"}]\n"),
        ("--- - x: |2\n\n      b: 2\n", "[{\"x\":\"  b: 2\\n\"}]\n"),
    ] {
        assert_eq!(read(doc), (expected.to_string(), 0), "{doc:?}");
    }
}
