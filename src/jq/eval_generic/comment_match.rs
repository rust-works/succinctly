//! Fast presentation-tree matching against an already-decoded [`OwnedValue`] (`Part of #8992`).
//!
//! Hardcoded to yq semantics; returns `None` whenever a fast-path precondition does not hold so
//! callers fall back to `to_owned_with_comments_pruned` with identical output and errors.

use alloc::borrow::ToOwned;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use indexmap::IndexMap;

use crate::jq::document::{DocumentCursor, DocumentElements, DocumentFields, DocumentValue};
use crate::jq::value::ObjectMap;
use crate::jq::YqSemantics;

use super::{
    guard_nesting_depth, normalized_preamble, source_spelling, tagged_scalar_to_owned,
    to_owned_at_depth, AnchorMark, CommentTree, HeadFootComment, HeadFootRead, KeyMeta, NodeMeta,
    OwnedValue, SilentKind,
};

#[derive(Clone, Copy)]
struct DocFlags {
    has_anchors: bool,
    has_standalone: bool,
}

/// Match `cursor` against `item` and return its sparse [`CommentTree`] under yq semantics
/// without allocating a second [`OwnedValue`], or `None` to fall back.
pub fn comment_tree_matching<C: DocumentCursor>(
    cursor: &C,
    item: &OwnedValue,
) -> Option<CommentTree> {
    if cursor.document_has_aliases()
        || cursor.may_have_merge_keys()
        || cursor.style_less()
        || !matches!(item, OwnedValue::Object(_) | OwnedValue::Array(_))
    {
        return None;
    }
    let flags = DocFlags {
        has_anchors: cursor.document_has_anchors(),
        has_standalone: cursor.document_has_standalone_comments(),
    };
    let value = cursor.value();
    let mut tree = match_node(cursor, &value, item, 0, HeadFootRead::Own, flags)?;
    if cursor.is_document_content() && cursor.document_index() == Some(0) {
        if let Some(preamble) = cursor.document_preamble() {
            let meta = tree.meta();
            let foot = meta.foot_comment().to_vec();
            *tree.meta_mut() = meta
                .with_head_foot(Vec::new(), foot)
                .with_preamble(Some(normalized_preamble(preamble)));
        }
    }
    tree.collapse_if_silent();
    Some(tree)
}

fn match_node<C: DocumentCursor>(
    cursor: &C,
    value: &C::Value,
    expected: &OwnedValue,
    depth: usize,
    head_foot_read: HeadFootRead,
    flags: DocFlags,
) -> Option<CommentTree> {
    guard_nesting_depth(depth).ok()?;
    let own_meta = read_node_meta(cursor, head_foot_read, flags);
    match expected {
        OwnedValue::Object(obj) if !obj.has_shadows() => {
            match_object(value.as_object_rendered()?, obj, own_meta, depth, flags)
        }
        OwnedValue::Array(arr) => match_array(value.as_array()?, arr, own_meta, depth, flags),
        OwnedValue::Object(_) => None,
        scalar => {
            if value.is_object() || value.is_array() || value.is_error() {
                return None;
            }
            let spelling = source_spelling(cursor, value, scalar);
            let meta = if spelling.is_some() {
                let decoded = cursor
                    .explicit_tag()
                    .and_then(|tag| tagged_scalar_to_owned::<YqSemantics, _>(tag, value))
                    .or_else(|| {
                        to_owned_at_depth::<YqSemantics, _>(value, Some(cursor), depth).ok()
                    });
                if decoded.as_ref() != Some(scalar) {
                    return None;
                }
                own_meta.with_spelling(spelling)
            } else {
                own_meta
            };
            Some(CommentTree::leaf(meta))
        }
    }
}

fn read_node_meta<C: DocumentCursor>(
    cursor: &C,
    head_foot_read: HeadFootRead,
    flags: DocFlags,
) -> NodeMeta {
    let comment = DocumentCursor::joined_line_comments_raw(cursor);
    let style = DocumentCursor::style(cursor);
    let anchor = flags
        .has_anchors
        .then(|| DocumentCursor::anchor(cursor).map(|n| AnchorMark::Declares(n.to_string())))
        .flatten();
    let (head, foot) = if head_foot_read == HeadFootRead::Own && flags.has_standalone {
        (cursor.head_comment_raw(), cursor.foot_comment_raw())
    } else {
        (Vec::new(), Vec::new())
    };
    let head_is_header = !head.is_empty() && cursor.is_first_document_content();
    let tag = cursor.explicit_tag_of_non_alias().map(str::to_string);
    let hf = HeadFootComment::boxed_if_any_full(head, foot, tag, None, None, head_is_header);
    NodeMeta {
        comment,
        style,
        anchor,
        head_foot_comment: hf,
    }
}

