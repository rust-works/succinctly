//! Writes over documents with containers tagged `!!null`, which yq reads as a null (#3563).
//!
//! yq v4.53.3 drops the content of every non-root `!!null` container (`a: !!null {b: 1}`), so
//! `.a.c = 2` gives `a: {c: 2}` and `.z = 1` leaves `a: !!null`. Here the source text of every
//! non-root `!!null` container is cut down to its tag before a write runs.

use super::*;
use std::ops::Range;

type NodePath = Vec<MetaPathStep>;
type NullCandidate<'a> = (usize, usize, YamlCursor<'a, Vec<u64>>);
type Cut = (Range<usize>, bool);

/// The input `bytes` with each non-root `!!null` container cut down to a null, and its index, or
/// `None` when there is none or the program does not write. Zero-cost on untagged YAML and JSON.
pub(super) fn without_written_null_containers(
    expr: &Expr,
    index: &YamlIndex,
    bytes: &[u8],
    header: (bool, bool),
) -> Option<(YamlIndex, Vec<u8>)> {
    if !index.has_explicit_null_tag()
        || !holds_write(expr)
        || jq::walk::contains_builtin(expr, |b| matches!(b, Builtin::AtOffset(_)))
    {
        return None;
    }
    let preserve_pos = jq::walk::contains_builtin(expr, |b| {
        matches!(b, Builtin::Line | Builtin::Column | Builtin::AtPosition(..))
    });
    cut_written_null_containers(index, bytes, header, preserve_pos)
}

/// Strips non-root `!!null` containers from YAML `--eval-all` sources before list evaluation.
pub(super) fn strip_null_containers_from_sources(expr: &Expr, sources: &mut [GatheredSource]) {
    if holds_write(expr)
        && sources
            .iter()
            .any(|s| matches!(s.1, InputFormat::Yaml | InputFormat::Auto) && s.0.contains(&b'!'))
    {
        strip_null_containers_from_sources_cold(expr, sources);
    }
}

#[cold]
#[inline(never)]
fn strip_null_containers_from_sources_cold(expr: &Expr, sources: &mut [GatheredSource]) {
    for (bytes, format, _, after_bom, file_idx) in sources {
        if !matches!(*format, InputFormat::Yaml | InputFormat::Auto) || !bytes.contains(&b'!') {
            continue;
        }
        let no_head = !glue_leading_marker_for(true, *file_idx);
        if let Some((_, text)) = build_yq_source_with_controls(bytes, *after_bom, no_head)
            .ok()
            .and_then(|idx| {
                without_written_null_containers(expr, &idx, bytes, (*after_bom, no_head))
            })
        {
            *bytes = text;
        }
    }
}

