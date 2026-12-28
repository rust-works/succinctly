//! The presentation of an `--eval-all` result built from nodes of several documents (ADR-0030 P2,
//! #5429, #4380).
//!
//! `--eval-all` evaluates each document through a reindexed copy of its value
//! (`jq::eval_documents_together`), so a node the evaluator copies into a built array stands on
//! that copy, which has no comment, quoting or style. Under the gate [`enter`] opens, a copy is
//! stamped with a handle naming the copy's node and its place in the document list, and the copies
//! are kept past the evaluation. At output each handle is followed from the copy's node to the
//! source's own node by the steps between them and the document root (a key or an index each),
//! and that node's presentation becomes the element's, as on the one-document route
//! (`source_presentation`). The cost is that of the nodes that reach the output, and is kept to a
//! few balanced-parentheses steps a handle where the handles of a sequence come in document
//! order: the copy's parent is checked against the last one and its next sibling before it is
//! searched for, the next element of a sequence is the next sibling of the last, a member is
//! found by its place where the two mappings have as many members, and a scalar is read over its
//! own line before its tree is built. The source's index is the one its documents were read
//! through, kept (and the copies with it) only where its text may spell presentation and the run
//! stamped a handle.
//!
//! A handle is used only where the source's node still holds the element's value
//! (`source_presentation::node_tree_where`), so a step that leads elsewhere (a merge key the copy
//! expanded, a duplicate key) loses presentation rather than taking another node's. An alias the
//! result cannot resolve is dropped by the soundness pass every printed tree goes through.

use std::cell::RefCell;
use std::collections::HashMap;
use std::hash::{BuildHasherDefault, Hasher};

use succinctly::jq::document::{DocumentCursor, DocumentElements, DocumentFields, DocumentValue};
use succinctly::jq::{self, presentation_src, ReindexedDoc, SrcRef};
use succinctly::yaml::{YamlCursor, YamlField, YamlIndex, YamlValue};

use super::source_presentation;
use super::{CommentTree, Expr, GatheredSource, OwnedValue, QueryResult};
use crate::cli::InputFormat;

type Yaml<'a> = YamlCursor<'a, Vec<u64>>;

/// A parent [`EaPresentation::copy_parent`] remembers: (document, node id, its close's position,
/// its excess).
type ParentSpan = (usize, usize, usize, i32);

/// A cursor into a document's reindexed copy.
type Copy<'c> = succinctly::json::light::JsonCursor<'c>;

/// A source's index, kept from its reading, and the node id of each of its documents.
type SourceIndex = (YamlIndex<Vec<u64>>, Vec<usize>);

/// The size of the direct-mapped tables of [`EaPresentation`].
const SLOTS: usize = 64;

/// How many walks of one mapping [`EaPresentation::member`] takes before it indexes its keys.
const WALKS: u32 = 8;

/// A direct-mapped table of [`SLOTS`]: (document, node id) and what is remembered of it.
type Slots<T> = Box<[Option<((usize, usize), T)>; SLOTS]>;

/// The slot of `key` in a direct-mapped table of [`SLOTS`].
fn slot_of((at, id): (usize, usize)) -> usize {
    (id ^ at.rotate_left(7)) % SLOTS
}

/// A map keyed by node ids, which are already well spread: hashed by one multiply each word
/// rather than SipHash, which was most of the cost of following a handle.
type IdMap<K, V> = HashMap<K, V, BuildHasherDefault<IdHasher>>;

#[derive(Default)]
struct IdHasher(u64);

impl Hasher for IdHasher {
    fn finish(&self) -> u64 {
        self.0
    }

    fn write(&mut self, bytes: &[u8]) {
        for &byte in bytes {
            self.write_u64(u64::from(byte));
        }
    }

    fn write_u64(&mut self, word: u64) {
        self.0 = (self.0.rotate_left(5) ^ word).wrapping_mul(0x51_7c_c1_b7_27_22_0a_95);
    }

    fn write_usize(&mut self, word: usize) {
        self.write_u64(word as u64);
    }
}

