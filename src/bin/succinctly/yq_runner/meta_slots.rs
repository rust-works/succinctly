//! Carrying the path of a metadata write across a later `del` that renumbers a sequence (#10179).

use super::*;

/// What a stage does to the items an earlier metadata write's path goes through.
pub(super) enum SlotStage {
    /// Leaves every node where it is.
    Keeps,
    /// Writes the node at `to`; `from` is the node the value names, if it is one.
    Writes {
        to: Vec<MetaPathStep>,
        from: Option<Vec<MetaPathStep>>,
        how: SlotWrite,
    },
    /// A `del` of these nodes.
    Deletes(Vec<Vec<PathStep>>),
    /// May move, replace or select nodes in a way not followed here.
    Unknown,
}

/// What a [`SlotStage::Writes`] leaves of the node it writes.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum SlotWrite {
    /// The node, with a literal for its value.
    Literal,
    /// The node, with another value.
    Edit,
    /// What another node has.
    Copy,
    /// The sequence, with more items at its end.
    Append,
}

/// What each of `stages` does to the items of a sequence. Empty where no `del` of an item follows a
/// metadata write.
pub(super) fn slot_stages(stages: &[&Expr]) -> Vec<SlotStage> {
    let slots: Vec<SlotStage> = stages
        .iter()
        .skip_while(|stage| !matches!(stage, Expr::MetaAssign { .. }))
        .map(|stage| SlotStage::of(stage))
        .collect();
    if !slots.iter().any(SlotStage::renumbers) {
        return Vec::new();
    }
    let ahead = stages.len() - slots.len();
    std::iter::repeat_with(|| SlotStage::Unknown)
        .take(ahead)
        .chain(slots)
        .collect()
}

impl SlotStage {
    fn of(stage: &Expr) -> Self {
        let (path, value, how) = match stage {
            Expr::MetaAssign { slot, .. } if *slot != MetaSlot::KeyName => return Self::Keeps,
            Expr::Builtin(Builtin::Select(_) | Builtin::SortKeys(_)) => return Self::Keeps,
            Expr::Builtin(Builtin::Del(path)) => return Self::of_del(path),
            Expr::Assign { path, value } | Expr::AlternativeAssign { path, value } => {
                (path, value, SlotWrite::Copy)
            }
            Expr::Update { path, filter } => (path, filter, SlotWrite::Edit),
            Expr::CompoundAssign { op, path, value } => {
                let appends = matches!(op, AssignOp::Add)
                    && matches!(strip_parens(value), Expr::Array(_))
                    && is_closed_literal(value);
                let how = if appends {
                    SlotWrite::Append
                } else {
                    SlotWrite::Edit
                };
                (path, value, how)
            }
            _ if is_value_identity_stage(stage) => return Self::Keeps,
            _ => return Self::Unknown,
        };
        let literal =
            is_closed_literal(value) && matches!(stage, Expr::Assign { .. } | Expr::Update { .. });
        match static_meta_path(path) {
            Some(to) if only_reads_nodes(value) => Self::Writes {
                to,
                from: static_meta_path(value),
                how: if literal { SlotWrite::Literal } else { how },
            },
            _ => Self::Unknown,
        }
    }

    /// yq reads a key that is a number as an index where it meets a sequence (`del(.b["0"])`), so a
    /// path with one is not followed.
    fn of_del(path: &Expr) -> Self {
        let sliced = jq::walk::any_subexpr(path, &mut |e| {
            matches!(e, Expr::Slice { .. } | Expr::SliceExpr { .. })
        });
        let followed = |step: &PathStep| match step {
            PathStep::Index(_) => true,
            PathStep::Key(key) => jq::yq_parse_int64(key).is_none(),
            _ => false,
        };
        match static_del_paths(path) {
            Some(paths)
                if !sliced
                    && paths
                        .iter()
                        .all(|path| !path.is_empty() && path.iter().all(followed)) =>
            {
                Self::Deletes(paths)
            }
            _ => Self::Unknown,
        }
    }

    /// Whether this is a `del` of an item of a sequence.
    fn renumbers(&self) -> bool {
        matches!(self, Self::Deletes(paths)
            if paths.iter().any(|path| matches!(path.last(), Some(PathStep::Index(_)))))
    }

    /// Whether this is a `del` that counts from the end of a sequence, so that what it removes
    /// depends on the document it runs on.
    pub(super) fn counts_from_the_end(&self) -> bool {
        matches!(self, Self::Deletes(paths)
            if paths.iter().flatten().any(|step| matches!(step, PathStep::Index(i) if *i < 0)))
    }

    /// Whether the node a metadata write left at `path` is, after this stage, still the one it wrote
    /// to, at a path [`shift_through_stage`] gives. `tagged` says the write was of a `tag`, which a
    /// value other than a literal (`untag_replaced_values`) replaces or is computed by.
    ///
    /// Two indexes are taken for the same one, since `path` may be from before or after another
    /// `del`: the answer does not depend on which.
    fn follows(&self, path: &[MetaPathStep], tagged: bool) -> bool {
        match self {
            Self::Keeps => true,
            Self::Unknown => false,
            Self::Deletes(paths) => paths.iter().all(|gone| {
                let parted = gone.iter().zip(path).any(
                    |steps| matches!(steps, (PathStep::Key(a), MetaPathStep::Key(b)) if a != b),
                );
                let item = matches!(
                    (gone.last(), path.get(gone.len().saturating_sub(1))),
                    (Some(PathStep::Index(_)), Some(MetaPathStep::Index(_)))
                );
                parted || item || gone.len() > path.len()
            }),
            Self::Writes { to, how, .. } => {
                apart(to, path)
                    || match to.len().cmp(&path.len()) {
                        std::cmp::Ordering::Less => *how == SlotWrite::Append,
                        std::cmp::Ordering::Equal => match how {
                            SlotWrite::Literal => true,
                            SlotWrite::Edit | SlotWrite::Append => !tagged,
                            SlotWrite::Copy => false,
                        },
                        std::cmp::Ordering::Greater => !tagged,
                    }
            }
        }
    }

