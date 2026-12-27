//! Part of #4476: `del()` through `map`/`filter`/`[...]` preserving alias/anchor/merge slots,
//! and trailing stages after union- or built-once-bodied `map(...)` (captured from yq v4.53.3).

use anyhow::Result;

use crate::{run_yq_stdin, run_yq_stdin_with_stderr};

fn suite(spec: &str) -> Result<()> {
    let (mut doc, mut want) = (String::new(), String::new());
    for line in spec.lines().map(str::trim).filter(|s| !s.is_empty()) {
        if let Some(d) = line.strip_prefix("@doc ") {
            doc = d.replace("\\n", "\n");
        } else if let Some(w) = line.strip_prefix("@want ") {
            want = format!("{w}\n");
        } else if let Some((f, needle)) = line.split_once(" !> ") {
            let (out, err, code) = run_yq_stdin_with_stderr(f, &doc, &["-o=json", "-I=0"])?;
            assert_eq!((out.as_str(), code), ("", 1), "{f}");
            assert!(err.contains(needle), "{f}: {err}");
        } else {
            let (f, exp) = match line.split_once(" => ") {
                Some((f, w)) => (f, format!("{w}\n")),
                None => (line, want.clone()),
            };
            let (out, err, code) = run_yq_stdin_with_stderr(f, &doc, &["-o=json", "-I=0"])?;
            assert_eq!(
                (out.as_str(), err.as_str(), code),
                (exp.as_str(), "", 0),
                "{f}"
            );
        }
    }
    Ok(())
}

#[test]
fn test_4476_del_map_preserves_alias_and_merge_slots() -> Result<()> {
    let alias = "x: &x\n  p: 1\n  q: 2\ny: *x\na:\n  - *x\n";
    let (yaml_out, code) = run_yq_stdin("del(.a | map(.) | .[0].p)", alias, &[])?;
    assert_eq!(
        (yaml_out.as_str(), code),
        ("x: &x\n  q: 2\ny: *x\na:\n  - *x\n", 0)
    );
    let spec = r#"
        @doc x: &x\n  p: 1\n  q: 2\ny: *x\na:\n  - *x\n
        @want {"x":{"q":2},"y":{"q":2},"a":[{"q":2}]}
        del(.a | map(.) | .[0].p)
        del(.a | map(.) | .[].p)
        del(.a | map(.) | map(.) | .[0].p)
        del(.a | .[0:1] | map(.) | .[0].p)
        del(.a | .[0:1][0:1][0].p)
        del(.a | map(.) | .[0:1][0].p)
        del(.a | map(., .) | .[0].p)
        del(.a | map({}, .) | .[1].p)
        del(.a | map(.) | .[0] | select(.p == 1) | .p)
        del(.a | [.[0]] | .[0].p)
        @want {"x":{"p":1,"q":2},"y":{"p":1,"q":2},"a":[{"p":1,"q":2}]}
        del(.a | map(.) | .[0])
        del(.a | map(.p) | .[0])
        del(.a | map({}, .) | .[0].p)
        del(.a | map({}, .) | .[0:1][0].p)
        del(.a | map({}) | .[0])
        del(.a | map({}) | .[0] | select(type == "!!map"))
        del(.a | map(.) | .[0] | select(type == "!!map") | .p)
        del(.a | map(.) | .. | select(. == 1))
        del(.a | map(.) | .[0].p | parent) => {"y":{"p":1,"q":2},"a":[{"p":1,"q":2}]}
        .a[0] = {"p": 9, "q": 8} | del(.a | map(.) | .[0].p) => {"x":{"p":1,"q":2},"y":{"p":1,"q":2},"a":[{"p":9,"q":8}]}
        @doc x: &x\n  p: 1\n  q: 2\ny: &y\n  p: 3\n  q: 4\na:\n  - *y\n  - *x\n
        del(.a | map(select(.p == 1)) | .[0].p) => {"x":{"q":2},"y":{"p":3,"q":4},"a":[{"p":3,"q":4},{"q":2}]}
        del(.a | filter(.p == 1) | .[0].p) => {"x":{"q":2},"y":{"p":3,"q":4},"a":[{"p":3,"q":4},{"q":2}]}
        del((.a | map(.) | .[0].p), (.a | map(.) | .[1].q)) => {"x":{"p":1},"y":{"q":4},"a":[{"q":4},{"p":1}]}
        @doc v: &v\n  k: 1\n  m: 2\nx: &x\n  p: *v\na:\n  - *x\n
        del(.a | map(.p) | .[0]) => {"v":{"k":1,"m":2},"x":{"p":{"k":1,"m":2}},"a":[{"p":{"k":1,"m":2}}]}
        del(.a | map(.p) | .[0].k) => {"v":{"m":2},"x":{"p":{"m":2}},"a":[{"p":{"m":2}}]}
        @doc in: &in\n  k: 1\n  m: 2\na:\n  - sub: *in\n    own: 9\nb: *in\n
        del(.a | map(.) | .[0].sub.k) => {"in":{"m":2},"a":[{"sub":{"m":2},"own":9}],"b":{"m":2}}
        del(.a | map(.) | .[0] | .. | select(. == 1)) => {"in":{"k":1,"m":2},"a":[{"sub":{"k":1,"m":2},"own":9}],"b":{"k":1,"m":2}}
        @doc arr: &arr\n  - 10\n  - 20\na:\n  - *arr\n
        del(.a | map(.) | .[0][0]) => {"arr":[20],"a":[[20]]}
        del(.a | map(.) | .[0][3]) => {"arr":[10,20,null],"a":[[10,20,null]]}
        del(.a | map(.) | .[0][0:1][0]) => {"arr":[10,20],"a":[[10,20]]}
        @doc x: &x\n  p: 1\n  q: 2\na:\n  - - *x\n
        del(.a | map(.) | .[0][0].p) => {"x":{"q":2},"a":[[{"q":2}]]}
        @doc base: &b\n  p: 1\n  q: 2\na:\n  - <<: *b\n    q: 20\n    r: 30\n
        del(.a | map(.) | .[0].p) => {"base":{"q":2},"a":[{"q":20,"r":30}]}
        del(.a | map(.) | .. | select(. == 1)) => {"base":{"p":1,"q":2},"a":[{"p":1,"q":20,"r":30}]}
        @doc x: &x\n  p: 1\n  q: 2\nbase: &b\n  l:\n    - *x\nm:\n  <<: *b\n
        del(.m.l[0:1][0]) => {"x":{"p":1,"q":2},"base":{"l":[{"p":1,"q":2}]},"m":{"l":[{"p":1,"q":2}]}}
        del(.m.l[0:1][0].p) => {"x":{"q":2},"base":{"l":[{"q":2}]},"m":{"l":[{"q":2}]}}
        @doc x: &x\n  p: 1\n  q: 2\na: *x\n
        del([.] | .[0].a.p) => {"x":{"q":2},"a":{"q":2}}
        del([.] | .[0].a) => {"x":{"p":1,"q":2},"a":{"p":1,"q":2}}
    "#;
    suite(spec)
}