/// The presentation gate of one `--eval-all` evaluation, and what its handles are followed through.
pub(super) struct EaPresentation {
    /// Each listed document's source (an index into the run's sources) and place in that source.
    documents: Vec<(usize, usize)>,
    /// The reindexed copy of each listed document, as the evaluation leaves them.
    kept: Vec<Option<ReindexedDoc>>,
    /// Each source's index, kept from its reading, and the node id of each of its documents;
    /// `None` for a source whose presentation is not followed.
    indexes: Vec<Option<SourceIndex>>,
    /// (document, copy's node id) -> the source's node id, for the containers met lately: the
    /// elements of one container are followed one after another, so a small direct-mapped table
    /// finds their parent (and its parents) again without growing with the result.
    nodes: RefCell<Slots<usize>>,
    /// The (document, source mapping's node id) of the mappings walked lately, and how many
    /// times each was, direct-mapped.
    seen: RefCell<Slots<u32>>,
    /// (document, source mapping's node id) -> what is known of its keys.
    members: RefCell<IdMap<(usize, usize), Members>>,
    /// The copy's parent last found at each depth below a handle's node ([`Self::copy_parent`]):
    /// (document, node id, its close's position, its excess).
    parents: std::cell::Cell<[Option<ParentSpan>; 8]>,
    /// The last element [`Self::element`] answered: (document, copy's sequence node id, copy's
    /// element node id, source element node id).
    last_element: std::cell::Cell<Option<(usize, usize, usize, usize)>>,
    /// (document, copy's sequence node id) -> each of its elements' node id -> the source
    /// element's.
    elements: RefCell<IdMap<(usize, usize), IdMap<usize, usize>>>,
    /// The (document, copy mapping's node id) of the mappings [`Self::mapped_member`] was asked
    /// about lately, and how many times each was, direct-mapped.
    asked: RefCell<Slots<u32>>,
    /// (document, copy mapping's node id) -> each of its member values' node id -> the source
    /// member value's, for a mapping asked more than [`WALKS`] times.
    copy_members: RefCell<IdMap<(usize, usize), IdMap<usize, usize>>>,
    result_nodes: Vec<Option<SrcRef>>,
    pub(super) direct_yaml: bool,
    // Declared last, so that it closes after everything above is dropped.
    _gate: presentation_src::Guard,
}

pub(super) fn any_bad_int_bytes(srcs: &[GatheredSource]) -> bool {
    let u = |c: u8| c.is_ascii_digit() || matches!(c, b'_' | b'.');
    srcs.iter().any(|(b, f, ..)| {
        *f == InputFormat::Yaml
            && (b.contains(&b'!')
                || b.windows(2).any(|w| {
                    (w[0] == b'0' && b"xXoObB".contains(&w[1]))
                        || (w[0] == b'_' && u(w[1]))
                        || (w[1] == b'_' && u(w[0]))
                })
                || b.split(|c| !c.is_ascii_digit()).any(|s| s.len() >= 19))
    })
}

/// Which of the run's `sources` may hold presentation a result's handles name: each YAML source
/// whose text spells some, where the output is YAML (`presents`); none otherwise, so that
/// `-o=json` and plain YAML keep no index and open no gate.
pub(super) fn presented_sources(presents: bool, all: bool, srcs: &[GatheredSource]) -> Vec<bool> {
    let bad = any_bad_int_bytes(srcs);
    if !presents && !all && !bad {
        return Vec::new();
    }
    let marked: Vec<bool> = srcs
        .iter()
        .map(|(b, f, ..)| *f == InputFormat::Yaml && (all || bad || spells_presentation(b)))
        .collect();
    if marked.contains(&true) {
        marked
    } else {
        Vec::new()
    }
}

/// Whether `text` may spell presentation (`presentation_src::may_hold_presentation`), not counting
/// the bare `---` lines that separate its documents, which every stream of several documents has
/// and no node carries: one scan of each document's text.
fn spells_presentation(text: &[u8]) -> bool {
    let mut from = 0;
    for at in separators(text) {
        if at < from {
            continue;
        }
        let end = text[at..]
            .iter()
            .position(|&b| b == b'\n')
            .map_or(text.len(), |nl| at + nl);
        let rest = &text[at + 3..end];
        let rest = rest.strip_suffix(b"\r").unwrap_or(rest);
        if !rest.iter().all(|&b| b == b' ' || b == b'\t') {
            continue;
        }
        if presentation_src::may_hold_presentation_in(text, from, at) {
            return true;
        }
        from = (end + 1).min(text.len());
    }
    presentation_src::may_hold_presentation_in(text, from, text.len())
}

/// The offset of each `---` that starts a line of `text`, in order. A block of bytes is tested
/// without a branch per byte, which the compiler vectorizes; a walk of every line cost more than
/// the scans of the documents' text on a stream of plain documents.
fn separators(text: &[u8]) -> Vec<usize> {
    const BLOCK: usize = 64;
    let starts = |at: usize| (at == 0 || text[at - 1] == b'\n') && text[at..].starts_with(b"---");
    let mut found = Vec::new();
    if starts(0) {
        found.push(0);
    }
    let mut base = 0;
    // A block is tested with the two bytes after it, for a `\n--` whose dashes cross its end.
    while base + BLOCK + 2 < text.len() {
        let mut hit = 0u8;
        for ((&b, &dash), &dash2) in text[base..base + BLOCK]
            .iter()
            .zip(&text[base + 1..=base + BLOCK])
            .zip(&text[base + 2..base + BLOCK + 2])
        {
            hit |= u8::from(b == b'\n') & u8::from(dash == b'-') & u8::from(dash2 == b'-');
        }
        if hit != 0 {
            found.extend((base + 1..=base + BLOCK).filter(|&at| starts(at)));
        }
        base += BLOCK;
    }
    found.extend((base + 1..text.len()).filter(|&at| starts(at)));
    found
}

