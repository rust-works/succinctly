//! Carrying a document's presentation over to the value a write left.

use super::*;

/// A write path, relative to the node currently being reconciled, paired
/// with what the write did there and whether its value was constructed
/// outright (#870).
pub(super) type RelTarget<'t> = (
    &'t [PathStep],
    WriteKind,
    bool,
    bool,
    &'t ArrayWriteShape,
    usize,
);

/// Turn a jq index (possibly negative) into a slot of a `len`-element
/// container, matching `numeric_key_to_index`'s from-the-end convention.
pub(super) fn resolve_index(idx: i64, len: usize) -> Option<usize> {
    let resolved = if idx < 0 {
        len.checked_sub(idx.unsigned_abs() as usize)?
    } else {
        idx as usize
    };
    (resolved < len).then_some(resolved)
}

/// Whether one of `targets` (already narrowed to a child) writes a closed literal at the child
/// itself.
fn has_fresh_set_here(targets: &[RelTarget<'_>]) -> bool {
    targets
        .iter()
        .any(|(steps, kind, fresh, ..)| steps.is_empty() && *kind == WriteKind::Set && *fresh)
}

/// Drop an `Aliases` mark when the last write landing at this node itself wrote a closed literal
/// (#7236), leaving an alias intact if a later non-fresh write (`.c |= $x`, `.b = .c`) restored
/// it (#9051).
fn clear_rebound_alias(meta: &mut NodeMeta, targets: &[RelTarget<'_>]) {
    if matches!(meta.anchor, Some(AnchorMark::Aliases(_))) {
        if let Some((_, _, fresh, _, shape, _)) = targets
            .iter()
            .filter(|(steps, kind, ..)| steps.is_empty() && *kind == WriteKind::Set)
            .max_by_key(|(.., stage)| *stage)
        {
            if *fresh {
                meta.clear_alias_mark();
            } else if matches!(shape, ArrayWriteShape::PipeLiteral) {
                meta.clear_alias_mark_target();
            }
        }
    }
}

/// Whether one of `targets` (already narrowed to a child) writes another node of the document at
/// the child itself (`= .j`, `= $x`), which brings that node's presentation along in yq (#4113).
fn has_copy_here(targets: &[RelTarget<'_>]) -> bool {
    targets
        .iter()
        .any(|(steps, kind, _, copies, ..)| steps.is_empty() && *kind == WriteKind::Set && *copies)
}

/// The targets descending through each key of a mapping or slot of an array, with that step dropped
/// (#870). Sorted by the step once, so that a write of every one (`del(.d[] | select(..))`, #9193)
/// is not read through again for each of them.
pub(super) struct StepTargets<'t, K> {
    /// Those that name one: its key or slot, the target's position among all of them, and the target.
    pub(super) named: Vec<(K, usize, RelTarget<'t>)>,
    /// Those of every one (`.d[].x`).
    pub(super) each: Vec<(usize, RelTarget<'t>)>,
}

/// Sort `targets` by the key of a mapping they descend through.
fn descend_keys<'t>(targets: &[RelTarget<'t>]) -> StepTargets<'t, &'t str> {
    StepTargets::new(targets, |step| match step {
        PathStep::Key(key) => Some(key.as_str()),
        _ => None,
    })
}

/// Sort `targets` by the slot of a `len`-element array they descend through.
pub(super) fn descend_index<'t>(targets: &[RelTarget<'t>], len: usize) -> StepTargets<'t, usize> {
    StepTargets::new(targets, |step| match step {
        PathStep::Index(n) => resolve_index(*n, len),
        _ => None,
    })
}

impl<'t, K: Ord + Copy> StepTargets<'t, K> {
    pub(super) fn new(
        targets: &[RelTarget<'t>],
        named_by: impl Fn(&'t PathStep) -> Option<K>,
    ) -> Self {
        let (mut named, mut each) = (Vec::new(), Vec::new());
        for (at, (steps, kind, fresh, copies, array_shape, stage)) in targets.iter().enumerate() {
            let Some((step, rest)) = steps.split_first() else {
                continue;
            };
            let target = (rest, *kind, *fresh, *copies, *array_shape, *stage);
            if matches!(step, PathStep::Each) {
                each.push((at, target));
            } else if let Some(key) = named_by(step) {
                named.push((key, at, target));
            }
        }
        named.sort_unstable_by_key(|(key, at, _)| (*key, *at));
        Self { named, each }
    }

    /// The targets that name `key`, in the order they were written.
    fn naming(&self, key: K) -> impl Iterator<Item = &(K, usize, RelTarget<'t>)> {
        let from = self.named.partition_point(|(named, ..)| *named < key);
        self.named[from..]
            .iter()
            .take_while(move |(named, ..)| *named == key)
    }

    /// The targets that explicitly name `key` (excluding `PathStep::Each`), in write order.
    fn named_at(&self, key: K) -> Vec<RelTarget<'t>> {
        self.naming(key).map(|(_, _, target)| *target).collect()
    }

    /// The targets of `key`, in the order they were written.
    pub(super) fn at(&self, key: K) -> Vec<RelTarget<'t>> {
        let mut here = self
            .naming(key)
            .map(|(_, at, target)| (*at, *target))
            .collect::<Vec<_>>();
        if !self.each.is_empty() {
            here.extend(self.each.iter().copied());
            here.sort_unstable_by_key(|(at, _)| *at);
        }
        here.into_iter().map(|(_, target)| target).collect()
    }

    /// Whether a `del()` in this filter removed `key` of the node being reconciled (#4113): a key
    /// that is also in the result was written again afterwards.
    fn deleted(&self, key: K) -> bool {
        self.naming(key)
            .any(|(.., (steps, kind, ..))| steps.is_empty() && *kind == WriteKind::Del)
    }
}

/// The slots a run of `del`s on one array removed, ascending, each named by the index it had
/// before the run (#8551).
///
/// yq removes a slot per *mention*, not per distinct slot, because it deletes the nodes it matched
/// one by one, last mention first, at the index each node's key holds. A live node's key is its
/// current index, which every earlier removal has renumbered, so naming it removes it. A node already removed keeps the
/// index it had when it went, and names whatever sits there now: `del(.a[0], .a[0])` removes the
/// first two elements, `del(.a[0], .a[1], .a[1])` the first three. An index past the end removes
/// nothing. `mentions` are in evaluation order, already counted from the start.
///
/// Mentions that name distinct slots are the set they name, whatever their order, so those return
/// without the walk that a repeat needs.
pub(super) fn effective_removals<T: Copy + TryInto<usize>>(mentions: &[T]) -> Vec<T>
where
    usize: TryInto<T>,
{
    let slots: Vec<usize> = mentions
        .iter()
        .filter_map(|m| (*m).try_into().ok())
        .collect();
    let mut distinct = slots.clone();
    distinct.sort_unstable();
    distinct.dedup();
    if distinct.len() < slots.len() {
        distinct = removed_slots_by_key(&slots);
    }
    distinct
        .into_iter()
        .filter_map(|slot| slot.try_into().ok())
        .collect()
}

/// [`effective_removals`]' walk: delete last mention first at each node's key. `gone` holds the
/// slots removed so far, ascending, and `stale` the key each of them had when it went.
fn removed_slots_by_key(mentions: &[usize]) -> Vec<usize> {
    let mut gone: Vec<i64> = Vec::new();
    let mut stale: HashMap<i64, i64> = HashMap::new();
    for mention in mentions.iter().rev().map(|mention| *mention as i64) {
        let before = gone.partition_point(|g| *g < mention);
        let index = match gone.get(before) {
            Some(g) if *g == mention => stale[&mention],
            _ => mention - before as i64,
        };
        // The slot that holds `index` now.
        let slot = slot_before_removals(index, &gone);
        let at = gone.partition_point(|g| *g < slot);
        gone.insert(at, slot);
        stale.insert(slot, index);
    }
    gone.into_iter().map(|slot| slot as usize).collect()
}

