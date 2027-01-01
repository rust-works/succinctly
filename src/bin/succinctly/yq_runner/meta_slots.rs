//! Carrying the path of a metadata write across a later `del` that renumbers a sequence (#10179).

use super::*;

/// What a stage does to the items an earlier metadata write's path goes through.
pub(super) enum SlotStage<'e> {
    /// Leaves every node where it is. `tags` says it may give one another tag.
    Keeps { tags: bool },
    /// Writes the node at `to`; `from` is the node the value names, if it is one.
    Writes {
        stage: &'e Expr,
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

/// A metadata write, as [`SlotStage::follows`] reads it.
struct Written<'a> {
    path: &'a [MetaPathStep],
    /// A `tag`, which a later value other than a literal (`untag_replaced_values`) replaces.
    tagged: bool,
    /// A `style`, which yq drops with a value of another type.
    styled: bool,
    /// The value the node had then, if it was a scalar ([`scalar_at`]).
    scalar: Option<&'a OwnedValue>,
    /// Some stage may give the node a tag.
    retags: bool,
}

impl Written<'_> {
    /// Whether the assignment `stage` surely leaves the scalar its type.
    fn keeps_type(&self, stage: &Expr) -> bool {
        let Some(scalar) = self.scalar.filter(|_| !self.retags) else {
            return false;
        };
        let given = match stage {
            Expr::Assign { value, .. } | Expr::Update { filter: value, .. } => {
                evaluate_input_quiet(scalar, value)
            }
            Expr::CompoundAssign { op, value, .. } if is_closed_literal(value) => {
                let alone = Expr::CompoundAssign {
                    op: *op,
                    path: Box::new(Expr::Identity),
                    value: value.clone(),
                };
                evaluate_input_quiet(scalar, &alone)
            }
            _ => None,
        };
        // A plain `2020-01-01` is a string here and a timestamp in yq.
        let plain = !matches!(scalar, OwnedValue::String(text)
            if go_yaml_resolved_tag(text) != "!!str");
        plain
            && matches!(given.as_deref(), Some([given])
            if core_tag_of(given) == core_tag_of(scalar))
    }
}

/// The scalar of `value` at `path`, a missing node being the `null` a write makes of it.
pub(super) fn scalar_at(value: &OwnedValue, path: &[MetaPathStep]) -> Option<OwnedValue> {
    match owned_value_at(value, path) {
        Some(OwnedValue::Object(_) | OwnedValue::Array(_)) => None,
        node => Some(node.cloned().unwrap_or(OwnedValue::Null)),
    }
}

/// What each of `stages` does to the items of a sequence. Empty where none is a `del` of an item.
pub(super) fn slot_stages<'e>(stages: &[&'e Expr]) -> Vec<SlotStage<'e>> {
    let mut slots: Vec<SlotStage<'e>> = stages.iter().map(|stage| SlotStage::of(stage)).collect();
    if !slots.iter().any(SlotStage::renumbers) {
        slots.clear();
    }
    slots
}

