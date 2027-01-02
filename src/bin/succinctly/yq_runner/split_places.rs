//! Naming `--split-exp` files by the place of each result (`key`, `path`, `parent | key`) where the
//! result itself no longer says where it stands (#10259): a write or a missing key leaves a value
//! with no node, and every file was named `.yml`.

use succinctly::jq::StringPart;

use super::*;

/// The names of results that stand at places of the document, as an expression over the document:
/// the filter's navigation, then the name expression.
///
/// yq's writes answer with the node they were given, so `.m[] | .v = 3` gives the nodes of `.m[]`,
/// and `.m[] | key` lists their keys in the same order.
pub(super) struct PlaceNames(Expr);

impl PlaceNames {
    /// `None` unless every stage of `filter` after its navigation returns the node it was given, and
    /// `name` reads only the place of a node. After a navigation alone it may read fields too, which
    /// no write has changed.
    pub(super) fn of(filter: &Expr, name: &Expr) -> Option<Self> {
        let mut stages = Vec::new();
        flatten_plain_pipe(filter, &mut stages);
        let nav = stages.iter().take_while(|s| is_nav_stage(s)).count();
        let (nav, writes) = stages.split_at(nav);
        if !nav.iter().any(|s| is_step(s)) || !writes.iter().all(|s| keeps_node(s)) {
            return None;
        }
        let unwritten = writes.is_empty();
        if reads_place(name, true, unwritten)? && !unwritten {
            return None;
        }
        let mut stages: Vec<&Expr> = nav.to_vec();
        stages.push(name);
        Some(Self(pipe_of(&stages)))
    }

    /// The name of each of the `count` results of the document at `root`, or `None` where the names
    /// do not match the results one to one. Neither side has more than one value for a node, so equal
    /// counts pair them.
    pub(super) fn names(
        &self,
        root: YamlCursor<'_, Vec<u64>>,
        count: usize,
    ) -> Option<Vec<OwnedValue>> {
        // As `split_name_values` has it.
        let _alias_operands = jq::enter_alias_refusal_scope(None);
        let (names, stopped) = eval_with_cursor_using::<YqSemantics, _>(&self.0, root)
            .collect_owned_with_escape::<YqSemantics>()
            .ok()?;
        (stopped.is_none() && names.len() == count).then_some(names)
    }
}

/// Whether `stage` steps to a child.
fn is_step(stage: &Expr) -> bool {
    matches!(
        strip_parens(stage),
        Expr::Field(_) | Expr::Index { .. } | Expr::Iterate
    )
}

/// Whether `stage` is `.`, a step, or a `select` that can be asked twice.
fn is_nav_stage(stage: &Expr) -> bool {
    match strip_parens(stage) {
        Expr::Identity => true,
        Expr::Builtin(Builtin::Select(cond)) => {
            !holds_write(cond)
                && !jq::walk::contains_builtin(cond, |b| {
                    matches!(
                        b,
                        Builtin::Input
                            | Builtin::Inputs
                            | Builtin::Debug
                            | Builtin::DebugMsg(_)
                            | Builtin::Stderr
                            | Builtin::Shuffle
                    )
                })
        }
        stage => is_step(stage),
    }
}

/// Whether `stage` writes at or below the node it is given and returns that node, at its place. Not
/// a rename of a key, nor a write that reaches a parent, which can move the node.
fn keeps_node(stage: &Expr) -> bool {
    match strip_parens(stage) {
        Expr::Identity => true,
        Expr::Assign { path, value }
        | Expr::CompoundAssign { path, value, .. }
        | Expr::Update {
            path,
            filter: value,
        } => stays_below(path) && writes_below(value),
        Expr::MetaAssign {
            target,
            slot,
            value,
            ..
        } => *slot != MetaSlot::KeyName && stays_below(target) && writes_below(value),
        // The parser reads `del(.)` of a navigated node as `.`, since yq passes that node on. One left
        // here removes the node itself.
        Expr::Builtin(Builtin::Del(path)) => {
            let mut steps = Vec::new();
            flatten_plain_pipe(path, &mut steps);
            steps.iter().any(|s| is_step(s)) && stays_below(path)
        }
        _ => false,
    }
}