/// Whether the `del`s among `targets` removed every one of the `len` slots of a sequence (#8605): it
/// was empty at the moment a later write gave it a child, which yq's emitter then writes as a block
/// (`a: [x] | del(.a[0]) | .a[0] = 9` prints `- 9`), as it does a sequence that was empty to begin
/// with ([`grown_container_meta`]).
fn emptied_by_dels(len: usize, targets: &[RelTarget<'_>]) -> bool {
    if len == 0 {
        return false;
    }
    let mut last_stage = 0;
    let mentions: Vec<usize> = targets
        .iter()
        .filter_map(|(steps, kind, .., stage)| match (steps, kind) {
            ([PathStep::Index(n)], WriteKind::Del) => {
                last_stage = last_stage.max(*stage);
                resolve_index(*n, len)
            }
            _ => None,
        })
        .collect();
    let emptied = effective_removals(&mentions)
        .into_iter()
        .filter(|slot| *slot < len)
        .count()
        == len;
    // Only a write after the last of those `del`s gives an empty sequence a child. One before it
    // (`.a[1] = 5 | del(.a[0])`, `.a += "z" | del(.a[0])`) may have made the sequence longer, which
    // the `del`s then shortened: it keeps what it was. A write's slot has been renumbered across
    // the later `del`s by now ([`resolve_stage_order`]), so the slot cannot say whether it
    // reached past the end; any write into the sequence before the last `del` is taken to have.
    let grew_before =
        targets.iter().any(
            |(steps, kind, _, _, array_shape, stage)| match (steps.first(), kind) {
                (_, WriteKind::Del) => false,
                (None | Some(PathStep::Index(_) | PathStep::Each), _) => {
                    *stage < last_stage || matches!(array_shape, ArrayWriteShape::AppendsString)
                }
                _ => false,
            },
        );
    emptied && !grew_before
}

/// Decide which pristine slot each result slot of an array actually came
/// from (#870), given the writes that landed on this array.
///
/// `None` at a slot means "no pristine counterpart" — the slot gets fresh,
/// empty metadata, which is what real `yq` gives a node the write created.
///
/// Positional identity (`i -> i`) is the pre-#870 behaviour and stays the
/// answer for every write that doesn't move anything: `.arr[0] = "z"`
/// rewrites one slot in place, and real `yq` keeps that slot's own style
/// (`- "z"`, verified against the pinned binary).
pub(super) fn array_sources(
    p_items: &[OwnedValue],
    r_items: &[OwnedValue],
    targets: &[RelTarget<'_>],
) -> Vec<Option<usize>> {
    let wholesale_sets: Vec<&RelTarget<'_>> = targets
        .iter()
        .filter(|(steps, kind, ..)| steps.is_empty() && *kind == WriteKind::Set)
        .collect();
    let has_child_target = targets.iter().any(|(steps, ..)| !steps.is_empty());

    if let Some((_, _, fresh, _, array_shape, _)) = wholesale_sets.first().copied() {
        // A closed literal built every element here, so none of them can
        // have inherited anything: `.arr = ["p","q"]` prints two bare
        // scalars in real yq even where the old slots were quoted and
        // commented.
        if *fresh {
            return vec![None; r_items.len()];
        }

        // #8770, #2511, #7236: a single-stage reverse, slice or static index selection says which
        // slot every element came from, even when elements hold equal values (`[!!bool maybe,
        // !!bool nope]`, `[a # c0, a # c1, b # c2]`) that `align_by_value` would pair
        // first-come-first-served.
        if wholesale_sets.len() == 1 && !has_child_target {
            if let Some(sources) = array_shape.sources(p_items.len()) {
                if sources.len() == r_items.len()
                    && sources.iter().zip(r_items).all(|(src, r)| match src {
                        Some(p) => values_align_eq(r, &p_items[*p]),
                        None => r.is_null(),
                    })
                {
                    return sources;
                }
            }
        }

        // Otherwise the expression read the document, so some of these
        // elements may be nodes that were already here, arriving at a new
        // slot: a prepend shifts everything down one, a reverse turns the
        // order around. Match each result element to a pristine element
        // holding an equal value.
        let aligned = align_by_value(p_items, r_items);

        // Only *use* that alignment where it is actually evidence of
        // movement, because equal values are circumstantial: `.arr |= [.[]
        // + 1]` turns `[1, 2]` into `[2, 3]`, which reads as "the 2 moved
        // down a slot and the 3 is new" and is really "each element was
        // incremented where it stood". Real yq keeps each node's own
        // comment there, exactly as the positional walk always did, and
        // reading the coincidence as movement would take that away — a step
        // backwards, not the gap this issue is about.
        //
        // Two things make it real rather than circumstantial:
        //
        // 1. something has to have moved at all (`p != i` somewhere), which
        //    rules out a self-assign and an append; and
        // 2. at equal lengths, every element has to be accounted for. A
        //    genuine permutation — a reverse, a sort, a rotation — is a
        //    bijection; a coincidental overlap leaves some result element
        //    unmatched, as `[1, 2] -> [2, 3]` leaves the 3.
        //
        // A length change is movement on its own: inserting or removing an
        // element shifts its neighbours whatever the values say.
        let moved = aligned
            .iter()
            .enumerate()
            .any(|(i, src)| src.is_some_and(|p| p != i));
        let accounted = p_items.len() != r_items.len() || aligned.iter().all(Option::is_some);
        if moved && accounted {
            return aligned;
        }
    }

    // `del(.arr[k])` shifts every later element down one slot, so slot `i`
    // of the result is a *different* pristine node than slot `i` was — the
    // exact case that made `del(.arr[0])` inherit index 0's comment instead
    // of index 1's. The removed set is known exactly, so the remap is too.
    let mut removed: Vec<usize> = targets
        .iter()
        .filter_map(|(steps, kind, ..)| match (steps, kind) {
            ([PathStep::Index(n)], WriteKind::Del) => resolve_index(*n, p_items.len()),
            _ => None,
        })
        .collect();
    if !removed.is_empty() {
        removed = effective_removals(&removed);
        // `removed` is ascending, and `del(.a[])` fills it with every slot.
        let survivors: Vec<usize> = (0..p_items.len())
            .filter(|i| removed.binary_search(i).is_err())
            .collect();
        // Only trust the remap when the array that actually came out is the
        // shape it predicts. A pipe that deleted *and* appended, or a `del`
        // whose path didn't resolve the way it reads, falls through to
        // positional rather than misattributing against a model that has
        // already been shown wrong.
        if survivors.len() == r_items.len() {
            return survivors.into_iter().map(Some).collect();
        }
        // Nothing survived, so every element now here was made after the `del`s (`del(.a[0],
        // .a[1]) | .a[0] = 9`, #8601): none has a pristine counterpart to inherit a comment from.
        // An append is the exception: it writes the quote style of the sequence's first element
        // (#7070), which the positional fallback reads off the pristine slot.
        if survivors.is_empty()
            && !targets.iter().any(|(_, _, _, _, array_shape, _)| {
                matches!(array_shape, ArrayWriteShape::AppendsString)
            })
        {
            return vec![None; r_items.len()];
        }
    }

    (0..r_items.len()).map(Some).collect()
}

/// Pair each element of `r_items` with a distinct element of `p_items`
/// holding an equal value, in order (#870).
///
/// Indexes the pristine elements by [`owned_value_align_hash`] first, so a
/// long sequence costs one pass rather than a scan per element — a 100k
/// `.arr |= reverse` was quadratic when this matched by rescanning.
///
/// Ties are broken by document order, which is right for an insertion or a
/// deletion but arbitrary for a permutation of *equal* elements. Values alone
/// cannot tell those apart; see [`reconcile_presentation`]'s own doc comment.
pub(super) fn align_by_value(p_items: &[OwnedValue], r_items: &[OwnedValue]) -> Vec<Option<usize>> {
    let mut buckets: HashMap<u64, VecDeque<usize>> = HashMap::new();
    for (i, v) in p_items.iter().enumerate() {
        buckets
            .entry(owned_value_align_hash(v))
            .or_default()
            .push_back(i);
    }
    r_items
        .iter()
        .map(|r_v| {
            let candidates = buckets.get_mut(&owned_value_align_hash(r_v))?;
            // The hash only narrows: equal values share a bucket, while unequal
            // ones can collide — so `values_align_eq` decides the match.
            let pos = candidates
                .iter()
                .position(|&p| values_align_eq(&p_items[p], r_v))?;
            candidates.remove(pos)
        })
        .collect()
}

/// Value equality for presentation alignment, matching NaN with NaN (#5431).
pub(super) fn values_align_eq(a: &OwnedValue, b: &OwnedValue) -> bool {
    fn eq_at(a: &OwnedValue, b: &OwnedValue, depth: usize) -> bool {
        assert_value_tree_depth(depth);
        match (a, b) {
            (OwnedValue::SpelledScalar(k, _), o) | (o, OwnedValue::SpelledScalar(k, _)) => {
                eq_at(&k.canonical(), o, depth)
            }
            (OwnedValue::Array(xs), OwnedValue::Array(ys)) => {
                xs.len() == ys.len() && xs.iter().zip(ys).all(|(x, y)| eq_at(x, y, depth + 1))
            }
            (OwnedValue::Object(xs), OwnedValue::Object(ys)) => {
                xs.len() == ys.len()
                    && xs
                        .iter()
                        .all(|(k, x)| ys.get(k).is_some_and(|y| eq_at(x, y, depth + 1)))
            }
            _ => {
                a == b
                    || (a.as_f64().is_some_and(f64::is_nan) && b.as_f64().is_some_and(f64::is_nan))
            }
        }
    }
    eq_at(a, b, 0)
}

/// Hash an [`OwnedValue`] consistently with its own `PartialEq`, for
/// [`align_by_value`]'s bucketing (#870).
///
/// `OwnedValue`'s equality is *jq value equality*, not structural, so this
/// has to agree with it on three points or equal values land in different
/// buckets and the alignment silently misses them:
///
/// 1. `Int`, `Float` and `NumberLiteral` compare across variants by `f64`
///    value, so all three hash through one canonical `f64`.
/// 2. `-0.0 == 0.0`, whose bit patterns differ — zero is normalized first.
/// 3. `Object` equality is order-independent (it mirrors `IndexMap`'s), so
///    fields are combined with a commutative fold rather than in order.
///
/// The converse is not required: unequal values may collide freely, since
/// [`align_by_value`] confirms every candidate with [`values_align_eq`] anyway.
pub(super) fn owned_value_align_hash(value: &OwnedValue) -> u64 {
    fn number_bits(n: f64) -> u64 {
        // `+0.0` and `-0.0` are equal; every NaN hashes to one bucket (#5431).
        if n.is_nan() {
            f64::NAN
        } else if n == 0.0 {
            0.0_f64
        } else {
            n
        }
        .to_bits()
    }

    fn hash_at_depth(value: &OwnedValue, depth: usize) -> u64 {
        assert_value_tree_depth(depth);
        let mut h = DefaultHasher::new();
        match value {
            OwnedValue::SpelledScalar(kind, _) => return hash_at_depth(&kind.canonical(), depth),
            OwnedValue::Null => 0_u8.hash(&mut h),
            OwnedValue::Bool(b) => (1_u8, b).hash(&mut h),
            OwnedValue::Int(i) => (2_u8, number_bits(*i as f64)).hash(&mut h),
            OwnedValue::Float(f) => (2_u8, number_bits(*f)).hash(&mut h),
            OwnedValue::NumberLiteral(repr, _) => {
                let n = match repr {
                    NumberRepr::Int(i) => *i as f64,
                    NumberRepr::Float(f) => *f,
                };
                (2_u8, number_bits(n)).hash(&mut h);
            }
            OwnedValue::String(s) => (3_u8, s).hash(&mut h),
            OwnedValue::Array(items) => {
                (4_u8, items.len()).hash(&mut h);
                for item in items {
                    hash_at_depth(item, depth + 1).hash(&mut h);
                }
            }
            OwnedValue::Object(fields) => {
                (5_u8, fields.len()).hash(&mut h);
                // Commutative: `{a: 1, b: 2}` and `{b: 2, a: 1}` are equal.
                let combined = fields.iter().fold(0_u64, |acc, (k, v)| {
                    let mut fh = DefaultHasher::new();
                    k.hash(&mut fh);
                    hash_at_depth(v, depth + 1).hash(&mut fh);
                    acc ^ fh.finish()
                });
                combined.hash(&mut h);
            }
        }
        h.finish()
    }

    hash_at_depth(value, 0)
}

/// `tree` of a write that turned the scalar root of a later document into a collection, with the
/// comment above that root (#8753): `# c` / `null` written `.a = 1` is `# c` / `a: 1`. yq holds
/// them on the node and its encoder writes them for a collection and not for a scalar, so the
/// pristine tree of a later scalar root carries none ([`to_owned_with_comments`]). The first
/// document's are its header, which that tree keeps.
///
/// The head, and the foot (#8760, #8788); only for a root that writes a scalar. The index can hold
/// a neighbouring document's lines as the head of an empty document, which is left out.
pub(super) fn with_later_scalar_root_comments<W: AsRef<[u64]> + Clone>(
    cursor: &YamlCursor<'_, W>,
    pristine: &OwnedValue,
    pristine_tree: &CommentTree,
    result: &OwnedValue,
    mut tree: CommentTree,
) -> CommentTree {
    let collection = |v: &OwnedValue| matches!(v, OwnedValue::Object(_) | OwnedValue::Array(_));
    // The index builds the stream's table of document starts, so it is asked last.
    if !collection(pristine)
        && (collection(result) || WRAP_SCALARS.load(std::sync::atomic::Ordering::SeqCst))
        && DocumentCursor::document_has_standalone_comments(cursor)
        && DocumentCursor::is_document_content(cursor)
        && DocumentCursor::document_index(cursor).is_some_and(|index| index > 0)
    {
        let meta = tree.meta();
        // An empty document's comments are the foot (#8760): the head the index gives it is the
        // neighbour's.
        let head = if pristine_tree.meta().spelling() == Some("") {
            meta.head_comment().to_vec()
        } else {
            DocumentCursor::head_comment_raw(cursor)
        };
        let foot = cursor.foot_comment_lines_within_document();
        let foot = if foot.is_empty() {
            meta.foot_comment().to_vec()
        } else {
            foot
        };
        *tree.meta_mut() = meta.with_head_foot(head, foot);
    }
    tree
}

/// `tree` of a write that deleted the document's last entry, when that entry was an empty value
/// (`b:`) with standalone comment lines below it (#8755): yq keeps them, as the document's foot.
/// `a: 1` / `b:` / `# h` under `del(.b)` is `a: 1` / `# h`, where a non-empty last value (`b: 2`)
/// takes its comment with it. The entry is the last along its parents' last entries, and so is the
/// one the comment ends the file after; an entry that stays keeps the comment as its own. An
/// anchored or tagged value (`b: &x`, `b: !!null`) takes the comment with it.
pub(super) fn with_deleted_trailing_empty_foot(
    pristine: &OwnedValue,
    pristine_tree: &CommentTree,
    result: &OwnedValue,
    mut tree: CommentTree,
) -> CommentTree {
    let mut path: Vec<MetaPathStep> = Vec::new();
    let (mut node, mut at) = (pristine, pristine_tree);
    // An ancestor of the entry with foot lines of its own: they end below the entry's, and yq
    // drops the entry's (`a:` / `  c:` / `  # h` / `# i`).
    let mut ancestor_foot = false;
    let foot = loop {
        ancestor_foot |= !path.is_empty()
            && matches!(node, OwnedValue::Object(_) | OwnedValue::Array(_))
            && !at.meta().foot_comment().is_empty();
        match node {
            OwnedValue::Object(fields) => {
                let Some((key, value)) = fields.iter().last() else {
                    return tree;
                };
                path.push(MetaPathStep::Key(key.to_owned()));
                (node, at) = (value, at.field(key));
            }
            OwnedValue::Array(items) => {
                let Some(value) = items.last() else {
                    return tree;
                };
                path.push(MetaPathStep::Index(items.len() - 1));
                (node, at) = (value, at.at_index(items.len() - 1));
            }
            owned_null!()
                if !path.is_empty()
                    && at.meta().spelling() == Some("")
                    && at.meta().anchor.is_none()
                    && at.meta().tag().is_none()
                    && !at.meta().foot_comment().is_empty() =>
            {
                break at.meta().foot_comment().to_vec();
            }
            _ => return tree,
        }
    };
    let same_kind = matches!(
        (pristine, result),
        (OwnedValue::Object(_), OwnedValue::Object(_))
            | (OwnedValue::Array(_), OwnedValue::Array(_))
    );
    if !same_kind || owned_value_at(result, &path).is_some() {
        return tree;
    }
    let meta = tree.meta();
    if ancestor_foot || (path.len() > 1 && !meta.foot_comment().is_empty()) {
        return tree;
    }
    // The entry's lines come first, and a block the file leaves after a blank line is the document's
    // own foot, which stays below them and the blank.
    let mut doc_foot = foot;
    if !meta.foot_comment().is_empty() {
        doc_foot.push(String::new());
        doc_foot.extend(meta.foot_comment().iter().cloned());
    }
    *tree.meta_mut() = meta.with_head_foot(meta.head_comment().to_vec(), doc_foot);
    tree
}

/// `tree` of a first document's result without the head comment of a scalar root that a byte-order
/// mark left on the node (#7089). After a mark yq sets no header aside, so the comments ahead of
/// the content are the node's own head, which its encoder writes for a collection and not for a
/// scalar: `# lead` / `5` is `5` under `.` and `-P .`, `.a = 1` over the scalar and `. = 6` over a
/// scalar, mapping or sequence root is `5` and `6`, while `head_comment` still reads `lead`.
/// `cursor` is the node the result came from, or the document's root for a write.
///
/// `--unwrapScalar=false` prints a scalar as the node it is, head comment included (#8178, #7089):
/// `# lead` / `5` and `# lead` / `--- |` / `  x` are printed back whole, after a mark as from a
/// later `--eval-all` file.
pub(super) fn without_scalar_root_head_after_bom<W: AsRef<[u64]> + Clone>(
    cursor: &YamlCursor<'_, W>,
    value: &OwnedValue,
    mut tree: CommentTree,
) -> CommentTree {
    let scalar = !matches!(value, OwnedValue::Object(_) | OwnedValue::Array(_));
    let wrap = WRAP_SCALARS.load(std::sync::atomic::Ordering::SeqCst);
    if scalar && !wrap && cursor.is_first_document_content() && cursor.follows_byte_order_mark() {
        let meta = tree.meta();
        if !meta.head_comment().is_empty() {
            *tree.meta_mut() = meta.with_head_foot(Vec::new(), meta.foot_comment().to_vec());
        }
    } else if scalar
        && wrap
        && !cursor.is_container()
        && DocumentCursor::document_has_standalone_comments(cursor)
        && DocumentCursor::is_document_content(cursor)
        && DocumentCursor::document_index(cursor).is_some_and(|index| index > 0)
        && tree.meta().head_comment().is_empty()
        && tree.meta().foot_comment().is_empty()
    {
        let meta = tree.meta();
        let head = if meta.spelling() == Some("") {
            Vec::new()
        } else {
            DocumentCursor::head_comment_raw(cursor)
        };
        let foot = cursor.foot_comment_lines_within_document();
        if !head.is_empty() || !foot.is_empty() {
            *tree.meta_mut() = meta.with_head_foot(head, foot);
        }
    }
    tree
}

/// Reconcile a pristine (pre-write) presentation tree against a post-write
/// value (issue #739, ADR-0017's mechanism 1, applied to path-mutation
/// queries: `=`, `|=`, `+=`, `del()`, ...).
///
/// Verified against the pinned real `yq` binary: a node keeps its own
/// comment and style across a write as long as the write leaves it the
/// same *kind* (`Object`/`Array`/scalar) — regardless of whether its
/// *value* actually changed. `.b = 2` on `b: 1 # keep` still prints
/// `b: 2 # keep`; `.a = "new"` on `a: 'old'` still prints `a: 'new'`
/// (single-quote style survives even though the string content didn't).
/// Real `yq`'s in-place node-mutation model (go-yaml) explains why: `Set`
/// overwrites the existing `Node.Value` but never touches that node's own
/// `Style`/`LineComment`. Only a kind change (scalar becomes a container or
/// vice versa) discards them, since there's no such node to keep - matching
/// `.a = {"x": 1}` on `a: 'old'` dropping the quote style entirely (real
/// `yq`: `a:\n  x: 1`).
///
/// Walks `pristine_value`/`result_value` in lockstep rather than computing
/// which path(s) an expression's AST touches (`resolve_dynamic_indexes` in
/// `eval.rs`) and invalidating just those - this is exact for every
/// mutation shape uniformly (a single assign, a chained pipe of several, a
/// computed-key write, a `del()`) with no per-expression-shape logic, and
/// the YAML documents this rewrites are config-file-sized, not
/// data-file-sized.
///
/// `targets` closes what #870 filed against the lockstep walk. A pure
/// before/after value diff cannot tell "recursing into an untouched sibling
/// subtree" apart from "recursing into a subtree the write reshuffled" —
/// both look identical — so a write that moves an `Array`'s elements used
/// to hand each new element whichever old element now sits at its index.
/// [`collect_write_targets`] resolves the paths a write actually touched
/// straight from the AST (no `resolve_dynamic_indexes` plumbing needed, and
/// no dependence on the document), and the arms below use them to decide
/// what each result node may inherit:
///
/// - a `del()` gets an exact index remap ([`array_sources`]);
/// - a wholesale write of a **closed literal** ([`is_closed_literal`])
///   inherits nothing at all, matching yq's fresh construction;
/// - any other wholesale write of an array aligns by value
///   ([`align_by_value`]), but only where the alignment is real evidence of
///   movement rather than a coincidence of equal values;
/// - everything else stays positional, exactly as before #870.
///
/// An empty `targets` — a write whose path isn't static, e.g.
/// `.arr[(.i)] = 1` — falls back to the pre-#870 lockstep walk unchanged.
///
/// **Remaining gaps.** Both predate #870 and neither is a wrong *value*:
///
/// 1. Real `yq` carries presentation on *node identity*, which values can
///    only approximate. A lone reverse or slice says where each element went
///    ([`ArrayWriteShape::sources`], #8770, #2511); under any other permutation
///    of **equal** elements the pairing is arbitrary.
/// 2. Object fields are matched by key, never aligned by value: a key names
///    the same node however the map is reordered, and aligning object
///    children by value would let one key inherit a *different* key's
///    comment — the very misattribution #870 is about.
///
/// (A `del` at an array index renumbers slots, so a static index from
/// another stage names one node before it and another after; the targets
/// are put in the coordinates the walk reads them in by
/// [`resolve_stage_order`], #2512. What stays on the positional walk is a
/// negative index into such an array, and a single stage whose `del`s
/// renumber each other.)
///
/// Closing (1) properly needs a node-identity model for the values
/// themselves (#865; #1351's alias redirect gives anchors and aliases that
/// identity, not arbitrary reshaped nodes).
fn is_silent_tree(tree: &CommentTree) -> bool {
    matches!(tree, CommentTree::Silent(_))
        || matches!(tree, CommentTree::Leaf(meta) if meta.is_empty())
}

fn reconcile_presentation_with_mode(
    pristine_value: &OwnedValue,
    pristine_tree: &CommentTree,
    result_value: &OwnedValue,
    targets: &[WriteTarget],
    sparse: bool,
) -> CommentTree {
    let relative: Vec<RelTarget<'_>> = targets
        .iter()
        .map(|t| {
            (
                t.path.as_slice(),
                t.kind,
                t.fresh,
                t.copies,
                &t.array_shape,
                t.stage,
            )
        })
        .collect();
    reconcile_presentation_at_depth(
        pristine_value,
        pristine_tree,
        result_value,
        &relative,
        0,
        sparse,
    )
}

pub(super) fn reconcile_presentation(
    pristine_value: &OwnedValue,
    pristine_tree: &CommentTree,
    result_value: &OwnedValue,
    targets: &[WriteTarget],
) -> CommentTree {
    reconcile_presentation_with_mode(pristine_value, pristine_tree, result_value, targets, false)
}

/// [`reconcile_presentation`], omitting silent scalar fields (unless their key has metadata) and
/// collapsing collections that end up wholly silent (#6955).
pub(super) fn reconcile_presentation_sparse(
    pristine_value: &OwnedValue,
    pristine_tree: &CommentTree,
    result_value: &OwnedValue,
    targets: &[WriteTarget],
) -> CommentTree {
    reconcile_presentation_with_mode(pristine_value, pristine_tree, result_value, targets, true)
}

/// One stage of a write chain that [`reconcile_presentation_by_stage`] replays on an owned copy
/// of the document, without the evaluator (#7231).
pub(super) enum ChainStage<'e> {
    /// A stage that passes the document through (`.`).
    Identity,
    /// `PATH = literal` or `PATH |= literal`: the closed literal, evaluated once.
    Set(Vec<PathStep>, OwnedValue, &'e Expr),
    /// `PATH = PATH2`: a static read of the document as the stage finds it.
    Copy(Vec<PathStep>, Vec<PathStep>, &'e Expr),
    /// `PATH += literal` over an array, a string or a mapping.
    Add(Vec<PathStep>, OwnedValue, &'e Expr),
    /// `PATH += PATH2` or `PATH -= PATH2`: a copy when `PATH` is absent or `null`, otherwise a
    /// compound update over the document as the stage finds it (#5249).
    AddSubCopy(Vec<PathStep>, AssignOp, Vec<PathStep>, &'e Expr),
    /// `del(PATH)`.
    Del(Vec<PathStep>),
    /// A `del` of several items of one sequence (`del(.a[0], .a[1])`), or of all of them
    /// (`del(.a[])`, `None`), named by the sequence's path (#8612).
    DelItems(Vec<PathStep>, Option<Vec<i64>>),
    /// Every stage from the first that is none of the above, after a `del` of a sequence's item
    /// (`del(.d[0]) | .n = 2 | sort_keys(..)`, #9193): reconciled at once, against the document the `del`
    /// left. Always the last stage.
    Rest(Vec<&'e Expr>),
}

/// The sequence a `del` removes several items of, and which: each branch of a comma an index into
/// the one sequence (`del(.a[0], .a[1])`), or every item (`del(.a[])`, `None`).
pub(super) fn items_removed(path: &Expr) -> Option<(Vec<PathStep>, Option<Vec<i64>>)> {
    fn branches<'e>(expr: &'e Expr, out: &mut Vec<&'e Expr>) {
        match expr {
            Expr::Paren(inner) => branches(inner, out),
            Expr::Comma(items) => items.iter().for_each(|item| branches(item, out)),
            other => out.push(other),
        }
    }
    let mut paths = Vec::new();
    branches(path, &mut paths);
    let several = paths.len() > 1;
    let mut parent: Option<Vec<PathStep>> = None;
    let mut slots = Vec::new();
    for path in paths {
        let mut steps = Vec::new();
        if !static_path_steps_each(path, true, &mut steps) {
            return None;
        }
        let last = steps.pop()?;
        if steps.contains(&PathStep::Each) || parent.as_ref().is_some_and(|p| *p != steps) {
            return None;
        }
        parent = Some(steps);
        match last {
            PathStep::Index(i) => slots.push(i),
            PathStep::Each if !several => return Some((parent?, None)),
            _ => return None,
        }
    }
    Some((parent?, Some(slots)))
}

/// The [`ChainStage`]s of one stage of a write chain, or `None` where it is not a static write of a
/// literal, a static copy or a `del`.
pub(super) fn chain_stages_of(stage: &Expr) -> Option<Vec<ChainStage<'_>>> {
    let mut stages = Vec::new();
    // A spelled key (#7999) needs the document each stage reads, which this plan does not
    // hold: it is the slot of its value, as before #7999, and a stage that finds a mapping
    // there cannot be applied, so the chain is reconciled whole.
    let as_slots = |steps: Vec<PathStep>| {
        steps
            .into_iter()
            .map(|step| match step {
                PathStep::Spelled(idx, _) => PathStep::Index(idx),
                other => other,
            })
            .collect::<Vec<_>>()
    };
    let static_path = |path: &Expr| {
        let mut steps = Vec::new();
        static_path_steps(path, &mut steps).then(|| as_slots(steps))
    };
    let static_paths_each = |path: &Expr| {
        fn branches<'e>(expr: &'e Expr, out: &mut Vec<&'e Expr>) {
            match expr {
                Expr::Paren(inner) => branches(inner, out),
                Expr::Comma(items) => items.iter().for_each(|item| branches(item, out)),
                other => out.push(other),
            }
        }
        let mut raw = Vec::new();
        branches(path, &mut raw);
        if raw.is_empty() || raw.len() > 32 {
            return None;
        }
        raw.into_iter()
            .map(|branch| {
                let mut steps = Vec::new();
                static_path_steps_each(branch, true, &mut steps).then(|| as_slots(steps))
            })
            .collect::<Option<Vec<_>>>()
    };
    let literal = |value: &Expr| evaluate_input_quiet(&OwnedValue::Null, value);
    match strip_parens(stage) {
        stage if is_value_identity_stage(stage) => stages.push(ChainStage::Identity),
        // `=` writes each value of its right side in turn, the last one staying.
        Expr::Assign { path, value } if is_closed_literal(value) => {
            let paths = static_paths_each(path)?;
            for value in literal(value)? {
                for path in &paths {
                    stages.push(ChainStage::Set(path.clone(), value.clone(), stage));
                }
            }
        }
        // `|=` writes the first.
        Expr::Update { path, filter } if is_closed_literal(filter) => {
            let value = literal(filter)?.into_iter().next()?;
            for path in static_paths_each(path)? {
                stages.push(ChainStage::Set(path, value.clone(), stage));
            }
        }
        Expr::Assign { path, value } => {
            stages.push(ChainStage::Copy(
                static_path(path)?,
                static_path(value)?,
                stage,
            ));
        }
        Expr::CompoundAssign {
            path,
            op: AssignOp::Add,
            value,
        } if is_closed_literal(value) => {
            let [value] = <[OwnedValue; 1]>::try_from(literal(value)?).ok()?;
            stages.push(ChainStage::Add(static_path(path)?, value, stage));
        }
        Expr::CompoundAssign {
            path,
            op: op @ (AssignOp::Add | AssignOp::Sub),
            value,
        } => {
            stages.push(ChainStage::AddSubCopy(
                static_path(path)?,
                *op,
                static_path(value)?,
                stage,
            ));
        }
        Expr::Builtin(Builtin::Del(path)) => {
            // #8461: as `collect_write_targets` reads it.
            match del_slice_run_prefix(path)
                .map(as_slots)
                .or_else(|| static_path(path))
            {
                Some(removed) => stages.push(ChainStage::Del(removed)),
                None => {
                    let (parent, slots) = items_removed(path)?;
                    stages.push(ChainStage::DelItems(as_slots(parent), slots));
                }
            }
        }
        Expr::Update { path, filter } if is_self_deleting_update_filter(filter) => {
            // #8462: a self-deleting `with`/`|=` removes `path` just like `del(path)`, while a
            // root-only target (`with(.; del(.[1:]))`, `with(.[1:]; del(.))`) is a no-op.
            if !is_non_root_update_del_path(path) {
                stages.push(ChainStage::Identity);
                return Some(stages);
            }
            match del_slice_run_prefix(path)
                .map(as_slots)
                .or_else(|| static_path(path))
            {
                Some(removed) => stages.push(ChainStage::Del(removed)),
                None => {
                    let (parent, slots) = items_removed(path)?;
                    stages.push(ChainStage::DelItems(as_slots(parent), slots));
                }
            }
        }
        _ => return None,
    }
    Some(stages)
}

/// Whether `stage` is a chain of writes with no `del` in it, so that [`ChainStage::Rest`] can match
/// what it leaves to what it was given. That is slot by slot for a write in place. A write that moves
/// items (`.d |= .[1:]`, `reverse`, `sort_by`, `unique`) passes too, and a later stage in the same
/// `Rest` then matches by the slot they moved from.
pub(super) fn writes_without_del(stage: &Expr) -> bool {
    is_write_chain(stage)
        && !jq::walk::contains_builtin(stage, |b| {
            matches!(b, Builtin::Del(_) | Builtin::DelPaths(_))
        })
}

/// Whether an update filter holds a variable, metadata write, `parent` escape, deletion/filter
/// builtin, or `load`, which staged alias-clear reconciliation and `as` unbinding decline (#9135).
pub(super) fn has_update_escape(expr: &Expr) -> bool {
    jq::walk::any_subexpr(expr, &mut |e| {
        matches!(
            e,
            Expr::Var(_)
                | Expr::MetaAssign { .. }
                | Expr::Builtin(
                    Builtin::Parent
                        | Builtin::ParentN(_)
                        | Builtin::Select(_)
                        | Builtin::Empty
                        | Builtin::Load(..)
                )
        )
    })
}

/// The sequence `stage` removes items of, where it is a `del` of some.
fn removed_from(stage: &ChainStage<'_>) -> Option<Vec<PathStep>> {
    match stage {
        ChainStage::Del(path) => match path.split_last() {
            Some((PathStep::Index(_), parent)) => Some(parent.to_vec()),
            _ => None,
        },
        ChainStage::DelItems(parent, _) => Some(parent.clone()),
        _ => None,
    }
}

/// Whether one of two paths may name the other's node, or one around or inside it.
/// [`PathStep::Each`] and negative array indices match any sibling step at their depth (#7236).
fn may_share_a_node(p: &[PathStep], q: &[PathStep]) -> bool {
    p.iter().zip(q).all(|(a, b)| {
        a == b
            || matches!(a, PathStep::Each)
            || matches!(b, PathStep::Each)
            || matches!((a, b), (PathStep::Index(i), PathStep::Index(j)) if *i < 0 || *j < 0)
    })
}

/// The stages of `expr` when a later one writes at or below a path an earlier one wrote
/// (`.a = 5 | .a = [9]`, #7231), or when it both copies a node and `del`s one (#8612), which [`reconcile_presentation`] cannot see from the document and
/// the final value alone: yq writes each stage onto the node the stage before left, and a node an
/// earlier write turned into a scalar, a collection of another kind or an empty one takes the style
/// of what the later write brings (`CandidateNode.UpdateFrom`). `None` for any other expression,
/// and for a chain with a stage that is not a static write of a literal, a static copy or a
/// `del`, which the caller reconciles at once, as before. Only where a `del` of a sequence's item
/// comes before that stage is the chain replayed up to it ([`ChainStage::Rest`], #9193).
pub(super) fn chained_write_stages<'e>(
    expr: &'e Expr,
    targets: &[WriteTarget],
) -> Option<Vec<ChainStage<'e>>> {
    // Two writes at least, or one whose literal has several values (`.a = (1, [2])`), which yq
    // writes one after the other; otherwise nothing can overlap.
    let several_values = || jq::walk::any_subexpr(expr, &mut |e| matches!(e, Expr::Comma(_)));
    // No targets at all is a write `collect_write_targets` cannot read (`del(.a[]) | .a[0] = 9`,
    // #8612), which the stages below may.
    let mut flat = Vec::new();
    flatten_pipe_stages(expr, &mut flat);
    // A stage with no target of its own (`sort_keys(..)`) may follow a `del` (#9193).
    let dels_before_last = || {
        flat.split_last().is_some_and(|(_, earlier)| {
            earlier.iter().any(|stage| match strip_parens(stage) {
                Expr::Builtin(Builtin::Del(_)) => true,
                Expr::Update { filter, .. } => is_self_deleting_update_filter(filter),
                _ => false,
            })
        })
    };
    if !targets.is_empty()
        && !targets.iter().any(|t| t.stage > 0)
        && !several_values()
        && !dels_before_last()
    {
        return None;
    }
    let mut stages = Vec::new();
    for (at, stage) in flat.iter().enumerate() {
        if let Some(read) = chain_stages_of(stage) {
            stages.extend(read);
            continue;
        }
        let rest = &flat[at..];
        let removed: Vec<Vec<PathStep>> = stages.iter().filter_map(removed_from).collect();
        let has_copy = stages
            .iter()
            .any(|s| matches!(s, ChainStage::Copy(..) | ChainStage::AddSubCopy(..)));
        // A later `.d = .e` replaces the sequence whole, whatever was removed from it.
        let replaces = |stage: &Expr| {
            let Expr::Assign { path, .. } = strip_parens(stage) else {
                return false;
            };
            let mut written = Vec::new();
            static_path_steps(path, &mut written)
                && removed.iter().any(|parent| parent.starts_with(&written))
        };
        if (removed.is_empty() && !has_copy)
            || !rest.iter().all(|stage| {
                writes_without_del(stage) && !replaces(stage) && !has_unfollowed_write(stage)
            })
        {
            return None;
        }
        stages.push(ChainStage::Rest(rest.to_vec()));
        break;
    }
    // A later write at, above or below a node an earlier one wrote, or one an earlier copy read,
    // or a later copy reading a node an earlier write touched (#7231, #2505).
    let touched: Vec<(usize, &[PathStep], bool)> = stages
        .iter()
        .enumerate()
        .flat_map(|(i, stage)| {
            let (written, read): (Option<&[PathStep]>, Option<&[PathStep]>) = match stage {
                ChainStage::Identity | ChainStage::Rest(_) => (None, None),
                ChainStage::Set(path, ..)
                | ChainStage::Add(path, ..)
                | ChainStage::Del(path)
                | ChainStage::DelItems(path, _) => (Some(path), None),
                ChainStage::Copy(path, source, _) | ChainStage::AddSubCopy(path, _, source, _) => {
                    (Some(path), Some(source))
                }
            };
            written
                .into_iter()
                .map(move |p| (i, p, true))
                .chain(read.into_iter().map(move |p| (i, p, false)))
        })
        .collect();
    let overlapping = stages.iter().enumerate().any(|(later, stage)| {
        let (written, read): (&[PathStep], Option<&[PathStep]>) = match stage {
            ChainStage::Identity | ChainStage::Rest(_) => return false,
            ChainStage::Set(path, ..)
            | ChainStage::Add(path, ..)
            | ChainStage::Del(path)
            | ChainStage::DelItems(path, _) => (path, None),
            ChainStage::Copy(path, source, _) | ChainStage::AddSubCopy(path, _, source, _) => {
                (path, Some(source))
            }
        };
        touched.iter().any(|(earlier, p, is_write)| {
            *earlier < later
                && (may_share_a_node(written, p)
                    || (*is_write && read.is_some_and(|r| may_share_a_node(r, p))))
        })
    });
    // The whole-query reconcile maps slots through a `del` only while the sequence comes out as long
    // as its survivors, which a write past its end breaks (#9177).
    let dels_and_writes_items = stages.iter().filter_map(removed_from).any(|parent| {
        stages.iter().any(|stage| match stage {
            ChainStage::Set(path, ..)
            | ChainStage::Add(path, ..)
            | ChainStage::AddSubCopy(path, ..)
            | ChainStage::Copy(path, ..) => {
                path.starts_with(&parent)
                    && matches!(path.get(parent.len()), Some(PathStep::Index(_)))
            }
            _ => false,
        })
    });
    // The whole-query reconcile copies nothing through a pipe with a `del` in it (#8612).
    let copies_and_dels = stages
        .iter()
        .any(|s| matches!(s, ChainStage::Copy(..) | ChainStage::AddSubCopy(..)))
        && stages
            .iter()
            .any(|s| matches!(s, ChainStage::Del(_) | ChainStage::DelItems(..)));
    let has_rest = matches!(stages.last(), Some(ChainStage::Rest(_)));
    (overlapping || copies_and_dels || dels_and_writes_items || has_rest).then_some(stages)
}

/// `path` with each step that can name a sequence's slot as that slot, so that two paths that name
/// one node compare equal; `None` for a slot counted from the end, which needs the document.
fn path_by_slots(path: &[OwnedValue]) -> Option<Vec<OwnedValue>> {
    path.iter()
        .map(|step| {
            let slot = match step {
                OwnedValue::Int(slot) => Some(*slot),
                OwnedValue::String(name) => jq::yq_parse_int64(name),
                _ => None,
            };
            match slot {
                Some(slot) => (slot >= 0).then_some(OwnedValue::Int(slot)),
                None => Some(step.clone()),
            }
        })
        .collect()
}

/// `Some` where `stages`, of a document with aliases or `<<` merges, copy a node and then write
/// below or modify the copy, and no stage reaches a node through an anchor, a live alias, or a
/// `<<` merge (#9135). The replay of such a chain follows the evaluator, which redirects nothing
/// in it, and keeps the comments of the copied node that the whole-query reconcile drops there.
/// Each stage:
/// - writes a path overlapping no anchor, no `<<` merge, and no live alias — or replaces a live
///   alias whole with a closed literal or a copy of a clean node, detaching it for later stages;
/// - for a `del` of an array item, shifts no anchor, live alias, or `<<` merge;
/// - copies only a node that overlaps no live alias or `<<` merge and holds no nested anchor;
/// - for trailing `Rest` stages (`.x.d -= 1`, `.x.d |= . + 1`, `with(.x; .d = 9)`), touches only
///   static paths clear of anchors, live aliases, and `<<` merges, with clean sources and no
///   update escapes ([`has_update_escape`]).
#[cold]
#[inline(never)]
pub(super) fn copies_clear_of_aliases(
    stages: &[ChainStage<'_>],
    groups: &[alias_identity::AliasGroup],
    merged_mappings: &[jq::MergedMapping],
) -> Option<()> {
    fn overlap(a: &[OwnedValue], b: &[OwnedValue]) -> bool {
        a.starts_with(b) || b.starts_with(a)
    }
    fn static_slots(expr: &Expr) -> Option<Vec<OwnedValue>> {
        let mut steps = Vec::new();
        if !static_path_steps(expr, &mut steps) {
            return None;
        }
        path_by_slots(&path_steps_as_values(&steps)?)
    }
    let mut anchors: Vec<Vec<OwnedValue>> = Vec::new();
    let mut aliases: Vec<Vec<OwnedValue>> = Vec::new();
    let mut merges: Vec<Vec<OwnedValue>> = Vec::new();
    for (anchor, held) in groups {
        anchors.push(path_by_slots(anchor)?);
        for alias in held {
            aliases.push(path_by_slots(alias)?);
        }
    }
    for mm in merged_mappings {
        merges.push(path_by_slots(&mm.mapping)?);
        if let Some(list_alias) = &mm.list_alias {
            anchors.push(path_by_slots(list_alias)?);
        }
        for slot in &mm.slots {
            let jq::MergedSlot::Merge(sources) = slot else {
                continue;
            };
            for src in sources {
                if let Some(path) = &src.path {
                    anchors.push(path_by_slots(path)?);
                }
            }
        }
    }
    let clear_of_all = |path: &[OwnedValue], aliases: &[Vec<OwnedValue>]| {
        !anchors.iter().any(|a| overlap(a, path))
            && !aliases.iter().any(|a| overlap(a, path))
            && !merges.iter().any(|m| overlap(m, path))
    };
    let clean_source = |source: &[OwnedValue], aliases: &[Vec<OwnedValue>]| {
        !aliases.iter().any(|a| overlap(a, source))
            && !merges.iter().any(|m| overlap(m, source))
            && !anchors
                .iter()
                .any(|a| a.len() > source.len() && a.starts_with(source))
    };
    let clear_or_replace = |path: &[OwnedValue], aliases: &mut Vec<Vec<OwnedValue>>| {
        if anchors.iter().any(|a| overlap(a, path)) || merges.iter().any(|m| overlap(m, path)) {
            return false;
        }
        if aliases.iter().any(|a| overlap(a, path)) {
            if !aliases.iter().any(|a| a.as_slice() == path) {
                return false;
            }
            aliases.retain(|a| a.as_slice() != path);
        }
        true
    };
    let mut copies: Vec<Vec<OwnedValue>> = Vec::new();
    let mut writes_below_copy = false;
    for stage in stages {
        match stage {
            ChainStage::Identity => {}
            ChainStage::Set(path, _, expr) => {
                let path = path_by_slots(&path_steps_as_values(path)?)?;
                let single_target = matches!(
                    strip_parens(expr),
                    Expr::Assign { path: target, .. } | Expr::Update { path: target, .. }
                        if static_slots(target).is_some()
                );
                let ok = if single_target {
                    clear_or_replace(&path, &mut aliases)
                } else {
                    clear_of_all(&path, &aliases)
                };
                if !ok {
                    return None;
                }
                writes_below_copy |= copies
                    .iter()
                    .any(|copy| path.len() > copy.len() && path.starts_with(copy));
            }
            ChainStage::Copy(path, source, _) => {
                let path = path_by_slots(&path_steps_as_values(path)?)?;
                let source = path_by_slots(&path_steps_as_values(source)?)?;
                if !clean_source(&source, &aliases) || !clear_or_replace(&path, &mut aliases) {
                    return None;
                }
                writes_below_copy |= copies
                    .iter()
                    .any(|copy| path.len() > copy.len() && path.starts_with(copy));
                copies.push(path);
            }
            ChainStage::Add(path, _, _) => {
                let path = path_by_slots(&path_steps_as_values(path)?)?;
                if !clear_of_all(&path, &aliases) {
                    return None;
                }
                writes_below_copy |= copies.iter().any(|copy| path.starts_with(copy));
            }
            ChainStage::AddSubCopy(path, _, source, _) => {
                let path = path_by_slots(&path_steps_as_values(path)?)?;
                let source = path_by_slots(&path_steps_as_values(source)?)?;
                if !clear_of_all(&path, &aliases) || !clear_of_all(&source, &aliases) {
                    return None;
                }
                writes_below_copy |= copies.iter().any(|copy| path.starts_with(copy));
                copies.push(path);
            }
            ChainStage::Del(path) => {
                let path = path_by_slots(&path_steps_as_values(path)?)?;
                let guard = match path.split_last() {
                    Some((OwnedValue::Int(_), parent)) => parent,
                    _ => path.as_slice(),
                };
                if !clear_of_all(guard, &aliases) {
                    return None;
                }
                writes_below_copy |= copies
                    .iter()
                    .any(|copy| path.len() > copy.len() && path.starts_with(copy));
            }
            ChainStage::DelItems(parent, _) => {
                let parent = path_by_slots(&path_steps_as_values(parent)?)?;
                if !clear_of_all(&parent, &aliases) {
                    return None;
                }
                writes_below_copy |= copies.iter().any(|copy| parent.starts_with(copy));
            }
            ChainStage::Rest(rest) => {
                for &part in rest {
                    match strip_parens(part) {
                        Expr::Identity => {}
                        Expr::Assign { path, value } => {
                            let path = static_slots(path)?;
                            if !clear_of_all(&path, &aliases) {
                                return None;
                            }
                            if !is_closed_literal(value) {
                                let source = static_slots(value)?;
                                if !clean_source(&source, &aliases) {
                                    return None;
                                }
                            }
                            writes_below_copy |= copies
                                .iter()
                                .any(|copy| path.len() > copy.len() && path.starts_with(copy));
                        }
                        Expr::CompoundAssign { path, value, .. } => {
                            let path = static_slots(path)?;
                            if !clear_of_all(&path, &aliases) {
                                return None;
                            }
                            if !is_closed_literal(value) {
                                let source = static_slots(value)?;
                                if !clear_of_all(&source, &aliases) {
                                    return None;
                                }
                            }
                            writes_below_copy |= copies.iter().any(|copy| path.starts_with(copy));
                        }
                        Expr::Update { path, filter } => {
                            let path = static_slots(path)?;
                            if !clear_of_all(&path, &aliases) || has_update_escape(filter) {
                                return None;
                            }
                            writes_below_copy |= copies.iter().any(|copy| path.starts_with(copy));
                        }
                        _ => return None,
                    }
                }
            }
        }
    }
    writes_below_copy.then_some(())
}

/// Resolve `path`'s steps against `doc` for [`reconcile_presentation_by_stage`]'s `Del` replay
/// (#8726): turns an `Index(n)` landing on an object into `Key(n.to_string())` and an
/// integer-spelled `Key(s)` landing on an array into `Index(idx)`.
fn resolve_del_steps_for_value(doc: &OwnedValue, path: &[PathStep]) -> Vec<PathStep> {
    let mut out = Vec::with_capacity(path.len());
    let mut cur = Some(doc);
    for step in path {
        let resolved = match (cur, step) {
            (Some(OwnedValue::Object(map)), PathStep::Index(n)) => {
                let text = n.to_string();
                cur = map.get(text.as_str());
                PathStep::Key(text)
            }
            (Some(OwnedValue::Array(items)), PathStep::Key(text)) => {
                if let Some(idx) = jq::yq_parse_int64(text) {
                    cur = resolved_index(idx, items.len()).and_then(|at| items.get(at));
                    PathStep::Index(idx)
                } else {
                    cur = None;
                    step.clone()
                }
            }
            (Some(OwnedValue::Object(map)), PathStep::Key(k)) => {
                cur = map.get(k.as_str());
                step.clone()
            }
            (Some(OwnedValue::Array(items)), PathStep::Index(i)) => {
                cur = resolved_index(*i, items.len()).and_then(|at| items.get(at));
                step.clone()
            }
            _ => {
                cur = None;
                step.clone()
            }
        };
        out.push(resolved);
    }
    out
}

/// [`reconcile_presentation`] one stage of `stages` at a time, each on the document the stage
/// before left (#7231), with the presentation a copy brings
/// ([`propagate_assign_copied_presentation`]) placed at its own stage. `None` when a stage cannot
/// be applied to the copy (a path through a scalar, an index before the start) or the replay does
/// not end at `result_value`; the caller then reconciles the whole query at once, as before.
pub(super) fn reconcile_presentation_by_stage(
    pristine_value: &OwnedValue,
    pristine_tree: &CommentTree,
    result_value: &OwnedValue,
    stages: &[ChainStage<'_>],
    int_keys: &[Vec<OwnedValue>],
) -> Option<CommentTree> {
    let mut value = pristine_value.clone();
    let mut tree = pristine_tree.clone();
    let mut live_int_keys: Vec<Vec<OwnedValue>> = int_keys.to_vec();
    for stage in stages {
        let mut next = value.clone();
        let (targets, copy) = match stage {
            ChainStage::Identity => continue,
            ChainStage::Rest(rest) => {
                let parts = rest;
                let rest = match parts.as_slice() {
                    [only] => (*only).clone(),
                    _ => Expr::Pipe(
                        parts
                            .iter()
                            .map(|s| (*s).clone())
                            .collect::<Vec<_>>()
                            .into(),
                    ),
                };
                let written_by = |stages: &Expr| {
                    collect_write_targets_with_aliases_and_int_keys(
                        stages,
                        Some(&value),
                        &[],
                        &live_int_keys,
                    )
                };
                // One stage that cannot be read does not hide what the others write: none of them
                // moves an item.
                let targets = written_by(&rest).unwrap_or_else(|| {
                    let Expr::Pipe(stages) = &rest else {
                        return Vec::new();
                    };
                    stages.iter().filter_map(written_by).flatten().collect()
                });
                let before = tree;
                let mut tree = reconcile_presentation(&value, &before, result_value, &targets);
                propagate_assign_copied_presentation(
                    &rest,
                    result_value,
                    &value,
                    &before,
                    &mut tree,
                );
                if !propagate_appended_copy_presentation(
                    &rest,
                    result_value,
                    &value,
                    &before,
                    &mut tree,
                ) {
                    drop_replaced_tagged_text(&rest, &rest, Some(&value), &mut tree);
                    propagate_assign_spellings(
                        &rest,
                        &rest,
                        result_value,
                        &value,
                        &before,
                        &mut tree,
                    );
                }
                // A key an earlier `del` removed and one of these stages writes again is new, and
                // a string where the filter spells one (`.m["1"] style="double"`).
                let mut spelled: Vec<WriteTarget> = Vec::new();
                for part in parts {
                    let written = match strip_parens(part) {
                        Expr::MetaAssign { target, .. } => {
                            let mut path = Vec::new();
                            static_path_steps(target, &mut path)
                                .then(|| WriteTarget {
                                    path,
                                    kind: WriteKind::Set,
                                    fresh: false,
                                    copies: false,
                                    stage: 0,
                                    array_shape: ArrayWriteShape::None,
                                    literal_keys: None,
                                    spelled_keys: Vec::new(),
                                })
                                .into_iter()
                                .collect()
                        }
                        _ => written_by(part).unwrap_or_default(),
                    };
                    // A node replaced whole takes the keys spelled under it (`.m = {1: 6}`).
                    for new in written.iter().filter(|t| t.fresh || t.copies) {
                        spelled.retain(|old| {
                            old.path.len() <= new.path.len() || !old.path.starts_with(&new.path)
                        });
                    }
                    spelled.extend(written);
                }
                mark_string_keys(&value, result_value, &mut tree, &spelled, || true);
                return Some(tree);
            }
            ChainStage::Set(path, literal, expr) => {
                set_owned_at(&mut next, path, literal.clone())?;
                advance_live_int_keys(
                    &[(path.as_slice(), WriteKind::Set, true)],
                    &mut live_int_keys,
                );
                let mut targets = collect_write_targets(expr, Some(&value))?;
                if targets.len() > 1 {
                    targets.retain(|t| t.path == *path);
                }
                (targets, None)
            }
            ChainStage::Copy(path, source, expr) => {
                let read = read_owned_at(&value, source)?.clone();
                set_owned_at(&mut next, path, read)?;
                if !live_int_keys.is_empty() {
                    if let Some(dst) = path_steps_as_values(path) {
                        let copied: Vec<Vec<OwnedValue>> = path_steps_as_values(source)
                            .map(|src| {
                                live_int_keys
                                    .iter()
                                    .filter(|e| e.len() > src.len() && e[..src.len()] == src[..])
                                    .map(|e| {
                                        let mut moved = dst.clone();
                                        moved.extend_from_slice(&e[src.len()..]);
                                        moved
                                    })
                                    .collect()
                            })
                            .unwrap_or_default();
                        live_int_keys.retain(|e| e.len() <= dst.len() || !e.starts_with(&dst));
                        live_int_keys.extend(copied);
                    }
                }
                (collect_write_targets(expr, Some(&value))?, Some(*expr))
            }
            ChainStage::Add(path, literal, expr) => {
                let sum = match read_owned_at(&value, path) {
                    Some(held) if !held.is_null() => added(held, literal)?,
                    _ => literal.clone(),
                };
                set_owned_at(&mut next, path, sum)?;
                (collect_write_targets(expr, Some(&value))?, None)
            }
            ChainStage::AddSubCopy(path, op, source, expr) => {
                let read = read_owned_at(&value, source)?.clone();
                let held = read_owned_at(&value, path);
                if held.is_none_or(OwnedValue::is_null) {
                    set_owned_at(&mut next, path, read)?;
                    (collect_write_targets(expr, Some(&value))?, Some(*expr))
                } else {
                    let sum = apply_compound_op_owned(op, held, &read)?;
                    set_owned_at(&mut next, path, sum)?;
                    (collect_write_targets(expr, Some(&value))?, None)
                }
            }
            ChainStage::Del(path) => {
                let resolved_path = resolve_del_steps_for_value(&value, path);
                if !live_int_keys.is_empty()
                    && path_steps_as_values(&resolved_path).is_some_and(|vals| {
                        live_int_keys
                            .iter()
                            .any(|entry| path_matches_live_int_key(&vals, entry))
                    })
                {
                    continue;
                }
                del_owned_at(&mut next, &resolved_path)?;
                advance_live_int_keys(
                    &[(resolved_path.as_slice(), WriteKind::Del, false)],
                    &mut live_int_keys,
                );
                let target = WriteTarget {
                    path: resolved_path,
                    kind: WriteKind::Del,
                    fresh: false,
                    copies: false,
                    stage: 0,
                    array_shape: ArrayWriteShape::None,
                    literal_keys: None,
                    spelled_keys: Vec::new(),
                };
                (vec![target], None)
            }
            ChainStage::DelItems(parent, slots) => {
                let OwnedValue::Array(items) = read_owned_at(&value, parent)? else {
                    return None;
                };
                let len = items.len();
                // yq counts a negative index after padding the sequence out to an index past
                // its end (`del(.a[4], .a[-2])`), which this does not model.
                if slots.as_ref().is_some_and(|slots| {
                    slots.iter().any(|i| *i < 0)
                        && slots
                            .iter()
                            .any(|i| resolved_index(*i, len).is_none_or(|at| at >= len))
                }) {
                    return None;
                }
                let mentions: Vec<usize> = match slots {
                    Some(slots) => slots
                        .iter()
                        .filter_map(|i| resolved_index(*i, len).filter(|at| *at < len))
                        .collect(),
                    None => (0..len).collect(),
                };
                let at = |slot: usize| {
                    let mut path = parent.clone();
                    path.push(PathStep::Index(slot as i64));
                    path
                };
                let mut removed = effective_removals(&mentions);
                removed.sort_unstable();
                for slot in removed.into_iter().rev() {
                    del_owned_at(&mut next, &at(slot))?;
                }
                let targets: Vec<WriteTarget> = mentions
                    .iter()
                    .map(|&slot| WriteTarget {
                        path: at(slot),
                        kind: WriteKind::Del,
                        fresh: false,
                        copies: false,
                        stage: 0,
                        array_shape: ArrayWriteShape::None,
                        literal_keys: None,
                        spelled_keys: Vec::new(),
                    })
                    .collect();
                if !live_int_keys.is_empty() {
                    let ops: Vec<(&[PathStep], WriteKind, bool)> = targets
                        .iter()
                        .map(|t| (t.path.as_slice(), WriteKind::Del, false))
                        .collect();
                    advance_live_int_keys(&ops, &mut live_int_keys);
                }
                (targets, None)
            }
        };
        let path = match stage {
            ChainStage::Set(path, ..)
            | ChainStage::Add(path, ..)
            | ChainStage::AddSubCopy(path, ..)
            | ChainStage::Copy(path, ..) => Some(path.as_slice()),
            // The sequence alone, so that its per-item targets are not looked through for every
            // key beside it.
            ChainStage::DelItems(parent, _) => Some(parent.as_slice()),
            ChainStage::Identity | ChainStage::Del(_) | ChainStage::Rest(_) => None,
        };
        let src_leaf_meta = match stage {
            ChainStage::Copy(_, src, _) | ChainStage::AddSubCopy(_, _, src, _)
                if copy.is_some() =>
            {
                resolved_tree_steps(&value, src)
                    .and_then(|steps| comment_tree_at_path(&tree, &steps))
                    .filter(|node| matches!(node, CommentTree::Leaf(_)))
                    .map(|node| node.meta().clone())
            }
            _ => None,
        };
        // A copy is judged against the target as the stage found it, the one node of the tree the
        // copy pass reads from it.
        let before = copy.map(|_| {
            path.and_then(|path| {
                let steps = resolved_tree_steps(&value, path)?;
                let node = comment_tree_at_path(&tree, &steps)?.clone();
                Some(tree_holding_only(&steps, node))
            })
            .unwrap_or_else(|| tree.clone())
        });
        // The mapping that `+=` adds to one that is there, as this stage reads it (#10145).
        let brought = match stage {
            ChainStage::AddSubCopy(path, AssignOp::Add, source, _) if path != source => {
                resolved_tree_steps(&value, source)
                    .filter(|_| matches!(read_owned_at(&value, path), Some(OwnedValue::Object(_))))
                    .and_then(|steps| {
                        let (read, node) = mapping_read_at(&steps, &value, &tree)?;
                        Some((read.clone(), node.clone()))
                    })
            }
            _ => None,
        };
        reconcile_stage_in_place(&value, &mut tree, &next, &targets, path);
        // Each stage is one write over the document it finds, which is what this asks for.
        mark_string_keys(&value, &next, &mut tree, &targets, || true);
        if let Some((read, node)) = &brought {
            if let Some(steps) = path.and_then(|path| resolved_tree_steps(&value, path)) {
                propagate_added_entries(&steps, &next, &value, (read, node), &mut tree);
            } // patchcov: coverage tolerate-line reason="unreachable: the target held a mapping when `brought` was read (#10145)"
        }
        let copied_target = if let (Some(expr), Some(before)) = (copy, before) {
            propagate_assign_copied_presentation(expr, &next, &value, &before, &mut tree)
        } else {
            false
        };
        let copy_state = copy.map(|_| (copied_target, src_leaf_meta.as_ref()));
        sync_staged_stage_spellings(stage, copy_state, &value, &next, &mut tree);
        value = next;
    }
    values_align_eq(&value, result_value).then_some(tree)
}

/// The static target path of a non-fresh wholesale `=` or `|=` write that reads that same path
/// (e.g. prepend `["n"] + .arr[1]`, append `.arr[1] + ["m"]`, `|= reverse`, `|= sort`), or `None`
/// for closed literals, self-deleting updates, and unrelated copies (#5431).
fn array_rewrite_target(stage: &Expr) -> Option<Vec<PathStep>> {
    let (path, rhs, is_update) = match strip_parens(stage) {
        Expr::Assign { path, value } => (path, value, false),
        Expr::Update { path, filter } => (path, filter, true),
        _ => return None,
    };
    if is_closed_literal(rhs) || builds_bool(rhs) || is_self_deleting_update_filter(rhs) {
        return None;
    }
    let mut steps = Vec::new();
    if !static_path_steps(path, &mut steps) {
        return None;
    }
    let reads_self = is_update
        || jq::walk::any_subexpr(rhs, &mut |e| {
            let mut s = Vec::new();
            static_path_steps(e, &mut s) && s == steps
        });
    reads_self.then_some(steps)
}

/// Whether `target` is strictly below `prefix`, treating negative array indices on either side
/// as wildcards since different pipe stages can see different array lengths (#5431).
pub(super) fn path_prefix_may_overlap(target: &[PathStep], prefix: &[PathStep]) -> bool {
    target.len() > prefix.len()
        && target.iter().zip(prefix).all(|(a, b)| {
            a == b
                || matches!(
                    (a, b),
                    (PathStep::Index(i), PathStep::Index(j)) if *i < 0 || *j < 0
                )
        })
}

/// The path of a `=`, `|=` or compound assignment that fans out over the items of an array
/// (`.arr[] |= f`, `(.arr[] | select(c)) += v`), for which [`collect_write_targets`] has no
/// static path. A `select` narrows the nodes it writes and moves none, so it is left out (#5431).
fn fan_out_write_steps(stage: &Expr) -> Option<Vec<PathStep>> {
    fn walk(path: &Expr, out: &mut Vec<PathStep>) -> bool {
        match path {
            Expr::Paren(inner) => walk(inner, out),
            Expr::Pipe(stages) => stages.iter().all(|s| walk(s, out)),
            Expr::Builtin(Builtin::Select(_)) => true,
            other => static_path_steps_each(other, true, out),
        }
    }
    let (Expr::Assign { path, .. } | Expr::Update { path, .. } | Expr::CompoundAssign { path, .. }) =
        strip_parens(stage)
    else {
        return None;
    };
    let mut steps = Vec::new();
    (walk(path, &mut steps) && steps.contains(&PathStep::Each)).then_some(steps)
}

/// Whether a write to the nodes at `steps` put nothing but scalars there, in place of scalars or
/// of nothing. No node has then moved, so each one is matched by its position (#5431).
fn writes_scalars_in_place(
    held: Option<&OwnedValue>,
    now: Option<&OwnedValue>,
    steps: &[PathStep],
) -> bool {
    let is_scalar = |v: &OwnedValue| !matches!(v, OwnedValue::Array(_) | OwnedValue::Object(_));
    let (Some(held), Some(now)) = (held, now) else {
        return now.map_or_else(|| held.is_none(), is_scalar);
    };
    match (steps.split_first(), held, now) {
        (Some((PathStep::Each, rest)), OwnedValue::Array(held), OwnedValue::Array(now)) => {
            held.len() == now.len()
                && held
                    .iter()
                    .zip(now.iter())
                    .all(|(held, now)| writes_scalars_in_place(Some(held), Some(now), rest))
        }
        (Some((step @ (PathStep::Key(_) | PathStep::Index(_)), rest)), ..) => {
            let step = std::slice::from_ref(step);
            writes_scalars_in_place(read_owned_at(held, step), read_owned_at(now, step), rest)
        }
        _ => values_align_eq(held, now) || (is_scalar(held) && is_scalar(now)),
    }
}

/// Whether `cond`, the condition of a `select`, reads nothing but the value it is asked of (#5431).
fn is_value_condition(cond: &Expr) -> bool {
    use Builtin as B;
    use Expr as E;
    let mut impure = |e: &Expr| {
        matches!(
            e,
            E::Comma(_)
                | E::Iterate
                | E::RecursiveDescent
                | E::RecursiveDescentWithKeys
                | E::MetaAssign { .. }
                | E::Var(_)
                | E::Builtin(
                    B::Key
                        | B::Path(_)
                        | B::PathNoArg
                        | B::IsKey
                        | B::Empty
                        | B::Parent
                        | B::ParentN(_)
                        | B::Select(_)
                        | B::Type
                        | B::SortKeys(_)
                )
        )
    };
    !rereads_differently(cond) && !holds_a_write(cond) && !jq::walk::any_subexpr(cond, &mut impure)
}

/// Whether `value` is `[P[] | select(c)]`, with `P` the path `read` and `c` a pure value predicate:
/// the items of the sequence at `P` without some of them, as `map(select(c))` gives them (#5431).
fn collects_items(read: &[PathStep], value: &Expr) -> bool {
    let Expr::Array(body) = strip_parens(value) else {
        return false;
    };
    let mut parts = Vec::new();
    pipe_parts(body, &mut parts);
    let Some(at) = parts.iter().position(|part| matches!(part, Expr::Iterate)) else {
        return false;
    };
    let mut source = Vec::new();
    let conditions = &parts[at + 1..];
    parts[..at]
        .iter()
        .all(|step| static_path_steps(step, &mut source))
        && source == read
        && !conditions.is_empty()
        && conditions
            .iter()
            .all(|part| matches!(part, Expr::Builtin(Builtin::Select(c)) if is_value_condition(c)))
}

/// Whether `filter` selects items by a pure value predicate (`map(select(c))`, `filter(c)` or
/// `[.[] | select(c)]`) (#5431).
#[cold]
#[inline(never)]
pub(super) fn filters_items(filter: &Expr) -> bool {
    use Builtin as B;
    use Expr as E;
    match strip_parens(filter) {
        E::Builtin(B::Map(inner)) => {
            matches!(strip_parens(inner), E::Builtin(B::Select(c)) if is_value_condition(c))
        }
        E::Builtin(B::Filter(inner)) => matches!(
            strip_parens(inner),
            E::Array(body) if matches!(
                strip_parens(body),
                E::Pipe(p) if matches!(p.as_slice(), [E::Iterate, E::Builtin(B::Select(c))] if is_value_condition(c))
            )
        ),
        array @ E::Array(_) => collects_items(&[], array),
        _ => false,
    }
}

/// Whether `filter` only drops or reorders the items of the sequence it reads (#10079): a pipe of
/// [`filters_items`] stages, `sort`, `sort_by(k)`, `unique` and `unique_by(k)`. Each keeps items of
/// equal value in their order, so [`align_by_value`] finds the slot every item came from.
#[cold]
#[inline(never)]
pub(super) fn drops_or_sorts_items(filter: &Expr) -> bool {
    match strip_parens(filter) {
        Expr::Pipe(stages) => stages.iter().all(drops_or_sorts_items),
        Expr::Builtin(Builtin::Sort | Builtin::Unique) => true,
        Expr::Builtin(Builtin::SortBy(key) | Builtin::UniqueBy(key)) => is_value_condition(key),
        other => filters_items(other),
    }
}

/// Pure scalar transform allow-list (#5431). `string_only` requires the result to be a string
/// builtin (rejects containers on static `P |= f`); fan-out `Q[] |= f` also checks
/// [`writes_scalars_in_place`].
#[cold]
#[inline(never)]
fn is_scalar_transform(expr: &Expr, string_only: bool) -> bool {
    use Builtin as B;
    let sub = |e: &Expr| is_scalar_transform(e, false);
    match strip_parens(expr) {
        Expr::Identity | Expr::Literal(_) | Expr::Not => !string_only,
        Expr::Arithmetic {
            left: a, right: b, ..
        }
        | Expr::Compare {
            left: a, right: b, ..
        }
        | Expr::And(a, b)
        | Expr::Or(a, b)
        | Expr::Alternative(a, b) => !string_only && sub(a) && sub(b),
        Expr::Pipe(s) => {
            !s.is_empty()
                && s.iter().all(sub)
                && (!string_only || s.last().is_some_and(|e| is_scalar_transform(e, true)))
        }
        Expr::Builtin(b) => match b {
            B::Upcase | B::Downcase | B::AsciiUpcase | B::AsciiDowncase | B::Trim => true,
            B::Sub(a, b) | B::Gsub(a, b) => sub(a) && sub(b),
            _ => false,
        },
        _ => false,
    }
}

/// How a comment-dropping `map(BODY)` builtin affects each element's presentation (#5431).
#[derive(Clone, Copy, PartialEq, Eq)]
enum MapDropKind {
    /// Copies only style and tag (`upcase`, `downcase`, `trim`); drops comments and anchor.
    KeepStyleAndTag,
    /// Builds fresh scalars (`sub`); drops comments, style, tag, and anchor.
    DropAll,
}

fn map_drop_kind(step: &Expr) -> Option<MapDropKind> {
    match strip_parens(step) {
        Expr::Builtin(Builtin::Upcase | Builtin::Downcase | Builtin::Trim) => {
            Some(MapDropKind::KeepStyleAndTag)
        }
        Expr::Builtin(Builtin::Sub(a, b))
            if is_scalar_transform(a, false) && is_scalar_transform(b, false) =>
        {
            Some(MapDropKind::DropAll)
        }
        _ => None,
    }
}

/// Whether `step` is a comment-dropping builtin inside `map(...)` (#5431).
pub(super) fn is_map_drop_step(step: &Expr) -> bool {
    map_drop_kind(step).is_some()
}

/// The final stage of `P | LAST` when `value` reads the same static path `written` (#5431).
pub(super) fn self_pipe_tail<'e>(written: &[PathStep], value: &'e Expr) -> Option<&'e Expr> {
    let Expr::Pipe(parts) = strip_parens(value) else {
        return None;
    };
    let (last, read) = parts.split_last()?;
    let mut source = Vec::new();
    (read.iter().all(|s| static_path_steps(s, &mut source)) && source == written).then_some(last)
}

/// Target path and metadata effect of a `P |= map(f)` or `P = (P | map(f))` stage that drops
/// element comments (`upcase`, `downcase`, `trim`, `sub`) (#5431).
fn map_stage_drop_meta(stage: &Expr) -> Option<(Vec<PathStep>, MapDropKind)> {
    let mut written = Vec::new();
    let filter = match strip_parens(stage) {
        Expr::Update { path, filter } if static_path_steps(path, &mut written) => filter.as_ref(),
        Expr::Assign { path, value } if static_path_steps(path, &mut written) => {
            self_pipe_tail(&written, value)?
        }
        _ => return None,
    };
    let Expr::Builtin(Builtin::Map(body)) = strip_parens(filter) else {
        return None;
    };
    Some((written, map_drop_kind(body)?))
}

/// Static paths of a `del(...)` stage safe to reconcile in one stage (#5431): non-empty static
/// paths with no slice run, no path a prefix of another, and no array index deletion beside a
/// deeper target under that same array.
fn safe_del_paths(path: &Expr) -> Option<Vec<Vec<PathStep>>> {
    if jq::walk::any_subexpr(path, &mut |e| {
        matches!(e, Expr::Slice { .. } | Expr::SliceExpr { .. })
    }) {
        return None;
    }
    let paths = static_del_paths(path)?;
    if paths.is_empty() || paths.iter().any(Vec::is_empty) {
        return None;
    }
    // Only a longer path can conflict with another. A `del` that the document was asked for
    // (`del(.arr[] | select(..))`) can have a path for each item, all of one length.
    let one_length = paths.windows(2).all(|pair| pair[0].len() == pair[1].len());
    let conflict = !one_length
        && paths.iter().enumerate().any(|(i, a)| {
            paths.iter().enumerate().any(|(j, b)| {
                i != j
                    && (path_prefix_may_overlap(b, a)
                        || matches!(
                            a.split_last(),
                            Some((PathStep::Index(_), arr))
                                if b.len() > a.len() && path_prefix_may_overlap(b, arr)
                        ))
            })
        });
    (!conflict).then_some(paths)
}

/// The steps of `path` where it is a static path to a node below the root (#5431).
fn steps_below_root(path: &Expr) -> Option<Vec<PathStep>> {
    let mut steps = Vec::new();
    (static_path_steps(path, &mut steps) && !steps.is_empty()).then_some(steps)
}

/// Whether an index of `steps` counts from the end of its sequence (`.arr[-1]`).
fn counts_from_end(steps: &[PathStep]) -> bool {
    steps
        .iter()
        .any(|step| matches!(step, PathStep::Index(at) if *at < 0))
}

/// Whether `stage` is `P = P2`, a copy of one node of the document to another place (#5431).
fn copies_node(stage: &Expr) -> bool {
    matches!(
        strip_parens(stage),
        Expr::Assign { path, value }
            if steps_below_root(path).is_some() && steps_below_root(value).is_some()
    )
}

/// Whether `stage` adds nodes of the document to the node at `P`: `P += P2`, `P += [P2, LITERAL]`,
/// `P = P + P2`, `P = P + [P2]` or `P = [P2] + P` (#5431). Neither `P` nor `P2` is the root.
fn adds_nodes(stage: &Expr) -> bool {
    // The copy pass reads no item of a list by an index from the end (`[.arr[-1]]`).
    let is_item = |item: &Expr| {
        matches!(strip_parens(item), Expr::Literal(_))
            || steps_below_root(item).is_some_and(|steps| !counts_from_end(&steps))
    };
    let is_list = |added: &Expr| {
        matches!(
            strip_parens(added),
            Expr::Array(items)
                if !is_closed_literal(items) && array_literal_items(items).into_iter().all(is_item)
        )
    };
    let is_added = |added: &Expr| steps_below_root(added).is_some() || is_list(added);
    match strip_parens(stage) {
        Expr::CompoundAssign {
            path,
            op: AssignOp::Add,
            value,
        } => steps_below_root(path).is_some() && is_added(value),
        Expr::Assign { path, value } => steps_below_root(path).is_some_and(|written| {
            let reads = |side: &Expr| steps_below_root(side).is_some_and(|read| read == written);
            matches!(
                arith_parts(value),
                Some((ArithOp::Add, left, right))
                    if (reads(left) && is_added(right)) || (is_list(left) && reads(right))
            )
        }),
        _ => false,
    }
}

/// Whether reconciling `stage` on its own, over the document `doc` it finds, keeps the presentation
/// of the nodes it adds, where it is one that [`adds_nodes`] names (#5431). It does not where:
///
/// - `P` is absent or `null`, but for a plain `P += P2`, which is read as a copy;
/// - a mapping is added to a mapping, whose replaced members can keep their old comments;
/// - a list put before `P` names an absent node, which leaves its items out of step.
fn adds_cleanly(stage: &Expr, doc: &OwnedValue) -> bool {
    if !adds_nodes(stage) {
        return true;
    }
    let (path, left, right) = match strip_parens(stage) {
        Expr::CompoundAssign { path, value, .. } => (path.as_ref(), None, value.as_ref()),
        Expr::Assign { path, value } => match arith_parts(value) {
            Some((_, left, right)) => (path.as_ref(), Some(left), right),
            None => return true,
        },
        _ => return true,
    };
    let node = |read: &Expr| steps_below_root(read).and_then(|steps| read_owned_at(doc, &steps));
    let held = node(path);
    if held.is_none_or(OwnedValue::is_null) {
        return left.is_none()
            && steps_below_root(right).is_some_and(|steps| !counts_from_end(&steps));
    }
    let is_mapping = |value: Option<&OwnedValue>| matches!(value, Some(OwnedValue::Object(_)));
    let names_absent = |list: &Expr| {
        matches!(
            strip_parens(list),
            Expr::Array(items) if array_literal_items(items).into_iter().any(|item| {
                !matches!(strip_parens(item), Expr::Literal(_)) && node(item).is_none()
            })
        )
    };
    let merges = is_mapping(held) && is_mapping(node(right));
    !merges && !left.is_some_and(names_absent)
}

/// Whether each of `stages` that adds nodes [`adds_cleanly`] to the document the stages before it
/// leave: an earlier one may have moved another node to the same path (#5431).
#[cold]
#[inline(never)]
fn all_add_cleanly(stages: &[&Expr], pristine: &OwnedValue) -> bool {
    let Some(last) = stages.iter().rposition(|stage| adds_nodes(stage)) else {
        return true;
    };
    let mut doc = std::borrow::Cow::Borrowed(pristine);
    for (at, stage) in stages[..=last].iter().enumerate() {
        if !adds_cleanly(stage, &doc) {
            return false;
        }
        if at < last {
            let Some(Ok([next])) =
                evaluate_input_quiet(&doc, stage).map(<[OwnedValue; 1]>::try_from)
            else {
                return false;
            };
            doc = std::borrow::Cow::Owned(next);
        }
    }
    true
}

/// Whether `stage` is one of the writes after which each item of an array is still an item, so
/// that reconciling it on its own loses no presentation (#5431):
///
/// - `P |= f` with `f` one of `reverse`, `sort`, `sort_by(..)`, `unique`, `unique_by(..)`, a
///   literal slice, `. + [LITERALS]`, `[LITERALS] + .`, `. op LITERAL`, `map(. op LITERAL)` or a
///   scalar literal;
/// - `P = (P | f)` for the first six of these, `P = P + [LITERALS]`, `P = [LITERALS] + P`,
///   `P += [LITERALS]` and `P = LITERAL`;
/// - `P op= LITERAL` and `Q[] op= LITERAL`, `Q[] |= . op LITERAL`;
/// - `P -= [LITERALS]`, `P |= . - [LITERALS]` and `P = P - [LITERALS]`;
/// - `P = LITERAL` with a sequence or mapping, and `P = P2`, neither of them the root;
/// - `P += P2`, `P = P + P2` and the same with a list of nodes ([`adds_nodes`]);
/// - `Q[] = LITERAL` and `Q[] |= LITERAL` with a scalar literal;
/// - `del(P)`, plus pure `map(select(..))`/`filter(..)`, scalar transforms and `map` key writes;
/// - `P = [P[] | select(..)]` and `P |= [.[] | select(..)]` ([`collects_items`]).
///
/// `P` is a static path. Anything else may wrap, unwrap or copy the items (`map([.])`,
/// `[P[1], P[0]]`), which only the whole query at once can match with the document's own.
pub(super) fn keeps_items(stage: &Expr) -> bool {
    fn steps_of(path: &Expr) -> Option<Vec<PathStep>> {
        let mut steps = Vec::new();
        static_path_steps(path, &mut steps).then_some(steps)
    }
    fn key_path(path: &Expr) -> Option<Vec<PathStep>> {
        steps_of(path).filter(|steps| steps.iter().all(|s| matches!(s, PathStep::Key(_))))
    }
    fn is_scalar_literal(expr: &Expr) -> bool {
        matches!(strip_parens(expr), Expr::Literal(_))
    }
    fn is_array_literal(expr: &Expr) -> bool {
        matches!(strip_parens(expr), array @ Expr::Array(_) if is_closed_literal(array))
    }
    fn rearranges(filter: &Expr) -> bool {
        matches!(
            strip_parens(filter),
            Expr::Slice { .. }
                | Expr::Builtin(
                    Builtin::Reverse
                        | Builtin::Sort
                        | Builtin::SortBy(_)
                        | Builtin::Unique
                        | Builtin::UniqueBy(_)
                )
        )
    }
    // Left-anchored `. op LITERAL`
    fn computes(filter: &Expr) -> bool {
        matches!(
            strip_parens(filter),
            Expr::Arithmetic { left, right, .. }
                if (matches!(strip_parens(left), Expr::Identity) || computes(left))
                    && is_scalar_literal(right)
        )
    }
    fn map_updates_in_place(filter: &Expr) -> bool {
        computes(filter)
            || match strip_parens(filter) {
                Expr::Assign { path, value } | Expr::CompoundAssign { path, value, .. } => {
                    is_scalar_literal(value) && key_path(path).is_some()
                }
                Expr::Update { path, filter } => {
                    key_path(path).is_some()
                        && (is_scalar_literal(filter)
                            || computes(filter)
                            || is_scalar_transform(filter, true))
                }
                Expr::Builtin(Builtin::Del(path)) => key_path(path).is_some_and(|s| !s.is_empty()),
                _ => false,
            }
    }
    // `P + [LITERALS]`, `[LITERALS] + P` or `P - [LITERALS]`
    fn resizes(value: &Expr, path: &[PathStep]) -> bool {
        let reads = |e: &Expr| steps_of(e).is_some_and(|steps| steps == path);
        match arith_parts(value) {
            Some((ArithOp::Add, left, right)) => {
                (reads(left) && is_array_literal(right)) || (is_array_literal(left) && reads(right))
            }
            Some((ArithOp::Sub, left, right)) => reads(left) && is_array_literal(right),
            _ => false,
        }
    }
    match strip_parens(stage) {
        Expr::Update { path, filter } if steps_of(path).is_some() => {
            is_scalar_literal(filter)
                || rearranges(filter)
                || filters_items(filter)
                || computes(filter)
                || resizes(filter, &[])
                || is_scalar_transform(filter, true)
                || matches!(strip_parens(filter), Expr::Builtin(Builtin::Map(f)) if map_updates_in_place(f) || map_drop_kind(f).is_some())
        }
        Expr::Update { filter, .. } => {
            is_scalar_transform(filter, false) && fan_out_write_steps(stage).is_some()
        }
        Expr::CompoundAssign { path, op, value } => {
            if steps_of(path).is_some() {
                is_scalar_literal(value)
                    || (matches!(op, AssignOp::Add | AssignOp::Sub) && is_array_literal(value))
                    || adds_nodes(stage)
            } else {
                is_scalar_literal(value) && fan_out_write_steps(stage).is_some()
            }
        }
        Expr::Assign { path, value } if is_scalar_literal(value) => {
            steps_of(path).is_some() || fan_out_write_steps(stage).is_some()
        }
        Expr::Assign { path, value } => steps_of(path).is_some_and(|written| {
            resizes(value, &written)
                || collects_items(&written, value)
                || copies_node(stage)
                || adds_nodes(stage)
                || (!written.is_empty()
                    && matches!(strip_parens(value), Expr::Array(_) | Expr::Object(_))
                    && is_closed_literal(value))
                || self_pipe_tail(&written, value).is_some_and(|last| {
                    rearranges(last)
                        || filters_items(last)
                        || matches!(
                            strip_parens(last),
                            Expr::Builtin(Builtin::Map(f))
                                if map_updates_in_place(f) || map_drop_kind(f).is_some()
                        )
                })
        }),
        Expr::Builtin(Builtin::Del(path)) => safe_del_paths(path).is_some(),
        _ => false,
    }
}

/// The static path of the array whose items `stage`, one that [`keeps_items`] names, puts at other
/// slots: `reverse`, a sort, a `unique`, a slice, `map(select(..))`/`filter(..)`, the same spelled
/// `[P[] | select(..)]`, a prepend or the `-` of an array (#5431).
fn moved_items_path(stage: &Expr) -> Option<Vec<PathStep>> {
    use Builtin as B;
    let is_array = |e: &Expr| matches!(strip_parens(e), Expr::Array(_));
    let (path, rhs, is_assign) = match strip_parens(stage) {
        Expr::Assign { path, value } => (path, value, true),
        Expr::Update { path, filter } => (path, filter, false),
        Expr::CompoundAssign {
            path,
            op: AssignOp::Sub,
            value,
        } if is_array(value) => {
            let mut steps = Vec::new();
            return static_path_steps(path, &mut steps).then_some(steps);
        }
        _ => return None,
    };
    let mut steps = Vec::new();
    if !static_path_steps(path, &mut steps) {
        return None;
    }
    let moves = match strip_parens(rhs) {
        // `P = [P[] | select(..)]`, or `P |= [.[] | select(..)]`
        Expr::Array(_) if is_assign => collects_items(&steps, rhs),
        Expr::Array(_) => filters_items(rhs),
        // `P - [LITERALS]`
        Expr::Arithmetic {
            op: ArithOp::Sub,
            right,
            ..
        } => is_array(right),
        // `[LITERALS] + P`; an append, `P + [LITERALS]`, moves nothing.
        Expr::Arithmetic { left, .. } => is_array(left),
        // `P = (P | f)`
        Expr::Pipe(parts) if is_assign => parts.last().is_some_and(|last| {
            matches!(
                strip_parens(last),
                Expr::Slice { .. }
                    | Expr::Builtin(
                        B::Reverse | B::Sort | B::SortBy(_) | B::Unique | B::UniqueBy(_)
                    )
            ) || filters_items(last)
        }),
        Expr::Slice { .. } => true,
        Expr::Builtin(b) => {
            matches!(
                b,
                B::Reverse | B::Sort | B::SortBy(_) | B::Unique | B::UniqueBy(_)
            ) || filters_items(rhs)
        }
        _ => false,
    };
    moves.then_some(steps)
}

/// The static path of the array that stage `at` adds literal items after by rewriting it whole,
/// `P = P + [LITERALS]` or `P |= . + [LITERALS]`, where a later stage deletes inside `P` and none
/// copies or adds a node of the document (#5431).
///
/// The items stay where they are until the `del`, which the whole pipe read at once takes for part of
/// the rewrite. `P += [LITERALS]` is a write that [`chained_write_stages`] replays.
fn appended_then_deleted_path(stages: &[&Expr], at: usize) -> Option<Vec<PathStep>> {
    let (Expr::Assign { value: sum, .. } | Expr::Update { filter: sum, .. }) =
        strip_parens(stages[at])
    else {
        return None;
    };
    let (op, _, added) = arith_parts(sum)?;
    let added = strip_parens(added);
    if op != ArithOp::Add || !matches!(added, Expr::Array(_)) || !is_closed_literal(added) {
        return None;
    }
    let path = array_rewrite_target(stages[at])?;
    let deletes_inside = |stage: &&Expr| match strip_parens(stage) {
        Expr::Builtin(Builtin::Del(target)) => safe_del_paths(target).is_some_and(|paths| {
            paths
                .iter()
                .any(|steps| path_prefix_may_overlap(steps, &path))
        }),
        _ => false,
    };
    let applies = stages[at + 1..].iter().any(deletes_inside)
        && !stages.iter().any(|s| copies_node(s) || adds_nodes(s));
    applies.then_some(path)
}

/// Whether `stage` is a `del` of a path as long as one of `int_keys`. Those are the document's
/// paths, so once an array's items have moved they no longer say which key is an integer (#5431).
fn may_del_int_key(stage: &Expr, int_keys: &[Vec<OwnedValue>]) -> bool {
    if int_keys.is_empty() {
        return false;
    }
    let Expr::Builtin(Builtin::Del(path)) = strip_parens(stage) else {
        return false;
    };
    safe_del_paths(path).is_some_and(|paths| {
        paths
            .iter()
            .any(|steps| int_keys.iter().any(|key| key.len() == steps.len()))
    })
}

/// Split `expr` into top-level pipe stages (peeling only `Paren` and `Pipe`, never bindings or
/// `def`s), returning `Some` when a later stage performs a non-fresh wholesale write reading a
/// static path `P` that an earlier stage wrote or deleted strictly inside (#5431). In a pipe of
/// nothing but stages that [`keeps_items`] names, an earlier write of `P` itself or through its
/// `[]` does too, where the document holds an array at `P`, and so does such a write or
/// a `del` inside `P` before or after a stage that moved its items (`.arr |= reverse | .arr[0] = "z"`,
/// `.arr |= .[1:] | .arr += ["n"]`), or a stage that adds nodes, which may be such items, anywhere
/// (`.arr |= reverse | .n += .arr`). So does a `del` inside `P` after literal items were added to `P`
/// (`.arr = .arr + ["n"] | del(.arr[0])`), where no stage copies or adds a node of the document.
#[inline(never)]
pub(super) fn array_rewrite_pipe<'e>(
    expr: &'e Expr,
    pristine: &OwnedValue,
    pristine_tree: &CommentTree,
    int_keys: &[Vec<OwnedValue>],
) -> Option<Vec<&'e Expr>> {
    fn flat<'e>(expr: &'e Expr, out: &mut Vec<&'e Expr>) {
        match expr {
            Expr::Paren(inner) => flat(inner, out),
            Expr::Pipe(stages) => stages.iter().for_each(|s| flat(s, out)),
            _ => out.push(expr),
        }
    }
    let holds_array =
        |path: &[PathStep]| matches!(read_owned_at(pristine, path), Some(OwnedValue::Array(_)));
    let is_map_drop =
        |stage: &Expr| map_stage_drop_meta(stage).is_some_and(|(path, _)| holds_array(&path));
    let mistagged_rebuild = |stages: &[&Expr]| {
        tree_has_any_mistagged_spelling(pristine_tree)
            && !tree_has_anchor_or_alias(pristine_tree)
            && !has_unfollowed_write(expr)
            && stages.iter().any(|st| is_seq_rebuild_trigger(st))
    };
    if !matches!(strip_parens(expr), Expr::Pipe(_)) {
        return (!matches!(pristine_tree, CommentTree::Silent(_))
            && (is_map_drop(expr) || mistagged_rebuild(&[expr])))
        .then(|| vec![expr]);
    }
    let mut stages = Vec::new();
    flat(expr, &mut stages);
    if mistagged_rebuild(&stages) {
        return Some(stages);
    }
    let mut rewrites = Vec::new();
    for (i, stage) in stages.iter().enumerate().skip(1) {
        if let Some(path) = array_rewrite_target(stage) {
            rewrites.push((i, path));
        }
    }
    let moves: Vec<(usize, Vec<PathStep>)> = stages
        .iter()
        .enumerate()
        .filter_map(|(i, stage)| moved_items_path(stage).map(|path| (i, path)))
        .collect();
    let appends: Vec<Vec<PathStep>> = (0..stages.len())
        .filter_map(|at| appended_then_deleted_path(&stages, at))
        .collect();
    let has_map_drop = stages.iter().any(|s| is_map_drop(s));
    if rewrites.is_empty() && moves.is_empty() && appends.is_empty() && !has_map_drop {
        return None;
    }
    let overlaps = stages.iter().enumerate().any(|(j, stage)| {
        let Some(targets) = collect_write_targets(stage, (j == 0).then_some(pristine)) else {
            return false;
        };
        rewrites.iter().any(|(i, rewrite_path)| {
            j < *i
                && targets
                    .iter()
                    .any(|t| path_prefix_may_overlap(&t.path, rewrite_path))
        })
    });
    if overlaps {
        return Some(stages);
    }
    // A tree that says nothing has nothing to put on a wrong item.
    if matches!(pristine_tree, CommentTree::Silent(_)) || !stages.iter().all(|s| keeps_items(s)) {
        return None;
    }
    // `int_keys` does not say which key of a copy is an integer.
    let is_del = |stage: &&Expr| matches!(strip_parens(stage), Expr::Builtin(Builtin::Del(_)));
    if !int_keys.is_empty()
        && stages.iter().any(|s| copies_node(s) || adds_nodes(s))
        && stages.iter().any(is_del)
    {
        return None;
    }
    let writes_items = |stage: &Expr, path: &[PathStep]| {
        fan_out_write_steps(stage).is_some_and(|steps| path_prefix_may_overlap(&steps, path))
            || collect_write_targets(stage, None).is_some_and(|targets| {
                targets
                    .iter()
                    .any(|t| t.kind == WriteKind::Set && !t.fresh && t.path == path)
            })
    };
    let writes_inside = |stage: &Expr, path: &[PathStep]| {
        fan_out_write_steps(stage).is_some_and(|steps| path_prefix_may_overlap(&steps, path))
            || collect_write_targets(stage, None).is_some_and(|targets| {
                targets
                    .iter()
                    .any(|t| path_prefix_may_overlap(&t.path, path))
            })
    };
    let rewritten = rewrites.iter().any(|(i, path)| {
        holds_array(path) && stages[..*i].iter().any(|stage| writes_items(stage, path))
    });
    let moved = || {
        (has_map_drop
            || moves.iter().any(|(i, path)| {
                holds_array(path)
                    && stages.iter().enumerate().any(|(at, stage)| {
                        at != *i
                            && (writes_inside(stage, path)
                                || writes_items(stage, path)
                                || adds_nodes(stage))
                    })
            }))
            && !stages.iter().any(|stage| may_del_int_key(stage, int_keys))
    };
    let appended = || {
        appends.iter().any(|path| holds_array(path))
            && !stages.iter().any(|stage| may_del_int_key(stage, int_keys))
    };
    ((rewritten || moved() || appended()) && all_add_cleanly(&stages, pristine)).then_some(stages)
}

