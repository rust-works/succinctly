//! Nested aliases inside bound variables and post-write variable bindings read the alias node
//! itself as yq v4.53.3 does (#8519).

use crate::run_yq_stdin_with_stderr;
use anyhow::Result;

const DOC: &str = "a: &x [1, 2, 3]\nb: *x\no: &o {p: 1, k: *x}\nq: *o\na2: &a2 [*x, 3]\nq2: *a2\narr: [&a3 {k: *x}]\nqa: *a3\nm: {k: *x, l: [*x, 3], sub: {r: *o, k: *x}}\nc: z\ni: 5\n";

const JSON: &[&str] = &["-o=json", "-I=0"];

fn assert_rows(rows: &str) -> Result<()> {
    for line in rows
        .trim()
        .lines()
        .filter(|l| !l.trim_start().starts_with("//"))
        .flat_map(|l| l.split(" ;; "))
    {
        let (filter, want) = line.split_once(" => ").expect("row");
        let (out, err, code) = run_yq_stdin_with_stderr(filter, DOC, JSON)?;
        let is_err = want.starts_with("Error:");
        let got = if is_err {
            (out.as_str(), err.lines().next().unwrap_or(""), code)
        } else {
            (err.as_str(), out.trim_end(), code)
        };
        assert_eq!(got, ("", want, i32::from(is_err)), "{filter}");
    }
    Ok(())
}

