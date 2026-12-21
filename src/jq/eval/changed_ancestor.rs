//! Whether the filter of a yq `|=` climbs with `parent` to a node the update has changed by then
//! (#9342).
//!
//! A filter run from its target's position climbs the document as the update found it. yq climbs
//! the document as it stands: `.c |= (.n = 9 | parent | .c.n)` writes `9`, where the snapshot holds
//! the old `.c.n`. Such a filter is not run from its position, and the target is left alone.
//!
//! Where the climbed node stands, and how many children it has, the update does not change.

use super::{owned_integer_literal, reads_parent, Builtin, Expr};
use crate::jq::walk::{any_subexpr, search_subexpr, Visit};

/// How far below the update's target a value stands; `None` where the spelling does not say, and
/// for a value with no position.
type Level = Option<i64>;

/// The filter reads a changed ancestor.
struct Changed;

/// The nodes above this level hold something the update has written: a climb to one of them may
/// only ask where it stands or what children it has.
type Written = Option<i64>;

/// Whether `filter`, run on each node `target` names, may read a node the update changed.
pub(super) fn reads_changed_ancestor(target: &Expr, filter: &Expr) -> bool {
    if !reads_parent(filter) {
        return false;
    }
    // The writes to the other targets count for all.
    let mut written = (!names_one_node(target)).then_some(0);
    value(filter, Some(0), &mut written).is_err()
}

fn names_one_node(path: &Expr) -> bool {
    match path {
        Expr::Identity
        | Expr::Field(_)
        | Expr::Index { key: None, .. }
        | Expr::Builtin(Builtin::Select(_)) => true,
        Expr::Paren(inner) | Expr::Optional(inner) => names_one_node(inner),
        Expr::Pipe(stages) => stages.iter().all(names_one_node),
        _ => false,
    }
}

fn is_write(expr: &Expr) -> bool {
    matches!(
        expr,
        Expr::Assign { .. }
            | Expr::Update { .. }
            | Expr::CompoundAssign { .. }
            | Expr::AlternativeAssign { .. }
            | Expr::Builtin(Builtin::Del(_))
    )
}

fn is_changed(at: Level, written: Written) -> bool {
    matches!((at, written), (Some(at), Some(written)) if at < written)
}

/// `expr` where its outputs are used as values.
fn value(expr: &Expr, at: Level, written: &mut Written) -> Result<(), Changed> {
    let at = walk(expr, at, written)?;
    if is_changed(at, *written) {
        return Err(Changed);
    }
    Ok(())
}

/// The operands of `expr`, each run where it stands and used as a value.
fn operands(expr: &Expr, at: Level, written: &mut Written) -> Result<(), Changed> {
    let changed = search_subexpr(expr, &mut |e| {
        if core::ptr::eq(e, expr) {
            Visit::Descend
        } else if value(e, at, written).is_err() {
            Visit::Found
        } else {
            Visit::Skip
        }
    });
    if changed {
        return Err(Changed);
    }
    Ok(())
}