/// Whether `expr` starts with `P = [P[] | select(..)]` over an array and is a pipe that is matched a
/// stage at a time with that stage as it is written (#5431).
///
/// The passes otherwise read the first right side as the nodes it names (`[P[0], P[2]]`), which says
/// where each item was only until a later stage writes. Not where a stage is asked for its nodes: one
/// that fans out, or any in a document with mis-tagged text.
#[cold]
#[inline(never)]
pub(super) fn starts_by_filtering(
    expr: &Expr,
    pristine: &OwnedValue,
    tree: &CommentTree,
    int_keys: &[Vec<OwnedValue>],
) -> bool {
    let mut stages = Vec::new();
    flatten_plain_pipe(expr, &mut stages);
    let filtered = stages.first().and_then(|first| match strip_parens(first) {
        Expr::Assign { path, value } => {
            let mut steps = Vec::new();
            (static_path_steps(path, &mut steps) && collects_items(&steps, value)).then_some(steps)
        }
        _ => None,
    });
    filtered
        .is_some_and(|path| matches!(read_owned_at(pristine, &path), Some(OwnedValue::Array(_))))
        && stages
            .iter()
            .all(|stage| keeps_items(stage) && fan_out_write_steps(stage).is_none())
        && !tree_has_any_mistagged_spelling(tree)
        && array_rewrite_pipe(expr, pristine, tree, int_keys).is_some()
}

