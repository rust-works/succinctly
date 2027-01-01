//! The nodes a fold copies into the node an update works on, as the one write that copies them all
//! (#9166).
//!
//! `.k |= (.x[] as $v ireduce (.; .z += [$v]))` appends every item of `.k.x` to `.k.z`. The fold's
//! state is an owned value, which holds no presentation, and the presentation passes read only
//! writes of document paths, so the copies printed plain. yq binds `$v` to the node, and what the
//! fold leaves is what `.k.z += [.k.x[0], .k.x[1]]` leaves, quoting and comments included; a
//! repeated `.y = $v` is what `.k.y = (.k.x[0], .k.x[1])` leaves. This module names that write.
//!
//! It is for the analysis of the write's presentation only: the evaluation runs the fold as
//! written, and a pass copies a node only where the result holds the node's value.

use std::collections::BTreeSet;

use succinctly::jq::{
    ArithOp, AssignOp, Builtin, Expr, Literal, ObjectEntry, ObjectKey, OwnedValue, Pattern,
};

use super::{
    collect_declared_anchors_in_tree, comment_tree_at_path, contains_alias_mark, flat_stages,
    key_reads_as_non_string, meta_path_to_tree_steps, nav_expr_of, owned_value_at, resolved_index,
    static_path_steps, static_path_steps_each, strip_parens, CommentTree, MetaPathStep, PathStep,
};

/// A `PATH |= FOLD` whose every step writes one node of the bound value to one target.
struct FoldCopy<'e> {
    /// The node the update works on.
    path: &'e Expr,
    /// What the fold binds, read from that node.
    source: &'e Expr,
    /// The steps from the bound variable to the node copied (`$v.n`).
    read: &'e [Expr],
    /// The target of the step's write, read from the same node.
    target: &'e Expr,
    /// Whether the node is appended (`.z += [$v]`), not assigned (`.y = $v`).
    appends: bool,
}

/// Whether `expr` is a fold [`as_one_write`] may name the write of, by its shape alone.
pub(super) fn is_fold_copy(expr: &Expr) -> bool {
    fold_copy(expr).is_some()
}

/// `expr` as a [`FoldCopy`]: `PATH |= (SRC as $v ireduce (.; WRITE))`, `with(PATH; SRC as $v |
/// WRITE)` or `PATH |= (SRC as $v | WRITE)`, with `WRITE` one of `T = $v`, `T += [$v]`,
/// `T |= . + [$v]` and `T = T + [$v]`.
fn fold_copy(expr: &Expr) -> Option<FoldCopy<'_>> {
    let Expr::Update { path, filter } = strip_parens(expr) else {
        return None;
    };
    let (source, var, step) = match strip_parens(filter) {
        Expr::As { expr, var, body } => (&**expr, var, &**body),
        Expr::Reduce {
            input,
            patterns,
            init,
            update,
        } if matches!(strip_parens(init), Expr::Identity) => {
            let [Pattern::Var(bound)] = patterns.as_slice() else {
                return None;
            };
            match strip_parens(update) {
                Expr::As { expr, var, body } => (unboxed(input, bound, expr, var)?, var, &**body),
                _ => (&**input, bound, &**update),
            }
        }
        _ => return None,
    };
    let (target, value, appends) = match strip_parens(step) {
        Expr::Assign { path, value } => match strip_parens(value) {
            Expr::Arithmetic {
                op: ArithOp::Add,
                left,
                right,
                ..
            } if strip_parens(left) == strip_parens(path) => (path, sole_item(right)?, true),
            value => (path, value, false),
        },
        Expr::CompoundAssign {
            path,
            op: AssignOp::Add,
            value,
        } => (path, sole_item(value)?, true),
        Expr::Update { path, filter } => match strip_parens(filter) {
            Expr::Arithmetic {
                op: ArithOp::Add,
                left,
                right,
                ..
            } if matches!(strip_parens(left), Expr::Identity) => (path, sole_item(right)?, true),
            _ => return None,
        },
        _ => return None,
    };
    let (head, read) = match value {
        Expr::Pipe(stages) => stages.split_first()?,
        lone => (lone, &[][..]),
    };
    matches!(strip_parens(head), Expr::Var(name) if name == var).then_some(FoldCopy {
        path,
        source,
        read,
        target,
        appends,
    })
}

