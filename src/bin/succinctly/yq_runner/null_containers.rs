//! Writes that go through a container tagged `!!null`, which yq reads as a null (#3563).
//!
//! yq v4.53.3 drops the content of `a: !!null {b: 1}` when it decodes the document, so a write
//! below it starts from a null: `.a.c = 2` gives `a: {c: 2}`. Here the content is kept until such a
//! write is made: the source text of a container the program writes below, or updates, is cut down
//! to its tag, and the program runs on that text. The rest of the text is untouched.

use super::*;
use std::ops::Range;

type NodePath = Vec<MetaPathStep>;

/// The input `bytes` with each `!!null` container `expr` writes through cut down to a null, and its
/// index, or `None` when there is none. The bytes are scanned for the tag only for a write over an
/// input that has some tag. Not for a program that asks where a node stands in the source.
pub(super) fn without_written_null_containers(
    expr: &Expr,
    index: &YamlIndex,
    bytes: &[u8],
    header: (bool, bool),
) -> Option<(YamlIndex, Vec<u8>)> {
    const TAG: &[u8] = b"!!null";
    let reads_place = |b: &Builtin| {
        matches!(
            b,
            Builtin::Line | Builtin::Column | Builtin::AtOffset(_) | Builtin::AtPosition(..)
        )
    };
    if index.has_explicit_tags()
        && holds_write(expr)
        && bytes.windows(TAG.len()).any(|at| at == TAG)
        && !jq::walk::contains_builtin(expr, reads_place)
    {
        cut_written_null_containers(expr, index, bytes, header)
    } else {
        None
    }
}

/// [`without_written_null_containers`] past its gate. `None` too when a container cannot be placed
/// in the text, or when the cut text does not read back as the documents with those nulls: the
/// ordinary route then answers with the content.
#[cold]
#[inline(never)]
fn cut_written_null_containers(
    expr: &Expr,
    index: &YamlIndex,
    bytes: &[u8],
    (after_bom, controls_no_head): (bool, bool),
) -> Option<(YamlIndex, Vec<u8>)> {
    let mut cuts = Vec::new();
    let mut expected = Vec::new();
    for (nth, document) in documents(index, bytes).enumerate() {
        let (mut value, tree) =
            to_owned_with_comments::<_, YqSemantics>(&document.value(), Some(&document)).ok()?;
        let mut walk = WriteWalk {
            value: &value,
            tree: &tree,
            written: Vec::new(),
        };
        walk.nodes(expr, vec![Vec::new()], false);
        let written = walk.written;
        for path in &written {
            let node = reshape_presentation::land_meta_path(&document, path)?;
            cuts.push(content_range(node, bytes)?);
        }
        if !written.is_empty() {
            set_null(&mut value, &written);
            expected.push((nth, value, written));
        }
    }
    if cuts.is_empty() {
        return None;
    }
    cuts.sort_by_key(|cut| cut.start);
    cuts.dedup();
    // yq prints the null as the bare tag. A comment after a bare tag is read as the next node's, so
    // the null is spelled out in an input that has one.
    let null: &[u8] = if index.has_comments() { b" null" } else { b" " };
    let mut text = Vec::with_capacity(bytes.len());
    let mut kept = 0;
    for cut in cuts {
        text.extend_from_slice(bytes.get(kept..cut.start)?);
        text.extend_from_slice(null);
        kept = cut.end;
    }
    text.extend_from_slice(&bytes[kept..]);
    let nulled = build_yq_source_with_controls(&text, after_bom, controls_no_head).ok()?;
    let reads_back = {
        let mut cut_documents = documents(&nulled, &text).enumerate();
        expected.iter().all(|(nth, value, written)| {
            cut_documents
                .find(|(at, _)| at == nth)
                .and_then(|(_, cut)| {
                    to_owned_with_comments::<_, YqSemantics>(&cut.value(), Some(&cut)).ok()
                })
                .is_some_and(|(mut read, _)| set_null(&mut read, written) && read.identical(value))
        })
    };
    reads_back.then_some((nulled, text))
}