/// Opens the gate for the document list `documents` of the run's `sources`, of which those with an
/// index in `indexes` ([`presented_sources`], read by `eval_all_documents_keeping`) may be
/// stamped; `None` where none has one.
pub(super) fn enter(
    sources: &[GatheredSource],
    indexes: Vec<Option<YamlIndex<Vec<u64>>>>,
    documents: &[(OwnedValue, usize, usize, bool)],
    keep_all: bool,
) -> Option<EaPresentation> {
    if documents.is_empty() || (!keep_all && indexes.iter().all(Option::is_none)) {
        return None;
    }
    let indexes: Vec<Option<SourceIndex>> = indexes
        .into_iter()
        .zip(sources)
        .map(|(index, (bytes, ..))| {
            let index = index?;
            let documents = document_roots(&index, bytes)?;
            Some((index, documents))
        })
        .collect();
    let mut places = Vec::with_capacity(documents.len());
    let mut wanted = Vec::with_capacity(documents.len());
    // The documents are listed in the order of their sources, so each search starts at the last
    // document's source: one pass over the sources for the whole list.
    let mut last = 0;
    for (_, file, document, json_sourced) in documents {
        let of_file = |source: &GatheredSource| source.4 == *file;
        let source = sources
            .get(last..)
            .and_then(|rest| rest.iter().position(of_file))
            .map(|at| last + at)
            .or_else(|| sources.iter().position(of_file));
        last = source.unwrap_or(last);
        wanted.push(
            keep_all
                || (!json_sourced
                    && source.is_some_and(|at| indexes.get(at).is_some_and(Option::is_some))),
        );
        places.push((source.unwrap_or(usize::MAX), *document));
    }
    let direct_yaml = places.iter().any(|&(s, d)| {
        indexes
            .get(s)
            .and_then(Option::as_ref)
            .and_then(|(x, r)| x.root(&sources.get(s)?.0).at_node_id(*r.get(d)?))
            .is_some_and(|r| jq::yq_cursor_json_int_error(&r.value(), Some(&r)).is_some())
    });
    if direct_yaml {
        wanted = vec![false; sources.iter().map(|s| s.4 + 1).max().unwrap_or(0)];
        sources
            .iter()
            .zip(&indexes)
            .for_each(|(s, idx)| wanted[s.4] = idx.is_some());
    }
    let gate = presentation_src::enter_documents(wanted)?;
    if direct_yaml {
        for (s, idx) in sources
            .iter()
            .zip(&indexes)
            .filter_map(|(s, i)| Some((s, &i.as_ref()?.0)))
        {
            presentation_src::register_document(s.4, idx.root(&s.0).document_token());
        }
    }
    Some(EaPresentation {
        documents: places,
        kept: Vec::new(),
        indexes,
        nodes: RefCell::new(Box::new([None; SLOTS])),
        seen: RefCell::new(Box::new([None; SLOTS])),
        members: RefCell::default(),
        parents: std::cell::Cell::new([None; 8]),
        last_element: std::cell::Cell::new(None),
        elements: RefCell::default(),
        asked: RefCell::new(Box::new([None; SLOTS])),
        copy_members: RefCell::default(),
        result_nodes: Vec::new(),
        direct_yaml,
        _gate: gate,
    })
}

impl EaPresentation {
    fn direct_cursor<'a>(&'a self, src: SrcRef, srcs: &'a [GatheredSource]) -> Option<Yaml<'a>> {
        let (f, id) = presentation_src::resolve_document(src)?;
        let s = srcs.iter().position(|x| x.4 == f)?;
        let (idx, _) = self.indexes.get(s)?.as_ref()?;
        idx.root(&srcs[s].0).at_node_id(id)
    }