/// Where the outputs of `expr` stand when `.` is at `at`.
fn walk(expr: &Expr, at: Level, written: &mut Written) -> Result<Level, Changed> {
    let climb = match expr {
        Expr::Builtin(Builtin::Parent) => Some(Some(1)),
        Expr::Builtin(Builtin::ParentN(n)) => match owned_integer_literal(n) {
            Some(levels) if levels >= 0 => Some(Some(levels)),
            _ => {
                value(n, at, written)?;
                Some(None)
            }
        },
        _ => None,
    };
    if let Some(levels) = climb {
        return Ok(match (at, levels) {
            (Some(at), Some(levels)) => Some(at.saturating_sub(levels)),
            // It may be any node, so a changed one.
            _ if written.is_some() => Some(i64::MIN),
            _ => None,
        });
    }
    match expr {
        Expr::Identity => return Ok(at),
        Expr::Paren(inner) | Expr::Optional(inner) => return walk(inner, at, written),
        Expr::Pipe(stages) => {
            return stages
                .iter()
                .try_fold(at, |at, stage| walk(stage, at, written))
        }
        Expr::Builtin(
            Builtin::Key
            | Builtin::PathNoArg
            | Builtin::IsKey
            | Builtin::Length
            | Builtin::Keys
            | Builtin::KeysUnsorted
            | Builtin::Line
            | Builtin::Column,
        )
        | Expr::Literal(_) => return Ok(None),
        Expr::Builtin(Builtin::Select(cond)) => {
            value(cond, at, written)?;
            return Ok(at);
        }
        // Whether a stage gives anything, and a stage run for its errors alone: a `with` body's
        // spellings (`with_update_effect`).
        Expr::Reduce {
            input,
            init,
            update,
            ..
        } if matches!(
            (&**init, &**update),
            (Expr::Literal(_), Expr::Literal(_)) | (Expr::Identity, Expr::Identity)
        ) =>
        {
            value(input, at, written)?;
            return Ok(if matches!(**init, Expr::Identity) {
                at
            } else {
                None
            });
        }
        // A `with` body's `select(COND) | REST` is an `if` too (`with_update_effect`).
        Expr::If {
            cond,
            then_branch,
            else_branch,
        } => {
            value(cond, at, written)?;
            let before = *written;
            let then_at = walk(then_branch, at, written)?;
            let mut other = before;
            let else_at = walk(else_branch, at, &mut other)?;
            *written = (*written).max(other);
            return Ok(if then_at == else_at { then_at } else { None });
        }
        Expr::Update { path, filter } => {
            let below = walk(path, at, written)?;
            value(filter, below, written)?;
        }
        Expr::As {
            expr: source, body, ..
        } => {
            value(source, at, written)?;
            return walk(body, at, written);
        }
        Expr::YqAsWithOuter(bind) => {
            value(&bind.expr, at, written)?;
            return walk(&bind.body, at, written);
        }
        // Once more for what the run over an earlier member wrote.
        Expr::Builtin(Builtin::Map(f) | Builtin::WithEntries(f)) => {
            let member = at.map(|at| at.saturating_add(1));
            value(f, member, written).and_then(|()| value(f, member, written))?;
        }
        Expr::Assign { .. }
        | Expr::CompoundAssign { .. }
        | Expr::AlternativeAssign { .. }
        | Expr::Array(_)
        | Expr::Negate(_)
        | Expr::Object(_)
        | Expr::Comma(_)
        | Expr::Arithmetic { .. }
        | Expr::Compare { .. }
        | Expr::And(..)
        | Expr::Or(..)
        | Expr::Alternative(..) => operands(expr, at, written)?,
        Expr::Reduce {
            input,
            init,
            update,
            ..
        } if !reads_parent(update) && !any_subexpr(update, &mut is_write) => {
            value(input, at, written)?;
            value(init, at, written)?;
            return Ok(None);
        }
        _ if is_changed(at, *written) => return Err(Changed),
        Expr::Field(_) | Expr::Index { key: None, .. } | Expr::Iterate => {
            return Ok(at.map(|at| at.saturating_add(1)))
        }
        _ if reads_parent(expr) && (written.is_some() || any_subexpr(expr, &mut is_write)) => {
            return Err(Changed)
        }
        _ => {}
    }
    if any_subexpr(expr, &mut is_write) {
        // Wherever the write went, it is at or below `at`.
        *written = Some(at.unwrap_or(i64::MAX).max(written.unwrap_or(i64::MIN)));
    }
    Ok(if is_write(expr) { at } else { None })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::jq::{parse_program_with_mode_and_extensions, ParserMode};

    #[test]
    fn only_a_climb_to_a_changed_node_is_found_9342() {
        for (target, filter, changed) in [
            (".c", ".n = 9 | parent | .c.n", true),
            (".c", ".n = 9 | .n | parent | parent | .c.n", true),
            (".c", ".k[0] = 5 | .k | .[0] = 6 | parent | .k", true),
            (".c", "del(.n) | .k | parent(2)", true),
            (".c", ".k |= (.[0] = 1 | parent | .k)", true),
            (".c", "(.n = 9) as $x | $x | parent", true),
            (".l[]", ".n | parent | parent | .[1].n", true),
            ("(.a, .b)", "{\"p\": (parent | .a)}", true),
            (".l[]", "map(parent | parent | .[0].n)", true),
            (".l[]", "map(parent | .n)", false),
            (".c", "with_entries(.value = (parent | .[0]))", true),
            (".c", "with_entries(.value = (parent | path))", false),
            (".l[]", ".k // 3 | parent | parent | keys", false),
            (".l[]", ".k as $k | $k | parent | path", false),
            (".l[]", ".k as $k | $k | parent | parent | .[0]", true),
            (".a | select(.n == 5)", ".n | parent | parent | .a", false),
            (".c", ".n = 9 | .k | parent | .n", false),
            (".c", ".n = 9 | parent | [key, path]", false),
            (".l[]", ".n = 9 | .m = (parent | length)", false),
            (
                ".c",
                ".n = 9 | if (.n | parent | key) == \"c\" then .n = 8 else . end",
                false,
            ),
            (
                ".c",
                ".n = 9 | if (.n | parent | parent | .c.n) == 9 then 1 else . end",
                true,
            ),
            (
                ".c",
                "with(.; .n = 9 | select((.n | parent | key) == \"c\") | .n = 8)",
                false,
            ),
            (
                ".c",
                "with(.; .n = 9 | select((.n | parent | parent | .c.n) == 9) | .n = 8)",
                true,
            ),
            (".c", "if .n then .n = 9 else . end | parent | .c.n", true),
            (".c", "if .n then . else .n = 9 end | parent | .c.n", true),
            (".[]", "(.[] as $z ireduce (0; $z | parent)) | path", false),
            (
                ".m",
                ".a = 9 | (.[] as $z ireduce (0; $z | parent | parent)) | .m.a",
                true,
            ),
            // #9501: `parent(n)` parses its literal count as `NumberLiteral(Int(n), _)`.
            (".l[]", ".k[0] | parent(2) | key", false),
            (".l[]", ".k[0] | parent(3) | length", false),
            (".l[]", ".n = 9 | .m = (parent(1) | length)", false),
            (".l[]", ".k[0] | parent(2) | .n", false),
            (".l[]", ".k[0] | parent(3) | .[1].n", true),
            (".l[]", ".k[0] | parent(0) | key", false),
            (".l[]", ".k[0] | parent(99) | length", false),
            (".l[]", ".k[0] | parent(-2) | key", false),
            (".l[]", ".k[0] | parent(-2) | .[1].n", true),
            (".a", ".k[0] | parent(-2) | key", false),
            (".c", "del(.n) | .k | parent(1)", false),
            (".c", ".n = 9 | .k[0] | parent(2) | .n", false),
            (".c", ".n = 9 | .n | parent(2) | .c.n", true),
            (".c", ".n = 9 | parent(parent | .c.n)", true),
        ] {
            // `if` is how a `with` body's `select` is rewritten; as text it needs the extensions.
            let parsed = |text: &str| {
                parse_program_with_mode_and_extensions(text, ParserMode::Yq, true)
                    .expect(text)
                    .expr
            };
            let found = reads_changed_ancestor(&parsed(target), &parsed(filter));
            assert_eq!(found, changed, "{target} |= ({filter})");
        }
    }
}
