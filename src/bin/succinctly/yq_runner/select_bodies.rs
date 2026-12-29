//! #7069: a program whose `with` or `|=` body writes metadata behind a `select`, in two readings.
//!
//! The run goes by the program as parsed. The other makes the body's writes stages, as yq answers
//! unless positions share a node: not over an alias or a merge key, written or read, or in `ea`.

use super::*;
use std::cell::RefCell;

thread_local! {
    /// The run's program, and its reading by stages where that is another one.
    static BY_STAGES: RefCell<Option<(Expr, Expr)>> = const { RefCell::new(None) };
}

/// Read `filter`, whose program runs as `program`, by stages too.
pub(super) fn set(filter: &str, extensions: bool, vars: &[(&str, &OwnedValue)], program: &Expr) {
    let read = || {
        let parsed = jq::parse_yq_metadata_by_select(filter, extensions).ok()?;
        let parsed = union_of_writes_in_turn(&parsed.expr).unwrap_or(parsed.expr);
        let mut staged = jq::substitute_vars_yq(&parsed, vars.iter().copied());
        jq::resolve_func_calls_yq(&mut staged).ok()?;
        (staged != *program).then(|| (program.clone(), staged))
    };
    let writes = jq::walk::any_subexpr(program, &mut |e| matches!(e, Expr::MetaAssign { .. }));
    let shares = reads_another_document(program) || writes_alias(program);
    BY_STAGES.set((writes && !shares).then(read).flatten());
}

/// What `cursor`'s document is evaluated by in place of `expr`, if anything.
pub(super) fn for_document<W: AsRef<[u64]> + Clone>(
    cursor: YamlCursor<'_, W>,
    expr: &Expr,
) -> Option<Expr> {
    BY_STAGES.with_borrow(|read| {
        let (program, staged) = read.as_ref()?;
        if cursor.index().has_aliases() || succinctly::yaml::may_hold_merge_keys(cursor) {
            return None;
        }
        match expr {
            // The `-o` encoder is piped on.
            Expr::Pipe(stages) if stages.len() == 2 && stages[0] == *program => {
                Some(Expr::pipe(vec![staged.clone(), stages[1].clone()]))
            }
            expr => (expr == program).then(|| staged.clone()),
        }
    })
}