    #[cold]
    #[inline(never)]
    pub(super) fn eval_direct<'a>(
        &mut self,
        expr: &Expr,
        docs: &[(OwnedValue, usize, usize, bool)],
        origins: bool,
        srcs: &[GatheredSource],
    ) -> (QueryResult<'a, Vec<u64>>, Option<Vec<jq::ResultOrigin>>) {
        use super::format_yaml_value_from_tree as fmt_yaml;
        use presentation_src::SourceFormat as Sf;
        let cursors: Vec<_> = self
            .documents
            .iter()
            .map(|&(s, d)| {
                let (x, r) = self.indexes.get(s)?.as_ref()?;
                x.root(&srcs.get(s)?.0).at_node_id(*r.get(d)?)
            })
            .collect();
        let (mut orgs, mut nodes) = (origins.then(Vec::new), Vec::new());
        let cur = |s| self.direct_cursor(s, srcs);
        let fmt = |v: &OwnedValue, f: Sf| match f {
            Sf::JsonIntError(d) => jq::yq_owned_json_int_error_msg_with(v, &cur, d),
            Sf::Yaml(i, nl) => Some(fmt_yaml(v, &self.tree_of(v, srcs)?, i, nl)),
            Sf::Props => Some(jq::format_yq_props_from_tree(v, &self.tree_of(v, srcs)?)),
            Sf::ShadowedRootYaml(..) => None,
        };
        let res = presentation_src::with_yaml_formatter(&fmt, || {
            jq::eval_yaml_documents_together(expr, &cursors, docs, orgs.as_mut(), Some(&mut nodes))
        });
        self.result_nodes = nodes;
        (res, orgs)
    }

    #[cold]
    #[inline(never)]
    pub(super) fn json_int_error(
        &self,
        i: usize,
        item: &OwnedValue,
        total: usize,
        srcs: &[GatheredSource],
    ) -> Option<String> {
        if !self.direct_yaml {
            return None;
        }
        let cur = |s| self.direct_cursor(s, srcs);
        if let Some(n) = (self.result_nodes.len() == total)
            .then(|| self.result_nodes[i].and_then(cur))
            .flatten()
        {
            return jq::yq_cursor_json_int_error_msg_at_depth::<YamlValue<'_>>(&n, 1);
        }
        jq::yq_owned_json_int_error_msg_with(item, &cur, 1)
    }
    /// Keeps the reindexed copies the evaluation hands back, which the handles name.
    pub(super) fn keep(&mut self, kept: Vec<Option<ReindexedDoc>>, nodes: Vec<Option<SrcRef>>) {
        // A run that stamped nothing has nothing to follow: its copies are dropped now, as they
        // were before the gate, rather than held to the end of the output.
        if presentation_src::stamped() {
            self.kept = kept;
            self.result_nodes = nodes;
        } else {
            self.indexes.clear();
        }
    }

    #[cold]
    #[inline(never)]
    pub(super) fn split_cursor<'a>(
        &'a self,
        index: usize,
        total: usize,
        sources: &'a [GatheredSource],
    ) -> Option<super::SplitNode<'a>> {
        use super::{SplitCursor, SplitNode};
        let (at, node) = (self.result_nodes.len() == total)
            .then(|| presentation_src::resolve_document(self.result_nodes[index]?))??;
        let copy = self.kept.get(at)?.as_ref()?.root().at_node_id(node)?;
        let (src, doc) = *self.documents.get(at)?;
        if let Some((idx, roots)) = self.indexes.get(src).and_then(Option::as_ref) {
            let root = idx
                .root(&sources.get(src)?.0)
                .at_node_id(*roots.get(doc)?)?;
            if let Some(yn) = self.source_node(at, &copy, &root, 0, false) {
                return Some(SplitNode(Some(SplitCursor::Yaml(yn)), Some(root)));
            }
        }
        Some(SplitNode(Some(SplitCursor::Json(copy)), None))
    }

    /// The presentation tree of `--eval-all` result `index` when the evaluator emitted it as a
    /// live node cursor (e.g. `. as $d | $d`, `.l, .a`), together with whether it stands at a
    /// document root (keeping root head/foot comments and preamble, matching `yq ea '.'`).
    #[cold]
    #[inline(never)]
    pub(super) fn result_tree(
        &self,
        index: usize,
        item: &OwnedValue,
        total: usize,
        sources: &[GatheredSource],
    ) -> Option<(CommentTree, bool)> {
        if self.result_nodes.len() != total {
            return None;
        }
        let src = self.result_nodes.get(index).copied().flatten()?;
        if self.direct_yaml {
            let (f, id) = presentation_src::resolve_document(src)?;
            let s = sources.iter().position(|x| x.4 == f)?;
            if let Some(at) = self.documents.iter().position(|&(ds, d)| {
                ds == s && self.indexes[s].as_ref().and_then(|(_, r)| r.get(d)) == Some(&id)
            }) {
                return self.root_tree(at, item, sources).map(|t| (t, true));
            }
            return self.node_tree(src, item, sources).map(|t| (t, false));
        }
        let (at, node) = presentation_src::resolve_document(src)?;
        let copy_node = self.kept.get(at)?.as_ref()?.root().at_node_id(node)?;
        if copy_node.document_parent().is_none() {
            return self.root_tree(at, item, sources).map(|tree| (tree, true));
        }
        self.node_tree(src, item, sources).and_then(|mut tree| {
            // Standalone non-root sequence elements keep their head comment, not the trailing
            // foot comment between elements (matching `yq v4.53.3`).
            let meta = tree.meta().clone();
            if !meta.foot_comment().is_empty() {
                *tree.meta_mut() =
                    meta.with_head_foot_of(meta.head_comment().to_vec(), Vec::new(), &meta);
            }
            non_empty_tree(tree).map(|tree| (tree, false))
        })
    }

    #[cold]
    #[inline(never)]
    fn root_tree(
        &self,
        at: usize,
        item: &OwnedValue,
        sources: &[GatheredSource],
    ) -> Option<CommentTree> {
        let (source_at, in_source) = *self.documents.get(at)?;
        let (bytes, ..) = sources.get(source_at)?;
        let (index, roots) = self.indexes.get(source_at)?.as_ref()?;
        let root = index.root(bytes).at_node_id(*roots.get(in_source)?)?;
        (self.direct_yaml || root.may_hold_presentation()).then_some(())?;
        let (value, mut tree) =
            super::to_owned_with_comments::<_, super::YqSemantics>(&root.value(), Some(&root))
                .ok()?;
        source_presentation::values_hold(item, &value, copy_holds)
            .then(|| {
                // `ea` does not header-preprocess later files; strip an embedded `---` after a
                // comment so `render_eval_all_results` prints one separator followed by the
                // comment lines.
                if source_at > 0 && in_source == 0 {
                    let meta = tree.meta().clone();
                    if let Some(preamble) = meta.preamble().filter(|p| p.contains("\n---")) {
                        let cleaned: String = preamble
                            .split_inclusive('\n')
                            .filter(|line| line.trim_end_matches(['\n', '\r', ' ', '\t']) != "---")
                            .collect();
                        *tree.meta_mut() =
                            meta.with_preamble((!cleaned.is_empty()).then_some(cleaned));
                    }
                }
                tree
            })
            .and_then(non_empty_tree)
    }

    /// The presentation tree of `value`, a result of the evaluation, from the handles its arrays
    /// and mappings carry; `None` where none resolves.
    pub(super) fn tree_of(
        &self,
        value: &OwnedValue,
        sources: &[GatheredSource],
    ) -> Option<CommentTree> {
        self.tree_of_in(&self.kept, value, sources)
    }

    /// [`Self::tree_of`] against a live slice of reindexed documents during evaluation (#7018).
    pub(super) fn tree_of_in(
        &self,
        kept: &[Option<ReindexedDoc>],
        value: &OwnedValue,
        sources: &[GatheredSource],
    ) -> Option<CommentTree> {
        source_presentation::tree_with(
            value,
            &|src, item| self.node_tree_in(kept, src, item, sources),
            &|src, flow_only| self.map_meta_in(kept, src, flow_only, sources),
        )
    }

    #[cold]
    #[inline(never)]
    fn map_meta_in(
        &self,
        kept: &[Option<ReindexedDoc>],
        src: SrcRef,
        flow_only: bool,
        sources: &[GatheredSource],
    ) -> (bool, bool) {
        (|| {
            let (at, node) = presentation_src::resolve_document(src)?;
            let copy = kept.get(at)?.as_ref()?.root().at_node_id(node)?;
            let &(src_at, doc_at) = self.documents.get(at)?;
            let (idx, roots) = self.indexes.get(src_at)?.as_ref()?;
            let root = idx
                .root(&sources.get(src_at)?.0)
                .at_node_id(*roots.get(doc_at)?)?;
            self.source_node(at, &copy, &root, 0, false)
        })()
        .filter(|n| !n.is_alias())
        .map_or((false, false), |n| {
            (
                n.style() == "flow",
                !flow_only && n.explicit_tag_of_non_alias().is_some(),
            )
        })
    }

    fn node_tree(
        &self,
        src: SrcRef,
        item: &OwnedValue,
        sources: &[GatheredSource],
    ) -> Option<CommentTree> {
        self.node_tree_in(&self.kept, src, item, sources)
    }

    fn node_tree_in(
        &self,
        kept: &[Option<ReindexedDoc>],
        src: SrcRef,
        item: &OwnedValue,
        sources: &[GatheredSource],
    ) -> Option<CommentTree> {
        if self.direct_yaml {
            let node = self.direct_cursor(src, sources)?;
            return source_presentation::node_tree_where(&node, item, copy_holds)
                .and_then(non_empty_tree);
        }
        let (at, node) = presentation_src::resolve_document(src)?;
        let copy = kept.get(at)?.as_ref()?;
        let copy_root = copy.root();
        let copy_node = copy_root.at_node_id(node)?;
        let (source_at, in_source) = *self.documents.get(at)?;
        let (bytes, ..) = sources.get(source_at)?;
        let (index, roots) = self.indexes.get(source_at)?.as_ref()?;
        let root = index.root(bytes).at_node_id(*roots.get(in_source)?)?;
        let node = self.source_node(at, &copy_node, &root, 0, false)?;
        // A node whose own lines spell no presentation has nothing to give, as on the one-document
        // route, which does not stamp it.
        let plain = if matches!(item, OwnedValue::Array(_) | OwnedValue::Object(_)) {
            !node.may_hold_presentation()
        } else {
            !node.scalar_may_hold_presentation()
        };
        if plain {
            return None;
        }
        let tree = source_presentation::node_tree_where(&node, item, copy_holds)?;
        non_empty_tree(tree)
    }

    /// The source node of document `at` (whose root is `root`) that the copy's node `copy` stands
    /// for. A parent's is remembered (`remember`), so the elements of one container cost one walk
    /// up from it; an element's own is not, as no other handle asks for it again.
    fn source_node<'a>(
        &self,
        at: usize,
        copy: &Copy<'_>,
        root: &Yaml<'a>,
        depth: usize,
        remember: bool,
    ) -> Option<Yaml<'a>> {
        if depth > succinctly::jq::MAX_VALUE_TREE_DEPTH {
            return None;
        }
        let key = (at, copy.node_id());
        let slot = slot_of(key);
        if remember {
            if let Some((_, id)) = self.nodes.borrow()[slot].filter(|(seen, _)| *seen == key) {
                return root.at_node_id(id);
            }
        }
        let node = match self.copy_parent(at, copy, depth) {
            None => *root,
            Some(parent) => {
                let source_parent = self.source_node(at, &parent, root, depth + 1, true)?;
                if let Some(fields) = parent.value().as_object() {
                    self.mapped_member(at, &parent, &fields, copy, &source_parent)?
                } else {
                    self.element(at, &parent, copy, &source_parent)?
                }
            }
        };
        if remember {
            self.nodes.borrow_mut()[slot] = Some((key, node.node_id()));
        }
        Some(node)
    }

    /// The parent of the copy's node `copy`, `depth` steps below the node a handle names. The
    /// parent at each depth is remembered, and checked first together with its next sibling: the
    /// handles of a built sequence name nodes in document order, so `.items[].v` finds each item
    /// as the sibling after the last, where a search back from the child (`enclose`) was most of
    /// the cost of following a handle.
    fn copy_parent<'c>(&self, at: usize, copy: &Copy<'c>, depth: usize) -> Option<Copy<'c>> {
        let mut parents = self.parents.get();
        let id = copy.node_id();
        let holds = |&(seen, parent, close, excess): &ParentSpan| {
            seen == at && parent < id && id < close && copy.excess() == excess + 1
        };
        let last = parents.get(depth).copied().flatten();
        if let Some(last) = last.filter(holds) {
            return copy.at_node_id(last.1);
        }
        // The sibling after the last parent: the next item of the sequence being built.
        let next = last
            .filter(|&(seen, _, _, _)| seen == at)
            .and_then(|(_, parent, _, _)| copy.at_node_id(parent)?.next_sibling())
            .and_then(|next| Some((at, next.node_id(), next.subtree_end()?, next.excess())));
        let found = match next.filter(holds) {
            Some(next) => (copy.at_node_id(next.1)?, next),
            None => {
                let parent = copy.document_parent()?;
                let span = (at, parent.node_id(), parent.subtree_end()?, parent.excess());
                (parent, span)
            }
        };
        if let Some(slot) = parents.get_mut(depth) {
            *slot = Some(found.1);
            self.parents.set(parents);
        }
        Some(found.0)
    }

    /// The member of the source mapping `source` that the member value `copy` of the copy's
    /// mapping `fields` (the node `parent`) stands for. Finding it reads every member of both
    /// mappings ([`copy_member`], [`positional_member`]), so a mapping asked more than [`WALKS`]
    /// times lately (`[.[]]` over a wide mapping) is listed beside its source once instead, into a
    /// map from each copy member's node id to its source member's: a walk per handle made `ea`
    /// quadratic in the mapping's width.
    fn mapped_member<'a, C: DocumentCursor>(
        &self,
        at: usize,
        parent: &C,
        fields: &<C::Value as DocumentValue>::Fields,
        copy: &C,
        source: &Yaml<'a>,
    ) -> Option<Yaml<'a>> {
        let key = (at, parent.node_id());
        if let Some(members) = self.copy_members.borrow().get(&key) {
            return source.at_node_id(*members.get(&copy.node_id())?);
        }
        let asked = {
            let mut asked = self.asked.borrow_mut();
            let slot = &mut asked[slot_of(key)];
            match slot {
                Some((seen, walks)) if *seen == key => {
                    *walks += 1;
                    *walks
                }
                _ => {
                    *slot = Some((key, 1));
                    1
                }
            }
        };
        if asked <= WALKS {
            let (name, place, count) = copy_member(fields, copy)?;
            let name = name.value();
            let name = name.as_str()?;
            return positional_member(place, count, source, &name)
                .or_else(|| self.member(at, source, &name));
        }
        let YamlValue::Mapping(source_fields) = source.value() else {
            return None;
        };
        let mut copies = Vec::new();
        let mut rest = fields.clone();
        while let Some((name, value, next)) = rest.uncons_cursors() {
            copies.push((name, value.node_id()));
            rest = next;
        }
        let mut sources = Vec::with_capacity(copies.len());
        let mut rest = source_fields;
        while let Some((field, next)) = rest.uncons() {
            sources.push(field);
            rest = next;
        }
        // The copy's `k`th member is the source's when the two have as many members and its key
        // reads the same ([`positional_member`]); any other is looked up by key.
        let positional = sources.len() == copies.len();
        let mut members = IdMap::default();
        for (place, (name, id)) in copies.into_iter().enumerate() {
            let name = name.value();
            let Some(name) = name.as_str() else {
                continue;
            };
            let found = sources
                .get(place)
                .filter(|field| {
                    positional
                        && matches!(field.key(), YamlValue::String(key)
                            if key.as_str().ok().as_deref() == Some(&*name))
                })
                .map(YamlField::value_cursor)
                .or_else(|| self.member(at, source, &name));
            if let Some(found) = found {
                members.insert(id, found.node_id());
            }
        }
        let found = members
            .get(&copy.node_id())
            .and_then(|id| source.at_node_id(*id));
        self.copy_members.borrow_mut().insert(key, members);
        found
    }

    /// The value of member `name` of the source mapping `parent`, as `source_positions` finds one
    /// (#4646): a mapping is walked for each lookup until it has been asked [`WALKS`] times lately,
    /// and then its keys are indexed once (the last of equal keys wins, as in a walk); a mapping
    /// with a merge key is always walked. Most mappings are asked once or for a few members (one
    /// or two of each item), which a walk answers sooner than an index, and indexing each would
    /// grow with the result.
    fn member<'a>(&self, at: usize, parent: &Yaml<'a>, name: &str) -> Option<Yaml<'a>> {
        let fields = parent.value().as_object()?;
        let key = (at, parent.node_id());
        let mut members = self.members.borrow_mut();
        #[allow(clippy::map_entry)] // the walks return before an entry is made
        if !members.contains_key(&key) {
            let mut seen = self.seen.borrow_mut();
            let slot = &mut seen[slot_of(key)];
            match slot {
                Some((seen, walks)) if *seen == key && *walks >= WALKS => {}
                Some((seen, walks)) if *seen == key => {
                    *walks += 1;
                    return fields.find_cursor(name);
                }
                _ => {
                    *slot = Some((key, 1));
                    return fields.find_cursor(name);
                }
            }
            let indexed = fields.head_key_cursor().is_some().then(|| {
                let mut keys = HashMap::new();
                let mut rest = fields.clone();
                while let Some((field, next)) = rest.uncons() {
                    rest = next;
                    if let YamlValue::String(text) = field.key() {
                        if let Ok(text) = text.as_str() {
                            keys.insert(text.to_string(), field.value_cursor().node_id());
                        }
                    }
                }
                keys
            });
            members.insert(key, indexed.map_or(Members::Walked, Members::Indexed));
        }
        let id = match members.get(&key) {
            Some(Members::Indexed(keys)) => keys.get(name).copied(),
            _ => None,
        };
        drop(members);
        id.and_then(|id| parent.at_node_id(id))
            .or_else(|| fields.find_cursor(name))
    }

    /// The element of the source sequence `source` that the element `child` of its copy `copy`
    /// stands for. The two are listed side by side once, into a map from each copy element's
    /// node id to its source element's.
    fn element<'a, C: DocumentCursor>(
        &self,
        at: usize,
        copy: &C,
        child: &C,
        source: &Yaml<'a>,
    ) -> Option<Yaml<'a>> {
        // The elements of a sequence are mostly asked for in order: the one after the last
        // answered is its source element's next sibling, with no listing.
        let after_last = self
            .last_element
            .get()
            .filter(|&(seen, parent, _, _)| seen == at && parent == copy.node_id());
        if let Some((_, _, last_copy, last_source)) = after_last {
            let follows = child
                .at_node_id(last_copy)
                .and_then(|last| last.next_sibling())
                .is_some_and(|next| next.node_id() == child.node_id());
            if follows {
                if let Some(next) = source
                    .at_node_id(last_source)
                    .and_then(|last| last.next_sibling())
                {
                    self.last_element.set(Some((
                        at,
                        copy.node_id(),
                        child.node_id(),
                        next.node_id(),
                    )));
                    return Some(next);
                }
            }
        }
        let found = self.listed_element(at, copy, child, source)?;
        self.last_element
            .set(Some((at, copy.node_id(), child.node_id(), found.node_id())));
        Some(found)
    }

    /// [`Self::element`] from the listing of the two sequences.
    fn listed_element<'a, C: DocumentCursor>(
        &self,
        at: usize,
        copy: &C,
        child: &C,
        source: &Yaml<'a>,
    ) -> Option<Yaml<'a>> {
        let key = (at, copy.node_id());
        if let Some(elements) = self.elements.borrow().get(&key) {
            return source.at_node_id(*elements.get(&child.node_id())?);
        }
        let mut elements = IdMap::default();
        let mut copies = copy.value().as_array()?;
        let mut sources = source.value().as_array()?;
        while let (Some((copied, next_copy)), Some((element, next))) = (
            DocumentElements::uncons_cursor(&copies),
            DocumentElements::uncons_cursor(&sources),
        ) {
            elements.insert(copied.node_id(), element.node_id());
            copies = next_copy;
            sources = next;
        }
        let found = elements
            .get(&child.node_id())
            .and_then(|id| source.at_node_id(*id));
        self.elements.borrow_mut().insert(key, elements);
        found
    }
}