/// The mappings of a document that hold a `<<`, each by its path (`None` for a step into a sequence)
/// with the keys of its own that no source of the merge has. It has none where a source holds a `<<`
/// itself.
type OwnKeysBesideMerges<'m> = BTreeMap<Vec<Option<&'m str>>, BTreeSet<&'m str>>;

fn own_keys_beside_merges(merged_mappings: &[jq::MergedMapping]) -> OwnKeysBesideMerges<'_> {
    let mut found = OwnKeysBesideMerges::new();
    for merged in merged_mappings {
        let path: Vec<Option<&str>> = merged
            .mapping
            .iter()
            .map(|step| match step {
                OwnedValue::String(name) => Some(name.as_str()),
                _ => None,
            })
            .collect();
        let mut own = BTreeSet::new();
        let mut shared = BTreeSet::new();
        for slot in &merged.slots {
            match slot {
                jq::MergedSlot::Own(name) => {
                    if !own.insert(name.as_str()) {
                        shared.insert(name.as_str());
                    }
                }
                jq::MergedSlot::Merge(sources) => {
                    let keys = sources.iter().flat_map(|source| &source.keys);
                    shared.extend(keys.map(String::as_str));
                }
            }
        }
        own.retain(|key| !shared.contains(key));
        if merged.list_alias.is_some() || shared.contains("<<") || found.contains_key(&path) {
            own.clear();
        }
        found.insert(path, own);
    }
    found
}

