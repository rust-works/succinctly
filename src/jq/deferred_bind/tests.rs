use super::*;
use crate::jq::parse;

fn reads(filter: &str) -> Option<DeferredReads> {
    // `. as $x | body`: split off the body the way the parser does.
    let Expr::As { var, body, .. } = parse(filter).expect("parses") else {
        panic!("not an `as` bind")
    };
    deferred_bind_reads(&body, &var)
}

#[test]
#[should_panic(expected = "not an `as` bind")]
fn reads_helper_rejects_a_filter_that_is_not_an_as_bind() {
    // Pins the helper's own guard: a row that forgot its `as` must fail
    // loudly, not read as "no reads" (#4036).
    let _ = reads(". + 1");
}

fn sound(filter: &str) -> bool {
    // `. as $x | body`: split off the body the way the parser does.
    let Expr::As { var, body, .. } = parse(filter).expect("parses") else {
        panic!("not an `as` bind") // patchcov: coverage tolerate-line reason="unreachable in a passing suite: every row is an `as` bind (#3856)"
    };
    deferred_bind_is_sound(&body, &var)
}

/// What a repeated bare read of the node is: shared through the lazy embed
/// entry where there is one (#4036), refused where there is no table to
/// hold it.
fn sharing() -> Option<DeferredReads> {
    LAZY_SHARES.then_some(DeferredReads::Sharing)
}

/// `var_reads` of `$u` in `body` as (fields read as a head, whether anything else reads it).
fn field_heads(body: &str) -> (Vec<String>, bool) {
    let body = parse(body).expect("parses");
    let reads = var_reads(&body, "u");
    (reads.fields, reads.whole)
}