impl<'e> SlotStage<'e> {
    fn of(stage: &'e Expr) -> Self {
        if let Expr::MetaAssign { slot, .. } = stage {
            return match slot {
                MetaSlot::KeyName => Self::Unknown,
                MetaSlot::Tag => Self::Keeps { tags: true },
                _ => Self::Keeps { tags: false },
            };
        }
        let (path, value, how) = match stage {
            Expr::Builtin(Builtin::Select(_) | Builtin::SortKeys(_)) => {
                return Self::Keeps { tags: false }
            }
            Expr::Builtin(Builtin::Del(path)) => return Self::of_del(path),
            Expr::Assign { path, value } | Expr::AlternativeAssign { path, value } => {
                (path, value, SlotWrite::Copy)
            }
            Expr::Update { path, filter } => (path, filter, SlotWrite::Edit),
            Expr::CompoundAssign { op, path, value } => {
                let list = matches!(strip_parens(value), Expr::Array(_));
                if *op == AssignOp::Add && list && is_closed_literal(value) {
                    (path, value, SlotWrite::Append)
                } else {
                    (path, value, SlotWrite::Edit)
                }
            }
            _ if is_value_identity_stage(stage) => return Self::Keeps { tags: false },
            _ => return Self::Unknown,
        };
        let literal =
            is_closed_literal(value) && matches!(stage, Expr::Assign { .. } | Expr::Update { .. });
        match static_meta_path(path) {
            Some(to) if only_reads_nodes(value) => Self::Writes {
                stage,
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
        let whole = |path: &Vec<PathStep>| !path.is_empty() && path.iter().all(followed);
        match static_del_paths(path) {
            Some(paths) if !sliced && paths.iter().all(whole) => Self::Deletes(paths),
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

    /// Whether the node of `write` is, after this stage, still the one it wrote to, at a path
    /// [`shift_through_stage`] gives, with the mark still on it. `touched` says an earlier stage may
    /// have given the node another value. Two indexes are taken for the same one, since the path may be from before or after another
    /// `del`: the answer does not depend on which.
    fn follows(&self, write: &Written<'_>, touched: bool) -> bool {
        let path = write.path;
        match self {
            Self::Keeps { .. } => true,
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
            Self::Writes { to, how, stage, .. } => {
                let compound = matches!(stage, Expr::CompoundAssign { .. });
                apart(to, path)
                    || match to.len().cmp(&path.len()) {
                        std::cmp::Ordering::Less => *how == SlotWrite::Append,
                        std::cmp::Ordering::Greater => {
                            !write.tagged && (!write.styled || write.scalar.is_none())
                        }
                        std::cmp::Ordering::Equal => {
                            // yq makes a new node of a `null` that is added to.
                            let remade = compound
                                && (touched
                                    || write.scalar.is_some_and(|v| core_tag_of(v) == "!!null"));
                            if *how == SlotWrite::Literal {
                                !write.styled || write.keeps_type(stage)
                            } else if *how == SlotWrite::Copy || write.tagged || remade {
                                false
                            } else {
                                !write.styled || (!touched && write.keeps_type(stage))
                            }
                        }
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

/// Whether `write` is followed through all of `later`.
///
/// `carry_writes_to_copy` copies the writes made to a node after the last `del`, and none where one
/// of them is from before it, so a write such a copy would reach is not followed.
fn followed_to_the_end(later: &[SlotStage<'_>], write: &Written<'_>) -> bool {
    let (mut deleted, mut written_since, mut touched) = (false, false, false);
    later.iter().all(|stage| {
        match stage {
            SlotStage::Deletes(_) => deleted = true,
            SlotStage::Keeps { .. } => written_since |= deleted,
            _ => {}
        }
        let followed =
            stage.follows(write, touched) && !(written_since && stage.copies(write.path));
        touched |= matches!(stage, SlotStage::Writes { to, .. }
            if to.len() == write.path.len() && !apart(to, write.path));
        followed
    })
}

/// Where stage `nth` is a `del` of items of a sequence, give each write made so far the path its node
/// has after it: `.b[1] line_comment = "k" | del(.b[0])` leaves the comment on `.b[0]`, as in yq,
/// whose writes are on the node. A write to a removed node gets a path that no document has.
///
/// The writes are applied to the finished document, so only a write followed through every stage to
/// the end ([`followed_to_the_end`]) moves. `current` is the document the stage runs on, `starts` the
/// length of `out` before each stage up to this one, `scalars` what [`scalar_at`] gave for each write.
pub(super) fn slide_past_del(
    slots: &[SlotStage<'_>],
    nth: usize,
    starts: &[usize],
    current: &OwnedValue,
    scalars: &[Option<OwnedValue>],
    out: &mut [ResolvedMetaWrite],
) {
    let Some(SlotStage::Deletes(paths)) = slots.get(nth) else {
        return;
    };
    let removed = items_removed_by(paths, current);
    if removed.is_empty() {
        return;
    }
    let retags = slots
        .iter()
        .any(|stage| matches!(stage, SlotStage::Keeps { tags: true }));
    for (i, write) in out.iter_mut().enumerate() {
        let own = starts
            .partition_point(|start| *start <= i)
            .saturating_sub(1);
        let written = Written {
            path: &write.path,
            tagged: matches!(write.effect, MetaEffect::Tag(_) | MetaEffect::Untag),
            styled: matches!(
                write.effect,
                MetaEffect::Style(_) | MetaEffect::KeyStyle { .. }
            ),
            scalar: scalars.get(i).and_then(Option::as_ref),
            retags,
        };
        // A write from a binding's body has no stage of its own here.
        if !matches!(slots[own], SlotStage::Keeps { .. })
            || !followed_to_the_end(&slots[own + 1..], &written)
        {
            continue;
        }
        let steps = write.path.iter().map(|step| match step {
            MetaPathStep::Key(key) => PathStep::Key(key.clone()),
            MetaPathStep::Index(i) => PathStep::Index(*i as i64),
        });
        match shift_through_stage(&steps.collect::<Vec<_>>(), &removed, false) {
            Shifted::Path(steps) => {
                if let Some(path) = meta_path_of_path_steps(&steps) {
                    write.path = path;
                }
            }
            Shifted::Removed => {
                let index = |step: &MetaPathStep| matches!(step, MetaPathStep::Index(_));
                write
                    .path
                    .truncate(write.path.iter().position(index).unwrap_or(0));
                write.path.push(MetaPathStep::Index(usize::MAX));
            }
            // Removed by an earlier `del`: `usize::MAX` is the slot `-1`.
            Shifted::Unknown => {}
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
