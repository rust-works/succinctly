//! #9221: in a `with`, `sort_keys` and `map_values` change the node they are given, as `del` does (#6840).
//! They were read as a value to discard, so neither they nor the writes piped after them reached the
//! document. Every row was captured from yq v4.53.3.

use crate::run_yq_stdin;

const DOC: &str = "a: {c: 1, b: {z: 1, y: 2}} # A\nd: [3, 1]\nt: # T\n  z: 1 # z\n  # hy\n  y: &v 2 # y\n  x: 'q' # x\ns: \"k\"\n";

fn check(rows: &[(&str, &str)]) {
    for &(filter, expected) in rows {
        let (out, code) = run_yq_stdin(filter, DOC, &[]).unwrap();
        assert_eq!((out.as_str(), code), (expected, 0), "{filter}");
    }
}

/// `sort_keys` sorts the node `with` names, in the document, and what follows runs on that node.
#[test]
fn sort_keys_in_a_with_sorts_the_node_it_is_given_9221() {
    #[rustfmt::skip]
    check(&[
        ("with(.a; sort_keys(.))", "a: {b: {z: 1, y: 2}, c: 1} # A\nd: [3, 1]\nt: # T\n  z: 1 # z\n  # hy\n  y: &v 2 # y\n  x: 'q' # x\ns: \"k\"\n"),
        ("with(.a; sort_keys(..))", "a: {b: {y: 2, z: 1}, c: 1} # A\nd: [3, 1]\nt: # T\n  z: 1 # z\n  # hy\n  y: &v 2 # y\n  x: 'q' # x\ns: \"k\"\n"),
        ("with(.a; sort_keys(.b))", "a: {c: 1, b: {y: 2, z: 1}} # A\nd: [3, 1]\nt: # T\n  z: 1 # z\n  # hy\n  y: &v 2 # y\n  x: 'q' # x\ns: \"k\"\n"),
        ("with(.a; sort_keys(.nope))", "a: {c: 1, b: {z: 1, y: 2}} # A\nd: [3, 1]\nt: # T\n  z: 1 # z\n  # hy\n  y: &v 2 # y\n  x: 'q' # x\ns: \"k\"\n"),
        ("with(.a[]; sort_keys(.))", "a: {c: 1, b: {y: 2, z: 1}} # A\nd: [3, 1]\nt: # T\n  z: 1 # z\n  # hy\n  y: &v 2 # y\n  x: 'q' # x\ns: \"k\"\n"),
        ("with(.t; sort_keys(.))", "a: {c: 1, b: {z: 1, y: 2}} # A\nd: [3, 1]\nt: # T\n  x: 'q' # x\n  # hy\n  y: &v 2 # y\n  z: 1 # z\ns: \"k\"\n"),
        ("with(.s; sort_keys(.))", "a: {c: 1, b: {z: 1, y: 2}} # A\nd: [3, 1]\nt: # T\n  z: 1 # z\n  # hy\n  y: &v 2 # y\n  x: 'q' # x\ns: \"k\"\n"),
        ("with(.d; sort_keys(.))", "a: {c: 1, b: {z: 1, y: 2}} # A\nd: [3, 1]\nt: # T\n  z: 1 # z\n  # hy\n  y: &v 2 # y\n  x: 'q' # x\ns: \"k\"\n"),
        ("with(.a; sort_keys(.) | .c = 5)", "a: {b: {z: 1, y: 2}, c: 5} # A\nd: [3, 1]\nt: # T\n  z: 1 # z\n  # hy\n  y: &v 2 # y\n  x: 'q' # x\ns: \"k\"\n"),
        ("with(.a; .c = 5 | sort_keys(.))", "a: {b: {z: 1, y: 2}, c: 5} # A\nd: [3, 1]\nt: # T\n  z: 1 # z\n  # hy\n  y: &v 2 # y\n  x: 'q' # x\ns: \"k\"\n"),
        ("with(.a; sort_keys(.), .c = 5)", "a: {b: {z: 1, y: 2}, c: 5} # A\nd: [3, 1]\nt: # T\n  z: 1 # z\n  # hy\n  y: &v 2 # y\n  x: 'q' # x\ns: \"k\"\n"),
        ("with(.a; sort_keys(.) | del(.c))", "a: {b: {z: 1, y: 2}} # A\nd: [3, 1]\nt: # T\n  z: 1 # z\n  # hy\n  y: &v 2 # y\n  x: 'q' # x\ns: \"k\"\n"),
        ("with(.a; sort_keys(.) | del(.))", "d: [3, 1]\nt: # T\n  z: 1 # z\n  # hy\n  y: &v 2 # y\n  x: 'q' # x\ns: \"k\"\n"),
        ("with(.a; sort_keys(.) | del(line))", "d: [3, 1]\nt: # T\n  z: 1 # z\n  # hy\n  y: &v 2 # y\n  x: 'q' # x\ns: \"k\"\n"),
        ("with(.d; map_values(. + 1) | del(line))", "a: {c: 1, b: {z: 1, y: 2}} # A\nt: # T\n  z: 1 # z\n  # hy\n  y: &v 2 # y\n  x: 'q' # x\ns: \"k\"\n"),
        ("with(.a; sort_keys(.) | setpath([\"w\"]; 1))", "a: {b: {z: 1, y: 2}, c: 1, w: 1} # A\nd: [3, 1]\nt: # T\n  z: 1 # z\n  # hy\n  y: &v 2 # y\n  x: 'q' # x\ns: \"k\"\n"),
        ("with(.a; .b | sort_keys(.) | .w = 1)", "a: {c: 1, b: {y: 2, z: 1, w: 1}} # A\nd: [3, 1]\nt: # T\n  z: 1 # z\n  # hy\n  y: &v 2 # y\n  x: 'q' # x\ns: \"k\"\n"),
        ("with(.a; .[] | sort_keys(.))", "a: {c: 1, b: {y: 2, z: 1}} # A\nd: [3, 1]\nt: # T\n  z: 1 # z\n  # hy\n  y: &v 2 # y\n  x: 'q' # x\ns: \"k\"\n"),
        ("with(.a; select(.c == 1) | sort_keys(.))", "a: {b: {z: 1, y: 2}, c: 1} # A\nd: [3, 1]\nt: # T\n  z: 1 # z\n  # hy\n  y: &v 2 # y\n  x: 'q' # x\ns: \"k\"\n"),
        ("with(.a; select(.c == 2) | sort_keys(.))", "a: {c: 1, b: {z: 1, y: 2}} # A\nd: [3, 1]\nt: # T\n  z: 1 # z\n  # hy\n  y: &v 2 # y\n  x: 'q' # x\ns: \"k\"\n"),
        ("with(.a; . as $x | sort_keys(.))", "a: {b: {z: 1, y: 2}, c: 1} # A\nd: [3, 1]\nt: # T\n  z: 1 # z\n  # hy\n  y: &v 2 # y\n  x: 'q' # x\ns: \"k\"\n"),
        ("with(.a; sort_keys(.) | length)", "a: {b: {z: 1, y: 2}, c: 1} # A\nd: [3, 1]\nt: # T\n  z: 1 # z\n  # hy\n  y: &v 2 # y\n  x: 'q' # x\ns: \"k\"\n"),
        ("with(.a; with(.b; sort_keys(.) | .q = 1) | .r = 2)", "a: {c: 1, b: {y: 2, z: 1, q: 1}, r: 2} # A\nd: [3, 1]\nt: # T\n  z: 1 # z\n  # hy\n  y: &v 2 # y\n  x: 'q' # x\ns: \"k\"\n"),
        ("with(.a; sort_keys(.)) | .d[0] = 9", "a: {b: {z: 1, y: 2}, c: 1} # A\nd: [9, 1]\nt: # T\n  z: 1 # z\n  # hy\n  y: &v 2 # y\n  x: 'q' # x\ns: \"k\"\n"),
    ]);
}