    /// Whether this copies the node at `path`, or one above it, to another path.
    fn copies(&self, path: &[MetaPathStep]) -> bool {
        matches!(self, Self::Writes { from: Some(from), .. }
            if from.len() <= path.len() && !apart(from, path))
    }
}

/// Whether two paths part at a key. Any two indexes may be the same item.
fn apart(a: &[MetaPathStep], b: &[MetaPathStep]) -> bool {
    a.iter()
        .zip(b)
        .any(|steps| matches!(steps, (MetaPathStep::Key(a), MetaPathStep::Key(b)) if a != b))
}

/// Whether `value` is made of literals and single nodes, so that evaluating it writes nothing.
fn only_reads_nodes(value: &Expr) -> bool {
    match strip_parens(value) {
        Expr::Arithmetic { left, right, .. } => only_reads_nodes(left) && only_reads_nodes(right),
        value => is_closed_literal(value) || static_meta_path(value).is_some(),
    }
}

/// Whether the node a write left at `path` is followed through all of `later`.
///
/// `carry_writes_to_copy` copies the writes made to a node after the last `del`, and none where one
/// of them is from before it, so a write such a copy would reach is not followed.
fn followed_to_the_end(later: &[SlotStage], path: &[MetaPathStep], tagged: bool) -> bool {
    let (mut deleted, mut written_since) = (false, false);
    later.iter().all(|stage| {
        match stage {
            SlotStage::Deletes(_) => deleted = true,
            SlotStage::Keeps => written_since |= deleted,
            _ => {}
        }
        stage.follows(path, tagged) && !(written_since && stage.copies(path))
    })
}

/// Where stage `nth` is a `del` of items of a sequence, give each write made so far the path its node
/// has after it: `.b[1] line_comment = "k" | del(.b[0])` leaves the comment on `.b[0]`, as in yq,
/// whose writes are on the node. A write to a removed node gets a path that no document has.
///
/// The writes are applied to the finished document, so only a write followed through every stage to
/// the end ([`followed_to_the_end`]) moves. `current` is the document the stage runs on, `starts` the
/// length of `out` before each stage up to this one.
pub(super) fn slide_past_del(
    slots: &[SlotStage],
    nth: usize,
    starts: &[usize],
    current: &OwnedValue,
    out: &mut [ResolvedMetaWrite],
) {
    let Some(SlotStage::Deletes(paths)) = slots.get(nth) else {
        return;
    };
    let removed = items_removed_by(paths, current);
    if removed.is_empty() {
        return;
    }
    for (i, write) in out.iter_mut().enumerate() {
        let own = starts
            .partition_point(|start| *start <= i)
            .saturating_sub(1);
        let tagged = matches!(write.effect, MetaEffect::Tag(_) | MetaEffect::Untag);
        // A write from a binding's body has no stage of its own here.
        if !matches!(slots[own], SlotStage::Keeps)
            || !followed_to_the_end(&slots[own + 1..], &write.path, tagged)
        {
            continue;
        }
        let steps: Option<Vec<PathStep>> = write
            .path
            .iter()
            .map(|step| match step {
                MetaPathStep::Key(key) => Some(PathStep::Key(key.clone())),
                MetaPathStep::Index(i) => i64::try_from(*i).ok().map(PathStep::Index),
            })
            .collect();
        match steps.map(|steps| shift_through_stage(&steps, &removed, false)) {
            Some(Shifted::Path(steps)) => {
                if let Some(path) = meta_path_of_path_steps(&steps) {
                    write.path = path;
                }
            }
            Some(Shifted::Removed) => {
                let keys = write
                    .path
                    .iter()
                    .take_while(|step| matches!(step, MetaPathStep::Key(_)))
                    .count();
                write.path.truncate(keys);
                write.path.push(MetaPathStep::Index(usize::MAX));
            }
            // Removed by an earlier `del`.
            Some(Shifted::Unknown) | None => {}
        }
    }
}

/// The items one `del` of `paths` removes from each sequence of `current`.
fn items_removed_by(paths: &[Vec<PathStep>], current: &OwnedValue) -> Vec<StageRemovals> {
    let mut removed: Vec<StageRemovals> = Vec::new();
    for path in paths {
        let Some(path) = counted_from_the_start(path, current) else {
            continue;
        };
        let Some((PathStep::Index(slot), array)) = path.split_last() else {
            continue;
        };
        match removed.iter_mut().find(|(of, _)| of.as_slice() == array) {
            Some((_, mentions)) => mentions.push(*slot),
            None => removed.push((array.to_vec(), vec![*slot])),
        }
    }
    for (_, mentions) in &mut removed {
        *mentions = effective_removals(mentions);
    }
    removed
}

/// `path` with each negative index as the slot it names in `current`, if it names one.
fn counted_from_the_start(path: &[PathStep], current: &OwnedValue) -> Option<Vec<PathStep>> {
    let mut counted: Vec<PathStep> = Vec::with_capacity(path.len());
    for step in path {
        let step = match step {
            PathStep::Index(i) if *i < 0 => {
                let OwnedValue::Array(items) =
                    owned_value_at(current, &meta_path_of_path_steps(&counted)?)?
                else {
                    return None;
                };
                PathStep::Index(i64::try_from(resolve_index(*i, items.len())?).ok()?)
            }
            step => step.clone(),
        };
        counted.push(step);
    }
    Some(counted)
}