/// Whether every stage of `path` navigates downwards.
fn stays_below(path: &Expr) -> bool {
    let mut steps = Vec::new();
    flatten_plain_pipe(path, &mut steps);
    steps.iter().all(|s| is_nav_stage(s))
}

/// Whether `value`, the right side of a write, writes nothing, or only as [`keeps_node`] does.
fn writes_below(value: &Expr) -> bool {
    let mut stages = Vec::new();
    flatten_plain_pipe(value, &mut stages);
    !holds_write(value) || stages.iter().all(|s| keeps_node(s))
}

/// Whether `name` ends on a node (`parent`) or on a text or number (`key`), or `None` where it reads
/// anything but the place of its input. `on_node` says what its input is, and `fields` whether it
/// may read the fields of a node.
fn reads_place(name: &Expr, on_node: bool, fields: bool) -> Option<bool> {
    let operand = |e: &Expr| reads_place(e, on_node, fields).filter(|node| fields || !node);
    match strip_parens(name) {
        Expr::Identity => Some(on_node),
        Expr::Literal(_) => Some(false),
        // A wildcard names several fields.
        Expr::Field(key) if on_node => (fields && !key.contains(['*', '?'])).then_some(true),
        Expr::Index { .. } if on_node => fields.then_some(true),
        Expr::Index { .. } => Some(false),
        Expr::Pipe(stages) => stages
            .iter()
            .try_fold(on_node, |node, stage| reads_place(stage, node, fields)),
        Expr::Arithmetic {
            op: ArithOp::Add,
            left,
            right,
            ..
        } => {
            operand(left)?;
            operand(right)?;
            Some(false)
        }
        Expr::StringInterpolation(parts) => {
            for part in parts {
                if let StringPart::Expr(e) = part {
                    operand(e)?;
                }
            }
            Some(false)
        }
        Expr::Builtin(Builtin::Key | Builtin::PathNoArg) if on_node => Some(false),
        Expr::Builtin(Builtin::Parent) if on_node => Some(true),
        Expr::Builtin(Builtin::Upcase | Builtin::Downcase | Builtin::ToString) if !on_node => {
            Some(false)
        }
        Expr::Builtin(Builtin::Join(sep)) if !on_node => {
            matches!(strip_parens(sep), Expr::Literal(_)).then_some(false)
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn is_named(filter: &str, name: &str) -> bool {
        let parse = |text: &str| {
            jq::parse_program_with_mode_and_extensions(text, jq::ParserMode::Yq, false)
                .unwrap()
                .expr
        };
        PlaceNames::of(&parse(filter), &parse(name)).is_some()
    }

    /// A name from the wrong place is worse than none, so anything that can move, drop or reorder
    /// the nodes is refused, and so is a name that a write can change.
    #[test]
    fn place_names_are_refused_where_they_could_be_wrong_10259() {
        assert!(is_named(".m[] | .v = 3", "key"));
        assert!(is_named(".m[].v", "parent | .n"));
        // yq passes the node on, at its place.
        assert!(is_named(".m[] | del(.)", "key"));
        assert!(is_named(".m[] | .v = 3 | del(.)", "key"));
        for filter in [
            ".",
            ".v = 3",
            ".m[] = 3 | .m[]",
            ".m[] | .v = 3 | .v",
            ".m[] | .v = 3 | select(.v == 3)",
            ".m[] | del(parent | .x)",
            ".m[] | .v = (parent | .x = 1)",
            ".m[] | (key = \"q\")",
            ".m | sort_by(.v) | .[] | .v = 3",
            ".m[] | length",
            ".m[] | select((.w | shuffle | .[0]) == 1) | .v = 3",
            "(.m, .n) | .v = 3",
        ] {
            assert!(!is_named(filter, "key"), "{filter}");
        }
        for name in [
            ".",
            ".v",
            "parent",
            "parent | .n",
            "key + .v",
            "\"\\(.v)\"",
            "$index",
            "path | .[]",
            "di",
        ] {
            assert!(!is_named(".m[] | .v = 3", name), "{name}");
        }
        assert!(!is_named(".m[].v", "parent | .[\"n*\"]"));
    }
}