fn match_object<F: DocumentFields>(
    mut fields: F,
    obj: &ObjectMap,
    own_meta: NodeMeta,
    depth: usize,
    flags: DocFlags,
) -> Option<CommentTree> {
    let mut comment_map = IndexMap::new();
    let mut key_map: IndexMap<String, KeyMeta> = IndexMap::new();
    for (expected_key, expected_val) in obj {
        let (key_cursor, value_cursor, rest) = fields.uncons_cursors()?;
        let key_value = key_cursor.value();
        let (key_text, _) = key_value.display_key_kind_checked().ok()??;
        if key_text.as_ref() != expected_key {
            return None;
        }
        let field_value = value_cursor.value();
        let mut child = match_node(
            &value_cursor,
            &field_value,
            expected_val,
            depth + 1,
            HeadFootRead::SkippedForMappingValue,
            flags,
        )?;
        if flags.has_standalone {
            let (fh, ff) = (key_cursor.head_comment_raw(), key_cursor.foot_comment_raw());
            let vh = value_cursor.head_comment_raw();
            if !fh.is_empty() || !ff.is_empty() {
                *child.meta_mut() = child.meta().with_head_foot(fh, ff);
            }
            if !vh.is_empty() {
                child.meta_mut().set_value_head(vh);
            }
        }
        child.collapse_if_silent();
        if !child.is_silent() {
            comment_map.insert(expected_key.to_owned(), child);
        }
        let key_comment = DocumentCursor::joined_line_comments_raw(&key_cursor);
        let value_absent = key_comment.is_some()
            && field_value.is_null()
            && field_value.as_str().is_none_or(|s| s.is_empty());
        let key_anchor = flags
            .has_anchors
            .then(|| DocumentCursor::anchor(&key_cursor).map(str::to_string))
            .flatten();
        let key_tag = key_cursor.explicit_tag_of_non_alias().map(str::to_string);
        let key_style = DocumentCursor::style(&key_cursor);
        if let Some(meta) = KeyMeta::with_alias(
            key_comment,
            value_absent,
            key_style,
            key_anchor,
            key_tag,
            None,
        ) {
            key_map.insert(expected_key.to_owned(), meta);
        }
        fields = rest;
    }
    if fields.uncons_cursors().is_some() || fields.ends_unpaired() {
        return None;
    }
    if own_meta.is_empty() && comment_map.is_empty() && key_map.is_empty() {
        return Some(CommentTree::Silent(SilentKind::Object));
    }
    Some(CommentTree::object(own_meta, comment_map, key_map))
}