/// Whether some stage of `expr` copies or adds a node of the document (#5431).
pub(super) fn brings_nodes(expr: &Expr) -> bool {
    let mut stages = Vec::new();
    flatten_pipe_stages(expr, &mut stages);
    stages.iter().any(|s| copies_node(s) || adds_nodes(s))
}

/// Whether each stage of `expr` is a write that [`keeps_items`] names, reads no node but the one it
/// writes, and writes or deletes only where no anchor, alias or `<<` of the document `tree` is of
/// reaches (#5431).
///
/// Such a pipe leaves all of those where they are and is redirected by none, so it is matched a stage
/// at a time as in a document without any. A path is followed down to the first step that may name an
/// item, whose place an earlier stage may have given to another: nothing below may hold a mark. In a
/// mapping with a `<<`, a key of its own that no source has is a node like any other
/// (`web: {<<: *base, ports: [..]}`), but for a `del` of the key, which the merge layout records.
///
/// It walks everything below each path, once for all the paths of a stage that lead to one array.
#[cold]
#[inline(never)]
pub(super) fn writes_clear_of_aliases(
    expr: &Expr,
    tree: &CommentTree,
    merged_mappings: &[jq::MergedMapping],
) -> bool {
    let merges = own_keys_beside_merges(merged_mappings);
    let clear_of_merges = |keys: &[&str], drops_key: bool| {
        let path: Vec<Option<&str>> = keys.iter().copied().map(Some).collect();
        // The paths that start with `path` sort from it on, one after the other.
        let holds_merge = merges
            .range(path.clone()..)
            .next()
            .is_some_and(|(mapping, _)| mapping.starts_with(&path));
        !holds_merge
            && keys.iter().enumerate().all(|(depth, key)| {
                merges
                    .get(&path[..depth])
                    .is_none_or(|own| own.contains(key) && !(drops_key && depth + 1 == keys.len()))
            })
    };
    let clear_of_marks = |keys: &[&str]| {
        let mut node = tree;
        for key in keys {
            if node.anchor_mark().is_some() || node.key_alias(key).is_some() {
                return false;
            }
            // A node that is not there yet, or that says nothing.
            let CommentTree::Object(_, fields, _) = node else {
                return true;
            };
            let Some(field) = fields.get(*key) else {
                return true;
            };
            node = field;
        }
        !tree_has_anchor_or_alias(node) && !holds_alias_mark(node)
    };
    let written = |stage: &Expr| -> Option<Vec<Vec<PathStep>>> {
        let path = match strip_parens(stage) {
            Expr::Builtin(Builtin::Del(path)) => return safe_del_paths(path),
            Expr::Assign { path, .. }
            | Expr::CompoundAssign { path, .. }
            | Expr::Update { path, .. } => path,
            _ => return None,
        };
        let mut steps = Vec::new();
        if static_path_steps(path, &mut steps) {
            return Some(vec![steps]);
        }
        fan_out_write_steps(stage).map(|steps| vec![steps])
    };
    let is_clear = |stage: &Expr| {
        let Some(paths) = written(stage) else {
            return false;
        };
        let deletes = matches!(strip_parens(stage), Expr::Builtin(_));
        // The keys down to the first step that may name an item, and whether the last is deleted.
        let regions: BTreeSet<(Vec<&str>, bool)> = paths
            .iter()
            .map(|steps| {
                let keys: Vec<&str> = steps
                    .iter()
                    .map_while(|step| match step {
                        PathStep::Key(key) if jq::yq_parse_int64(key).is_none() => {
                            Some(key.as_str())
                        }
                        _ => None,
                    })
                    .collect();
                let drops_key = deletes && keys.len() == steps.len();
                (keys, drops_key)
            })
            .collect();
        regions
            .iter()
            .all(|(keys, drops_key)| clear_of_merges(keys, *drops_key) && clear_of_marks(keys))
    };
    if brings_nodes(expr) {
        return false;
    }
    let mut stages = Vec::new();
    flatten_pipe_stages(expr, &mut stages);
    stages
        .iter()
        .all(|stage| keeps_items(stage) && is_clear(stage))
}

/// Build presentation trees for the `offset` elements prepended by `left` in `P = left + P` or
/// `P |= left + .` (#5431), along with whether `left` is a flow array and its line comment.
fn prepend_prefix_trees(
    left: &Expr,
    is_update: bool,
    steps: &[TreeStep<'_>],
    prefix_vals: &[OwnedValue],
    cur_val: &OwnedValue,
    cur_tree: &CommentTree,
) -> (Vec<CommentTree>, bool, Option<String>) {
    fn resolve<'a>(
        expr: &Expr,
        is_update: bool,
        steps: &[TreeStep<'a>],
        cur_val: &OwnedValue,
        buf: &'a mut Vec<PathStep>,
    ) -> Option<Vec<TreeStep<'a>>> {
        static_path_steps(expr, buf).then_some(())?;
        let base = if is_update {
            owned_value_at(cur_val, &meta_path_of(steps))?
        } else {
            cur_val
        };
        let tail = resolved_tree_steps(base, buf)?;
        Some(if is_update {
            [steps, &tail].concat()
        } else {
            tail
        })
    }
    let offset = prefix_vals.len();
    let left = strip_parens(left);
    let mut src_steps = Vec::new();
    if let Some(src_steps) = resolve(left, is_update, steps, cur_val, &mut src_steps) {
        let meta_path = meta_path_of(&src_steps);
        if let Some(OwnedValue::Array(src_items)) = owned_value_at(cur_val, &meta_path) {
            if src_items.len() == offset
                && src_items
                    .iter()
                    .zip(prefix_vals)
                    .all(|(s, r)| values_align_eq(s, r))
            {
                let src_node = comment_tree_at_path(cur_tree, &src_steps);
                let left_is_flow = src_node.is_some_and(|n| n.style() == "flow");
                let left_comment = src_node
                    .and_then(|n| n.meta().comment.clone())
                    .filter(|_| !matches!(left, Expr::Identity));
                let trees = (0..offset)
                    .map(|i| src_node.map_or_else(CommentTree::empty, |n| n.at_index(i).clone()))
                    .collect();
                return (trees, left_is_flow, left_comment);
            }
        }
    }
    if let Expr::Array(inner) = left {
        let items = array_literal_items(inner);
        if items.len() == offset {
            let trees = items
                .into_iter()
                .zip(prefix_vals)
                .map(|(item, exp)| {
                    let mut buf = Vec::new();
                    let Some((item_steps, mut node)) =
                        resolve(strip_parens(item), is_update, steps, cur_val, &mut buf).and_then(
                            |s| {
                                owned_value_at(cur_val, &meta_path_of(&s))
                                    .filter(|v| values_align_eq(v, exp))?;
                                comment_tree_at_path(cur_tree, &s).map(|n| (s, n.clone()))
                            },
                        )
                    else {
                        return CommentTree::empty();
                    };
                    if matches!(item_steps.last(), Some(TreeStep::Key(_))) {
                        *node.meta_mut() = node.meta().with_head_foot(Vec::new(), Vec::new());
                    }
                    node
                })
                .collect();
            return (trees, false, None);
        }
    }
    (vec![CommentTree::empty(); offset], false, None)
}

/// Shift tracked int-key mapping paths strictly inside the prepended array at `steps` (#5431).
fn shift_int_keys_for_prepend(
    live_int_keys: &mut [Vec<OwnedValue>],
    steps: &[TreeStep<'_>],
    offset: usize,
) {
    for entry in live_int_keys {
        let matches = entry.len() > steps.len()
            && steps.iter().zip(entry.iter()).all(|(p, e)| match (p, e) {
                (TreeStep::Key(k), OwnedValue::String(s)) => s.as_str() == *k,
                (TreeStep::Index(i), OwnedValue::Int(j)) => *j == *i as i64,
                _ => false,
            });
        if matches {
            if let OwnedValue::Int(slot) = &mut entry[steps.len()] {
                *slot += offset as i64;
            }
        }
    }
}

/// Exact reconciliation for an array prepend `P = EXPR + P` or `P |= EXPR + .` when `EXPR` holds
/// no writes: surviving elements shift right by `offset`, so duplicate values keep their own
/// presentation and deleted items' metadata is never resurrected (#5431).
#[cold]
#[inline(never)]
fn reconcile_array_prepend_at(
    stage: &Expr,
    cur_val: &OwnedValue,
    next_val: &OwnedValue,
    cur_tree: &mut CommentTree,
    live_int_keys: &mut [Vec<OwnedValue>],
) -> Option<()> {
    let (lhs_steps, left, is_update) = match strip_parens(stage) {
        Expr::Assign { path, value } => match strip_parens(value) {
            Expr::Arithmetic {
                op: ArithOp::Add,
                left,
                right,
                ..
            } if !holds_a_write(left) => {
                let mut lhs = Vec::new();
                let mut rhs = Vec::new();
                (static_path_steps(path, &mut lhs)
                    && static_path_steps(right, &mut rhs)
                    && lhs == rhs)
                    .then_some((lhs, left.as_ref(), false))?
            }
            _ => return None,
        },
        Expr::Update { path, filter } => match strip_parens(filter) {
            Expr::Arithmetic {
                op: ArithOp::Add,
                left,
                right,
                ..
            } if !holds_a_write(left) && matches!(strip_parens(right), Expr::Identity) => {
                let mut lhs = Vec::new();
                static_path_steps(path, &mut lhs).then_some((lhs, left.as_ref(), true))?
            }
            _ => return None,
        },
        _ => return None,
    };
    let steps = resolved_tree_steps(cur_val, &lhs_steps)?;
    let meta_path = meta_path_of(&steps);
    let (Some(OwnedValue::Array(p_items)), Some(OwnedValue::Array(r_items))) = (
        owned_value_at(cur_val, &meta_path),
        owned_value_at(next_val, &meta_path),
    ) else {
        return None;
    };
    let offset = r_items.len().checked_sub(p_items.len()).filter(|&o| {
        r_items[o..]
            .iter()
            .zip(p_items)
            .all(|(r, p)| values_align_eq(r, p))
    })?;
    let pref = &r_items[..offset];
    let (mut items, left_is_flow, left_comment) =
        prepend_prefix_trees(left, is_update, &steps, pref, cur_val, cur_tree);
    let old_node = comment_tree_at_path_mut(cur_tree, &steps)?;
    let mut own_meta = grown_container_meta(
        old_node.meta(),
        p_items.is_empty() && !r_items.is_empty() && !left_is_flow,
    );
    if left_is_flow {
        own_meta = own_meta.with_style("flow");
    }
    if let Some(comment) = left_comment {
        own_meta.comment = Some(comment);
    }
    items.reserve(p_items.len());
    for j in 0..p_items.len() {
        items.push(old_node.at_index(j).clone());
    }
    *old_node = CommentTree::array(own_meta, items);
    if offset > 0 && !live_int_keys.is_empty() {
        shift_int_keys_for_prepend(live_int_keys, &steps, offset);
    }
    Some(())
}

/// Exact reconciliation for `P |= map(f)` / `P = (P | map(f))` where `f` is a comment-dropping
/// string builtin (`upcase`, `downcase`, `trim`, `sub`) (#5431).
#[cold]
#[inline(never)]
fn reconcile_map_elem_meta_at(
    stage: &Expr,
    cur_val: &OwnedValue,
    next_val: &OwnedValue,
    cur_tree: &mut CommentTree,
) -> Option<()> {
    let (lhs_steps, kind) = map_stage_drop_meta(stage)?;
    let steps = resolved_tree_steps(cur_val, &lhs_steps)?;
    let meta_path = meta_path_of(&steps);
    let p_len = owned_value_at(cur_val, &meta_path)?.as_array()?.len();
    let r_len = owned_value_at(next_val, &meta_path)?.as_array()?.len();
    let old_node = comment_tree_at_path_mut(cur_tree, &steps).filter(|_| p_len == r_len)?;
    let items: Vec<CommentTree> = (0..p_len)
        .map(|j| match kind {
            MapDropKind::KeepStyleAndTag => {
                let old_meta = old_node.at_index(j).meta();
                CommentTree::leaf(
                    NodeMeta::empty()
                        .with_style(old_meta.style)
                        .with_tag(old_meta.tag().map(str::to_string)),
                )
            }
            MapDropKind::DropAll => CommentTree::empty(),
        })
        .collect();
    *old_node = CommentTree::array(old_node.meta().clone(), items);
    Some(())
}

/// Exact-provenance sequence rebuild operation on a static non-negative path (#9215).
pub(super) enum SeqRebuildOp<'e> {
    Sub(&'e Expr, bool),
    Sort(Option<&'e Expr>),
    Unique(Option<&'e Expr>),
    Shape(ArrayWriteShape),
    Filter(&'e Expr),
    MapWrite(&'e Expr),
}

fn peel_id_pipe(mut expr: &Expr) -> &Expr {
    while let Expr::Paren(inner) | Expr::Optional(inner) = expr {
        expr = inner;
    }
    if let Expr::Pipe(st) = expr {
        let mut it = st
            .iter()
            .filter(|el| !matches!(strip_parens(el), Expr::Identity));
        if let (Some(only), None) = (it.next(), it.next()) {
            return peel_id_pipe(only);
        }
    }
    expr
}

/// The stages of `expr`, out of their parentheses and nested pipes, without the `.` among them.
fn pipe_parts<'e>(expr: &'e Expr, out: &mut Vec<&'e Expr>) {
    match peel_id_pipe(expr) {
        Expr::Identity => {}
        Expr::Pipe(stages) => stages.iter().for_each(|stage| pipe_parts(stage, out)),
        part => out.push(part),
    }
}

fn nonneg_steps(expr: &Expr) -> Option<Vec<TreeStep<'_>>> {
    let expr = peel_id_pipe(expr);
    matches!(expr, Expr::Identity)
        .then(Vec::new)
        .or_else(|| static_nav_steps(expr))
}

fn arith_parts(expr: &Expr) -> Option<(ArithOp, &Expr, &Expr)> {
    match strip_parens(expr) {
        Expr::Arithmetic {
            op, left, right, ..
        } => Some((*op, left, right)),
        _ => None,
    }
}

/// One step of a sequence rebuild whose input, `.`, is the sequence itself.
fn classify_seq_op(op: &Expr) -> Option<SeqRebuildOp<'_>> {
    use {Builtin as B, Expr as E, SeqRebuildOp as Op};
    let op = peel_id_pipe(op);
    let pure =
        |ex: &Expr| !holds_a_write(ex) && !rereads_differently(ex) && !jq::needs_path_context(ex);
    match op {
        E::Builtin(B::Sort) => Some(Op::Sort(None)),
        E::Builtin(B::SortBy(kf)) if pure(kf) => Some(Op::Sort(Some(kf))),
        E::Builtin(B::Unique) => Some(Op::Unique(None)),
        E::Builtin(B::UniqueBy(kf)) if pure(kf) => Some(Op::Unique(Some(kf))),
        E::Builtin(B::Map(inner)) => match peel_id_pipe(inner) {
            E::Builtin(B::Select(cond)) if filters_items(op) => Some(Op::Filter(cond)),
            body if is_write_chain(body)
                && !has_unfollowed_write(body)
                && !may_move_items(body)
                && !rereads_differently(body)
                && !jq::needs_path_context(body) =>
            {
                Some(Op::MapWrite(body))
            }
            _ => None,
        },
        _ => match arith_parts(op) {
            Some((ArithOp::Sub, left, right))
                if matches!(peel_id_pipe(left), E::Identity) && pure(right) =>
            {
                Some(Op::Sub(right, false))
            }
            _ => Some(ArrayWriteShape::of_reshape(op))
                .filter(ArrayWriteShape::is_reshape)
                .map(Op::Shape),
        },
    }
}

/// `parts` as steps that each rebuild the sequence the one before made (`sort | reverse`). An
/// in-place `map` is followed only on its own.
fn classify_seq_ops<'e>(parts: &[&'e Expr]) -> Option<Vec<SeqRebuildOp<'e>>> {
    let ops: Vec<_> = parts
        .iter()
        .map(|&part| classify_seq_op(part))
        .collect::<Option<_>>()?;
    let followed = match ops.as_slice() {
        [] => false,
        [_] => true,
        many => !many
            .iter()
            .any(|op| matches!(op, SeqRebuildOp::MapWrite(_))),
    };
    followed.then_some(ops)
}