/// `. |= FOLD` for a whole program `FOLD` of the form `SRC as $v ireduce (.; WRITES)` (#10118).
///
/// yq's fold writes the document's own nodes, and the two programs answer one value, but here only
/// the update is a write to the presentation passes: the fold by itself printed a built value, with
/// no comment, quoting, anchor or flow style left. `None` unless `SRC` is fixed steps and `.[]`, and
/// `WRITES` are writes that each answer the document once ([`write_in_place`]).
///
/// Not for `--eval-all`, where a fold runs over the whole document list and an update does not, nor
/// for every document: [`super::select_bodies::for_document`] chooses.
#[cold]
#[inline(never)]
pub(super) fn as_document_update(program: &Expr) -> Option<Expr> {
    let fold = strip_parens(program);
    let Expr::Reduce {
        input,
        patterns,
        init,
        update,
    } = fold
    else {
        return None;
    };
    let [Pattern::Var(var)] = patterns.as_slice() else {
        return None;
    };
    if !matches!(strip_parens(init), Expr::Identity)
        || !static_path_steps_each(input, true, &mut Vec::new())
    {
        return None;
    }
    let mut stages = Vec::new();
    flat_stages(update, &mut stages);
    let lone = stages.len() == 1;
    let writes = stages
        .iter()
        .map(|stage| write_in_place(stage, var, lone))
        .collect::<Option<Vec<_>>>()?;
    // A node replaced and then filled again (`.s = null | .s += [$v]`) would get back the comments
    // of the items that went.
    let refills = |replaced: &[PathStep], path: &[PathStep]| {
        replaced.len() <= path.len()
            && replaced.iter().zip(path).all(|pair| match pair {
                (PathStep::Index(_), PathStep::Index(_)) => true,
                (one, other) => one == other,
            })
    };
    let refilled = writes.iter().enumerate().any(|(at, (path, replaces))| {
        *replaces
            && writes
                .iter()
                .enumerate()
                .any(|(other, (below, _))| other != at && refills(path, below))
    });
    (!refilled).then(|| Expr::Update {
        path: Box::new(Expr::Identity),
        // In parentheses, as the parser leaves the right side it reads.
        filter: Box::new(Expr::Paren(Box::new(fold.clone()))),
    })
}

/// The path that `write` writes, and whether it replaces the node there, where it writes one fixed
/// path below the document and every item of a sequence there keeps its place: the update is matched
/// with the document by place, and a comment would stay where an item had been. That leaves an
/// assignment of a scalar or an empty container, what `+` adds to the node, and arithmetic with a
/// number.
///
/// As the `lone` write of its fold it may also be an assignment of a node of `$var`, which
/// [`as_one_write`] names, or a `del` of a key.
fn write_in_place(write: &Expr, var: &str, lone: bool) -> Option<(Vec<PathStep>, bool)> {
    let mut deletes = false;
    let (path, replaces) = match strip_parens(write) {
        Expr::Assign { path, value } => match strip_parens(value) {
            Expr::Arithmetic {
                op: ArithOp::Add,
                left,
                right,
                ..
            } if strip_parens(left) == strip_parens(path) && is_addend(right, var) => (path, false),
            value
                if is_scalar(value, var)
                    || is_empty_container(value)
                    || (lone && is_var_path(value, var)) =>
            {
                (path, true)
            }
            _ => return None,
        },
        Expr::CompoundAssign { path, op, value } => match op {
            AssignOp::Add if is_addend(value, var) => (path, false),
            AssignOp::Sub | AssignOp::Mul(_) if is_number(value) => (path, false),
            _ => return None,
        },
        Expr::Update { path, filter } => match strip_parens(filter) {
            Expr::Literal(_) => (path, true),
            Expr::Arithmetic {
                op, left, right, ..
            } if matches!(strip_parens(left), Expr::Identity) => match op {
                ArithOp::Add if is_addend(right, var) => (path, false),
                ArithOp::Sub | ArithOp::Mul(_) if is_number(right) => (path, false),
                _ => return None,
            },
            _ => return None,
        },
        Expr::Builtin(Builtin::Del(target)) if lone => {
            deletes = true;
            (target, true)
        }
        _ => return None,
    };
    let mut steps = Vec::new();
    // Not a key that matches others (`.["a*"]`) or reads as another type than a string, as `<<` does
    // too: a date written to `.z.1` is quoted in an update.
    let fixed = static_path_steps(path, &mut steps)
        && steps.iter().all(|step| match step {
            PathStep::Key(key) => !key.contains(['*', '?']) && !key_reads_as_non_string(key),
            PathStep::Index(_) => true,
            PathStep::Each | PathStep::Spelled(..) => false,
        });
    let ends_well = match steps.last() {
        Some(PathStep::Index(_)) => !deletes,
        last => last.is_some(),
    };
    (fixed && ends_well).then_some((steps, replaces))
}

/// Whether `expr` is `$var`, or fixed steps from it (`$var.a[0]`).
fn is_var_path(expr: &Expr, var: &str) -> bool {
    let is_var = |expr: &Expr| matches!(strip_parens(expr), Expr::Var(name) if name == var);
    match expr {
        Expr::Pipe(stages) => stages.split_first().is_some_and(|(head, steps)| {
            is_var(head)
                && steps
                    .iter()
                    .all(|step| static_path_steps(step, &mut Vec::new()))
        }),
        lone => is_var(lone),
    }
}