fn match_array<E: DocumentElements>(
    mut elements: E,
    arr: &[OwnedValue],
    own_meta: NodeMeta,
    depth: usize,
    flags: DocFlags,
) -> Option<CommentTree> {
    let mut items = Vec::new();
    for expected_elem in arr {
        let (elem_cursor, rest) = elements.uncons_cursor()?;
        if elements.first_dash_comment().is_some() {
            return None;
        }
        let elem_value = elem_cursor.value();
        let mut child = match_node(
            &elem_cursor,
            &elem_value,
            expected_elem,
            depth + 1,
            HeadFootRead::Own,
            flags,
        )?;
        child.collapse_if_silent();
        items.push(child);
        elements = rest;
    }
    if elements.uncons_cursor().is_some() {
        return None;
    }
    if own_meta.is_empty() && items.iter().all(CommentTree::is_silent) {
        return Some(CommentTree::Silent(SilentKind::Array));
    }
    Some(CommentTree::array(own_meta, items))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::jq::eval_generic::to_owned_with_comments_pruned;
    use crate::yaml::YamlIndex;

    fn assert_trees_eq(value: &OwnedValue, a: &CommentTree, e: &CommentTree, p: &str) {
        assert_eq!(format!("{:?}", a.meta()), format!("{:?}", e.meta()), "{p}");
        match value {
            OwnedValue::Object(obj) => {
                for (k, v) in obj {
                    assert_eq!(
                        format!("{:?}", a.key_meta(k)),
                        format!("{:?}", e.key_meta(k)),
                        "{p}.{k}"
                    );
                    assert_trees_eq(v, a.field(k), e.field(k), &format!("{p}.{k}"));
                }
            }
            OwnedValue::Array(arr) => {
                for (i, v) in arr.iter().enumerate() {
                    assert_trees_eq(v, a.at_index(i), e.at_index(i), &format!("{p}[{i}]"));
                }
            }
            _ => {}
        }
    }

    fn doc_owned(y: &[u8]) -> OwnedValue {
        let idx = YamlIndex::build(y).unwrap();
        let doc = idx.root(y).first_child().unwrap();
        to_owned_with_comments_pruned::<_, YqSemantics>(&doc.value(), Some(&doc))
            .unwrap()
            .0
    }

    fn assert_matches_pruned(y: &[u8]) {
        let idx = YamlIndex::build(y).unwrap();
        let doc = idx.root(y).first_child().unwrap();
        let (v, e) =
            to_owned_with_comments_pruned::<_, YqSemantics>(&doc.value(), Some(&doc)).unwrap();
        let a = comment_tree_matching(&doc, &v).unwrap();
        assert_trees_eq(&v, &a, &e, "$");
    }

    #[test]
    fn matches_noted_records_spellings_tags_anchors_and_comments_8992() {
        assert_matches_pruned(b"# header\n---\n# record head\nusers:\n  # key head\n  - id: 1 # inline\n    name: \"alice\"\n    empty:\n    tilde: ~\n    bool_cap: True\n    hex: 0x10\n    dot_float: .5\n    tagged_bool: !!bool \"yes\"\n    tagged_int: !!int \"-0\"\n    tagged_str: !!str 5\n    plain: ok\n    silent_obj:\n      x: 1\n    silent_arr:\n      - 1\n    flow: {a: 1, b: [2]}\n    &ka tagged_key: !custom 'v'\n    deferred: # key cmt\n    deferred_null: # key cmt\n      null\n    with_val_head:\n      # between\n      val\n# foot\n");
        assert_matches_pruned(b"a: 1\nb:\n  - 2\n");
        let fk = b"? {q: 1} # flow key cmt\n: val\n";
        let idx = YamlIndex::build(fk).unwrap();
        let doc = idx.root(fk).first_child().unwrap();
        let dv = doc.value();
        let (kc, _, _) = dv.as_object_rendered().unwrap().uncons_cursors().unwrap();
        assert_eq!(
            kc.joined_line_comments_raw().as_deref(),
            Some("# flow key cmt")
        );
        assert_matches_pruned(fk);
        assert_matches_pruned(b"a: &anc # floated\n  b: # own\n    1 # inner\n");
    }

    #[test]
    fn falls_back_on_preconditions_and_mismatches_8992() {
        let none = |y: &[u8], item: &OwnedValue| {
            let idx = YamlIndex::build(y).unwrap();
            assert!(comment_tree_matching(&idx.root(y).first_child().unwrap(), item).is_none());
        };
        for y in [
            b"a: &x 1\nb: *x\n".as_slice(),
            b"a:\n  <<: {k: 1}\n".as_slice(),
            b"a: &x\n  k: 1\nb:\n  <<: *x\n".as_slice(),
            b"42\n".as_slice(),
            b"a: 1\na: 2\n".as_slice(),
            b"- # dash\n  k: v\n".as_slice(),
        ] {
            none(y, &doc_owned(y));
        }
        let plain = b"a: 1\n";
        let mut sl = YamlIndex::build(plain).unwrap();
        sl.mark_style_less();
        let d = sl.root(plain).first_child().unwrap();
        assert!(comment_tree_matching(&d, &doc_owned(plain)).is_none());
        for (a, b) in [
            (b"a: 1\n".as_slice(), b"b: 1\n".as_slice()),
            (b"a: 1\n", b"a: 2\n"),
            (b"a: 1\n", b"a: 1\nb: 2\n"),
            (b"a: 1\nb: 2\n", b"a: 1\n"),
            (b"a: 1\n", b"- 1\n"),
            (b"- 1\n", b"a: 1\n"),
            (b"- 1\n", b"- 1\n- 2\n"),
            (b"- 1\n- 2\n", b"- 1\n"),
            (b"a:\n  b: 1\n", b"a: 1\n"),
        ] {
            none(a, &doc_owned(b));
        }
        let dv = doc_owned(plain);
        assert!(match_node(
            &d,
            &d.value(),
            &dv,
            super::super::MAX_NESTING_DEPTH,
            HeadFootRead::Own,
            DocFlags {
                has_anchors: false,
                has_standalone: false,
            },
        )
        .is_none());
    }
}