/// The documents of `text`, which `index` was built from.
fn documents<'a>(
    index: &'a YamlIndex,
    text: &'a [u8],
) -> impl Iterator<Item = YamlCursor<'a, Vec<u64>>> {
    let first = source_documents(index, text).uncons_cursor();
    std::iter::successors(first, |(_, rest)| rest.uncons_cursor()).map(|(document, _)| document)
}

fn is_collection(value: &OwnedValue) -> bool {
    matches!(value, OwnedValue::Object(_) | OwnedValue::Array(_))
}

/// Make each node at `paths` a null; whether they all were there and none was a collection.
fn set_null(value: &mut OwnedValue, paths: &[NodePath]) -> bool {
    let mut scalars = true;
    for path in paths {
        let node = owned_value_at_mut(value, path);
        scalars &= node.as_ref().is_some_and(|node| !is_collection(node));
        if let Some(node) = node {
            *node = OwnedValue::Null;
        }
    }
    scalars
}

/// The bytes between the properties (`!!null`, `&anchor`) of the container `node` and its end.
fn content_range(node: YamlCursor<'_, Vec<u64>>, text: &[u8]) -> Option<Range<usize>> {
    let mut start = node.index().property_start(node.bp_position())?;
    let open = loop {
        let next = skip_space_and_comments(text, start);
        if !matches!(text.get(next)?, b'&' | b'!') {
            break next;
        }
        // A comment between two properties would be read as the null's.
        if text[start..next].contains(&b'#') {
            return None;
        }
        start = next + text[next..].iter().position(u8::is_ascii_whitespace)?;
    };
    let end = if matches!(text[open], b'{' | b'[') {
        flow_end(node, text, open)?
    } else {
        block_end(text, open)
    };
    Some(start..end)
}

fn skip_space_and_comments(text: &[u8], mut at: usize) -> usize {
    while let Some(byte) = text.get(at) {
        if *byte == b'#' {
            at = line_end(text, at);
        } else if byte.is_ascii_whitespace() {
            at += 1;
        } else {
            break;
        }
    }
    at
}

fn line_end(text: &[u8], at: usize) -> usize {
    let rest = &text[at..];
    at + rest.iter().position(|b| *b == b'\n').unwrap_or(rest.len())
}

/// The end of the flow collection `node` that opens at `open`: past its last scalar, only the
/// brackets of the collections that end with it, separators and comments are left.
fn flow_end(mut node: YamlCursor<'_, Vec<u64>>, text: &[u8], open: usize) -> Option<usize> {
    let mut at = open + 1;
    let mut left = 1;
    let mut child = node.first_child();
    while let Some(first) = child {
        node = first;
        at = at.max(node.text_end_position().unwrap_or(0));
        while let Some(next) = node.next_sibling() {
            node = next;
            at = at.max(node.text_end_position().unwrap_or(0));
        }
        let start = node.text_position().filter(|start| *start >= at);
        if let Some(start) = start.filter(|s| matches!(text.get(*s), Some(b'{' | b'['))) {
            left += 1;
            at = start + 1;
        }
        child = node.first_child();
    }
    while left > 0 {
        at = skip_space_and_comments(text, at);
        if matches!(text.get(at)?, b'}' | b']') {
            left -= 1;
        }
        at += 1;
    }
    Some(at)
}

/// The end of the block collection whose first key or dash is at `open`: its last line, with the
/// comment lines yq reads as part of it, those directly below and as deep as it. Lines after a blank
/// one are the enclosing node's.
fn block_end(text: &[u8], open: usize) -> usize {
    let before = text[..open].iter().rev();
    let column = before.take_while(|b| **b != b'\n').count();
    let mut end = line_end(text, open);
    let mut at = end;
    let mut comments: Vec<(usize, usize)> = Vec::new();
    let mut blank = false;
    let mut next = 0;
    while at < text.len() {
        let start = at + 1;
        at = line_end(text, start);
        let line = &text[start..at];
        let indent = line.iter().take_while(|b| **b == b' ').count();
        match line.get(indent) {
            None | Some(b'\r') => blank = true,
            Some(b'#') if blank => {}
            Some(b'#') => comments.push((indent, at)),
            Some(first) => {
                let is_item =
                    *first == b'-' && line.get(indent + 1).is_none_or(u8::is_ascii_whitespace);
                if indent < column || (indent == column && text[open] == b'-' && !is_item) {
                    next = indent;
                    break;
                }
                end = at;
                comments.clear();
                blank = false;
            }
        }
    }
    let inside = |indent: usize| indent > column || (indent == column && (column > next || blank));
    let last = comments.iter().take_while(|c| inside(c.0)).last();
    last.map_or(end, |c| c.1)
}

