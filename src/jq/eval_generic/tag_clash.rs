//! Whether a document holds equal values under different tags (#10085).
//!
//! A write's right side is a value, and a value has no tag of its own: what it copied is matched
//! to the document's nodes by value afterwards. Two equal values with different tags cannot be
//! told apart there, so a filter by tag that kept the second would be written with the first's tag.

use alloc::vec::Vec;

use crate::jq::document::{
    key_hash, key_hash_of, DocumentCursor, DocumentElements, DocumentFields, DocumentValue,
};

use super::{
    document_value_type_tag, to_owned_cursor_unremembered, yq_node_tag, EvalSemantics, OwnedValue,
};

/// The members of an open container that are still to be read.
enum Rest<V: DocumentValue> {
    Items(V::Elements),
    Fields(V::Fields),
}

/// An open container: what it still holds, its tag, and the hash of the members read so far.
struct Open<V: DocumentValue> {
    rest: Rest<V>,
    tag: u64,
    hash: u64,
    /// The hash of the key whose value is being read.
    key: u64,
}

impl<V: DocumentValue> Open<V> {
    fn add(&mut self, member: u64) {
        self.hash = match self.rest {
            Rest::Items(_) => pair(self.hash, member),
            // Two mappings are equal whatever the order of their keys.
            Rest::Fields(_) => self.hash.wrapping_add(pair(self.key, member)),
        };
    }
}

/// Whether two equal values at or below `root` have different tags, or a scalar there does not
/// decode. A key is compared with other keys only. Values are compared by a 64-bit hash and
/// numbers as doubles, so it may answer `true` where there are none, never `false` where there are.
///
/// Reads each node once, and holds sixteen bytes for each.
#[cold]
#[inline(never)]
pub(super) fn equal_values_differ_in_tag<S: EvalSemantics, C: DocumentCursor>(root: &C) -> bool {
    let mut seen: Vec<(u64, u64)> = Vec::new();
    let mut stack: Vec<Open<C::Value>> = Vec::new();
    let mut node = Some(*root);
    loop {
        if let Some(cursor) = node.take() {
            let value = cursor.value();
            let tag = tag_hash(&cursor, &value);
            let (rest, hash) = if let Some(fields) = value.as_object_rendered() {
                (Rest::Fields(fields), 1)
            } else if let Some(items) = value.as_array() {
                (Rest::Items(items), 2)
            } else {
                let Some(hash) = scalar_hash::<S, C>(&cursor) else {
                    return true;
                };
                seen.push((hash, tag));
                if let Some(parent) = stack.last_mut() {
                    parent.add(hash);
                }
                continue;
            };
            stack.push(Open {
                rest,
                tag,
                hash,
                key: 0,
            });
        }
        let Some(open) = stack.last_mut() else {
            break;
        };
        match &mut open.rest {
            Rest::Items(items) => {
                if let Some((item, rest)) = items.uncons_cursor() {
                    *items = rest;
                    node = Some(item);
                }
            }
            Rest::Fields(fields) => {
                if let Some((key_cursor, value_cursor, rest)) = fields.uncons_cursors() {
                    *fields = rest;
                    node = Some(value_cursor);
                    let key = key_cursor.value();
                    // A collection key has no hash.
                    open.key = key_hash_of(&key).map_or(0, |hash| pair(3, hash));
                    if open.key != 0 {
                        seen.push((open.key, tag_hash(&key_cursor, &key)));
                    }
                }
            }
        }
        if node.is_none() {
            if let Some(closed) = stack.pop() {
                seen.push((closed.hash, closed.tag));
                if let Some(parent) = stack.last_mut() {
                    parent.add(closed.hash);
                }
            }
        }
    }
    seen.sort_unstable();
    seen.windows(2)
        .any(|two| two[0].0 == two[1].0 && two[0].1 != two[1].1)
}

/// One hash of two, in their order.
fn pair(a: u64, b: u64) -> u64 {
    let mut bytes = [0u8; 16];
    bytes[..8].copy_from_slice(&a.to_le_bytes());
    bytes[8..].copy_from_slice(&b.to_le_bytes());
    key_hash(&bytes)
}

/// The hash of the tag that `tag` answers for `cursor`'s node.
fn tag_hash<C: DocumentCursor>(cursor: &C, value: &C::Value) -> u64 {
    match yq_node_tag(value, Some(*cursor)) {
        Some(tag) => key_hash(tag.as_bytes()),
        None => key_hash(document_value_type_tag(value).as_bytes()),
    }
}

/// The hash of the value `cursor`'s scalar has once its tag is lost, `None` for one that does not
/// decode.
fn scalar_hash<S: EvalSemantics, C: DocumentCursor>(cursor: &C) -> Option<u64> {
    let value = to_owned_cursor_unremembered::<S, C>(cursor).ok()?;
    if let Some(number) = value.as_f64() {
        // `-0.0 + 0.0` is `0.0`, which it equals.
        return Some(pair(4, (number + 0.0).to_bits()));
    }
    if let Some(flag) = value.as_bool() {
        return Some(pair(5, u64::from(flag)));
    }
    match &value {
        OwnedValue::String(text) => Some(pair(6, key_hash(text.as_bytes()))),
        _ => Some(7),
    }
}