/// Past the gate. `None`, so the content is kept, when a container cannot be placed in the text or
/// the cut text does not read back as the same documents with those nulls.
#[cold]
#[inline(never)]
fn cut_written_null_containers(
    index: &YamlIndex,
    bytes: &[u8],
    (after_bom, controls_no_head): (bool, bool),
    preserve_pos: bool,
) -> Option<(YamlIndex, Vec<u8>)> {
    let mut cuts = Vec::new();
    let mut expected = Vec::new();
    for (nth, document) in documents(index, bytes).enumerate() {
        let (mut candidates, aliases) = scan_document(document, index);
        candidates.sort_by_key(|(bp, ..)| *bp);
        candidates.dedup_by_key(|(bp, ..)| *bp);
        if index.has_aliases() {
            candidates.retain(|(bp, close, _)| {
                !aliases
                    .iter()
                    .any(|&(a, t)| !(*bp..=*close).contains(&a) && (*bp + 1..*close).contains(&t))
            });
        }
        if candidates.is_empty() {
            continue;
        }
        for &(_, _, node) in &candidates {
            content_cuts(node, bytes, &mut cuts)?;
        }
        let cut_bps: Vec<usize> = candidates.iter().map(|(bp, ..)| *bp).collect();
        let (mut value, _) =
            to_owned_with_comments::<_, YqSemantics>(&document.value(), Some(&document)).ok()?;
        let mut nulled = Vec::new();
        collect_nulled_paths(&value, document, &cut_bps, &mut Vec::new(), &mut nulled)?;
        set_null(&mut value, &nulled);
        expected.push((nth, value, nulled));
    }
    if cuts.is_empty() {
        return None;
    }
    cuts.sort_by_key(|(range, _)| range.start);
    cuts.dedup();
    let text = apply_cuts(bytes, &cuts, index.has_comments(), preserve_pos)?;
    let nulled = build_yq_source_with_controls(&text, after_bom, controls_no_head).ok()?;
    // A cut that ran past its document would swallow the next one.
    if documents(&nulled, &text).count() != documents(index, bytes).count() {
        return None;
    }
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

/// The bytes between the properties (`!!null`, `&anchor`) of the container `node` and its end,
/// plus any comment gap between two properties.
fn content_cuts(node: YamlCursor<'_, Vec<u64>>, text: &[u8], out: &mut Vec<Cut>) -> Option<()> {
    let mut start = node.index().property_start(node.bp_position())?;
    let mut gap: Option<Range<usize>> = None;
    let open = loop {
        let next = skip_space_and_comments(text, start);
        if !matches!(text.get(next)?, b'&' | b'!') {
            break next;
        }
        if text[start..next].contains(&b'#') {
            gap = Some(start..next);
        }
        start = next + text[next..].iter().position(u8::is_ascii_whitespace)?;
    };
    let end = if matches!(text[open], b'{' | b'[') {
        flow_end(node, text, open)?
    } else {
        block_end(text, open)
    };
    if let Some(range) = gap {
        out.push((range, true));
    }
    out.push((start..end, false));
    Some(())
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

/// The end of the block collection starting at `open`: its last line, with the comment lines
/// directly below and as deep as it. Lines after a blank one are the enclosing node's.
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

/// Collects every non-root physical container tagged `!!null` and every physical alias in
/// `document`. Does not descend into aliases or inside a `!!null` container.
fn scan_document<'a>(
    document: YamlCursor<'a, Vec<u64>>,
    index: &YamlIndex,
) -> (Vec<NullCandidate<'a>>, Vec<(usize, usize)>) {
    let collect_aliases = index.has_aliases();
    let mut candidates = Vec::new();
    let mut aliases = Vec::new();
    let mut stack = vec![(document, false)];
    while let Some((cursor, can_cut)) = stack.pop() {
        if cursor.is_alias() {
            if let Some(target) = cursor.resolve_alias_target_cursor() {
                aliases.push((cursor.bp_position(), target.bp_position()));
            }
            continue;
        }
        let val = cursor.value();
        let bp = cursor.bp_position();
        if can_cut
            && matches!(val, YamlValue::Mapping(_) | YamlValue::Sequence(_))
            && matches!(
                index.get_tag(bp),
                Some("!!null" | "!<tag:yaml.org,2002:null>")
            )
        {
            if let Some(close) = index.bp().find_close(bp) {
                candidates.push((bp, close, cursor));
            }
            continue;
        }
        match val {
            YamlValue::Mapping(fields) => {
                for field in fields {
                    stack.push((field.value_cursor(), true));
                    if collect_aliases {
                        stack.push((field.key_cursor(), false));
                    }
                }
            }
            YamlValue::Sequence(mut elements) => {
                while let Some((elem, rest)) = elements.uncons_resolved_cursor() {
                    stack.push((elem, true));
                    elements = rest;
                }
            }
            _ => {}
        }
    }
    (candidates, aliases)
}

/// Collects every logical path in `value` that lands on (or aliases) a cut `!!null` container.
fn collect_nulled_paths(
    value: &OwnedValue,
    cursor: YamlCursor<'_, Vec<u64>>,
    cut_bps: &[usize],
    path: &mut NodePath,
    nulled: &mut Vec<NodePath>,
) -> Option<()> {
    let resolved = cursor.resolve_alias_target_cursor()?;
    if !path.is_empty() && cut_bps.binary_search(&resolved.bp_position()).is_ok() {
        nulled.push(path.clone());
        return Some(());
    }
    match (value, resolved.value()) {
        (OwnedValue::Object(map), YamlValue::Mapping(fields)) => {
            for (k, v) in map {
                let child = fields.find_cursor(k)?;
                path.push(MetaPathStep::Key(k.to_owned()));
                collect_nulled_paths(v, child, cut_bps, path, nulled)?;
                path.pop();
            }
        }
        (OwnedValue::Array(items), YamlValue::Sequence(mut elements)) => {
            for (i, item) in items.iter().enumerate() {
                let (child, rest) = elements.uncons_resolved_cursor()?;
                elements = rest;
                path.push(MetaPathStep::Index(i));
                collect_nulled_paths(item, child, cut_bps, path, nulled)?;
                path.pop();
            }
        }
        _ => {}
    }
    Some(())
}

/// Applies `cuts` to `bytes`, preserving line breaks and column offsets when `preserve_pos` is set.
fn apply_cuts(
    bytes: &[u8],
    cuts: &[Cut],
    has_comments: bool,
    preserve_pos: bool,
) -> Option<Vec<u8>> {
    // Spell out `null` only when a comment survives outside the cuts (bare tag shifts comments).
    let has_outside_comment = has_comments && {
        let mut kept = 0;
        let mut found = false;
        for (range, _) in cuts {
            found |= bytes.get(kept..range.start)?.contains(&b'#');
            kept = range.end;
        }
        found || bytes.get(kept..)?.contains(&b'#')
    };
    let blank = |out: &mut Vec<u8>, slice: &[u8]| {
        out.extend(
            slice
                .iter()
                .map(|&b| if matches!(b, b'\n' | b'\r') { b } else { b' ' }),
        );
    };
    let mut text = Vec::with_capacity(bytes.len() + 8);
    let mut kept = 0;
    for (range, is_gap) in cuts {
        text.extend_from_slice(bytes.get(kept..range.start)?);
        let slice = bytes.get(range.clone())?;
        if preserve_pos {
            if has_outside_comment && !*is_gap {
                let first_nl = slice
                    .iter()
                    .position(|&b| matches!(b, b'\n' | b'\r'))
                    .unwrap_or(slice.len());
                let tail_clear = matches!(
                    bytes[range.end..]
                        .iter()
                        .find(|&&b| !matches!(b, b' ' | b'\t')),
                    None | Some(b'\n' | b'\r' | b'#')
                );
                if first_nl >= 5 || first_nl < slice.len() || tail_clear {
                    text.extend_from_slice(b" null");
                    if first_nl > 5 {
                        text.resize(text.len() + first_nl - 5, b' ');
                    }
                    blank(&mut text, &slice[first_nl..]);
                } else {
                    blank(&mut text, slice);
                }
            } else {
                blank(&mut text, slice);
            }
        } else if *is_gap {
            text.push(b' ');
        } else {
            text.extend_from_slice(if has_outside_comment { b" null" } else { b" " });
        }
        kept = range.end;
    }
    text.extend_from_slice(bytes.get(kept..)?);
    Some(text)
}