#[test]
fn nested_aliases_inside_bound_variables_8519() -> Result<()> {
    assert_rows(
        r#"
// Alias-bound variable holding a nested alias: read stages, write RHSs, updates, and array elements.
.q as $v | $v.k | kind => "alias" ;; .q as $v | $v.k | length => 0 ;; .q as $v | $v.k[1:] => [] ;; .q as $v | $v.k | tag => "" ;; .q as $v | $v.k | has(0) => false ;; .q as $v | $v.k | keys => Error: cannot get keys of , keys only works for maps and arrays
.q as $v | .c = ($v.k | kind) | .c => "alias" ;; .q as $v | .c = ($v.k | length) | .c => 0 ;; .q as $v | .c = $v.k[1:] | .c => [] ;; .q as $v | .c = ($v.k | tag) | .c => "" ;; .q as $v | .c = ($v.k | type) | .c => "" ;; .q as $v | .c = ($v.k | has(0)) | .c => false
.q as $v | .c = ($v.k | keys) => Error: cannot get keys of , keys only works for maps and arrays ;; .q as $v | .c = ($v.k | sort) => Error: node at path [] is not an array or map (it's a )
.q as $v | .c = ($v.p | kind) | .c => "scalar" ;; .q as $v | .c = [$v[] | kind] | .c => ["scalar","alias"] ;; .q as $v | .c |= ($v.k | kind) | .c => "alias" ;; .q as $v | with(.c; . = ($v.k | kind)) | .c => "alias" ;; .q as $v | .i += ($v.k | length) | .i => 5
.q2 as $v | $v[0] | kind => "alias" ;; .q2 as $v | .c = ($v[0] | kind) | .c => "alias" ;; .q2 as $v | .c = ($v[1] | kind) | .c => "scalar" ;; .q2 as $v | .c = ($v[-2] | kind) | .c => "alias" ;; .q2 as $v | .c = $v[0][1:] | .c => [] ;; .q2 as $v | .c = ($v[0] | length) | .c => 0 ;; .q2 as $v | .c = ($v[0] | keys) => Error: cannot get keys of , keys only works for maps and arrays ;; .q2 as $v | .c = [$v[] | kind] | .c => ["alias","scalar"]
// Anchor nested inside an array (exercises Int step in live_anchor_path).
.qa as $v | .c = ($v.k | kind) | .c => "alias" ;; .qa as $v | .arr[0].k = 9 | .c = ($v.k | kind) | .c => "scalar"
// Anchor mutations, rebinding the outer/last alias (solo_anchors), navigated scopes (BoundLink::Followed), and chained binds.
.q as $v | .a[0] = 7 | $v.k | [kind, length, .[1:], .[0]] => ["alias",0,[],7] ;; .q as $v | .a[0] = 9 | .c = [$v.k[0], ($v.k | kind), ($v.k | length)] | .c => [9,"alias",0] ;; .q2 as $v | .a[0] = 7 | $v[0] | [kind, length, .[1:], .[0]] => ["alias",0,[],7]
.q as $v | .o.k = 9 | $v.k | kind => "scalar" ;; .q as $v | .o.k = 9 | .c = ($v.k | kind) | .c => "scalar" ;; .q2 as $v | .a2[0] = 9 | .c = ($v[0] | kind) | .c => "scalar"
.q as $v | .q = 9 | $v.k | kind => "alias" ;; .q as $v | .q = 9 | .c = ($v.k | kind) | .c => "alias" ;; .q2 as $v | .q2 = 9 | .c = ($v[0] | kind) | .c => "alias" ;; .qa as $v | .qa = 9 | .c = ($v.k | kind) | .c => "alias"
.q as $v | .m | .l[1] = ($v.k | kind) | .l[1] => "alias" ;; .q as $v | .m | .l[1] = ($v.k | length) | .l[1] => 0 ;; .q as $v | .m | .l[1] = $v.k[1:] | .l[1] => [] ;; .q as $v | .m | .l[1] = ($v.k | keys) => Error: cannot get keys of , keys only works for maps and arrays
.q as $v | .a[0] = 7 | .m | .l[1] = [$v.k[0], ($v.k | kind)] | .l[1] => [7,"alias"] ;; .q as $v | .o.k = 9 | .m | .l[1] = ($v.k | kind) | .l[1] => "scalar" ;; .q as $v | .o.k = 9 | .m | $v.k as $w | .l[1] = ($w | kind) | .l[1] => "scalar" ;; .q as $v | .o.p = .b | .m | .l[1] = ($v.p | kind) | .l[1] => "alias"
.q as $v | $v.k as $w | .c = ($w | kind) | .c => "alias" ;; .q as $v | .o.k = 9 | $v.k as $w | .c = ($w | kind) | .c => "scalar" ;; .q as $v | .m | $v.k as $w | .l[1] = ($w | kind) | .l[1] => "alias" ;; .q as $v | $v.k as $w | .m | .l[1] = ($w | kind) | .l[1] => "alias" ;; .q as $v | ($v | length) as $n | .c = ($n | kind) | .c => "scalar"
// Subtree-bound variables stepping through nested aliases (respecting anchor mutations, scope refresh, and snapshots).
.m as $v | .c = ($v.sub.k | kind) | .c => "alias" ;; .m as $v | .c = ($v.sub.r.k | kind) | .c => "alias" ;; .m as $v | .o.k = 9 | .c = ($v.sub.r.k | kind) | .c => "scalar" ;; .m as $v | .o.k = 9 | $v.sub.r.k | kind => "scalar"
.m as $v | .m.k = 9 | .c = ($v.k | kind) | .c => "alias" ;; .m as $v | .m.sub.r = 9 | .c = ($v.sub.r.k | kind) | .c => "alias" ;; .m as $v | .m | .l[1] = ($v.sub.r.k | kind) | .l[1] => "alias" ;; .m as $v | .o.k = 9 | .m | .l[1] = ($v.sub.r.k | kind) | .l[1] => "scalar" ;; .m as $v | .o.p = .b | .m | .l[1] = ($v.sub.r.p | kind) | .l[1] => "alias"
.m as $v | $v.k as $w | .c = ($w | kind) | .c => "alias" ;; .m as $v | $v.k as $w | .m | .l[1] = ($w | kind) | .l[1] => "alias" ;; .m as $v | $v.sub.r as $w | .c = ($w.k | kind) | .c => "alias" ;; .m as $v | $v.sub.r as $w | .m | .l[1] = ($w.k | kind) | .l[1] => "alias" ;; .m as $v | $v.sub as $w | .c = ($w.k | kind) | .c => "alias"
"#,
    )
}

#[test]
fn variables_bound_after_a_write_8519() -> Result<()> {
    assert_rows(
        r#"
// Post-write bindings: read stages, write RHSs, compound writes, updates, and raising builtins.
.i = 1 | .b as $v | $v | kind => "alias" ;; .i = 1 | .b as $v | $v | length => 0 ;; .i = 1 | .b as $v | $v[1:] => [] ;; .i = 1 | .b as $v | $v | tag => "" ;; .i = 1 | .b as $v | $v | has(0) => false ;; .i = 1 | .b as $v | $v | keys => Error: cannot get keys of , keys only works for maps and arrays
.i = 1 | .b as $v | .c = ($v | kind) | .c => "alias" ;; .i = 1 | .b as $v | .c = ($v | length) | .c => 0 ;; .i = 1 | .b as $v | .c = $v[1:] | .c => [] ;; .i = 1 | .b as $v | .c = ($v | tag) | .c => "" ;; .i = 1 | .b as $v | .c = ($v | type) | .c => "" ;; .i = 1 | .b as $v | .c = ($v | has(0)) | .c => false
.i = 1 | .b as $v | .c = ($v | keys) => Error: cannot get keys of , keys only works for maps and arrays ;; .i = 1 | .b as $v | .c = ($v | sort) => Error: node at path [] is not an array or map (it's a )
.i = 1 | .b as $v | .c |= ($v | kind) | .c => "alias" ;; .i = 1 | .b as $v | with(.c; . = ($v | kind)) | .c => "alias" ;; .i = 1 | .b as $v | .i += ($v | length) | .i => 1
.i = 1 | .b as $v | .a[0] = 7 | [$v[0], ($v | kind), ($v | length)] => [7,"alias",0] ;; .i = 1 | .b as $v | .b = 9 | [$v | kind, .b | kind] => ["alias","scalar"] ;; .i = 1 | .b as $v | .c = ($v | kind) | .b = 9 | .c => "alias"
.a[0] = 7 | .b as $v | .c = ($v | kind) | .c => "alias" ;; .a[0] = 7 | .b as $v | .c = $v[1:] | .c => [] ;; .a[0] = 7 | .b as $v | .c = ($v | keys) => Error: cannot get keys of , keys only works for maps and arrays ;; .a[0] = 7 | .b as $v | .a[0] = 8 | [$v[0], ($v | kind)] => [8,"alias"]
// Overwritten alias slot reads the new value, never an alias.
.b = 1 | .b as $v | $v | kind => "scalar" ;; .b = 1 | .b as $v | .c = ($v | kind) | .c => "scalar" ;; .b = 1 | .b as $v | .c = ($v | length) | .c => 1 ;; .b = 1 | .b as $v | .c = $v[1:] | .c => []
.b = [1, 2, 3] | .b as $v | $v | [kind, length, .[1:]] => ["seq",3,[2,3]] ;; .b = [1, 2, 3] | .b as $v | .c = ($v | [kind, length, .[1:]]) | .c => ["seq",3,[2,3]]
// Post-write nested aliases, constructed containers, slices, and reordered containers.
.i = 1 | .q as $v | $v.k | kind => "alias" ;; .i = 1 | .q as $v | .c = ($v.k | kind) | .c => "alias" ;; .o.k = 9 | .q as $v | $v.k | kind => "scalar" ;; .o.k = 9 | .q as $v | .c = ($v.k | kind) | .c => "scalar"
.i = 1 | .m as $v | .c = ($v.sub.r.k | kind) | .c => "alias" ;; .i = 1 | {"k": .b} as $v | .c = ($v.k | kind) | .c => "alias" ;; .i = 1 | [.b] as $v | .c = ($v[0] | kind) | .c => "alias" ;; .i = 1 | .m.l[0:2] as $s | .c = ($s[0] | kind) | .c => "alias"
.m.l |= reverse | .m as $v | .c = ($v.l[0] | kind) | .c => "scalar" ;; .m.l |= reverse | .m.l[0] as $v | .c = ($v | kind) | .c => "scalar" ;; .m.l |= reverse | .m.l[0] as $v | $v | kind => "scalar"
// Direct evaluator paths (bypassing alias_write.rs split): prior alias-bound var, unused/empty binds, and post-write sources.
.b as $v0 | .i = 1 | .b as $v | [$v0 | kind, $v | kind] => ["alias","alias"] ;; .b as $v0 | .b = 9 | .b as $v | [$v0 | kind, $v | kind] => ["alias","scalar"]
.b as $v0 | .i = 1 | .b as $v | [$v0 | length, $v | length] => [0,0] ;; .b as $v0 | .i = 1 | .b as $v | $v[1:] => [] ;; .b as $v0 | .i = 1 | .b as $v | $v | keys => Error: cannot get keys of , keys only works for maps and arrays
.i = 1 | .c as $u | .b | kind => "alias" ;; .i = 1 | .b as $v | .c as $u | $v | kind => "alias" ;; .i = 1 | .missing as $u | .b | kind => "alias" ;; .b as $v0 | .i = 1 | .c as $u | [$v0 | kind, .b | kind] => ["alias","alias"] ;; .b as $v0 | .i = 1 | .missing as $u | [$v0 | kind, .b | kind] => ["alias","alias"]
.i = 1 | (.b | kind) as $k | .c = $k | .c => "alias" ;; .i = 1 | .b as $v | ($v | kind) as $k | .c = $k | .c => "alias" ;; .i = 1 | .b as $v | ($v | length) as $n | .c = [$n, ($n | kind)] | .c => [0,"scalar"] ;; .i = 1 | (.b | keys) as $k | $k => Error: cannot get keys of , keys only works for maps and arrays
.b as $v0 | .i = 1 | (.b | kind) as $k | [$v0 | kind, $k] => ["alias","alias"] ;; .b as $v0 | .i = 1 | (.b | length) as $n | [$v0 | length, $n] => [0,0]
// Root update bodies (eval.rs each_as path, including unused and empty-source binds).
. |= (.i = 1 | .b as $v | $v | kind) => "alias" ;; . |= (.b = 1 | .b as $v | $v | kind) => "scalar" ;; . |= (.i = 1 | .b as $v | $v | length) => 0 ;; . |= (.i = 1 | .b as $v | $v[1:]) => [] ;; . |= (.i = 1 | .b as $v | $v | keys) => Error: cannot get keys of , keys only works for maps and arrays
. |= (.b as $v | .b = 9 | [$v | kind, .b | kind]) => ["alias","scalar"] ;; . |= (.i = 1 | .q as $v | $v.k | kind) => "alias" ;; . |= (.o.k = 9 | .q as $v | $v.k | kind) => "scalar" ;; . |= (.i = 1 | (.b | kind) as $k | $k) => "alias"
. |= (.i = 1 | .c as $u | .b | kind) => "alias" ;; . |= (.i = 1 | .b as $v | .c as $u | $v | kind) => "alias" ;; . |= (.i = 1 | .missing as $u | .b | kind) => "alias"
"#,
    )
}