/// A `sort_keys` or `map_values` beside a metadata write is a stage of the filter, as that write is (#7069).
#[test]
fn a_metadata_write_next_to_a_sort_keys_or_map_values_is_made_9221() {
    #[rustfmt::skip]
    check(&[
        ("with(.a; sort_keys(.) | .c line_comment=\"H\")", "a: {b: {z: 1, y: 2}, c: 1, # H\n} # A\nd: [3, 1]\nt: # T\n  z: 1 # z\n  # hy\n  y: &v 2 # y\n  x: 'q' # x\ns: \"k\"\n"),
        ("with(.t; .y line_comment=\"H\" | sort_keys(.))", "a: {c: 1, b: {z: 1, y: 2}} # A\nd: [3, 1]\nt: # T\n  x: 'q' # x\n  # hy\n  y: &v 2 # H\n  z: 1 # z\ns: \"k\"\n"),
        ("with(.t; sort_keys(.) | .y line_comment=\"H\")", "a: {c: 1, b: {z: 1, y: 2}} # A\nd: [3, 1]\nt: # T\n  x: 'q' # x\n  # hy\n  y: &v 2 # H\n  z: 1 # z\ns: \"k\"\n"),
        ("with(.a; sort_keys(.b) | . style=\"\")", "a:\n  c: 1\n  b: {y: 2, z: 1}\nd: [3, 1]\nt: # T\n  z: 1 # z\n  # hy\n  y: &v 2 # y\n  x: 'q' # x\ns: \"k\"\n"),
        ("with(.a; .c = 5 | sort_keys(.) | .c tag=\"!!str\")", "a: {b: {z: 1, y: 2}, c: \"5\"} # A\nd: [3, 1]\nt: # T\n  z: 1 # z\n  # hy\n  y: &v 2 # y\n  x: 'q' # x\ns: \"k\"\n"),
        ("with(.t; map_values(. + 1) | .z line_comment=\"H\")", "a: {c: 1, b: {z: 1, y: 2}} # A\nd: [3, 1]\nt: # T\n  z: 2 # H\n  # hy\n  y: &v 3 # y\n  x: 'q1' # x\ns: \"k\"\n"),
        ("with(.t; .z line_comment=\"H\" | map_values(.))", "a: {c: 1, b: {z: 1, y: 2}} # A\nd: [3, 1]\nt: # T\n  z: 1 # H\n  # hy\n  y: &v 2 # y\n  x: 'q' # x\ns: \"k\"\n"),
        ("with(.d; map_values(length) | . style=\"\")", "a: {c: 1, b: {z: 1, y: 2}} # A\nd:\n  - 1\n  - 1\nt: # T\n  z: 1 # z\n  # hy\n  y: &v 2 # y\n  x: 'q' # x\ns: \"k\"\n"),
        ("with(.d; map_values(. * 2) | . line_comment=\"H\")", "a: {c: 1, b: {z: 1, y: 2}} # A\nd: [6, 2] # H\nt: # T\n  z: 1 # z\n  # hy\n  y: &v 2 # y\n  x: 'q' # x\ns: \"k\"\n"),
        ("with(.d; map_values(\"k\") | .[0] tag=\"!!x\")", "a: {c: 1, b: {z: 1, y: 2}} # A\nd: [!!x k, k]\nt: # T\n  z: 1 # z\n  # hy\n  y: &v 2 # y\n  x: 'q' # x\ns: \"k\"\n"),
    ]);
}

