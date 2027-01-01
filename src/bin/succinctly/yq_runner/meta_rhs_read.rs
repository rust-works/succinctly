//! The text a metadata write takes from a right side that reads the comment, style or anchor of
//! nodes of the document (`.b line_comment = (.a | line_comment)`, #10136).
//!
//! The write pass evaluates a right side over the document's value, which has none of them, so
//! these reads are asked of the document itself ([`CursorEval`]).

use super::*;

/// Whether `expr`, run on `node`, surely gives one string put together from `line_comment`,
/// `style`, `anchor` and string literals: joined with `+`, behind a path to a node that is there,
/// or through `upcase`, `downcase` and `trim`. `reads` is set when it reads one of the three.
///
/// An absent node is left out, which yq reads as no node, and so is `select`, behind which yq
/// still gives a literal.
fn gives_metadata_text(expr: &Expr, node: &OwnedValue, reads: &mut bool) -> bool {
    match strip_parens(expr) {
        Expr::Literal(Literal::String(_)) => true,
        Expr::Builtin(Builtin::LineComment | Builtin::Style | Builtin::Anchor) => {
            *reads = true;
            true
        }
        Expr::Arithmetic {
            op: ArithOp::Add,
            left,
            right,
            ..
        } => gives_metadata_text(left, node, reads) && gives_metadata_text(right, node, reads),
        pipe @ Expr::Pipe(_) => {
            let mut stages = Vec::new();
            flatten_plain_pipe(pipe, &mut stages);
            let mut node = node;
            for (i, stage) in stages.iter().enumerate() {
                let Some(path) = static_meta_path(stage) else {
                    return gives_metadata_text(stage, node, reads)
                        && stages[i + 1..].iter().all(|stage| {
                            matches!(
                                strip_parens(stage),
                                Expr::Builtin(Builtin::Upcase | Builtin::Downcase | Builtin::Trim)
                            )
                        });
                };
                let Some(next) = owned_value_at(node, &path) else {
                    return false;
                };
                node = next;
            }
            false
        }
        _ => false,
    }
}

/// The text of a metadata `=` whose right side reads the metadata of the document `current` is the
/// value of. `None` for any other right side ([`gives_metadata_text`]).
#[cold]
#[inline(never)]
pub(super) fn metadata_text(
    eval: CursorEval<'_>,
    value: &Expr,
    current: &OwnedValue,
    sink: &mut ErrorSink,
) -> Option<String> {
    let mut reads = false;
    if !gives_metadata_text(value, current, &mut reads) || !reads {
        return None;
    }
    match eval(value, sink)?.as_slice() {
        [OwnedValue::String(text)] => Some(text.to_string()),
        _ => None, // patchcov: coverage tolerate-line reason="defensive: `gives_metadata_text` says it is one string"
    }
}

/// The texts of a metadata `|=` for the targets at `paths`, in their order, when its right side
/// reads the metadata of its own target and of no other node. `None` for any other right side, and
/// for a target named twice, whose second text yq reads after the first is written.
#[cold]
#[inline(never)]
pub(super) fn metadata_texts(
    eval: CursorEval<'_>,
    target: &Expr,
    value: &Expr,
    paths: &[(Vec<MetaPathStep>, bool)],
    sink: &mut ErrorSink,
) -> Option<Vec<String>> {
    let mut reads = false;
    // No path leads anywhere from `null`, so a right side that navigates is refused.
    if !gives_metadata_text(value, &OwnedValue::Null, &mut reads) || !reads {
        return None;
    }
    let distinct: BTreeSet<_> = paths.iter().map(|(path, _)| path).collect();
    if distinct.len() != paths.len() {
        return None;
    }
    // One walk for all the targets, with each one's path to tell that it is the same node.
    let query = Expr::pipe(vec![
        target.clone(),
        Expr::Array(Box::new(Expr::Comma(vec![
            Expr::Builtin(Builtin::PathNoArg),
            value.clone(),
        ]))),
    ]);
    let found = eval(&query, sink)?;
    if found.len() != paths.len() {
        return None;
    }
    found
        .iter()
        .zip(paths)
        .map(|(answer, (path, _))| {
            let OwnedValue::Array(pair) = answer else {
                return None; // patchcov: coverage tolerate-line reason="defensive: query emits [path, text]"
            };
            match &pair[..] {
                [OwnedValue::Array(steps), OwnedValue::String(text)] => {
                    is_path(steps, path).then(|| text.to_string())
                }
                _ => None, // patchcov: coverage tolerate-line reason="defensive: query emits [path, text]"
            }
        })
        .collect()
}

/// Whether the document's path `steps` can be `path`. A key that is no string (`1:`) may be spelled
/// otherwise in the two, and an index may count from the end in `steps`.
fn is_path(steps: &[OwnedValue], path: &[MetaPathStep]) -> bool {
    steps.len() == path.len()
        && steps.iter().zip(path).all(|(step, at)| match (step, at) {
            (OwnedValue::String(name), MetaPathStep::Key(key)) => name.as_str() == key.as_str(),
            (OwnedValue::Int(i), MetaPathStep::Index(at)) => {
                *i < 0 || usize::try_from(*i).is_ok_and(|i| i == *at)
            }
            (OwnedValue::String(_), MetaPathStep::Index(_)) => false,
            _ => true,
        })
}