/// Follows a program's navigation over a document, noting the `!!null` containers it writes
/// through.
struct WriteWalk<'d> {
    value: &'d OwnedValue,
    tree: &'d CommentTree,
    written: Vec<NodePath>,
}

impl WriteWalk<'_> {
    /// The nodes `expr` answers over the nodes `at`. Only plain navigation and writes are followed:
    /// what any other stage answers is not known here, so nothing is noted behind it. `write` is
    /// whether `expr` is a write's target: a read stops at such a container without noting it.
    fn nodes(&mut self, expr: &Expr, at: Vec<NodePath>, write: bool) -> Vec<NodePath> {
        match expr {
            Expr::Identity => at,
            Expr::Paren(inner) | Expr::Optional(inner) => self.nodes(inner, at, write),
            Expr::Pipe(stages) => stages
                .iter()
                .fold(at, |at, stage| self.nodes(stage, at, write)),
            Expr::Comma(branches) => branches
                .iter()
                .flat_map(|branch| self.nodes(branch, at.clone(), write))
                .collect(),
            Expr::Field(_) | Expr::Index { .. } | Expr::Iterate => self
                .without_null_containers(at, write)
                .iter()
                .flat_map(|path| self.children(path, expr))
                .collect(),
            // The target itself is replaced, whatever it held.
            Expr::Assign { path, .. }
            | Expr::MetaAssign { target: path, .. }
            | Expr::Builtin(Builtin::Del(path)) => {
                self.nodes(path, at.clone(), true);
                at
            }
            // These read the target too.
            Expr::CompoundAssign { path, .. }
            | Expr::AlternativeAssign { path, .. }
            | Expr::Update { path, .. } => {
                let targets = self.nodes(path, at.clone(), true);
                let targets = self.without_null_containers(targets, true);
                if let Expr::Update { filter, .. } = expr {
                    self.nodes(filter, targets, false);
                }
                at
            }
            _ => Vec::new(),
        }
    }

    /// `at` without the containers tagged `!!null`, which are noted for a `write`. A document's
    /// root keeps its content, as in yq.
    fn without_null_containers(&mut self, at: Vec<NodePath>, write: bool) -> Vec<NodePath> {
        let (nulls, rest): (Vec<_>, Vec<_>) = at.into_iter().partition(|path| {
            let node = path.iter().fold(self.tree, |node, step| match step {
                MetaPathStep::Key(k) => node.field(k),
                MetaPathStep::Index(i) => node.at_index(*i),
            });
            !path.is_empty()
                && node.meta().tag() == Some("!!null")
                && owned_value_at(self.value, path).is_some_and(is_collection)
        });
        if write {
            self.written.extend(nulls);
        }
        rest
    }

    /// The children of the node at `path` that the navigation step `step` answers.
    fn children(&self, path: &[MetaPathStep], step: &Expr) -> Vec<NodePath> {
        let any = matches!(step, Expr::Iterate);
        let steps: Vec<MetaPathStep> = match owned_value_at(self.value, path) {
            Some(OwnedValue::Object(map)) => map
                .keys()
                .filter(|key| any || matches!(step, Expr::Field(name) if *key == name))
                .map(|key| MetaPathStep::Key(key.to_string()))
                .collect(),
            Some(OwnedValue::Array(items)) => {
                let len = items.len() as i64;
                (0..len)
                    .filter(|i| match step {
                        Expr::Index { idx, .. } => *idx == *i || *idx == *i - len,
                        _ => any,
                    })
                    .map(|i| MetaPathStep::Index(i as usize))
                    .collect()
            }
            _ => Vec::new(),
        };
        let child = |step: MetaPathStep| [path, &[step]].concat();
        steps.into_iter().map(child).collect()
    }
}