/// The source member that the copy's member at `place` of a mapping of `copies` members stands
/// for: where the source mapping `source` has as many members (no merge key expanded, no
/// repeated key collapsed), the copy's `k`th member is the source's, whose key must then read
/// `name`. Steps over siblings only, where a walk by key reads every key; `None` sends
/// the lookup to [`EaPresentation::member`].
fn positional_member<'a>(
    place: usize,
    copies: usize,
    source: &Yaml<'a>,
    name: &str,
) -> Option<Yaml<'a>> {
    let YamlValue::Mapping(mut rest) = source.value() else {
        return None;
    };
    let mut sources = 0usize;
    let mut found = None;
    while let Some((field, next)) = rest.uncons() {
        if sources == place {
            found = Some(field);
        }
        sources += 1;
        rest = next;
    }
    let field = found.filter(|_| sources == copies)?;
    let YamlValue::String(key) = field.key() else {
        return None;
    };
    (key.as_str().ok()? == name).then(|| field.value_cursor())
}

/// The key of the copy's member value `copy` in the mapping `fields`, the member's place and the
/// mapping's member count ([`positional_member`]): one walk of the copy's siblings.
fn copy_member<C: DocumentCursor>(
    fields: &<C::Value as DocumentValue>::Fields,
    copy: &C,
) -> Option<(C, usize, usize)> {
    let mut found = None;
    let mut count = 0usize;
    let mut rest = fields.clone();
    while let Some((key, value, next)) = rest.uncons_cursors() {
        if value.node_id() == copy.node_id() {
            found = Some((key, count));
        }
        count += 1;
        rest = next;
    }
    found.map(|(key, place)| (key, place, count))
}

