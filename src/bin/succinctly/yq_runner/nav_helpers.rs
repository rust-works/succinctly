//! Small tests and splits of navigation stages.

use super::*;

/// Whether `expr` is `key` (parentheses allowed).
fn is_key_stage(expr: &Expr) -> bool {
    let mut expr = expr;
    while let Expr::Paren(inner) = expr {
        expr = inner;
    }
    matches!(expr, Expr::Builtin(Builtin::Key))
}

/// `expr` as a non-empty static navigation followed by one last stage (parentheses removed),
/// the shape both key-listing routes of #5450 start from; `None` for any other.
pub(super) fn split_static_nav_then_last(expr: &Expr) -> Option<(Vec<&Expr>, &Expr)> {
    split_last_stage(expr).filter(|(nav, _)| !nav.is_empty() && all_static_nav(nav))
}

/// `expr`'s plain-pipe stages before its last one, and the last one with its parentheses taken
/// off: the split [`split_static_nav_then_last`] and [`split_static_nav_then`] (#6986) share.
pub(super) fn split_last_stage(expr: &Expr) -> Option<(Vec<&Expr>, &Expr)> {
    let mut stages = Vec::new();
    flatten_plain_pipe(expr, &mut stages);
    let mut last = stages.pop()?;
    while let Expr::Paren(inner) = last {
        last = inner;
    }
    Some((stages, last))
}

/// Whether every one of `stages` is a static navigation of at least one step.
pub(super) fn all_static_nav(stages: &[&Expr]) -> bool {
    stages
        .iter()
        .all(|stage| static_nav_steps(stage).is_some_and(|steps| !steps.is_empty()))
}

/// `expr` as a *static navigation* followed by `map(key)`, split into the navigation and the
/// `map(key)` (#5450); `None` for any other shape.
///
/// `map(key)` lists the keys *of the navigated node's members*, which are the same on the node run
/// as its own document, so the navigation can be taken with the cursor and the listing run on what
/// it reaches: the key nodes then keep the quoting, `~` spelling and anchor they were written with,
/// which the path-context walk behind the navigation (it holds owned values) does not. `.a | key`
/// and the other reads of the node's own place are not this shape.
pub(super) fn split_leading_static_nav_map_key(expr: &Expr) -> Option<(Expr, Expr)> {
    let (nav, last) = split_static_nav_then_last(expr)?;
    let Expr::Builtin(Builtin::Map(body)) = last else {
        return None;
    };
    is_key_stage(body).then(|| (pipe_of(&nav), last.clone()))
}

/// `expr` as an optional static navigation, `keys`, and one or more metadata write stages
/// (`keys | . style="flow"`, `.a | keys | .[] style="double" | . style="flow"`), split into
/// `(nav, tail)` (#4913); `None` for any other shape.
pub(super) fn split_keys_then_meta_writes(expr: &Expr) -> Option<(Option<Expr>, Expr)> {
    let mut stages = Vec::new();
    flatten_plain_pipe(expr, &mut stages);
    let keys_idx = stages
        .iter()
        .position(|stage| matches!(strip_parens(stage), Expr::Builtin(Builtin::KeysUnsorted)))?;
    let (nav, rest) = stages.split_at(keys_idx);
    let tail = &rest[1..];
    if tail.is_empty() {
        return None;
    }
    let mut nav_steps = Vec::new();
    for &stage in nav {
        match strip_parens(stage) {
            Expr::Identity => {}
            _ if static_nav_steps(stage).is_some_and(|steps| !steps.is_empty()) => {
                nav_steps.push(stage);
            }
            _ => return None,
        }
    }
    let mut has_meta = false;
    for stage in tail {
        match strip_parens(stage) {
            Expr::Identity => {}
            Expr::MetaAssign { slot, .. } if *slot != MetaSlot::KeyName => {
                has_meta = true;
            }
            _ => return None,
        }
    }
    if !has_meta {
        return None;
    }
    let nav = (!nav_steps.is_empty()).then(|| pipe_of(&nav_steps));
    Some((nav, pipe_of(tail)))
}