fn is_number(expr: &Expr) -> bool {
    use Literal::{Float, Int, NumberLiteral};
    matches!(
        strip_parens(expr),
        Expr::Literal(Int(_) | Float(_) | NumberLiteral(..))
    )
}

/// Whether `expr` is `[]` or `{}`.
fn is_empty_container(expr: &Expr) -> bool {
    match expr {
        Expr::Array(items) => matches!(&**items, Expr::Comma(items) if items.is_empty()),
        Expr::Object(entries) => entries.is_empty(),
        _ => false,
    }
}

/// Whether `expr` is a scalar whatever `$var` holds: a literal, or a string or number with literals
/// and nodes of `$var` added (`"n" + $var`).
fn is_scalar(expr: &Expr, var: &str) -> bool {
    match strip_parens(expr) {
        Expr::Literal(_) => true,
        Expr::Arithmetic {
            op: ArithOp::Add,
            left,
            right,
            ..
        } => {
            (is_number(left) || matches!(strip_parens(left), Expr::Literal(Literal::String(_))))
                && is_read(right, var)
        }
        _ => false,
    }
}

/// Whether `expr` is a literal, a node of `$var`, or arithmetic over them.
fn is_read(expr: &Expr, var: &str) -> bool {
    match strip_parens(expr) {
        Expr::Literal(_) => true,
        Expr::Arithmetic { left, right, .. } => is_read(left, var) && is_read(right, var),
        path => is_var_path(path, var),
    }
}

/// Whether `expr` is what a write may add to a node: an [`is_read`], a new sequence of them, or a
/// mapping of scalars.
fn is_addend(expr: &Expr, var: &str) -> bool {
    match strip_parens(expr) {
        Expr::Array(items) => match strip_parens(items) {
            Expr::Comma(items) => items.iter().all(|item| is_new(item, var)),
            item => is_new(item, var),
        },
        Expr::Object(entries) => {
            has_literal_keys(entries) && entries.iter().all(|e| is_scalar(&e.value, var))
        }
        read => is_read(read, var),
    }
}

/// Whether `expr` is an item of a new sequence: an [`is_read`], or a mapping of them.
fn is_new(expr: &Expr, var: &str) -> bool {
    match strip_parens(expr) {
        Expr::Object(entries) => {
            has_literal_keys(entries) && entries.iter().all(|e| is_read(&e.value, var))
        }
        read => is_read(read, var),
    }
}

/// Whether the key of every entry is a literal, and none a merge key.
fn has_literal_keys(entries: &[ObjectEntry]) -> bool {
    entries
        .iter()
        .all(|entry| matches!(&entry.key, ObjectKey::Literal(key) if key != "<<"))
}

/// The source of a `with` binding of several values, which the parser folds over boxes (#7094):
/// `[SRC as $v | [$v]] | .[]` as `input`, each bound to `boxed` and opened by `$boxed | .[]`.
fn unboxed<'e>(input: &'e Expr, boxed: &str, opened: &Expr, var: &str) -> Option<&'e Expr> {
    let is_var = |expr: &Expr, name: &str| matches!(expr, Expr::Var(v) if v == name);
    let opens = |expr: &Expr| {
        matches!(expr, Expr::Pipe(stages)
            if matches!(&stages[..], [from, Expr::Iterate] if is_var(from, boxed)))
    };
    let boxes = match strip_parens(input) {
        Expr::Pipe(stages) => match &stages[..] {
            [Expr::Array(boxes), Expr::Iterate] => &**boxes,
            _ => return None,
        },
        _ => return None,
    };
    match boxes {
        Expr::As {
            expr,
            var: inner,
            body,
        } if inner == var
            && matches!(&**body, Expr::Array(item) if is_var(item, var))
            && opens(opened) =>
        {
            Some(&**expr)
        }
        _ => None,
    }
}

/// `E` of a construction `[E]`.
fn sole_item(expr: &Expr) -> Option<&Expr> {
    match strip_parens(expr) {
        Expr::Array(item) => Some(strip_parens(item)),
        _ => None,
    }
}