/// #5544: a parenthesis only groups, so `($u).k`, `(($u)).k` and `($u)["k"]` are field-head reads
/// as `$u.k` is, and a bare `$u` or a `$u` in a parenthesis that is not the head of a field is
/// still a read of the whole node.
#[test]
fn a_parenthesized_head_is_a_field_head_read_5544() {
    let heads = |fields: &[&str]| {
        fields
            .iter()
            .copied()
            .map(str::to_owned)
            .collect::<Vec<_>>()
    };
    assert_eq!(field_heads("$u.a"), (heads(&["a"]), false));
    assert_eq!(field_heads("($u).a"), (heads(&["a"]), false));
    assert_eq!(field_heads("(($u)).a"), (heads(&["a"]), false));
    assert_eq!(field_heads(r#"($u)["a"]"#), (heads(&["a"]), false));
    assert_eq!(field_heads("($u).a? + $u.b"), (heads(&["a", "b"]), false));
    assert_eq!(field_heads("($u).a + ($u | .a)"), (heads(&["a"]), false));
    // Whole-node reads, however they are spelled around a field head.
    assert_eq!(field_heads("($u).a + [$u]"), (heads(&["a"]), true));
    assert_eq!(field_heads("($u)"), (heads(&[]), true));
    assert_eq!(field_heads("($u) | length"), (heads(&[]), true));
    assert_eq!(field_heads("($u | length)"), (heads(&[]), true));
    assert_eq!(field_heads("($u).a[0]"), (heads(&["a"]), false));
}

/// #5544: a parenthesised field head is classified as the bare one is, for a read at the bind's
/// own input and for one that reads the whole node.
#[test]
fn a_parenthesized_head_is_classified_as_the_bare_one_5544() {
    for (bare, paren) in [
        (". as $x | $x.a", ". as $x | ($x).a"),
        (". as $x | $x.a.b", ". as $x | ($x).a.b"),
        (". as $x | $x.a + $x.b", ". as $x | ($x).a + ($x).b"),
        (". as $x | $x.a == .b", ". as $x | ($x).a == .b"),
        (". as $x | $x", ". as $x | ($x)"),
        (". as $x | [$x, $x.a]", ". as $x | [($x), ($x).a]"),
    ] {
        assert_eq!(reads(paren), reads(bare), "{paren}");
    }
    assert_eq!(reads(". as $x | ($x).a"), Some(DeferredReads::Members));
    assert_eq!(reads(". as $x | (($x)).a"), Some(DeferredReads::Members));
    assert_eq!(reads(". as $x | ($x)"), Some(DeferredReads::Whole));
    assert_eq!(reads(". as $x | ($x).a + [$x]"), Some(DeferredReads::Whole));
}

/// #5957: a parenthesis only groups, so the deferred bind's walk reads `($x).k`, `$x | (.k)` and
/// `$x | (.k)?` under a repeated ambient as it reads `$x.k` (it used to refuse them, keeping the
/// bind eager), and the fold's projection ([`var_reads`]) agrees with it on the same spellings.
#[test]
fn a_parenthesized_read_under_a_repeated_ambient_is_classified_as_the_bare_one_5957() {
    for (bare, parens) in [
        (
            ". as $x | .users[] | $x.limit",
            &[
                ". as $x | .users[] | ($x).limit",
                ". as $x | .users[] | (($x)).limit",
                ". as $x | .users[] | $x | (.limit)",
                ". as $x | .users[] | ($x) | (.limit)",
            ][..],
        ),
        (
            ". as $x | .users[] | select(.n > $x.limit)",
            &[". as $x | .users[] | select(.n > ($x).limit)"][..],
        ),
        (
            ". as $x | [.[] | $x.a]",
            &[". as $x | [.[] | ($x).a]", ". as $x | [.[] | $x | ((.a))]"][..],
        ),
        (
            ". as $x | .users[] | $x.a?",
            &[
                ". as $x | .users[] | ($x).a?",
                ". as $x | .users[] | $x | (.a)?",
                ". as $x | .users[] | $x | (.a?)",
                ". as $x | .users[] | $x | (.a?)?",
            ][..],
        ),
        (
            ". as $x | .users[] | $x.a.b",
            &[
                ". as $x | .users[] | ($x).a.b",
                ". as $x | .users[] | $x | (.a) | .b",
            ][..],
        ),
    ] {
        assert_eq!(reads(bare), Some(DeferredReads::Members), "{bare}");
        for paren in parens {
            assert_eq!(reads(paren), reads(bare), "{paren}");
        }
    }
}

/// #5957: only the head and the field stages see through a parenthesis. A whole-node read under a
/// repeated ambient, however it is grouped, and a read the walk cannot place, are refused or
/// shared exactly as the bare spelling is.
#[test]
fn a_parenthesized_whole_read_under_a_repeated_ambient_is_unchanged_5957() {
    for (bare, paren) in [
        (". as $x | .users[] | $x", ". as $x | .users[] | ($x)"),
        (
            ". as $x | .users[] | $x | length",
            ". as $x | .users[] | ($x) | length",
        ),
        (
            ". as $x | .users[] | $x.a[0]",
            ". as $x | .users[] | ($x).a[0]",
        ),
        (
            ". as $x | .users[] | $x | .a[]",
            ". as $x | .users[] | ($x) | (.a[])",
        ),
    ] {
        assert_eq!(reads(paren), reads(bare), "{paren}");
    }
    // The head the walk admits is a field chain nothing consumes: a stage after it still refuses.
    assert_eq!(reads(". as $x | .users[] | ($x).a | length"), None);
    assert_eq!(reads(". as $x | .users[] | $x | (.a) | length"), None);
}

/// #5957: the fold's projection and the deferred bind's walk share one definition of a field-head
/// read, so a parenthesis around the field stage is a head read for both.
#[test]
fn a_parenthesized_field_stage_is_a_field_head_read_5957() {
    let heads = |fields: &[&str]| {
        fields
            .iter()
            .copied()
            .map(str::to_owned)
            .collect::<Vec<_>>()
    };
    assert_eq!(field_heads("$u | (.a)"), (heads(&["a"]), false));
    assert_eq!(field_heads("$u | (.a)?"), (heads(&["a"]), false));
    assert_eq!(field_heads("($u) | ((.a?))"), (heads(&["a"]), false));
    // A parenthesised stage that is not a field is still a whole-node read.
    assert_eq!(field_heads("$u | (.a | length)"), (heads(&[]), true));
    assert_eq!(field_heads("$u | (.[0])"), (heads(&[]), true));
}

#[test]
fn unused_binding_is_sound() {
    assert!(sound(". as $x | 1"));
    assert!(sound(". as $x | .a.b | length"));
}

#[test]
fn reads_at_the_binds_own_input_are_sound() {
    assert!(sound(". as $x | $x"));
    assert!(sound(". as $x | $x.a.b"));
    assert!(sound(". as $x | [$x, 1]"));
    assert!(sound(r". as $x | {k: $x.a, n: .b}"));
    assert!(sound(". as $x | $x.a == .b"));
    assert!(sound(". as $x | if .a then $x else . end"));
    assert!(sound(". as $x | .a // $x"));
    assert!(sound(". as $x | try $x.a catch 1"));
}

#[test]
fn a_single_read_is_sound_however_it_is_consumed() {
    assert!(sound(". as $x | $x.users | length"));
    assert!(sound(". as $x | $x.users[0]"));
    assert!(sound(". as $x | $x | tojson"));
    assert!(sound(". as $x | ($x.a, $x.b) | length"));
}

#[test]
fn a_repeated_read_is_sound_only_as_a_field_chain() {
    // The head of a field chain nothing consumes as a pipe stage.
    assert!(sound(". as $x | .users[] | $x.meta"));
    assert!(sound(". as $x | .users[] | $x.meta.n"));
    assert!(sound(". as $x | .users[] | select(.id == $x.limit)"));
    assert!(sound(". as $x | .users[] | {a: $x.a, b: [$x.b]}"));
    assert!(sound(
        ". as $x | .users[] | if .id > $x.min then 1 else 2 end"
    ));
    assert!(sound(". as $x | .users[] | $x.a?"));
}

#[test]
fn a_repeated_read_of_the_whole_node_shares_one_copy() {
    // The eager bind decoded the node once and handed every later read the
    // one `Rc`; a deferred read has the lazy entry to do the same (#4036).
    for filter in [
        ". as $x | .users[] | $x",
        ". as $x | .users[] | {r: $x}",
        ". as $x | .users[] | select($x == .)",
        ". as $x | .users[] | [$x]",
        ". as $x | .[] | .[] | $x",
        ". as $x | .users[] | $x | length",
        ". as $x | .users[] | $x | tojson",
        ". as $x | .users[] | ($x, 1)",
        // A generator beside the read repeats it too.
        ". as $x | $x == (.[] | .b)",
        ". as $x | ($x | length) == (.[] | .b)",
        ". as $x | [.[] | $x]",
    ] {
        assert_eq!(reads(filter), sharing(), "{filter}");
    }
    // A comma beside it is a fixed number of branches, not a repetition.
    assert_eq!(
        reads(". as $x | ($x | length), (.[] | .b)"),
        Some(DeferredReads::Whole)
    );
}

#[test]
fn a_bare_read_followed_by_navigation_under_a_repeated_ambient_is_refused() {
    // The same walk of a cursor per element as `$x.users[0]`, however the
    // node reaches the navigating stage.
    assert!(!sound(". as $x | .users[] | $x | .users[0]"));
    assert!(!sound(
        ". as $x | .users[] | .id as $i | $x | .users[$i - 1].name"
    ));
    assert!(!sound(". as $x | .users[] | ($x) | .users[0]"));
    assert!(!sound(". as $x | .users[] | $x | .[]"));
    assert!(!sound(". as $x | .users[] | $x | .users[1:]"));
    assert!(!sound(
        ". as $x | .users[] | (if .id == 1 then $x else . end) | .users[0]"
    ));
    assert!(!sound(". as $x | .users[] | $x | (.users | length)"));
    // Not navigating it: a function of the node, or a read that is not
    // repeated.
    assert_eq!(reads(". as $x | .users[] | $x | length"), sharing());
    assert_eq!(reads(". as $x | .users[] | $x | tojson"), sharing());
    assert_eq!(
        reads(". as $x | $x | .users[0]"),
        Some(DeferredReads::Whole)
    );
    assert_eq!(reads(". as $x | $x | .users[]"), Some(DeferredReads::Whole));
    // A stage after a computed value navigates that, not the node.
    assert_eq!(
        reads(". as $x | .users[] | [$x] | .[0].users[0]"),
        sharing()
    );
}

#[test]
fn only_a_body_that_materializes_the_node_has_a_copy_to_share() {
    assert_eq!(reads(". as $x | $x.a"), Some(DeferredReads::Members));
    assert_eq!(
        reads(". as $x | .users[] | $x.meta.n"),
        Some(DeferredReads::Members)
    );
    assert_eq!(
        reads(". as $x | .[] | $x.b.c"),
        Some(DeferredReads::Members)
    );
    assert_eq!(reads(". as $x | $x"), Some(DeferredReads::Whole));
    assert_eq!(
        reads(". as $x | {a: $x.a, b: $x}"),
        Some(DeferredReads::Whole)
    );
    assert_eq!(
        reads(". as $x | $x.a == $x.b"),
        Some(DeferredReads::Members)
    );
}

#[test]
fn a_repeated_member_read_that_something_consumes_is_refused() {
    // Navigating the node on a cursor per element is not the whole-node
    // read the shared copy covers: the eager bind walked an owned value
    // here (#4035 is the array-index half of it).
    assert!(!sound(". as $x | .users[] | $x.users | length"));
    assert!(!sound(". as $x | .users[] | $x.users[0]"));
    assert!(!sound(". as $x | .users[] | $x.a | .b"));
    assert!(!sound(". as $x | .users[] | [$x.users[0]]"));
    assert!(!sound(". as $x | .edges[] | $x.nodes[.from]"));
    assert!(!sound(". as $x | .users[] | ($x.users | length)"));
    // And a bare read beside one is refused with it.
    assert!(!sound(". as $x | .users[] | ($x, $x.users[0])"));
}

#[test]
fn operators_negation_and_computed_keys_are_walked() {
    assert!(sound(". as $x | -($x.a)"));
    assert!(sound(". as $x | try $x.a"));
    assert!(sound(". as $x | {($x.k): 1}"));
    assert!(sound(". as $x | {a: 1, ($x.k): $x.v}"));
    // A computed key that yields many repeats the other entries.
    assert_eq!(reads(". as $x | {(.[] | .k): $x}"), sharing());
    assert!(!sound(". as $x | {(.[] | .k): $x.a | length}"));
    // A negated value is computed, so there is no cursor to read from after it.
    assert!(!sound(". as $x | -(.[] | .a) | $x"));
    assert!(!sound(". as $x | try (.[] | .a) catch $x"));
}

#[test]
fn nested_bind_inherits_the_ambient() {
    assert!(sound(". as $x | .a as $y | [$x, $y]"));
    // A same-named inner binder shadows: `$x` below it is not ours.
    assert!(sound(". as $x | 1 as $x | $x"));
}

#[test]
fn a_read_after_a_stage_that_may_lose_the_cursor_is_refused() {
    // A missing member answers an owned `null`: no cursor to resolve.
    assert!(!sound(". as $x | .missing | $x"));
    assert!(!sound(". as $x | .a.b | $x"));
    assert!(!sound(". as $x | .[0] | $x"));
    // Computed values have no cursor at all.
    assert!(!sound(". as $x | 1 | $x"));
    assert!(!sound(". as $x | length | $x"));
    assert!(!sound(r#". as $x | "a" | $x"#));
    assert!(!sound(". as $x | [.[]] | $x"));
    assert!(!sound(". as $x | {a: 1} | $x"));
    assert!(!sound(". as $x | (.a, 1) | $x"));
    assert!(!sound(". as $x | .a[] | .b | $x"));
}

#[test]
fn a_catch_handler_runs_on_the_error_value() {
    assert!(!sound(". as $x | try error(1) catch $x"));
}

#[test]
fn forms_outside_the_whitelist_that_read_the_variable_are_refused() {
    assert!(!sound(". as $x | reduce .[] as $i (0; . + $x)"));
    assert!(!sound(". as $x | map($x)"));
    assert!(!sound(". as $x | path($x)"));
    assert!(!sound(". as $x | $x |= 1"));
    assert!(!sound(". as $x | def f: $x; f"));
    assert!(!sound(". as $x | $x as [$a] | $a"));
    assert!(!sound(". as $x | foreach .[] as $i (0; . + 1; $x)"));
    assert!(!sound(". as $x | to_entries | $x"));
}

#[test]
fn forms_outside_the_whitelist_are_fine_without_the_variable() {
    assert!(sound(". as $x | reduce .[] as $i (0; . + $i)"));
    assert!(sound(". as $x | map(.a) | length"));
    assert!(sound(". as $x | path(.a)"));
}

#[test]
fn join_prefers_the_weaker_ambient() {
    assert_eq!(Ambient::Cursor.join(Ambient::Nav), Ambient::Nav);
    assert_eq!(Ambient::Nav.join(Ambient::Opaque), Ambient::Opaque);
    assert_eq!(Ambient::Cursor.join(Ambient::Cursor), Ambient::Cursor);
}

#[test]
fn yq_deferred_bind_admits_cursor_reads_and_refuses_owned_identity_and_union_pipes_8743() {
    use crate::jq::parse_with_mode;
    use crate::jq::ParserMode;
    let yq_reads = |filter: &str| {
        let Expr::As { var, body, .. } = parse_with_mode(filter, ParserMode::Yq).expect("parses")
        else {
            panic!("not an `as` bind: {filter}");
        };
        deferred_bind_reads_yq(&body, &var)
    };
    // Direct navigation and cursor-walkable position/metadata reads defer.
    assert_eq!(yq_reads(". as $d | $d.a"), Some(DeferredReads::Members));
    assert_eq!(yq_reads(". as $d | $d[1]"), Some(DeferredReads::Whole));
    assert_eq!(
        yq_reads(". as $d | ($d | line)"),
        Some(DeferredReads::Whole)
    );
    assert_eq!(
        yq_reads(". as $d | ($d | path)"),
        Some(DeferredReads::Whole)
    );
    assert_eq!(
        yq_reads(". as $d | ($d.b | [path, key, line, column])"),
        Some(DeferredReads::Members)
    );
    assert_eq!(
        yq_reads(". as $d | ($d[1] | [path, key, line, column])"),
        Some(DeferredReads::Whole)
    );
    assert_eq!(
        yq_reads(". as $d | ($d | length)"),
        Some(DeferredReads::Whole)
    );
    // Owned-identity pipes and union pipes stay eager so `DeferredVar` never
    // enters `eval_owned_identity_pipe` or `reemit_over_empty_context_list`.
    assert_eq!(yq_reads(". as $d | ($d + [4]) | path"), None);
    assert_eq!(yq_reads(". as $d | ($d | length) | path"), None);
    assert_eq!(yq_reads(". as $d | ($d | length) | line"), None);
    assert_eq!(yq_reads(". as $d | [$d] | .[0] | path"), None);
    assert_eq!(yq_reads(". as $d | ($d.a // 1) | path"), None);
    assert_eq!(yq_reads(". as $d | select(.a == $d.a) | path"), None);
    assert_eq!(yq_reads(". as $d | .a[] | $d.b as $x | key | path"), None);
    assert_eq!(
        yq_reads(". as $d | .a[] | (($d.b == 2) as $ok | key | path)"),
        None
    );
    assert_eq!(
        yq_reads(". as $d | .a[] | select($d.b == 2 and (key | path) == [\"a\", \"0\"])"),
        None
    );
    assert_eq!(
        yq_reads(". as $d | .a[] | ($d.b as $x | (. + {}) | path)"),
        None
    );
    assert_eq!(
        yq_reads(". as $d | (select(false), select(false)) | $d"),
        None
    );
    assert_eq!(yq_reads(". as $d | ($d, .) | path"), None);
}
