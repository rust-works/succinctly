//! A merge with a file bound by `as`, as the merge with `load` itself (#10035).
//!
//! yq prints `load("f") as $b | . * $b` as it prints `. * load("f")`. The presentation replay reads
//! the loaded file where it finds the `load`, which a variable hides, so the binding is lowered away.

use succinctly::jq::{ArithOp, Builtin, Expr, Literal, LoadKind};

use super::strip_parens;

/// `. OP load("f")` for `expr` of the form `load("f") as $b | . OP $b`, with a literal file name and
/// `OP` one of `+`, `*`, `*+`, `*d` and `*?`. `None` for anything else.
///
/// Not for `--eval-all`, where yq binds `$b` once for each document and prints the merges as a cross
/// product, unlike `. OP load("f")`.
pub(super) fn lower_bound_load(expr: &Expr) -> Option<Expr> {
    let Expr::As {
        expr: bound,
        var,
        body,
    } = strip_parens(expr)
    else {
        return None;
    };
    let load = strip_parens(bound);
    let Expr::Builtin(Builtin::Load(file, LoadKind::Document)) = load else {
        return None;
    };
    if !matches!(strip_parens(file), Expr::Literal(Literal::String(_))) {
        return None;
    }
    let Expr::Arithmetic {
        op, left, right, ..
    } = strip_parens(body)
    else {
        return None;
    };
    let replayed = match op {
        ArithOp::Add => true,
        ArithOp::Mul(flags) => {
            !flags.only_new
                && !flags.clobber_tags
                && u8::from(flags.append_arrays)
                    + u8::from(flags.only_existing)
                    + u8::from(flags.deep_merge_arrays)
                    <= 1
        }
        _ => false,
    };
    let merges_the_binding = matches!(strip_parens(left), Expr::Identity)
        && matches!(strip_parens(right), Expr::Var(name) if name == var);
    (replayed && merges_the_binding).then(|| Expr::arithmetic(*op, Expr::Identity, load.clone()))
}