/// The path a sequence rebuild writes, the path it reads, and its steps in turn.
type SeqStage<'e> = (Vec<TreeStep<'e>>, Vec<TreeStep<'e>>, Vec<SeqRebuildOp<'e>>);

/// The path a right side reads a sequence at, and the steps it rebuilds that sequence by.
pub(super) type SeqCopy<'e> = (Vec<TreeStep<'e>>, Vec<SeqRebuildOp<'e>>);

/// `value` as a sequence it reads and rebuilds: `.d | sort | reverse`, `.d[1:]`, `.d - [5]`.
pub(super) fn classify_seq_copy(value: &Expr) -> Option<SeqCopy<'_>> {
    let value = strip_parens(value);
    if matches!(value, Expr::Pipe(_)) {
        let (mut parts, mut src) = (Vec::new(), Vec::new());
        pipe_parts(value, &mut parts);
        let first = parts
            .iter()
            .position(|&part| !push_static_nav_steps(part, None, &mut src))?;
        return Some((src, classify_seq_ops(&parts[first..])?));
    }
    match arith_parts(value)? {
        (ArithOp::Sub, left, right) if !holds_a_write(right) && !rereads_differently(right) => {
            Some((nonneg_steps(left)?, vec![SeqRebuildOp::Sub(right, true)]))
        }
        _ => None,
    }
}

/// The path a right side reads a mapping or sequence at, and the stages that select or edit its
/// members.
pub(super) type MemberCopy<'e> = (Vec<TreeStep<'e>>, Vec<&'e Expr>);

/// `value` as a node it reads below the root and the stages after it, whose result holds the node's
/// own members (#6933): `omit`, `pick`, `del` and `with_entries` (`.m | omit(["x"])`,
/// `.m | with_entries(select(.key != "x"))`), a scalar write (`.m | .x = 9`), and a `+` or `*` whose
/// left operand is the node (`.m | . * {"x": 9}`).
pub(super) fn classify_member_copy(value: &Expr) -> Option<MemberCopy<'_>> {
    let (mut stages, mut src) = (Vec::new(), Vec::new());
    pipe_parts(value, &mut stages);
    let first = stages
        .iter()
        .position(|&stage| !push_static_nav_steps(stage, None, &mut src))?;
    stages.drain(..first);
    let keeps_members = |stage: &Expr| match stage {
        Expr::Builtin(Builtin::Omit(_) | Builtin::Pick(_) | Builtin::Del(_)) => {
            reshape_presentation::supported(stage)
        }
        // Its body is any filter: one that reads a file or the environment is not replayed.
        Expr::Builtin(Builtin::WithEntries(_)) => reshape_presentation::pure_tail_stage(stage),
        _ => writes_inside_node(stage) || merges_into_input(stage),
    };
    (!src.is_empty() && stages.iter().all(|&stage| keeps_members(stage))).then_some((src, stages))
}

/// Whether `stage` is a `+` or `*` chain that starts from its input: `. * {"x": 9}`, `. + ["a"]`.
fn merges_into_input(stage: &Expr) -> bool {
    let mut first = strip_parens(stage);
    while let Expr::Arithmetic { left, .. } = first {
        first = strip_parens(left);
    }
    matches!(first, Expr::Identity) && is_assign_merge_rhs(stage)
}

/// Whether `src` reaches its node in `nodes` through an alias, or is one: such a node holds no child.
fn reads_through_alias(nodes: &CommentTree, src: &[TreeStep<'_>]) -> bool {
    (0..=src.len()).any(|depth| {
        comment_tree_at_path(nodes, &src[..depth]).is_some_and(|at| at.alias_name().is_some())
    })
}

/// What the stages of `copy` leave of the node it reads in `doc`, each member with its own node
/// (#6933). `None` for a read through an alias, for mis-tagged scalars, which [`rebuilt_copy`]
/// leaves too, and for a mapping that repeats a key. `None` too for a write or a merge of a node
/// that holds an anchor or an alias, through which either reaches other nodes.
#[cold]
#[inline(never)]
pub(super) fn members_copy(
    (src, stages): &MemberCopy<'_>,
    doc: &OwnedValue,
    nodes: &CommentTree,
) -> Option<ResultWithComments> {
    let held = owned_value_at(doc, &meta_path_of(src))?;
    let node = comment_tree_at_path(nodes, src)?;
    let followed = match held {
        OwnedValue::Object(members) => !members.has_shadows(),
        OwnedValue::Array(_) => true,
        _ => false,
    };
    if !followed || reads_through_alias(nodes, src) || tree_has_any_mistagged_spelling(node) {
        return None;
    }
    let edits_values = |stage: &&Expr| !matches!(stage, Expr::Builtin(_));
    if stages.iter().any(edits_values) && tree_has_anchor_or_alias(node) {
        return None;
    }
    stages
        .iter()
        .try_fold((held.clone(), node.clone()), |left, stage| {
            reshape_presentation::trace(stage, &left)
        })
}

/// The one value `expr` answers for `input`.
fn eval_single(input: &OwnedValue, expr: &Expr) -> Option<OwnedValue> {
    <[OwnedValue; 1]>::try_from(evaluate_input_quiet(input, expr)?)
        .ok()
        .map(|[out]| out)
}

/// The item of `vals` that each one of the sequence `op` makes was, `None` for the `null` of a
/// missing index. `doc` is the document around the sequence. An in-place `map` moves no item.
fn seq_op_picks(
    op: &SeqRebuildOp<'_>,
    vals: &[OwnedValue],
    doc: &OwnedValue,
) -> Option<Vec<Option<usize>>> {
    let ids = match op {
        SeqRebuildOp::Sub(rhs, on_root) => {
            let taken = if *on_root {
                eval_single(doc, rhs)?
            } else {
                eval_single(&OwnedValue::Array(vals.to_vec().into()), rhs)?
            };
            jq::yq_array_sub_indices(vals, taken.as_array()?)
        }
        SeqRebuildOp::Sort(kf) => jq::yq_sort_permutation(vals, *kf)?,
        SeqRebuildOp::Unique(kf) => jq::yq_unique_indices(vals, *kf)?,
        SeqRebuildOp::Filter(cond) => {
            let mut keep = Vec::with_capacity(vals.len());
            for (ix, item) in vals.iter().enumerate() {
                if eval_single(item, cond)?.is_truthy() {
                    keep.push(ix);
                }
            }
            keep
        }
        SeqRebuildOp::Shape(shape) => return shape.sources(vals.len()),
        SeqRebuildOp::MapWrite(_) => return None,
    };
    Some(ids.into_iter().map(Some).collect())
}

/// The values and the nodes that `picks` names.
fn picked_items(
    picks: &[Option<usize>],
    vals: &[OwnedValue],
    items: &[CommentTree],
) -> (Vec<OwnedValue>, Vec<CommentTree>) {
    picks
        .iter()
        .map(|pick| {
            pick.map_or_else(
                || (OwnedValue::Null, CommentTree::empty()),
                |ix| (vals[ix].clone(), items[ix].clone()),
            )
        })
        .unzip()
}

/// The sequence `copy` makes of the one it reads in `doc`, each item with its own node (#6933).
///
/// yq's `sort`, `reverse`, `unique` and `-` keep the source's style and comment, and a slice or a
/// list of indexes makes a new sequence. `None` for a read through an alias, whose node holds no
/// item, for a `map`, for mis-tagged scalars, whose text [`reconcile_seq_at`] follows, and for a
/// `sort` of nulls spelled in several ways, whose order the values do not tell.
#[cold]
#[inline(never)]
pub(super) fn rebuilt_copy(
    (src, ops): &SeqCopy<'_>,
    doc: &OwnedValue,
    nodes: &CommentTree,
) -> Option<ResultWithComments> {
    let mut vals = owned_value_at(doc, &meta_path_of(src))?
        .as_array()?
        .to_vec();
    let node = comment_tree_at_path(nodes, src)?;
    let sorts = ops.iter().any(|op| matches!(op, SeqRebuildOp::Sort(_)));
    if reads_through_alias(nodes, src)
        || tree_has_any_mistagged_spelling(node)
        || (sorts && tree_null_spellings(node) != (false, false))
    {
        return None;
    }
    let mut items: Vec<CommentTree> = (0..vals.len())
        .map(|ix| node.at_index(ix).clone())
        .collect();
    let mut meta = node.meta().clone();
    let mut is_new = false;
    for op in ops {
        match op {
            SeqRebuildOp::Sub(..) | SeqRebuildOp::Sort(_) => {}
            // These reset the tag, which prints only where the source's own was written.
            SeqRebuildOp::Unique(_) | SeqRebuildOp::Shape(ArrayWriteShape::Reverses) => {
                if meta.tag().is_some() {
                    meta = meta.with_tag((!is_new).then(|| "!!seq".to_string()));
                }
            }
            SeqRebuildOp::Shape(shape) => {
                let sliced = matches!(shape, ArrayWriteShape::Slices(..));
                let tag = meta.tag().filter(|tag| sliced && is_custom_tag(tag));
                meta = NodeMeta::empty().with_tag(tag.map(str::to_string));
                is_new = true;
            }
            SeqRebuildOp::Filter(_) | SeqRebuildOp::MapWrite(_) => return None,
        }
        let picks = seq_op_picks(op, &vals, doc)?;
        (vals, items) = picked_items(&picks, &vals, &items);
    }
    Some((
        OwnedValue::Array(vals.into()),
        CommentTree::array(meta, items),
    ))
}

fn classify_seq_stage(stage: &Expr) -> Option<SeqStage<'_>> {
    use {Expr as E, SeqRebuildOp as Op};
    let safe_rhs = |ex: &Expr| !holds_a_write(ex) && !rereads_differently(ex);
    match strip_parens(stage) {
        E::CompoundAssign { path, op, value } if *op == AssignOp::Sub && safe_rhs(value) => {
            let dst = nonneg_steps(path)?;
            Some((dst.clone(), dst, vec![Op::Sub(value, true)]))
        }
        E::Update { path, filter } => {
            let dst = nonneg_steps(path)?;
            let mut parts = Vec::new();
            pipe_parts(filter, &mut parts);
            Some((dst.clone(), dst, classify_seq_ops(&parts)?))
        }
        E::Assign { path, value } => {
            let dst = nonneg_steps(path)?;
            if matches!(strip_parens(value), E::Array(_)) {
                return Some(ArrayWriteShape::of_self_reshape(path, value))
                    .filter(ArrayWriteShape::is_reshape)
                    .map(|sh| (dst.clone(), dst, vec![Op::Shape(sh)]));
            }
            let (src, ops) = classify_seq_copy(value)?;
            Some((dst, src, ops))
        }
        _ => None,
    }
}

fn is_seq_rebuild_trigger(stage: &Expr) -> bool {
    if classify_seq_stage(stage).is_some() {
        return true;
    }
    let (path, val, upd) = match strip_parens(stage) {
        Expr::Assign { path, value } => (path, value, false),
        Expr::Update { path, filter } => (path, filter, true),
        _ => return false,
    };
    let Some((ArithOp::Add, left, right)) = arith_parts(val) else {
        return false;
    };
    !holds_a_write(left)
        && !rereads_differently(left)
        && (!upd || !jq::needs_path_context(left))
        && nonneg_steps(path).is_some_and(|dst| {
            (upd && matches!(peel_id_pipe(right), Expr::Identity))
                || (!upd && nonneg_steps(right) == Some(dst))
        })
}

/// Exact element-provenance reconciliation for a rebuilt/reordered sequence stage (#9215).
#[cold]
#[inline(never)]
fn reconcile_seq_at(
    stage: &Expr,
    cur_val: &OwnedValue,
    next_val: &OwnedValue,
    cur_tree: &mut CommentTree,
    live_int_keys: &[Vec<OwnedValue>],
) -> Option<()> {
    let (dst, src, ops) = classify_seq_stage(stage)?;
    let (src_meta, dst_meta) = (meta_path_of(&src), meta_path_of(&dst));
    let pre = owned_value_at(cur_val, &src_meta)?.as_array()?;
    let res = owned_value_at(next_val, &dst_meta)?.as_array()?;
    let anc_ok = (1..dst.len()).all(|dep| {
        owned_value_at(cur_val, &meta_path_of(&dst[..dep]))
            .is_none_or(|val| matches!(val, OwnedValue::Object(_) | OwnedValue::Array(_)))
    });
    let int_hit = live_int_keys.iter().any(|en| {
        en.len() > dst.len()
            && dst.iter().zip(en).all(|pair| match pair {
                (TreeStep::Key(nm), OwnedValue::String(tx)) => tx.as_str() == *nm,
                (TreeStep::Index(ix), OwnedValue::Int(num)) => *num == *ix as i64,
                _ => false,
            })
    });
    (anc_ok && !int_hit).then_some(())?;
    let src_node = comment_tree_at_path(cur_tree, &src)?;
    let src_own = src_node.meta().clone();
    let mut items: Vec<CommentTree> = (0..pre.len())
        .map(|ix| src_node.at_index(ix).clone())
        .collect();
    let mut vals = std::borrow::Cow::Borrowed(pre);
    let lone_op = ops.len() == 1;
    let mut src_flow = src_own.style == "flow";
    for op in ops {
        match &op {
            SeqRebuildOp::Sort(kf) => {
                let has_null = |item: &&OwnedValue| match kf {
                    None => item.is_null(),
                    Some(ex) => evaluate_input_quiet(item, ex)
                        .is_some_and(|ks| ks.iter().any(OwnedValue::is_null)),
                };
                let (untagged_null, explicit_null) = items
                    .iter()
                    .map(tree_null_spellings)
                    .fold((false, false), |acc, it| (acc.0 || it.0, acc.1 || it.1));
                if (untagged_null || explicit_null) && vals.iter().filter(has_null).count() >= 2 {
                    if untagged_null {
                        return None;
                    }
                    items.iter_mut().for_each(drop_tagged_text);
                }
            }
            SeqRebuildOp::Shape(shape) => src_flow &= matches!(shape, ArrayWriteShape::Reverses),
            SeqRebuildOp::MapWrite(body) => {
                (vals.len() == res.len()).then_some(())?;
                let mut built = Vec::with_capacity(vals.len());
                for ((pv, pt), rv) in vals.iter().zip(&items).zip(res) {
                    values_align_eq(&eval_single(pv, body)?, rv).then_some(())?;
                    let mut el =
                        reconcile_presentation(pv, pt, rv, &collect_write_targets(body, Some(pv))?);
                    propagate_assign_copied_presentation(body, rv, pv, pt, &mut el);
                    drop_replaced_tagged_text(body, body, Some(pv), &mut el);
                    propagate_assign_spellings(body, body, rv, pv, pt, &mut el);
                    built.push(el);
                }
                items = built;
                vals = std::borrow::Cow::Borrowed(res);
                continue;
            }
            _ => {}
        }
        let picks = seq_op_picks(&op, &vals, cur_val)?;
        let (next, nodes) = picked_items(&picks, &vals, &items);
        items = nodes;
        vals = std::borrow::Cow::Owned(next);
    }
    let aligned = |(held, now): (&OwnedValue, &OwnedValue)| values_align_eq(held, now);
    (vals.len() == res.len() && vals.iter().zip(res).all(aligned)).then_some(())?;
    let own_meta = if dst == src {
        grown_container_meta(&src_own, pre.is_empty() && !res.is_empty())
    } else {
        let held = comment_tree_at_path(cur_tree, &dst);
        let was_array = matches!(owned_value_at(cur_val, &dst_meta), Some(OwnedValue::Array(ar)) if !ar.is_empty());
        let dst_flow = was_array && held.is_some_and(|nd| nd.style() == "flow");
        let flow = dst_flow || src_flow;
        // A sequence written over keeps its own comments and tag, as in yq. Over anything else that
        // says something, a rebuild of several steps is left to the whole-document reconcile.
        let base = match held {
            Some(nd) if was_array && flow == dst_flow => nd.meta().clone(),
            _ if lone_op || (!was_array && held.is_none_or(is_silent_tree)) => NodeMeta::empty(),
            _ => return None,
        };
        base.with_style(if flow { "flow" } else { "" })
    };
    *comment_tree_at_path_or_create_mut(cur_tree, &dst)? = CommentTree::array(own_meta, items);
    rederive_key_entry(cur_tree, &dst, false);
    Some(())
}

/// Whether `stage` is an append of new items: `P += [x]`, `P |= . + [x]` or `P = P + [x]`.
fn appends_items(stage: &Expr) -> bool {
    append_path(stage).is_some()
        || matches!(
            strip_parens(stage),
            Expr::Assign { path, value }
                if matches!(
                    arith_parts(value),
                    Some((ArithOp::Add, left, right))
                        if strip_parens(left) == strip_parens(path)
                            && matches!(strip_parens(right), Expr::Array(_))
                )
        )
}

/// Whether `stages`, more than one, hold a `del` that may move a sequence's items or an append, each
/// of which keeps the text of every mis-tagged scalar it leaves only when it is reconciled on its own
/// (#9215). Not beside a metadata write or a `sort_keys`, which other passes read as one filter.
fn moves_or_appends_items(stages: &[&Expr]) -> bool {
    let is_del = |stage: &Expr| matches!(strip_parens(stage), Expr::Builtin(Builtin::Del(_)));
    stages.len() > 1
        && stages.iter().all(|stage| {
            count_meta_assigns(stage) == 0
                && !jq::walk::contains_builtin(stage, |b| matches!(b, Builtin::SortKeys(_)))
                && (is_del(stage) || !may_move_items(stage))
        })
        && stages
            .iter()
            .any(|stage| (is_del(stage) && may_move_items(stage)) || appends_items(stage))
}

/// The stages of `expr` where it is a pipe that [`moves_or_appends_items`] names, over a document with
/// mis-tagged scalars and no anchor or alias: `.n += 1 | del(.d[0])`, `.n = 1 | .d += [6]` (#9215).
/// Read as one filter, the `del` leaves no path that names the same node before and after it, so all
/// the document's text was given up, and the append replaced its sequence.
#[cold]
#[inline(never)]
pub(super) fn tagged_text_pipe<'e>(expr: &'e Expr, tree: &CommentTree) -> Option<Vec<&'e Expr>> {
    if !matches!(strip_parens(expr), Expr::Pipe(_))
        || !tree_has_any_mistagged_spelling(tree)
        || tree_has_anchor_or_alias(tree)
        || has_unfollowed_write(expr)
        || rereads_differently(expr)
    {
        return None;
    }
    let mut stages = Vec::new();
    flatten_plain_pipe(expr, &mut stages);
    moves_or_appends_items(&stages).then_some(stages)
}