/// A top-level pipe of a construction and trailing identity stages without them (`[.a] | .` is
/// `[.a]`, #5429), or `None` for any other shape. Identity returns its input, so the results are
/// the same values; only the route that prints them changes. The stage before the tail must build a
/// collection (a collect, a mapping construction, or `+` of two), so that a write is never moved into tail position, where
/// #8059 decides it differently.
pub(super) fn without_identity_tail(expr: &Expr) -> Option<Expr> {
    fn is_identity(stage: &Expr) -> bool {
        match stage {
            Expr::Identity => true,
            Expr::Paren(inner) => is_identity(inner),
            _ => false,
        }
    }
    fn is_construction(stage: &Expr) -> bool {
        match stage {
            Expr::Array(_) | Expr::Object(_) => true,
            Expr::Paren(inner) => is_construction(inner),
            Expr::Arithmetic {
                op: ArithOp::Add,
                left,
                right,
                ..
            } => is_construction(left) && is_construction(right),
            _ => false,
        }
    }
    let Expr::Pipe(stages) = expr else {
        return None;
    };
    let kept = stages.len() - stages.iter().rev().take_while(|s| is_identity(s)).count();
    if kept != 1 || kept == stages.len() || !is_construction(&stages[0]) {
        return None;
    }
    Some(stages[0].clone())
}

/// `NAV | [.[] | key]` as `[NAV | .[] | key]` for a static navigation `NAV` (#5450): the same
/// listing, with the navigation inside the array, where the cursor reaches the key nodes and they
/// keep the quoting, `~` spelling and anchor they were written with (`[.a[] | key]` already does).
/// The walk behind a navigation in front of a path-context read holds owned values, where the key
/// is its text. `None` for any other shape.
pub(super) fn fold_nav_into_key_array(expr: &Expr) -> Option<Expr> {
    let (nav, last) = split_static_nav_then_last(expr)?;
    let Expr::Array(inner) = last else {
        return None;
    };
    let mut parts = Vec::new();
    flatten_plain_pipe(inner, &mut parts);
    let [Expr::Iterate, key] = parts.as_slice() else {
        return None;
    };
    if !is_key_stage(key) {
        return None;
    }
    let mut folded: Vec<Expr> = nav.iter().map(|stage| (*stage).clone()).collect();
    folded.push(Expr::Iterate);
    folded.push((*key).clone());
    Some(Expr::array(Expr::Pipe(folded.into())))
}

/// Whether `expr` writes anything: an assignment of any kind, a metadata write, `del`,
/// `setpath`, `delpaths` or `sort_keys(f)` (#2679, #5286). A navigation followed by a plain read
/// is answered by the cursor with the source's own presentation and takes no part in this.
pub(super) fn holds_write(expr: &Expr) -> bool {
    jq::walk::any_subexpr_outside_omit_keys(expr, &mut |e| match e {
        Expr::Assign { .. }
        | Expr::Update { .. }
        | Expr::CompoundAssign { .. }
        | Expr::AlternativeAssign { .. }
        | Expr::MetaAssign { .. } => true,
        Expr::Builtin(b) => matches!(
            b,
            Builtin::Del(_) | Builtin::SetPath(..) | Builtin::DelPaths(_) | Builtin::SortKeys(_)
        ),
        _ => false,
    })
}

/// Whether `expr` asks a node about where it sits or what presentation it carries (#2679): its
/// key, path, parent, position, or its comment, style, anchor or tag. A metadata write resolved
/// on a navigated node cannot answer these, so a write behind a navigation that uses one stays
/// refused instead of printing the wrong text.
pub(super) fn reads_node_context(expr: &Expr) -> bool {
    jq::walk::contains_builtin(expr, is_node_context_read)
}