/// `map_values` updates each value in place in yq, where `map` and `with_entries` build a new node.
#[test]
fn map_values_in_a_with_writes_each_value_9221() {
    #[rustfmt::skip]
    check(&[
        ("with(.d; map_values(. + 1))", "a: {c: 1, b: {z: 1, y: 2}} # A\nd: [4, 2]\nt: # T\n  z: 1 # z\n  # hy\n  y: &v 2 # y\n  x: 'q' # x\ns: \"k\"\n"),
        ("with(.d; map_values(. + 1) | .[0] = 9)", "a: {c: 1, b: {z: 1, y: 2}} # A\nd: [9, 2]\nt: # T\n  z: 1 # z\n  # hy\n  y: &v 2 # y\n  x: 'q' # x\ns: \"k\"\n"),
        ("with(.d; map_values(. + 1), map_values(. * 2))", "a: {c: 1, b: {z: 1, y: 2}} # A\nd: [8, 4]\nt: # T\n  z: 1 # z\n  # hy\n  y: &v 2 # y\n  x: 'q' # x\ns: \"k\"\n"),
        ("with(.a; .b | map_values(. + 1))", "a: {c: 1, b: {z: 2, y: 3}} # A\nd: [3, 1]\nt: # T\n  z: 1 # z\n  # hy\n  y: &v 2 # y\n  x: 'q' # x\ns: \"k\"\n"),
        ("with(.t; map_values(.))", "a: {c: 1, b: {z: 1, y: 2}} # A\nd: [3, 1]\nt: # T\n  z: 1 # z\n  # hy\n  y: &v 2 # y\n  x: 'q' # x\ns: \"k\"\n"),
        ("with(.a; map_values(length))", "a: {c: 1, b: 2} # A\nd: [3, 1]\nt: # T\n  z: 1 # z\n  # hy\n  y: &v 2 # y\n  x: 'q' # x\ns: \"k\"\n"),
        ("with(.nope; map_values(. + 1))", "a: {c: 1, b: {z: 1, y: 2}} # A\nd: [3, 1]\nt: # T\n  z: 1 # z\n  # hy\n  y: &v 2 # y\n  x: 'q' # x\ns: \"k\"\nnope: []\n"),
        ("with(.d; map(. + 1))", "a: {c: 1, b: {z: 1, y: 2}} # A\nd: [3, 1]\nt: # T\n  z: 1 # z\n  # hy\n  y: &v 2 # y\n  x: 'q' # x\ns: \"k\"\n"),
        ("with(.a; with_entries(.value = 1))", "a: {c: 1, b: {z: 1, y: 2}} # A\nd: [3, 1]\nt: # T\n  z: 1 # z\n  # hy\n  y: &v 2 # y\n  x: 'q' # x\ns: \"k\"\n"),
        ("with(.d; sort)", "a: {c: 1, b: {z: 1, y: 2}} # A\nd: [3, 1]\nt: # T\n  z: 1 # z\n  # hy\n  y: &v 2 # y\n  x: 'q' # x\ns: \"k\"\n"),
        ("with(.d; unique)", "a: {c: 1, b: {z: 1, y: 2}} # A\nd: [3, 1]\nt: # T\n  z: 1 # z\n  # hy\n  y: &v 2 # y\n  x: 'q' # x\ns: \"k\"\n"),
    ]);
}