/// The write of document paths that leaves what the fold `expr` leaves in `root`, whose
/// presentation is `tree`.
///
/// `None` for any other expression, and where a path is not there to be read, a target takes no
/// append, a node on the way is an alias (a write through one lands elsewhere), or an assignment
/// writes a node the fold reads or [`may_lose_an_anchor`].
#[cold]
#[inline(never)]
pub(super) fn as_one_write(expr: &Expr, root: &OwnedValue, tree: &CommentTree) -> Option<Expr> {
    let fold = fold_copy(expr)?;
    let mut base = Vec::new();
    if !static_path_steps(fold.path, &mut base) {
        return None;
    }
    let mut target = nodes_at(root, &base)?.pop()?;
    let mut down = base;
    let mut into = Vec::new();
    if !static_path_steps_each(fold.source, true, &mut down)
        || !fold.read.iter().all(|s| static_path_steps(s, &mut down))
        || !static_path_steps(fold.target, &mut into)
    {
        return None;
    }
    let reads = nodes_at(root, &down)?;
    for step in into {
        target.push(match step {
            PathStep::Key(key) => MetaPathStep::Key(key),
            PathStep::Index(at) => MetaPathStep::Index(usize::try_from(at).ok()?),
            PathStep::Each | PathStep::Spelled(..) => return None,
        });
    }
    let overlaps = |read: &Vec<MetaPathStep>| read.starts_with(&target) || target.starts_with(read);
    if reads.is_empty()
        || passes_an_alias(tree, &target)
        || (!fold.appends
            && (reads.iter().any(overlaps) || may_lose_an_anchor(tree, &reads, &target)))
    {
        return None;
    }
    let path = Box::new(nav_expr_of(&target)?);
    let copied = Expr::comma(
        reads
            .iter()
            .map(|read| nav_expr_of(read))
            .collect::<Option<_>>()?,
    );
    if !fold.appends {
        return Some(Expr::Assign {
            path,
            value: Box::new(copied),
        });
    }
    let value = Box::new(Expr::array(copied));
    match owned_value_at(root, &target) {
        // The first append creates the sequence.
        None => Some(Expr::Assign { path, value }),
        Some(OwnedValue::Array(_)) => Some(Expr::CompoundAssign {
            op: AssignOp::Add,
            path,
            value,
        }),
        Some(_) => None,
    }
}

/// The nodes of `tree` on the way to `path`, the root and the node there included.
fn nodes_on<'t>(tree: &'t CommentTree, path: &[MetaPathStep]) -> Vec<&'t CommentTree> {
    let steps = meta_path_to_tree_steps(path);
    (0..=steps.len())
        .map_while(|end| comment_tree_at_path(tree, &steps[..end]))
        .collect()
}

/// Whether `path` ends at an alias or passes through one.
fn passes_an_alias(tree: &CommentTree, path: &[MetaPathStep]) -> bool {
    nodes_on(tree, path)
        .iter()
        .any(|node| node.alias_name().is_some())
}

/// Whether an assignment of the nodes at `reads` to `target` meets an alias it cannot copy: one
/// whose anchor may be the target's own, above it or below it (`.l = $v` of `*l` over `l: &l q`
/// would drop the anchor, and expand every alias of it), or one among several values, whose quoting
/// the later ones would take.
fn may_lose_an_anchor(
    tree: &CommentTree,
    reads: &[Vec<MetaPathStep>],
    target: &[MetaPathStep],
) -> bool {
    let node_at =
        |path: &[MetaPathStep]| comment_tree_at_path(tree, &meta_path_to_tree_steps(path));
    let meets_alias = |read: &Vec<MetaPathStep>| {
        passes_an_alias(tree, read) || node_at(read).is_some_and(contains_alias_mark)
    };
    if !reads.iter().any(meets_alias) {
        return false;
    }
    let mut declared = BTreeSet::new();
    if let Some(node) = node_at(target) {
        collect_declared_anchors_in_tree(node, &mut declared);
    }
    reads.len() > 1
        || !declared.is_empty()
        || nodes_on(tree, target)
            .iter()
            .any(|node| node.declared_anchor().is_some())
}

/// The path of every node `steps` names in `root`, in order; `None` where one is not there.
pub(super) fn nodes_at(root: &OwnedValue, steps: &[PathStep]) -> Option<Vec<Vec<MetaPathStep>>> {
    let mut nodes = vec![(Vec::new(), root)];
    for step in steps {
        let mut next = Vec::with_capacity(nodes.len());
        for (at, node) in nodes {
            let mut push = |step, node| {
                let mut path = at.clone();
                path.push(step);
                next.push((path, node));
            };
            match (step, node) {
                (PathStep::Key(key), OwnedValue::Object(fields)) => {
                    push(MetaPathStep::Key(key.clone()), fields.get(key.as_str())?);
                }
                (PathStep::Index(at), OwnedValue::Array(items)) => {
                    let at = resolved_index(*at, items.len())?;
                    push(MetaPathStep::Index(at), items.get(at)?);
                }
                (PathStep::Each, OwnedValue::Array(items)) => {
                    for (at, item) in items.iter().enumerate() {
                        push(MetaPathStep::Index(at), item);
                    }
                }
                (PathStep::Each, OwnedValue::Object(fields)) => {
                    for (key, member) in fields {
                        push(MetaPathStep::Key(key.to_owned()), member);
                    }
                }
                _ => return None,
            }
        }
        nodes = next;
    }
    Some(nodes.into_iter().map(|(path, _)| path).collect())
}