/// What is known of one source mapping's keys ([`EaPresentation::member`]), once it has been
/// asked for a member twice.
enum Members {
    /// The mapping has been looked up before, so its keys are indexed: key -> value node id.
    Indexed(HashMap<String, usize>),
    /// The mapping has a merge key, which only a walk answers.
    Walked,
}

/// A tree that says nothing is no tree: the element prints as it did without one, and a
/// sequence of such elements allocates no table of trees.
fn non_empty_tree(tree: CommentTree) -> Option<CommentTree> {
    match &tree {
        CommentTree::Silent(_) => None,
        CommentTree::Leaf(meta) if meta.is_empty() => None,
        _ => Some(tree),
    }
}

/// The node id of each document of the source `bytes` that `index` indexes.
fn document_roots(index: &YamlIndex<Vec<u64>>, bytes: &[u8]) -> Option<Vec<usize>> {
    let YamlValue::Sequence(mut rest) = index.root(bytes).value() else {
        return None;
    };
    let mut documents = Vec::new();
    while let Some((document, next)) = DocumentElements::uncons_cursor(&rest) {
        documents.push(document.node_id());
        rest = next;
    }
    Some(documents)
}

/// Whether the scalar `copy`, read from a document's reindexed copy, is the value of the source
/// node that reads as `source`. The copy keeps a number's spelling but not a null's or a boolean's
/// (`~`, `True`), and spells an integer as a literal, so the check is by kind and value: the copy
/// was made from that very node, and the check only turns a step that led elsewhere into lost
/// presentation.
fn copy_holds(copy: &OwnedValue, source: &OwnedValue) -> bool {
    if source_presentation::same_scalar(copy, source) {
        return true;
    }
    let number = |value: &OwnedValue| match value {
        OwnedValue::Int(n) => Some((true, *n as f64, *n)),
        OwnedValue::Float(f) => Some((false, *f, 0)),
        OwnedValue::NumberLiteral(succinctly::jq::NumberRepr::Int(n), _) => {
            Some((true, *n as f64, *n))
        }
        OwnedValue::NumberLiteral(succinctly::jq::NumberRepr::Float(f), _) => Some((false, *f, 0)),
        _ => None,
    };
    match (number(copy), number(source)) {
        (Some((true, _, x)), Some((true, _, y))) => x == y,
        (Some((false, x, _)), Some((false, y, _))) => x.to_bits() == y.to_bits(),
        (Some(_), _) | (_, Some(_)) => false,
        (None, None) => {
            matches!(
                (&*copy.canonical(), &*source.canonical()),
                (OwnedValue::Null, OwnedValue::Null)
            ) || matches!(
                (&*copy.canonical(), &*source.canonical()),
                (OwnedValue::Bool(x), OwnedValue::Bool(y)) if x == y
            )
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The block scan finds every `---` at a line start, wherever the blocks cut the text.
    #[test]
    fn separators_match_a_line_walk_5429() {
        for pad in 0..140 {
            for at in [0usize, 1, 62, 63, 64, 65, 66, 127, 128, 129] {
                let mut text = vec![b'a'; pad];
                text.extend_from_slice(b"\nx: 1\n");
                text.extend(std::iter::repeat_n(b'b', at));
                text.extend_from_slice(b"\n---\ny: 2\n--- \n- --\n---");
                let found = separators(&text);
                let walked: Vec<usize> = (0..text.len())
                    .filter(|&i| (i == 0 || text[i - 1] == b'\n') && text[i..].starts_with(b"---"))
                    .collect();
                assert_eq!(found, walked, "pad {pad} at {at}");
            }
        }
        assert_eq!(separators(b"---\na: 1"), vec![0]);
        assert!(!spells_presentation(b"a: 1\n---\nb: 2\n"));
        assert!(spells_presentation(b"a: 1\n---\nb: 2 # c\n"));
        assert!(spells_presentation(b"a: 1\n--- # c\nb: 2\n"));
    }
}