/// Reconcile a pipe that modifies or deletes elements inside an array before rewriting that array
/// whole, or after moving its items (#5431), evaluating and reconciling one stage at a time so
/// modified elements keep their own metadata and deleted elements' metadata is dropped before the
/// rewrite runs. A pipe that [`tagged_text_pipe`] names needs no rewrite in it. Declines with `None`
/// if any stage emits != 1 value, fails, or diverges from `result_value`.
#[cold]
#[inline(never)]
pub(super) fn reconcile_array_rewrites_by_stage(
    pristine_value: &OwnedValue,
    pristine_tree: &CommentTree,
    result_value: &OwnedValue,
    stages: &[&Expr],
    keep_flow: &[KeepFlowWindow],
    int_keys: &[Vec<OwnedValue>],
) -> Option<CommentTree> {
    // A root that ends empty has no item to match, and a stage that writes to one emptied before it
    // moves its line comment.
    if matches!(result_value, OwnedValue::Array(items) if items.is_empty()) {
        return None;
    }
    let exact_seq_rebuilds = tree_has_any_mistagged_spelling(pristine_tree);
    let mut cur_val = pristine_value.clone();
    let mut cur_tree = pristine_tree.clone();
    let mut live_int_keys: Vec<Vec<OwnedValue>> = int_keys.to_vec();
    let mut saw_array_rewrite = exact_seq_rebuilds && moves_or_appends_items(stages);
    let all_keep_items = stages.iter().all(|s| keeps_items(s));
    let mut was_flow = vec![false; keep_flow.len()];
    let non_empty_array = |v: &OwnedValue, p: &[PathStep]| matches!(read_owned_at(v, p), Some(OwnedValue::Array(items)) if !items.is_empty());
    for (idx, stage) in stages.iter().enumerate() {
        for (slot, w) in keep_flow.iter().enumerate() {
            if w.first_stage == idx && non_empty_array(&cur_val, &w.path) {
                was_flow[slot] = resolved_tree_steps(&cur_val, &w.path)
                    .and_then(|s| comment_tree_at_path(&cur_tree, &s))
                    .is_some_and(|n| n.style() == "flow");
            }
        }
        let [next_val] =
            <[OwnedValue; 1]>::try_from(evaluate_input_quiet(&cur_val, stage)?).ok()?;
        if !saw_array_rewrite {
            let rewritten = if idx > 0 {
                array_rewrite_target(stage)
            } else {
                None
            };
            let moved = || {
                moved_items_path(stage)
                    .or_else(|| appended_then_deleted_path(stages, idx))
                    .filter(|_| all_keep_items)
            };
            saw_array_rewrite = rewritten.or_else(moved).is_some_and(|path| {
                matches!(read_owned_at(&cur_val, &path), Some(OwnedValue::Array(_)))
            });
        }
        let mapped =
            reconcile_map_elem_meta_at(stage, &cur_val, &next_val, &mut cur_tree).is_some();
        let prepended = !mapped
            && reconcile_array_prepend_at(
                stage,
                &cur_val,
                &next_val,
                &mut cur_tree,
                &mut live_int_keys,
            )
            .is_some();
        let rebuilt = !mapped
            && !prepended
            && exact_seq_rebuilds
            && reconcile_seq_at(stage, &cur_val, &next_val, &mut cur_tree, &live_int_keys)
                .is_some();
        saw_array_rewrite |= mapped || prepended || rebuilt;
        if !mapped && !prepended && !rebuilt {
            let stage_targets = collect_write_targets_with_aliases_and_int_keys(
                stage,
                Some(&cur_val),
                &[],
                &live_int_keys,
            )
            .or_else(|| {
                let steps = fan_out_write_steps(stage)?;
                (all_keep_items && writes_scalars_in_place(Some(&cur_val), Some(&next_val), &steps))
                    .then(Vec::new)
            })?;
            let mut next_tree =
                reconcile_presentation(&cur_val, &cur_tree, &next_val, &stage_targets);
            mark_string_keys(&cur_val, &next_val, &mut next_tree, &stage_targets, || true);
            propagate_assign_copied_presentation(
                stage,
                &next_val,
                &cur_val,
                &cur_tree,
                &mut next_tree,
            );
            if !propagate_appended_copy_presentation(
                stage,
                &next_val,
                &cur_val,
                &cur_tree,
                &mut next_tree,
            ) {
                drop_replaced_tagged_text(stage, stage, Some(&cur_val), &mut next_tree);
                propagate_assign_spellings(
                    stage,
                    stage,
                    &next_val,
                    &cur_val,
                    &cur_tree,
                    &mut next_tree,
                );
            }
            if !live_int_keys.is_empty() {
                let ops: Vec<(&[PathStep], WriteKind, bool)> = stage_targets
                    .iter()
                    .map(|t| (t.path.as_slice(), t.kind, t.fresh || t.copies))
                    .collect();
                advance_live_int_keys(&ops, &mut live_int_keys);
            }
            cur_tree = next_tree;
        }
        cur_val = next_val;
        for (slot, w) in keep_flow.iter().enumerate() {
            if w.last_stage == idx && was_flow[slot] && non_empty_array(&cur_val, &w.path) {
                if let Some(n) = resolved_tree_steps(&cur_val, &w.path)
                    .and_then(|s| comment_tree_at_path_mut(&mut cur_tree, &s))
                {
                    *n.meta_mut() = n.meta().with_style("flow");
                }
            }
        }
    }
    (saw_array_rewrite && values_align_eq(&cur_val, result_value)).then_some(cur_tree)
}

/// Sync scalar spellings and mis-tagged text for one replayed [`ChainStage`] (#9215).
#[cold]
#[inline(never)]
fn sync_staged_stage_spellings(
    stage: &ChainStage<'_>,
    copy_state: Option<(bool, Option<&NodeMeta>)>,
    value: &OwnedValue,
    next: &OwnedValue,
    tree: &mut CommentTree,
) {
    let (dst_path, op, rhs) = match (stage, copy_state) {
        (
            ChainStage::Copy(dst_path, src_path, _)
            | ChainStage::AddSubCopy(dst_path, _, src_path, _),
            Some((copied_target, src_leaf_meta)),
        ) => {
            if let Some(dst_steps) = resolved_tree_steps(next, dst_path)
                .filter(|d| resolved_tree_steps(value, src_path).as_deref() != Some(d.as_slice()))
            {
                if let (Some(written), Some(node)) = (
                    owned_value_at(next, &meta_path_of(&dst_steps)),
                    comment_tree_at_path_or_create_mut(tree, &dst_steps),
                ) {
                    if let node @ CommentTree::Leaf(_) = node {
                        let spelling = src_leaf_meta.and_then(|meta| {
                            meta.spelling()
                                .filter(|s| spelling_names_value(s, written))
                                .or_else(|| tagged_spelling(meta, written))
                                .map(str::to_string)
                        });
                        if node.meta().spelling() != spelling.as_deref() {
                            let meta = node.meta().with_spelling(spelling);
                            *node.meta_mut() = meta;
                        }
                    } else if !copied_target {
                        drop_tagged_text(node);
                    }
                }
            }
            return;
        }
        (ChainStage::Add(dst_path, literal, _), _) => (dst_path, &AssignOp::Add, Some(literal)),
        (ChainStage::AddSubCopy(dst_path, op, src_path, _), _) => {
            (dst_path, op, read_owned_at(value, src_path))
        }
        _ => return,
    };
    if let Some(node) =
        resolved_tree_steps(next, dst_path).and_then(|steps| comment_tree_at_path_mut(tree, &steps))
    {
        match (op, read_owned_at(value, dst_path), rhs, node) {
            (AssignOp::Add, Some(OwnedValue::Array(_)), _, CommentTree::Array(..)) => {}
            (
                AssignOp::Add,
                Some(OwnedValue::Object(_)),
                Some(OwnedValue::Object(added)),
                CommentTree::Object(_, fields, _),
            ) => added.keys().for_each(|k| {
                if let Some(field) = fields.get_mut(k) {
                    drop_tagged_text(field);
                }
            }),
            (_, _, _, node) => drop_tagged_text(node),
        }
    }
}

/// [`reconcile_presentation`] for one stage of a chain, in place: only the node at `path` when the
/// stage wrote over a node already there (a write changes nothing outside it), reconciled at its
/// own depth so it is not taken for a document root, and the whole document otherwise (a key or
/// item the write added, a `del`, a node whose tree has no member trees).
fn reconcile_stage_in_place(
    value: &OwnedValue,
    tree: &mut CommentTree,
    next: &OwnedValue,
    targets: &[WriteTarget],
    path: Option<&[PathStep]>,
) {
    let spliced = path.filter(|path| !path.is_empty()).and_then(|path| {
        let steps = resolved_tree_steps(value, path)?;
        let old = owned_value_at(value, &meta_path_of(&steps))?;
        let new = owned_value_at(next, &meta_path_of(&steps))?;
        let node = comment_tree_at_path_mut(tree, &steps)?;
        let relative: Vec<RelTarget<'_>> = targets
            .iter()
            .map(|t| {
                let rest = t
                    .path
                    .get(path.len()..)
                    .filter(|_| t.path.starts_with(path))?;
                Some((rest, t.kind, t.fresh, t.copies, &t.array_shape, t.stage))
            })
            .collect::<Option<_>>()?;
        *node = reconcile_presentation_at_depth(old, node, new, &relative, steps.len(), false);
        let copied = targets.iter().any(|t| t.copies);
        rederive_key_entry(tree, &steps, copied && is_absent_null(new));
        Some(())
    });
    if spliced.is_none() {
        *tree = reconcile_presentation(value, tree, next, targets);
    }
}

/// Re-derives, in the parent's entry for the key at the end of `steps`, whether the value after the
/// key is absent, as the object arm of [`reconcile_presentation_at_depth`] does for a key it carries
/// over. With the entry of `v: # c` left as it was, a value written to `.v` is not printed (#9177).
/// Only a copy can bring an absent value along: yq prints a `null` that is written as `null`.
fn rederive_key_entry(tree: &mut CommentTree, steps: &[TreeStep<'_>], value_absent: bool) {
    let Some((TreeStep::Key(key), parent)) = steps.split_last() else {
        return;
    };
    let Some(CommentTree::Object(_, _, keys)) = comment_tree_at_path_mut(tree, parent) else {
        return;
    };
    if let Some(entry) = keys.get_mut(key) {
        if let Some(carried) = entry.carried_over(value_absent, true) {
            *entry = carried;
        }
    }
}

/// A tree with `node` at `steps` and nothing else: an empty member for each item before an index,
/// no other field. It reads as the full tree at `steps`.
fn tree_holding_only(steps: &[TreeStep<'_>], node: CommentTree) -> CommentTree {
    steps.iter().rev().fold(node, |inner, step| match step {
        TreeStep::Key(k) => CommentTree::object(
            NodeMeta::empty(),
            IndexMap::from([((*k).to_string(), inner)]),
            IndexMap::new(),
        ),
        TreeStep::Index(i) => {
            let mut items: Vec<CommentTree> = (0..*i).map(|_| CommentTree::empty()).collect();
            items.push(inner);
            CommentTree::array(NodeMeta::empty(), items)
        }
    })
}

/// `path` as tree steps into `value`, a negative index counted from the end of its array; `None`
/// where the path leaves the document.
fn resolved_tree_steps<'p>(value: &OwnedValue, path: &'p [PathStep]) -> Option<Vec<TreeStep<'p>>> {
    let mut node = value;
    let mut steps = Vec::with_capacity(path.len());
    for step in path {
        match (node, step) {
            (OwnedValue::Object(fields), PathStep::Key(k)) => {
                node = fields.get(k.as_str())?;
                steps.push(TreeStep::Key(k));
            }
            (OwnedValue::Array(items), PathStep::Index(i)) => {
                let at = resolved_index(*i, items.len())?;
                node = items.get(at)?;
                steps.push(TreeStep::Index(at));
            }
            _ => return None,
        }
    }
    Some(steps)
}

/// `left + right` for the kinds [`ChainStage::Add`] replays: two integers, two arrays, two strings
/// or two mappings (the right side's entries over the left's). `None` for any other pair.
pub(super) fn added(left: &OwnedValue, right: &OwnedValue) -> Option<OwnedValue> {
    Some(match (left, right) {
        (
            OwnedValue::Int(l) | OwnedValue::NumberLiteral(NumberRepr::Int(l), _),
            OwnedValue::Int(r) | OwnedValue::NumberLiteral(NumberRepr::Int(r), _),
        ) => OwnedValue::Int(l.checked_add(*r)?),
        (OwnedValue::Array(l), OwnedValue::Array(r)) => {
            OwnedValue::Array(l.iter().chain(r.iter()).cloned().collect::<Vec<_>>().into())
        }
        (OwnedValue::String(l), OwnedValue::String(r)) => {
            OwnedValue::String(format!("{}{}", l.as_str(), r.as_str()).into())
        }
        (OwnedValue::Object(l), OwnedValue::Object(r)) => {
            let mut merged = l.clone();
            for (key, value) in r {
                merged.insert_shared(succinctly::jq::SharableString::from(key), value.clone());
            }
            OwnedValue::Object(merged)
        }
        _ => return None,
    })
}

/// The index `i` names in an array of `len` items, counting a negative one from the end.
pub(super) fn resolved_index(i: i64, len: usize) -> Option<usize> {
    if i < 0 {
        usize::try_from(i64::try_from(len).ok()? + i).ok()
    } else {
        usize::try_from(i).ok()
    }
}

/// The node at `path` in `value`, or `None` where the path leaves the document.
pub(super) fn read_owned_at<'v>(
    value: &'v OwnedValue,
    path: &[PathStep],
) -> Option<&'v OwnedValue> {
    let mut node = value;
    for step in path {
        node = match (node, step) {
            (OwnedValue::Object(fields), PathStep::Key(k)) => fields.get(k.as_str())?,
            (OwnedValue::Array(items), PathStep::Index(i)) => {
                items.get(resolved_index(*i, items.len())?)?
            }
            _ => return None,
        };
    }
    Some(node)
}

/// Write `new` at `path` in `node` as an assignment does: a missing key or a `null` is created, an
/// index past the end pads with `null`. `None` for a path through a scalar or an index before the
/// start, which the caller does not try to model.
pub(super) fn set_owned_at(
    node: &mut OwnedValue,
    path: &[PathStep],
    new: OwnedValue,
) -> Option<()> {
    let Some((step, rest)) = path.split_first() else {
        *node = new;
        return Some(());
    };
    match step {
        PathStep::Key(k) => {
            if node.is_null() {
                *node = OwnedValue::Object(IndexMap::new().into());
            }
            let OwnedValue::Object(fields) = node else {
                return None;
            };
            if fields.get(k.as_str()).is_none() {
                fields.insert(k.clone(), OwnedValue::Null);
            }
            set_owned_at(fields.get_mut(k.as_str())?, rest, new)
        }
        PathStep::Index(i) => {
            if node.is_null() {
                *node = OwnedValue::Array(Vec::new().into());
            }
            let OwnedValue::Array(items) = node else {
                return None;
            };
            let at = resolved_index(*i, items.len())?;
            let mut items = items.make_vec();
            if at >= items.len() {
                items.resize(at + 1, OwnedValue::Null);
            }
            set_owned_at(&mut items[at], rest, new)
        }
        PathStep::Each => match node {
            OwnedValue::Array(items) => items
                .make_vec()
                .iter_mut()
                .try_for_each(|item| set_owned_at(item, rest, new.clone())),
            OwnedValue::Object(fields) if !fields.has_shadows() => fields
                .values_mut()
                .try_for_each(|val| set_owned_at(val, rest, new.clone())),
            _ => None,
        },
        // `chained_write_stages` has made a spelled key an index.
        PathStep::Spelled(..) => None,
    }
}

/// Remove the node at `path` from `node` as `del` does; a path that is not there removes nothing.
/// `None` for a path through a scalar.
pub(super) fn del_owned_at(node: &mut OwnedValue, path: &[PathStep]) -> Option<()> {
    let (step, rest) = path.split_first()?;
    match (node, step) {
        (OwnedValue::Null | OwnedValue::SpelledScalar(succinctly::jq::ScalarKind::Null, _), _) => {
            Some(())
        }
        (OwnedValue::Object(fields), PathStep::Key(k)) if rest.is_empty() => {
            fields.shift_remove(k.as_str());
            Some(())
        }
        (OwnedValue::Object(fields), PathStep::Key(k)) => match fields.get_mut(k.as_str()) {
            Some(child) => del_owned_at(child, rest),
            None => Some(()),
        },
        (OwnedValue::Array(items), PathStep::Index(i)) => {
            let Some(at) = resolved_index(*i, items.len()).filter(|at| *at < items.len()) else {
                return Some(());
            };
            let mut items = items.make_vec();
            if rest.is_empty() {
                items.remove(at);
                Some(())
            } else {
                del_owned_at(&mut items[at], rest)
            }
        }
        _ => None,
    }
}

/// Whether a root-level chain of `=`, `+=`/`-=`, and mapping-key `del` stages in `expr` has a
/// stage whose right side is not a closed literal (#6880, #5249):
/// `propagate_assign_copied_presentation` and `propagate_assign_spellings` then read the source
/// node's subtree of the tree by path and shape (`.c = .a`, `.c += .a`, `.c = (.a // 0)`), so a
/// subtree collapsed to the empty tree is not the same input to them. A write of a literal
/// (`.zzz = 1`, `.a += 1`, `.a = {"b": 2}`) and every other kind of write (a `|=` that is
/// neither a fold copy nor a bare variable, `del()`, ...) read no source.
pub(super) fn assign_reads_tree_by_shape(expr: &Expr) -> bool {
    fn walk(expr: &Expr, reads: &mut bool) -> bool {
        match expr {
            Expr::Assign { value, .. }
            | Expr::CompoundAssign {
                op: AssignOp::Add | AssignOp::Sub,
                value,
                ..
            } => {
                if !is_closed_literal(value) {
                    *reads = true;
                }
                true
            }
            Expr::Builtin(Builtin::Del(inner)) => {
                let mut steps = Vec::new();
                static_path_steps(inner, &mut steps)
                    && matches!(steps.last(), Some(PathStep::Key(_)))
            }
            // A fold that copies nodes is analysed as the write that copies them (#9166), and
            // `P |= $v` as `P = $v`, which reads the bound node (#9135).
            Expr::Update { filter, .. } => {
                *reads |=
                    fold_copies::is_fold_copy(expr) || matches!(strip_parens(filter), Expr::Var(_));
                true
            }
            Expr::Identity => true,
            Expr::Paren(inner) | Expr::Optional(inner) | Expr::As { body: inner, .. } => {
                walk(inner, reads)
            }
            Expr::YqAsWithOuter(b) => walk(&b.body, reads),
            Expr::Pipe(stages) => stages.iter().all(|stage| walk(stage, reads)),
            _ => false,
        }
    }
    let mut reads = false;
    walk(expr, &mut reads) && reads
}

/// Whether `expr` can use a sparse presentation snapshot and sparse reconciliation (#6955).
///
/// No pass over these writes tells a field the document's tree has no entry for from one with an
/// empty node: writes of a literal or of [`is_strenv`] to a plain path (including
/// iterating/filtering paths), `del` of one path or of several (`del(.a, .b)`), `+=`/`-=` of a
/// literal, `|=` of `. OP literal` for `OP` in `+ - / %`, `|=` of a string transform (`upcase`,
/// `sub(..)`), and the pipes [`writes_scalars_apart`] names. Others do: copies, `*=`/`*` merges,
/// other multi-stage chains and writes with a `,` in them, but for one between an array's items.
pub(super) fn uses_sparse_presentation(expr: &Expr) -> bool {
    let plain_path = |p: &Expr| {
        !holds_write(p) && !jq::walk::any_subexpr(p, &mut |e| matches!(e, Expr::Comma(_)))
    };
    let plain_literal = |v: &Expr| {
        is_closed_literal(v)
            && !jq::walk::any_subexpr(v, &mut |e| matches!(e, Expr::Arithmetic { .. }))
            && !holds_comma_outside_an_array(v)
    };
    match strip_parens(expr) {
        Expr::Assign { path, value }
        | Expr::Update {
            path,
            filter: value,
        } if plain_path(path) && (plain_literal(value) || is_strenv(value)) => true,
        // A `del` alone is reconciled once, however many paths it names: [`chained_write_stages`]
        // replays one only beside another stage.
        Expr::Builtin(Builtin::Del(path)) => !holds_write(path),
        Expr::CompoundAssign {
            op: AssignOp::Add | AssignOp::Sub,
            path,
            value,
        } => plain_path(path) && plain_literal(value),
        Expr::Update { path, filter } if plain_path(path) => {
            matches!(
                strip_parens(filter),
                Expr::Arithmetic {
                    op: ArithOp::Add | ArithOp::Sub | ArithOp::Div | ArithOp::Mod,
                    left,
                    right,
                    ..
                } if matches!(strip_parens(left), Expr::Identity) && plain_literal(right)
            ) || is_scalar_transform(filter, true)
        }
        Expr::Pipe(_) => writes_scalars_apart(expr),
        _ => false,
    }
}

/// Whether the closed literal `value` holds a `,` that may make it several values (`(1, 2)`,
/// `{"a": (1, 2)}`), as one between an array's items (`["x", "y"]`) does not (#6955).
pub(super) fn holds_comma_outside_an_array(value: &Expr) -> bool {
    match strip_parens(value) {
        Expr::Array(_) => false,
        Expr::Object(entries) => entries.iter().any(|entry| {
            matches!(&entry.key, ObjectKey::Expr(key) if holds_comma_outside_an_array(key))
                || holds_comma_outside_an_array(&entry.value)
        }),
        other => jq::walk::any_subexpr(other, &mut |e| matches!(e, Expr::Comma(_))),
    }
}

/// Whether `expr` is `strenv(NAME)`, a string that is no node of the document (#6955).
///
/// The passes over a write follow a right side to the nodes it reads, and this one reads none.
/// `env(NAME)` is not one: it is a decoded document, with a presentation of its own.
fn is_strenv(expr: &Expr) -> bool {
    matches!(strip_parens(expr), Expr::Builtin(Builtin::StrEnv(_)))
}

/// Whether `expr` is a pipe of `=` and `|=` of scalar literals or `strenv(NAME)` to static paths and
/// of `del`s of a mapping's keys, no two paths of which may share a node (`.a = 1 | .b.c = "x"`,
/// `.[].a = 1 | .[].b = 2`, `.a = 1 | del(.b, .c)`) (#6955).
///
/// [`chained_write_stages`] replays none of these, so they are reconciled once, as a lone write is.
/// A replay edits a copy of the document's tree in place, and tells an absent entry from an empty
/// one. A path counted from the end or by a spelled key needs the document, and is declined. So is a
/// `del` that [`may_move_items`], which [`tagged_text_pipe`] replays.
fn writes_scalars_apart(expr: &Expr) -> bool {
    let needs_the_document = |steps: &[PathStep]| {
        steps.iter().any(|step| match step {
            PathStep::Index(i) => *i < 0,
            PathStep::Spelled(..) => true,
            PathStep::Key(_) | PathStep::Each => false,
        })
    };
    let mut stages = Vec::new();
    flatten_plain_pipe(expr, &mut stages);
    let mut written: Vec<Vec<PathStep>> = Vec::with_capacity(stages.len());
    for stage in stages {
        let paths = match strip_parens(stage) {
            Expr::Assign { path, value }
            | Expr::Update {
                path,
                filter: value,
            } if matches!(strip_parens(value), Expr::Literal(_)) || is_strenv(value) => {
                let mut steps = Vec::new();
                static_path_steps_each(path, true, &mut steps).then(|| vec![steps])
            }
            Expr::Builtin(Builtin::Del(path)) if !may_move_items(stage) => static_del_paths(path),
            _ => None,
        };
        let Some(paths) = paths else {
            return false;
        };
        for steps in paths {
            if needs_the_document(&steps)
                || written.iter().any(|held| may_share_a_node(held, &steps))
            {
                return false;
            }
            written.push(steps);
        }
    }
    true
}

/// [`assert_value_tree_depth`] for every node of `value`, `depth` being the level of its root:
/// what [`reconcile_presentation_at_depth`] would have checked on the way down, for the
/// walk it skips over a pristine tree that says nothing (#6880). Allocates nothing.
fn assert_value_depth_below(value: &OwnedValue, depth: usize) {
    assert_value_tree_depth(depth);
    match value {
        OwnedValue::Object(members) => members
            .values()
            .for_each(|v| assert_value_depth_below(v, depth + 1)),
        OwnedValue::Array(items) => items
            .iter()
            .for_each(|v| assert_value_depth_below(v, depth + 1)),
        _ => {}
    }
}