#[test]
fn test_4476_del_union_and_built_once_map_with_trailing_stage() -> Result<()> {
    let spec = r#"
        @doc {"arr":[1,2,3],"z":1,"e":[],"m":{"a":1,"b":2},"o":[{"a":1,"b":10},{"a":2,"b":20}],"s":"x","n":null}
        @want {"arr":[1,2,3],"z":1,"e":[],"m":{"a":1,"b":2},"o":[{"a":1,"b":10},{"a":2,"b":20}],"s":"x","n":null}
        del(.arr | map(., .) | .[0])
        del(.arr | map(., .) | .[1])
        del(.arr | map(., .) | .[])
        del(.o | map({}) | .[0])
        del(.o | map({}) | .[])
        del(.arr | map(. + 1) | .[0])
        del(.o | map(.a, .b) | .[0])
        del(.o | [.[0]] | .[0])
        del((.o | map({}) | length == 1) // .z)
        del((.o | map({}, .a) | length == 3) // .z)
        del((.o | map(env(HOME), 1) | length == 3) // .z)
        del((.o | map(strenv(HOME)) | length == 1) // .z)
        del((.o | map(now) | length == 1) // .z)
        del((.o | map(., .) | length == 2) // .z)
        del((.o | map(map(., .)) | length == 2) // .z)
        del(1 as $v | (.o | map($v, .a) | length == 3) // .z)
        @want {"arr":[1,2,3],"e":[],"m":{"a":1,"b":2},"o":[{"a":1,"b":10},{"a":2,"b":20}],"s":"x","n":null}
        del(.z, (.e[] | map(., .) | .[0]))
        del((.o | map({}) | length == 2) // .z)
        del((.o | map({.a}) | length == 1) // .z)
        del(1 as $v | (.o | map($v, .a) | length == 4) // .z)
        del(.n | map(., .) | .[0]) => {"arr":[1,2,3],"z":1,"e":[],"m":{"a":1,"b":2},"o":[{"a":1,"b":10},{"a":2,"b":20}],"s":"x","n":[]}
        del(.o | select((map({}) | length) == 1)) => {"arr":[1,2,3],"z":1,"e":[],"m":{"a":1,"b":2},"s":"x","n":null}
        del(.o | map(env(SUCCINCTLY_NO_SUCH_VAR_4476)) | .[0]) !> SUCCINCTLY_NO_SUCH_VAR_4476
        del(.o | map({.a}) | .[0]) !> Invalid path expression
        del(.o | map(eval("."), 1) | .[0]) !> Invalid path expression
    "#;
    suite(spec)
}