/// Whether `b` is one of the reads [`reads_node_context`] looks for.
pub(super) fn is_node_context_read(b: &Builtin) -> bool {
    matches!(
        b,
        Builtin::Path(_)
            | Builtin::PathNoArg
            | Builtin::IsKey
            | Builtin::Paths
            | Builtin::PathsFilter(_)
            | Builtin::LeafPaths
            | Builtin::Parent
            | Builtin::ParentN(_)
            | Builtin::Key
            | Builtin::Line
            | Builtin::Column
            | Builtin::DocumentIndex
            | Builtin::FileIndex
            | Builtin::Filename
            | Builtin::InputLineNumber
            | Builtin::Tag
            | Builtin::Anchor
            | Builtin::Alias
            | Builtin::Style
            | Builtin::LineComment
            | Builtin::HeadComment
            | Builtin::FootComment
    )
}

/// The node `steps` reach in `value`, with the presentation tree of that node, as a result of
/// navigating to it prints it: a mapping value shows neither the standalone comments above and
/// below it (they print with its key), and a scalar has none of its own either.
/// `None` when the document has no such node.
pub(super) fn descend_value_and_tree(
    value: &OwnedValue,
    tree: &CommentTree,
    steps: &[TreeStep<'_>],
) -> Option<(OwnedValue, CommentTree)> {
    let node = owned_value_at(value, &meta_path_of(steps))?;
    let mut sub = steps
        .iter()
        .fold(tree, |node, step| match step {
            TreeStep::Key(k) => node.field(k),
            TreeStep::Index(i) => node.at_index(*i),
        })
        .clone();
    if matches!(steps.last(), Some(TreeStep::Key(_))) {
        *sub.meta_mut() = sub.meta().with_head_foot(Vec::new(), Vec::new());
    }
    if !matches!(node, OwnedValue::Object(_) | OwnedValue::Array(_)) {
        // The standalone lines around a scalar belong to its parent; its spelling (`~`) and its
        // own trailing comment stay, for the write to build on (the result drops the style, #852).
        *sub.meta_mut() = sub.meta().with_head_foot(Vec::new(), Vec::new());
    }
    Some((node.clone(), sub))
}

/// `steps` as the owned [`MetaPathStep`] path [`owned_value_at`] walks.
pub(super) fn meta_path_of(steps: &[TreeStep<'_>]) -> Vec<MetaPathStep> {
    steps
        .iter()
        .map(|step| match step {
            TreeStep::Key(k) => MetaPathStep::Key((*k).to_string()),
            TreeStep::Index(i) => MetaPathStep::Index(*i),
        })
        .collect()
}

/// `steps` as a [`MetaPathStep`] path, if each is a key or an index from the start.
pub(super) fn meta_path_of_path_steps(steps: &[PathStep]) -> Option<Vec<MetaPathStep>> {
    steps
        .iter()
        .map(|step| match step {
            PathStep::Key(key) => Some(MetaPathStep::Key(key.clone())),
            PathStep::Index(i) => usize::try_from(*i).ok().map(MetaPathStep::Index),
            _ => None,
        })
        .collect()
}

/// [`meta_path_of`], with an index into a mapping of `value` as the key it names there (`.m[3]`), and a key
/// yq reads as an index from the start as that index of a sequence (`.d["1"]`).
pub(super) fn meta_path_in(value: &OwnedValue, steps: &[TreeStep<'_>]) -> Vec<MetaPathStep> {
    let mut node = Some(value);
    let mut path = meta_path_of(steps);
    for step in &mut path {
        match (node, &*step) {
            (Some(OwnedValue::Object(_)), MetaPathStep::Index(i)) => {
                *step = MetaPathStep::Key(i.to_string());
            }
            (Some(OwnedValue::Array(_)), MetaPathStep::Key(key)) => {
                if let Some(Ok(i)) = jq::yq_parse_int64(key).map(usize::try_from) {
                    *step = MetaPathStep::Index(i);
                }
            }
            _ => {}
        }
        node = node.and_then(|node| owned_value_at(node, std::slice::from_ref(step)));
    }
    path
}
