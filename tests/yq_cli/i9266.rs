//! #9266: a yq fold whose later stage copies a field of the state (`.z += [$v] | .w = .z`) wrote the
//! whole state out and read it back on every step. The field is now copied where it lies.
//!
//! Every answer is yq v4.53.3's.

use anyhow::Result;

use crate::{run_yq_stdin, run_yq_stdin_with_stderr};

const STATE: &str = "x: [5, 6, 7]\nk: {z: [0, 1], m: {a: 1}, y: 1}\n";
const SPARSE: &str = "x: [5, 6, 7]\nk: {m: {a: 1}, y: null, s: \"a\", t: \"1\", 1: i}\n";

#[test]
fn a_fold_stage_that_copies_a_field_of_the_state_matches_yq_9266() -> Result<()> {
    #[rustfmt::skip]
    let rows: &[(&str, &str, &str)] = &[
        (STATE, ".x[] as $v ireduce (.k; .z += [$v] | .w = .z)", r#"{"z":[0,1,5,6,7],"m":{"a":1},"y":1,"w":[0,1,5,6,7]}"#),
        (STATE, ".x[] as $v ireduce (.k; .z += [$v] | .w = .y)", r#"{"z":[0,1,5,6,7],"m":{"a":1},"y":1,"w":1}"#),
        (STATE, ".x[] as $v ireduce (.k; .w = .z | .z += [$v])", r#"{"z":[0,1,5,6,7],"m":{"a":1},"y":1,"w":[0,1,5,6]}"#),
        (STATE, ".x[] as $v ireduce (.k; .z += [$v] | .w = .z | .w += [0])", r#"{"z":[0,1,5,6,7],"m":{"a":1},"y":1,"w":[0,1,5,6,7,0]}"#),
        (STATE, ".x[] as $v ireduce (.k; .z += [$v] | .w = .z | .z += [9])", r#"{"z":[0,1,5,9,6,9,7,9],"m":{"a":1},"y":1,"w":[0,1,5,9,6,9,7]}"#),
        (STATE, ".x[] as $v ireduce (.k; .w = .m | .w.a = $v)", r#"{"z":[0,1],"m":{"a":1},"y":1,"w":{"a":7}}"#),
        (STATE, ".x[] as $v ireduce (.k; .w = .m | .m.a = $v)", r#"{"z":[0,1],"m":{"a":7},"y":1,"w":{"a":6}}"#),
        (STATE, ".x[] as $v ireduce (.k; .w = .m.a | .m.a = $v)", r#"{"z":[0,1],"m":{"a":7},"y":1,"w":6}"#),
        (STATE, ".x[] as $v ireduce (.k; .m = .m.a)", r#"{"z":[0,1],"m":1,"y":1}"#),
        (STATE, ".x[] as $v ireduce (.k; .w = .absent)", r#"{"z":[0,1],"m":{"a":1},"y":1,"w":null}"#),
        (STATE, ".x[] as $v ireduce (.k; .z += [$v] | .w = .z | .u = .w)", r#"{"z":[0,1,5,6,7],"m":{"a":1},"y":1,"w":[0,1,5,6,7],"u":[0,1,5,6,7]}"#),
        (STATE, ".x[] as $v ireduce (.k; .w = .m | del(.m.a))", r#"{"z":[0,1],"m":{},"y":1,"w":{}}"#),
        (STATE, ".x[] as $v ireduce (.k; del(.z) | .w = .z)", r#"{"m":{"a":1},"y":1,"w":null}"#),
        (STATE, ".x[] as $v ireduce (.k; .w = .z | .z[0] = $v)", r#"{"z":[7,1],"m":{"a":1},"y":1,"w":[6,1]}"#),
        (STATE, ".x[] as $v ireduce (.k; .w.p = .z)", r#"{"z":[0,1],"m":{"a":1},"y":1,"w":{"p":[0,1]}}"#),
        (STATE, ".x[] as $v ireduce (.k; .y += $v | .m = .m)", r#"{"z":[0,1],"m":{"a":1},"y":19}"#),
        (STATE, ".x[] as $v ireduce (.k; .m.a += $v | .m.a = .m.a)", r#"{"z":[0,1],"m":{"a":19},"y":1}"#),
        (STATE, ".x[] as $v ireduce (.k; .z += [$v] | .z[0] = .m.a)", r#"{"z":[1,1,5,6,7],"m":{"a":1},"y":1}"#),
        (STATE, ".x[] as $v ireduce (.k; .m.a = $v | .m[0] = .m.a)", r#"{"z":[0,1],"m":{"a":7,"0":7},"y":1}"#),
        (SPARSE, ".x[] as $v ireduce (.k; .z += [$v] | .w = .z)", r#"{"m":{"a":1},"y":null,"s":"a","t":"1","1":"i","z":[5,6,7],"w":[5,6,7]}"#),
        (SPARSE, ".x[] as $v ireduce (.k; .z += [$v] | .w = .y)", r#"{"m":{"a":1},"y":null,"s":"a","t":"1","1":"i","z":[5,6,7],"w":null}"#),
        (SPARSE, ".x[] as $v ireduce (.k; .w = .z | .z += [$v])", r#"{"m":{"a":1},"y":null,"s":"a","t":"1","1":"i","w":[5,6],"z":[5,6,7]}"#),
        (SPARSE, ".x[] as $v ireduce (.k; .z += [$v] | .w = .z | .w += [0])", r#"{"m":{"a":1},"y":null,"s":"a","t":"1","1":"i","z":[5,6,7],"w":[5,6,7,0]}"#),
        (SPARSE, ".x[] as $v ireduce (.k; .z += [$v] | .w = .z | .z += [9])", r#"{"m":{"a":1},"y":null,"s":"a","t":"1","1":"i","z":[5,9,6,9,7,9],"w":[5,9,6,9,7]}"#),
        (SPARSE, ".x[] as $v ireduce (.k; .w = .m | .w.a = $v)", r#"{"m":{"a":1},"y":null,"s":"a","t":"1","1":"i","w":{"a":7}}"#),
        (SPARSE, ".x[] as $v ireduce (.k; .w = .m | .m.a = $v)", r#"{"m":{"a":7},"y":null,"s":"a","t":"1","1":"i","w":{"a":6}}"#),
        (SPARSE, ".x[] as $v ireduce (.k; .w = .m.a | .m.a = $v)", r#"{"m":{"a":7},"y":null,"s":"a","t":"1","1":"i","w":6}"#),
        (SPARSE, ".x[] as $v ireduce (.k; .m = .m.a)", r#"{"m":1,"y":null,"s":"a","t":"1","1":"i"}"#),
        (SPARSE, ".x[] as $v ireduce (.k; .w = .absent)", r#"{"m":{"a":1},"y":null,"s":"a","t":"1","1":"i","w":null}"#),
        (SPARSE, ".x[] as $v ireduce (.k; .z += [$v] | .w = .z | .u = .w)", r#"{"m":{"a":1},"y":null,"s":"a","t":"1","1":"i","z":[5,6,7],"w":[5,6,7],"u":[5,6,7]}"#),
        (SPARSE, ".x[] as $v ireduce (.k; .w = .m | del(.m.a))", r#"{"m":{},"y":null,"s":"a","t":"1","1":"i","w":{}}"#),
        (SPARSE, ".x[] as $v ireduce (.k; del(.z) | .w = .z)", r#"{"m":{"a":1},"y":null,"s":"a","t":"1","1":"i","w":null}"#),
        (SPARSE, ".x[] as $v ireduce (.k; .w = .z | .z[0] = $v)", r#"{"m":{"a":1},"y":null,"s":"a","t":"1","1":"i","w":[6],"z":[7]}"#),
        (SPARSE, ".x[] as $v ireduce (.k; .w.p = .z)", r#"{"m":{"a":1},"y":null,"s":"a","t":"1","1":"i","w":{"p":null}}"#),
    ];
    for (doc, filter, expected) in rows {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, doc, &["-o=json", "-I=0"])?;
        assert_eq!(
            (stdout.trim_end(), stderr.as_str(), code),
            (*expected, "", 0),
            "{filter}"
        );
    }
    Ok(())
}

/// 10,000 steps over a state of 10,000 items: re-reading the state per step does not finish in a
/// test's time.
#[test]
fn a_fold_that_copies_a_scalar_does_not_re_read_the_state_9266() -> Result<()> {
    let items: Vec<String> = (0..10_000).map(|n| n.to_string()).collect();
    let items = items.join(", ");
    let doc = format!("x: [{items}]\nk: {{z: [{items}], y: 1}}\n");
    let filter = ".x[] as $v ireduce (.k; .z += [$v] | .w = .y) | [(.z | length), .w]";
    let (stdout, code) = run_yq_stdin(filter, &doc, &["-o=json", "-I=0"])?;
    assert_eq!((stdout.trim_end(), code), ("[20000,1]", 0));
    Ok(())
}
