//! #9165: a yq-mode fold (`ireduce`) whose UPDATE writes through a path of several plain steps
//! (`.z[0] += $v`, `.m.a = $v`, `.m[$v] = 1`), or deletes a plain field before a write
//! (`del(.y) | .z = $v`), works on the state it owns and no longer re-indexes the whole state every
//! step. Every row is yq v4.53.3's answer. The neighbours that stay on the evaluator are here too: an
//! index from the end or past it, a `del` of an item, a step into a scalar.

use crate::run_yq_stdin;

const DOC: &str = "x: [3, 1, 2]\nk: {z: [10, 20], m: {a: 1, b: [5]}, y: 7, s: \"t\", n: 4}\nr: [{n: a, v: 1}, {n: b, v: [2]}, {n: a}]\ng: [q*, r?, q*]\n";

#[test]
fn a_fold_writes_and_deletes_in_place_as_yq_does_9165() {
    #[rustfmt::skip]
    let rows: &[(&str, &str)] = &[
        (".x[] as $v ireduce (.k; .z[0] += $v)", r#"{"z":[16,20],"m":{"a":1,"b":[5]},"y":7,"s":"t","n":4}"#),
        (".x[] as $v ireduce (.k; .z[0] -= $v)", r#"{"z":[4,20],"m":{"a":1,"b":[5]},"y":7,"s":"t","n":4}"#),
        (".x[] as $v ireduce (.k; .z[1] *= $v)", r#"{"z":[10,120],"m":{"a":1,"b":[5]},"y":7,"s":"t","n":4}"#),
        (".x[] as $v ireduce (.k; .z[0] = $v)", r#"{"z":[2,20],"m":{"a":1,"b":[5]},"y":7,"s":"t","n":4}"#),
        (".x[] as $v ireduce (.k; .z[-1] = $v)", r#"{"z":[10,2],"m":{"a":1,"b":[5]},"y":7,"s":"t","n":4}"#),
        (".x[] as $v ireduce (.k; .z[5] = $v)", r#"{"z":[10,20,null,null,null,2],"m":{"a":1,"b":[5]},"y":7,"s":"t","n":4}"#),
        (".x[] as $v ireduce (.k; .z[2] += $v)", r#"{"z":[10,20,6],"m":{"a":1,"b":[5]},"y":7,"s":"t","n":4}"#),
        (".x[] as $v ireduce (.k; .m.a = $v)", r#"{"z":[10,20],"m":{"a":2,"b":[5]},"y":7,"s":"t","n":4}"#),
        (".x[] as $v ireduce (.k; .m.a += $v)", r#"{"z":[10,20],"m":{"a":7,"b":[5]},"y":7,"s":"t","n":4}"#),
        (".x[] as $v ireduce (.k; .m.q = $v)", r#"{"z":[10,20],"m":{"a":1,"b":[5],"q":2},"y":7,"s":"t","n":4}"#),
        (".x[] as $v ireduce (.k; .m.q += $v)", r#"{"z":[10,20],"m":{"a":1,"b":[5],"q":6},"y":7,"s":"t","n":4}"#),
        (".x[] as $v ireduce (.k; .m.b += [$v])", r#"{"z":[10,20],"m":{"a":1,"b":[5,3,1,2]},"y":7,"s":"t","n":4}"#),
        (".x[] as $v ireduce (.k; .m.b += $v)", r#"{"z":[10,20],"m":{"a":1,"b":[5,3,1,2]},"y":7,"s":"t","n":4}"#),
        (".x[] as $v ireduce (.k; .w.b += [$v])", r#"{"z":[10,20],"m":{"a":1,"b":[5]},"y":7,"s":"t","n":4,"w":{"b":[3,1,2]}}"#),
        (".x[] as $v ireduce (.k; .m.b[0] += $v)", r#"{"z":[10,20],"m":{"a":1,"b":[11]},"y":7,"s":"t","n":4}"#),
        (".x[] as $v ireduce (.k; .s.q = $v)", r#"{"z":[10,20],"m":{"a":1,"b":[5]},"y":7,"s":"t","n":4}"#),
        (".x[] as $v ireduce (.k; .n.q += $v)", r#"{"z":[10,20],"m":{"a":1,"b":[5]},"y":7,"s":"t","n":4}"#),
        (".x[] as $v ireduce (.k; del(.y) | .z = $v)", r#"{"z":2,"m":{"a":1,"b":[5]},"s":"t","n":4}"#),
        (".x[] as $v ireduce (.k; del(.y))", r#"{"z":[10,20],"m":{"a":1,"b":[5]},"s":"t","n":4}"#),
        (".x[] as $v ireduce (.k; del(.m.a) | .m.c = $v)", r#"{"z":[10,20],"m":{"b":[5],"c":2},"y":7,"s":"t","n":4}"#),
        (".x[] as $v ireduce (.k; .y = $v | del(.s))", r#"{"z":[10,20],"m":{"a":1,"b":[5]},"y":2,"n":4}"#),
        (".x[] as $v ireduce (.k; del(.nope) | .y += $v)", r#"{"z":[10,20],"m":{"a":1,"b":[5]},"y":13,"s":"t","n":4}"#),
        (".x[] as $v ireduce (.k; del(.z[0]) | .y += $v)", r#"{"z":[],"m":{"a":1,"b":[5]},"y":13,"s":"t","n":4}"#),
        (".x[] as $v ireduce (.k; del(.m.a) | .m.a = $v)", r#"{"z":[10,20],"m":{"b":[5],"a":2},"y":7,"s":"t","n":4}"#),
        (".x[] as $v ireduce (.k; del(.s.q) | .y = $v)", r#"{"z":[10,20],"m":{"a":1,"b":[5]},"y":2,"s":"t","n":4}"#),
        (".x[] as $v ireduce (.k; .z += [$v] | .y = 1)", r#"{"z":[10,20,3,1,2],"m":{"a":1,"b":[5]},"y":1,"s":"t","n":4}"#),
        (".x[] as $v ireduce (.k; .z += [$v] | .w = .z)", r#"{"z":[10,20,3,1,2],"m":{"a":1,"b":[5]},"y":7,"s":"t","n":4,"w":[10,20,3,1,2]}"#),
        (".r[] as $v ireduce ({}; .m[$v.n] = 1)", r#"{"m":{"a":1,"b":1}}"#),
        (".r[] as $v ireduce ({}; .m[$v.n] = $v.v)", r#"{"m":{"a":1,"b":[2]}}"#),
        (".r[] as $v ireduce ({}; .m[$v.n] += 1)", r#"{"m":{"a":2,"b":1}}"#),
        (".r[] as $v ireduce (.k; .m.a = $v.v)", r#"{"z":[10,20],"m":{"a":[2],"b":[5]},"y":7,"s":"t","n":4}"#),
        (".r[] as $v ireduce (.k; .m.b += $v.v)", r#"{"z":[10,20],"m":{"a":1,"b":[5,1,2]},"y":7,"s":"t","n":4}"#),
        (".r[] as $v ireduce (.k; del(.y) | .m[$v.n] = $v.v)", r#"{"z":[10,20],"m":{"a":1,"b":[2]},"s":"t","n":4}"#),
        (".x[] as $v ireduce ({}; .a.b.c = $v)", r#"{"a":{"b":{"c":2}}}"#),
        (".x[] as $v ireduce ([[0], 1]; .[0][0] += $v)", "[[6],1]"),
        (".x[] as $v ireduce (.k; .m.a = $v | .m.b = $v)", r#"{"z":[10,20],"m":{"a":2,"b":2},"y":7,"s":"t","n":4}"#),
        (".x[] as $v ireduce (null; .a.b += $v)", r#"{"a":{"b":6}}"#),
        // A key with a glob writes into every key it matches, or is created if it matches none.
        (r#".x[] as $v ireduce (.k; .["m*"] = $v)"#, r#"{"z":[10,20],"m":2,"y":7,"s":"t","n":4}"#),
        (r#".x[] as $v ireduce (.k; .["y*"] += $v)"#, r#"{"z":[10,20],"m":{"a":1,"b":[5]},"y":13,"s":"t","n":4}"#),
        (r#".x[] as $v ireduce (.k; .["?"] = $v)"#, r#"{"z":2,"m":2,"y":2,"s":2,"n":2}"#),
        (r#".x[] as $v ireduce (.k; .["q*"] = $v)"#, r#"{"z":[10,20],"m":{"a":1,"b":[5]},"y":7,"s":"t","n":4,"q*":2}"#),
        (r#".x[] as $v ireduce (.k; .["m*"].a = $v)"#, r#"{"z":[10,20],"m":{"a":2,"b":[5]},"y":7,"s":"t","n":4}"#),
        (r#".x[] as $v ireduce (.k; .["m*"].a += $v)"#, r#"{"z":[10,20],"m":{"a":7,"b":[5]},"y":7,"s":"t","n":4}"#),
        (r#".x[] as $v ireduce (.k; .m["q*"] = $v)"#, r#"{"z":[10,20],"m":{"a":1,"b":[5],"q*":2},"y":7,"s":"t","n":4}"#),
        (r#".x[] as $v ireduce (.k; .m["q*"] += $v)"#, r#"{"z":[10,20],"m":{"a":1,"b":[5],"q*":6},"y":7,"s":"t","n":4}"#),
        // The same from a key the data holds, which the write sees as a plain name.
        (".g[] as $v ireduce (.k; .[$v] = 1)", r#"{"z":[10,20],"m":{"a":1,"b":[5]},"y":7,"s":"t","n":4,"q*":1,"r?":1}"#),
        (".g[] as $v ireduce (.k; .[$v] += 1)", r#"{"z":[10,20],"m":{"a":1,"b":[5]},"y":7,"s":"t","n":4,"q*":2,"r?":1}"#),
        (".g[] as $v ireduce (.k; .m[$v] = 1)", r#"{"z":[10,20],"m":{"a":1,"b":[5],"q*":1,"r?":1},"y":7,"s":"t","n":4}"#),
        (".g[] as $v ireduce (.k; .m[$v] += 1)", r#"{"z":[10,20],"m":{"a":1,"b":[5],"q*":2,"r?":1},"y":7,"s":"t","n":4}"#),
    ];
    for &(filter, expected) in rows {
        let (out, code) = run_yq_stdin(filter, DOC, &["-o=json", "-I=0"]).unwrap();
        assert_eq!((out.trim_end(), code), (expected, 0), "{filter}");
    }
}

/// The state is no longer read back from its JSON, which wrote every null as `null`.
#[test]
fn a_fold_keeps_how_the_nulls_in_its_state_are_written_9165() {
    let doc = "k: {a: ~, b: Null, e: , z: [~, 1], m: {a: 1}, y: 2}\nx: [1, 2]\n";
    for (update, y) in [(".m.a = $v", "y: 2\n"), ("del(.y) | .m.a = $v", "")] {
        let filter = format!(".x[] as $v ireduce (.k; {update})");
        let (out, code) = run_yq_stdin(&filter, doc, &["-P"]).unwrap();
        let expected = format!("a: ~\nb: Null\ne:\nz:\n  - ~\n  - 1\nm:\n  a: 2\n{y}");
        assert_eq!((out, code), (expected, 0), "{filter}");
    }
}

/// A step costs the same however much the state holds. Re-indexing it on each of these steps, as
/// before, takes minutes.
#[test]
fn a_fold_over_a_large_state_is_not_quadratic_9165() {
    const N: usize = 20_000;
    let items: Vec<String> = (0..N).map(|i| i.to_string()).collect();
    let doc = format!("x: [{0}]\nk: {{z: [{0}], m: {{a: 1}}}}\n", items.join(", "));
    let keys: Vec<String> = (0..N).map(|i| format!("k{i}")).collect();
    let keyed = format!("x: [{}]\nk: {{m: {{a: 1}}}}\n", keys.join(", "));
    let filter = ".x[] as $v ireduce (.k; .m[$v] = 1) | .m | length";
    let (out, code) = run_yq_stdin(filter, &keyed, &[]).unwrap();
    assert_eq!((out.trim_end(), code), ((N + 1).to_string().as_str(), 0));
    let sum = N * (N - 1) / 2;
    let last = N - 1;
    for (update, read, expected) in [
        (".z[0] += $v", ".z[0]", sum.to_string()),
        (".m.a = $v", ".m.a", last.to_string()),
        ("del(.y) | .y = $v", ".y", last.to_string()),
    ] {
        let filter = format!(".x[] as $v ireduce (.k; {update}) | {read}");
        let (out, code) = run_yq_stdin(&filter, &doc, &[]).unwrap();
        assert_eq!((out.trim_end(), code), (expected.as_str(), 0), "{filter}");
    }
}