/// Whether `v` is an empty/absent YAML scalar (`k:\n`), as distinct from an explicit `null` or
/// `~` scalar (#7236): only an absent scalar keeps `value_absent` on a carried-over key comment.
fn is_absent_null(v: &OwnedValue) -> bool {
    matches!(v, OwnedValue::SpelledScalar(succinctly::jq::ScalarKind::Null, s) if s.is_empty())
}

/// Panics past `succinctly::jq::MAX_VALUE_TREE_DEPTH` levels of nesting
/// (#1005) — see that constant's own doc comment for why. `result_value` is
/// the evaluated filter output, which can be constructed via `reduce`/
/// `foreach`/etc. with no adversarial document involved on either side.
pub(super) fn reconcile_presentation_at_depth(
    pristine_value: &OwnedValue,
    pristine_tree: &CommentTree,
    result_value: &OwnedValue,
    targets: &[RelTarget<'_>],
    depth: usize,
    sparse: bool,
) -> CommentTree {
    assert_value_tree_depth(depth);
    // #6880: a collection whose pristine tree is `Silent` has nothing to carry across a write
    // that leaves it a collection of the same kind. Every arm below reads the pristine
    // tree only through `meta()`, `field()`, `at_index()` and the key map, which are all empty
    // for it, and writes metadata out of what it read, so each node they would build is empty
    // too. Skipping the walk is the same answer without a second tree the size of the document.
    // A kind change goes on to its own arm, which can keep a mark of the pristine node. (A
    // `Leaf` over a collection, which a write that changed a node's kind leaves, is not this:
    // it takes the arms below, as it did before.)
    if let CommentTree::Silent(_) = pristine_tree {
        let kept = match (pristine_value, result_value) {
            (OwnedValue::Object(_), OwnedValue::Object(_)) => Some(SilentKind::Object),
            (OwnedValue::Array(_), OwnedValue::Array(_)) => Some(SilentKind::Array),
            _ => None,
        };
        if let Some(kind) = kept {
            assert_value_depth_below(result_value, depth);
            return CommentTree::Silent(kind);
        }
    }
    match (pristine_value, result_value) {
        (OwnedValue::Object(p_fields), OwnedValue::Object(r_fields)) => {
            let mut own_meta = grown_container_meta(
                pristine_tree.meta(),
                p_fields.is_empty() && !r_fields.is_empty() && !has_copy_here(targets),
            );
            // Dense, there is an entry for each field of the result; sparse, for few of them.
            let mut fields = IndexMap::with_capacity(if sparse { 0 } else { r_fields.len() });
            let mut key_comments = IndexMap::new();
            // A closed literal built every field here, so none of them can
            // have inherited anything: real yq prints `.o = {"a": "1"}` with
            // no comment on `a`, even where the value is unchanged.
            let fresh_write = has_fresh_set_here(targets);
            clear_rebound_alias(&mut own_meta, targets);
            // #8721: replacing the mapping or explicitly deleting `<<` drops any recorded merge;
            // deleting a local override key (`del(.y.r)`) removes it from the local slot list so
            // the uncovered merged key can fold back into `<<`.
            let key_targets = descend_keys(targets);
            if fresh_write || has_copy_here(targets) || key_targets.deleted("<<") {
                own_meta.clear_merge_record();
            } else if let Some(record) = own_meta.merge_record_mut() {
                record.slots.retain(|slot| match slot {
                    MergeSlotRecord::Local(k) => !key_targets.deleted(k),
                    MergeSlotRecord::Merge(_) => true,
                });
            }
            for (k, r_v) in r_fields {
                // Object children are otherwise matched by key: a key names
                // the same node before and after a write however the map is
                // reordered, so there is no position to misattribute across
                // (verified: `yq '.o = {"b": .o.b, "a": .o.a}'` keeps each
                // field's own comment with its own key). See this function's
                // doc comment for the object-side gap this leaves open.
                // A YAML `<<` merge entry is not an iterated member of `.[]` (#9288).
                let child_targets = if k == "<<" && is_tree_merge_key(pristine_tree) {
                    key_targets.named_at(k)
                } else {
                    key_targets.at(k)
                };
                // #4113: a key this filter removed and wrote again is a new node, not the old
                // one: it keeps none of the old key's properties (below) and nothing beneath
                // it, unless the write copied another node onto it (`= .j`, `= $x`), whose own
                // presentation then comes along.
                let recreated = key_targets.deleted(k);
                let child = match p_fields
                    .get(k)
                    .filter(|_| !fresh_write && (!recreated || has_copy_here(&child_targets)))
                {
                    Some(p_v) => reconcile_presentation_at_depth(
                        p_v,
                        pristine_tree.field(k),
                        r_v,
                        &child_targets,
                        depth + 1,
                        sparse,
                    ),
                    None => CommentTree::empty(),
                };
                // A key's own trailing comment (#765) belongs to the key's
                // line, not its value, so it survives regardless of
                // whether the value under it changed - only a removed key
                // (not iterated here, since this loop is over `r_fields`)
                // drops it. The "deferred value materialized as nothing"
                // flag, though, is re-derived from `r_v`, not copied from
                // pristine: a write that gives the key a real value must
                // not carry over a stale "absent" flag, or
                // `key_comment_if_value_absent`'s own consumer
                // (`emit_yaml_value`'s block-mapping arm) renders only the
                // key and comment, silently dropping the write's value
                // entirely (found in review).
                //
                // #3601: how the key was quoted rides the same entry and
                // survives the same way - `.zz = 1` leaves `"1": 3` alone -
                // and is dropped on the same terms (`fresh_write`).
                let mut has_key_meta = false;
                if let CommentTree::Object(_, _, pristine_keys) = pristine_tree {
                    let held = pristine_keys.get(k).filter(|_| !fresh_write);
                    let carried = held
                        .filter(|_| !recreated)
                        .and_then(|meta| meta.carried_over(is_absent_null(r_v), true));
                    if let Some(meta) = carried {
                        key_comments.insert(k.to_owned(), meta);
                        has_key_meta = true;
                    }
                }
                if !sparse || has_key_meta || !is_silent_tree(&child) {
                    fields.insert(k.to_owned(), child);
                }
            }
            if sparse && own_meta.is_empty() && key_comments.is_empty() && fields.is_empty() {
                return CommentTree::Silent(SilentKind::Object);
            }
            CommentTree::object(own_meta, fields, key_comments)
        }
        (OwnedValue::Array(p_items), OwnedValue::Array(r_items)) => {
            let mut own_meta = grown_container_meta(
                pristine_tree.meta(),
                (p_items.is_empty() || emptied_by_dels(p_items.len(), targets))
                    && !r_items.is_empty()
                    && !has_copy_here(targets),
            );
            clear_rebound_alias(&mut own_meta, targets);
            // #870: which pristine slot each result slot really came from —
            // identity unless a write at this node moved things.
            let sources = array_sources(p_items, r_items, targets);
            // #7070: a string literal a write appends to the sequence takes the quote style of
            // its first element, as yq copies that node's `Style` onto the new one: a single or
            // double quote, or a literal or folded block (`|-` for a string with no final newline).
            // Every write of the pipe that appended one accounts for one element past the old end.
            let appenders = targets
                .iter()
                .filter(|(steps, kind, _, _, array_shape, _)| {
                    steps.is_empty()
                        && *kind == WriteKind::Set
                        && matches!(array_shape, ArrayWriteShape::AppendsString)
                })
                .count();
            // A closed literal written to the sequence first (`.a = ["p"] | .a += "z"`) has no quoted
            // first element to copy: the pristine one is gone.
            let appended_style = (appenders > 0
                && !has_fresh_set_here(targets)
                && !p_items.is_empty()
                && r_items.len() == p_items.len() + appenders
                && r_items[p_items.len()..]
                    .iter()
                    .all(|item| matches!(item, OwnedValue::String(_))))
            .then(|| pristine_tree.at_index(0).style())
            .filter(|style| matches!(*style, "single" | "double" | "literal" | "folded"));
            let slot_targets = descend_index(targets, r_items.len());
            let items: Vec<CommentTree> = r_items
                .iter()
                .enumerate()
                .map(|(i, r_v)| {
                    let child_targets = slot_targets.at(i);
                    match sources[i].and_then(|p| p_items.get(p).map(|p_v| (p, p_v))) {
                        Some((p, p_v)) => reconcile_presentation_at_depth(
                            p_v,
                            pristine_tree.at_index(p),
                            r_v,
                            &child_targets,
                            depth + 1,
                            sparse,
                        ),
                        None => match appended_style {
                            Some(style) if i >= p_items.len() => {
                                CommentTree::leaf(NodeMeta::from_comment_and_style(None, style))
                            }
                            _ => CommentTree::empty(),
                        },
                    }
                })
                .collect();
            if sparse && own_meta.is_empty() && items.iter().all(is_silent_tree) {
                return CommentTree::Silent(SilentKind::Array);
            }
            CommentTree::array(own_meta, items)
        }
        // A kind change (container <-> scalar, or Object <-> Array) is a
        // fresh node with no presentation memory of its own -- except an
        // anchor *declaration*, which is identity rather than presentation:
        // `&x` names the *position*, and the position survives the write
        // just like it does in the both-scalars arm below (#1359). `Leaf` is
        // correct even when `result_value` is itself a container: every
        // descent into a child (`CommentTree::at_index`/`field`) already
        // falls back to the empty tree for a non-matching variant, the same
        // outcome a freshly-built `Array`/`Object` with empty children would
        // give, and a kind-changed node's children carry no presentation
        // memory of their own either way. Style is still dropped, since it
        // describes nothing that survived the kind change, and so is the comment
        // unless the new value fits on the comment's line (#5258, below). A document
        // root, which a write rewrote, keeps its head and foot comments, #4997; see
        // [`kind_changed_leaf`]. [`enforce_anchor_soundness`], run afterwards, is what
        // decides whether a carried `Declares` mark is still emittable.
        //
        // An `Aliases` mark is handled differently (found in review): unlike
        // a declaration, it isn't this node's own identity, it's a reference
        // to someone else's. A write landing exactly *at* an alias position
        // is a rebind that drops the reference -- the same rule the
        // both-scalars arm's own doc comment cites via #1351 -- so it only
        // survives here when this position was never itself a write target,
        // i.e. its kind changed purely as a side effect of mirroring its
        // anchor's own new value (an "untouched copy", #1351's own term).
        // Checking `targets` rather than always dropping the mark matters:
        // an untouched alias elsewhere in the same document (`c: *x` when
        // only `.a`/`.b` are written) must keep referring to its anchor.
        // Checking it rather than always *keeping* the mark matters too --
        // for a target ending exactly here, [`propagate_assign_alias_marks`]
        // (#2497) actively re-derives the mark after a plain `=`/chain-of-`=`
        // write, but it does not cover `|=`/`+=`/other compound writes, which
        // would otherwise have only `enforce_anchor_soundness`'s coincidental
        // value-equality check as a backstop -- unsound, since
        // `.b |= 5 | .a = 5` on `b: *x` can make `.b`'s freshly-written value
        // equal `.a`'s by coincidence, wrongly keeping `*x`.
        (OwnedValue::Object(_) | OwnedValue::Array(_), _)
        | (_, OwnedValue::Object(_) | OwnedValue::Array(_)) => {
            // The document's own comments follow a write that changed its kind (#4997); a
            // computed result with no write in it (`[.d]`) is not the document.
            let rewrites_the_document = depth == 0 && !targets.is_empty();
            let container_result =
                matches!(result_value, OwnedValue::Object(_) | OwnedValue::Array(_));
            // A node's own same-line comment stays with it (#5258): beside an empty `{}` / `[]`
            // or a scalar it stays on the line. A non-empty block container breaks the line, and
            // yq's encoder then holds the comment and writes it on a later line (`- 5 # own` /
            // `- 6` written `.[0] = {"a": 1}` is `- a: 1` / `- 6 # own`, #7230), which
            // [`defer_held_line_comments`] places once the whole document is known. A document
            // root keeps no comment beside a scalar or a non-empty container, as before: nothing
            // follows it in the document for a held comment to reach.
            let keeps_line_comment = match result_value {
                OwnedValue::Object(fields) => fields.is_empty() || !rewrites_the_document,
                OwnedValue::Array(items) => items.is_empty() || !rewrites_the_document,
                _ => !rewrites_the_document,
            };
            kind_changed_leaf(
                pristine_tree,
                targets,
                rewrites_the_document.then_some(container_result),
                keeps_line_comment,
            )
        }
        // Both scalars, any variant/value: same node, only its value
        // changed - its own comment, style and anchor mark survive. Real
        // `yq` keeps `&x` across `.a = 99` for the same reason it keeps the
        // comment: the write overwrites the node's value, not its identity
        // (#763). Whether a surviving `*x` mark is still *emittable* is a
        // separate question, settled afterwards by
        // [`enforce_anchor_soundness`] once the whole result is known.
        //
        // #4078: a written node keeps a custom tag (`!Ref`, `!Foo`) but not a core
        // one, which follows the new value's type (`!!str "dq"` written `5` is `5`).
        _ => written_scalar_leaf(pristine_tree, targets, pristine_value, result_value),
    }
}

/// The meta a container keeps across a write: its own, except that an empty flow `{}` / `[]` that a
/// write gave its first child (`grown`) is block-styled (#4849). go-yaml's emitter writes a flow
/// container in flow only while it is empty -- the one spelling an empty container has -- and a
/// non-empty one keeps its flow style, so a source `{b: 1}` stays flow when written into. A write
/// that copies another node onto the container brings that node's presentation instead, so the
/// caller does not call it grown. Out of line for the reason [`kind_changed_leaf`] is.
#[inline(never)]
fn grown_container_meta(meta: &NodeMeta, grown: bool) -> NodeMeta {
    if grown && meta.style == "flow" {
        // The comment beside `{}` / `[]` stays with the node, which is a block now: yq's encoder
        // holds it for a later line, which [`defer_held_line_comments`] places (#7230).
        meta.with_style("")
    } else {
        meta.clone()
    }
}

/// The tree for a node whose kind changed (container <-> scalar): it keeps an anchor
/// declaration, a custom tag, at the document root the preamble and, when `keeps_line_comment`, its
/// same-line comment (#5258), never the rest -- except
/// that the root of a document a write rewrote keeps the document's head comment and, for a
/// container, its foot (#4997).
/// Out of line so `reconcile_presentation_at_depth`'s recursive frame stays small (its
/// #1005 depth-guard test overflows under coverage instrumentation otherwise).
#[inline(never)]
fn kind_changed_leaf(
    pristine_tree: &CommentTree,
    targets: &[RelTarget<'_>],
    // `Some(container)` at the root of a document a write has rewritten, `container` being whether
    // the new root is a mapping or sequence (#4997).
    rewritten_document: Option<bool>,
    // The node's same-line comment stays beside the new value (#5258): the value fits on the
    // line (an empty `{}` / `[]`, or a scalar below the document root).
    keeps_line_comment: bool,
) -> CommentTree {
    let is_write_target = targets.iter().any(|(steps, ..)| steps.is_empty());
    let anchor = match &pristine_tree.meta().anchor {
        mark @ Some(AnchorMark::Declares(_)) => mark.clone(),
        mark @ Some(AnchorMark::Aliases(_)) if !is_write_target => mark.clone(),
        _ => None,
    };
    let tag = pristine_tree.meta().tag().filter(|tag| is_custom_tag(tag));
    let mut meta = NodeMeta::empty_with_anchor(anchor)
        .with_tag(tag.map(str::to_string))
        .with_preamble(pristine_tree.meta().preamble().map(str::to_string));
    if keeps_line_comment {
        meta.comment.clone_from(&pristine_tree.meta().comment);
        // Only an empty `{}` / `[]` keeps it at the root, and the root prints the comment beside
        // it only when it is flow-styled (the one spelling an empty container has).
        if rewritten_document == Some(true) {
            meta = meta.with_style("flow");
        }
    }
    // The comments around a document stay around whatever it is rewritten to: `# c` / `null`
    // written `.a = 1` is `# c` / `a: 1`, and so is a comment-only file. The head always; the
    // foot with a container, which prints it (a scalar root does not).
    let meta = match rewritten_document {
        // A nested node keeps the standalone comments around it: yq holds them on the key, which a
        // write over the value does not touch (`a: 1` / `# c` / blank / `d: 2` written `.a = {}` keeps `# c`).
        // It also keeps any comment written between the key and a deferred value below it (`a:\n  # h\n  [1]`
        // written `.a = 99` prints `a: 99\n# h`, #8783).
        None => meta
            .with_head_foot_of(
                pristine_tree.meta().head_comment().to_vec(),
                pristine_tree.meta().foot_comment().to_vec(),
                pristine_tree.meta(),
            )
            .with_value_head(pristine_tree.meta().value_head().to_vec())
            .with_value_foot(pristine_tree.meta().value_foot().to_vec()),
        Some(container) => meta.with_head_foot_of(
            pristine_tree.meta().head_comment().to_vec(),
            if container || WRAP_SCALARS.load(std::sync::atomic::Ordering::SeqCst) {
                pristine_tree.meta().foot_comment().to_vec()
            } else {
                Vec::new()
            },
            pristine_tree.meta(),
        ),
    };
    CommentTree::leaf(meta)
}

/// The tree for a scalar a write may have changed (see [`written_scalar_meta`]); out of
/// line for the same reason as [`kind_changed_leaf`].
#[inline(never)]
fn written_scalar_leaf(
    pristine_tree: &CommentTree,
    targets: &[RelTarget<'_>],
    pristine_value: &OwnedValue,
    result_value: &OwnedValue,
) -> CommentTree {
    let rewritten_by_literal = has_fresh_set_here(targets)
        || targets.iter().any(|(steps, kind, _, _, shape, _)| {
            steps.is_empty() && *kind == WriteKind::Set && **shape == ArrayWriteShape::AppendsString
        });
    let mut meta = written_scalar_meta(
        pristine_tree.meta(),
        !same_scalar(pristine_value, result_value),
        // A closed literal or string-building write right here brings its own text, even
        // when the value is the one the node already had (#3028, #7141).
        rewritten_by_literal,
        pristine_value,
        result_value,
    );
    clear_rebound_alias(&mut meta, targets);
    CommentTree::leaf(meta)
}

/// The metadata a scalar keeps once a write has run over it. Untouched, all of it. Written,
/// it loses a core tag unless the new value has that type (a core tag follows the value's
/// type: `!!str 1` written `"x"` stays `!!str`, written `5` is `5`) and a quoted spelling the
/// new value cannot carry (a number is not written quoted), but keeps a custom tag (#4078).
fn written_scalar_meta(
    meta: &NodeMeta,
    changed: bool,
    rewritten_by_literal: bool,
    before: &OwnedValue,
    now: &OwnedValue,
) -> NodeMeta {
    if !changed {
        return if rewritten_by_literal {
            let cleared = if meta.style.is_empty()
                && meta
                    .spelling()
                    .is_some_and(|s| succinctly::jq::yq_bad_int_spelling(s).is_some())
            {
                meta.with_spelling(None).with_style(VALUE_STYLE_STRING)
            } else {
                meta.with_spelling(None)
            };
            match cleared.tag() {
                Some(tag) if !is_custom_tag(tag) && tag != core_tag_of(now) => {
                    cleared.with_tag(None)
                }
                _ => cleared,
            }
        } else {
            meta.clone()
        };
    }
    let now_core = core_tag_of(now);
    // The quoting stays while the node's type stays: a string; a value of the type its
    // core tag already names (`!!int "5"` written `6` is `!!int "6"`); or, behind a
    // custom tag, a value of the type the quoted text itself reads as (`!Foo "5"` written
    // `6` is `!Foo "6"`, `!Foo "5x"` written `6` is `!Foo 6`).
    let keeps = |tag: Option<&str>| match tag {
        None => now_core == "!!str",
        Some(tag) if is_custom_tag(tag) => matches!(
            before,
            OwnedValue::String(text) if go_yaml_resolved_tag(text) == now_core
        ),
        Some(tag) => tag == now_core,
    };
    let meta_now = meta
        .with_style(if keeps(meta.tag()) { meta.style } else { "" })
        .with_spelling(None)
        .map_alias_target(false, |ts, ttag| {
            let style = if keeps(ttag.as_deref()) { ts } else { "" };
            let tag = ttag.filter(|tag| is_custom_tag(tag) || tag == now_core);
            (style, tag)
        });
    match meta.tag() {
        Some(tag) if !is_custom_tag(tag) && tag != now_core => meta_now.with_tag(None),
        _ => meta_now,
    }
}

/// Whether a write left a scalar as it was: the same type and the same value, however
/// each side carries it (`Int(31)` and the literal `0x1F` are one value; `1` and `1.0`
/// are not, they are an `!!int` and a `!!float`).
pub(super) fn same_scalar(a: &OwnedValue, b: &OwnedValue) -> bool {
    core_tag_of(a) == core_tag_of(b)
        && match (a, b) {
            (OwnedValue::Null, OwnedValue::Null) => true,
            // ADR-0028: two nulls are one value only when they are spelled alike. A plain `null`
            // over a `~` is one the filter wrote (#9239): an untouched `~` keeps its text on every
            // route (#9106).
            (OwnedValue::SpelledScalar(_, x), OwnedValue::SpelledScalar(_, y)) => x == y,
            (OwnedValue::Bool(x), OwnedValue::Bool(y)) => x == y,
            (OwnedValue::String(x), OwnedValue::String(y)) => x == y,
            (
                OwnedValue::Int(x) | OwnedValue::NumberLiteral(NumberRepr::Int(x), _),
                OwnedValue::Int(y) | OwnedValue::NumberLiteral(NumberRepr::Int(y), _),
            ) => x == y,
            (
                OwnedValue::Float(x) | OwnedValue::NumberLiteral(NumberRepr::Float(x), _),
                OwnedValue::Float(y) | OwnedValue::NumberLiteral(NumberRepr::Float(y), _),
            ) => x == y || (x.is_nan() && y.is_nan()),
            _ => false,
        }
}

/// The core tag YAML's type resolution gives a value.
pub(super) fn core_tag_of(value: &OwnedValue) -> &'static str {
    match value {
        owned_null!() => "!!null",
        OwnedValue::Bool(_) => "!!bool",
        OwnedValue::SpelledScalar(kind, _) => core_tag_of(&kind.canonical()),
        OwnedValue::Int(_) | OwnedValue::NumberLiteral(NumberRepr::Int(_), _) => "!!int",
        OwnedValue::Float(_) | OwnedValue::NumberLiteral(NumberRepr::Float(_), _) => "!!float",
        OwnedValue::String(_) => "!!str",
        OwnedValue::Array(_) => "!!seq",
        OwnedValue::Object(_) => "!!map",
    }
}

/// A tag that is not one of YAML's own (`!!str`, `!!map`, ...): an application tag
/// (`!Ref`, `!Foo`, `!<tag:example.com,2000:x>`), which yq keeps on a node whose value
/// a write replaces.
pub(super) fn is_custom_tag(tag: &str) -> bool {
    !tag.starts_with("!!")
}
