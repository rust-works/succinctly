//! The comments an output encoder writes (#7117, #7156): a node's head, line and foot comment as yq's node
//! holds them, in the shape of the value they belong to. Read off a cursor (`collect_encoder_comments`) or
//! from the presentation tree a write comes with (`encoder_comments_of_tree`), and consumed by the encoders
//! that write comments: `-o xml` (`yq_xml`), `-o lua` and the rest.

use alloc::collections::BTreeMap;
use alloc::string::String;
use alloc::vec::Vec;

use super::value::OwnedValue;

/// The head, line and foot comment of one node as yq's node holds it: `#` and all, the lines of a
/// block joined with a line break (go-yaml's `HeadComment`, `LineComment`, `FootComment`).
#[derive(Debug, Clone, Default)]
pub(crate) struct EncoderNodeComments {
    pub head: String,
    pub line: String,
    pub foot: String,
}

/// What a node's members hold: a mapping's entries in order, or a sequence's items.
#[derive(Debug, Clone, Default)]
pub(crate) enum EncoderMembers {
    #[default]
    None,
    Map(Vec<EncoderEntry>),
    Seq(Vec<EncoderComments>),
    /// A scalar held as a string that is a date, a date-time (#10034), an infinity or a NaN (#10052) in the
    /// source and that TOML can write bare.
    BareText,
}

/// The comments of a node and of everything below it, in the shape of the value they came from.
#[derive(Debug, Clone, Default)]
pub(crate) struct EncoderComments {
    pub own: EncoderNodeComments,
    pub members: EncoderMembers,
}

/// A mapping entry: the key's own comments and the value's tree.
#[derive(Debug, Clone)]
pub(crate) struct EncoderEntry {
    pub key: String,
    pub key_comments: EncoderNodeComments,
    pub value: EncoderComments,
}

pub(crate) static NO_COMMENTS: EncoderComments = EncoderComments {
    own: EncoderNodeComments {
        head: String::new(),
        line: String::new(),
        foot: String::new(),
    },
    members: EncoderMembers::None,
};

impl EncoderComments {
    /// The comments of entry `index` of a mapping, if they are those of `key`: its key's and its value's.
    /// A write that moved or renamed the entry leaves none, which writes none.
    pub(crate) fn entry(&self, index: usize, key: &str) -> (&EncoderNodeComments, &Self) {
        match &self.members {
            EncoderMembers::Map(entries) => match entries.get(index) {
                Some(entry) if entry.key == key => (&entry.key_comments, &entry.value),
                _ => (&NO_COMMENTS.own, &NO_COMMENTS),
            },
            _ => (&NO_COMMENTS.own, &NO_COMMENTS),
        }
    }

    /// The comments of item `index` of a sequence.
    pub(crate) fn item(&self, index: usize) -> &Self {
        match &self.members {
            EncoderMembers::Seq(items) => items.get(index).unwrap_or(&NO_COMMENTS),
            _ => &NO_COMMENTS,
        }
    }
}

/// Lay `marks`, the tree of the strings TOML writes bare (#10034), over the comments of the same node:
/// both list its members by position.
pub(crate) fn overlay_date_marks(comments: &mut EncoderComments, marks: EncoderComments) {
    match (&mut comments.members, marks.members) {
        (EncoderMembers::Map(entries), EncoderMembers::Map(marked)) => {
            for (entry, mark) in entries.iter_mut().zip(marked) {
                overlay_date_marks(&mut entry.value, mark.value);
            }
        }
        (EncoderMembers::Seq(items), EncoderMembers::Seq(marked)) => {
            for (item, mark) in items.iter_mut().zip(marked) {
                overlay_date_marks(item, mark);
            }
        }
        (members @ EncoderMembers::None, EncoderMembers::BareText) => {
            *members = EncoderMembers::BareText;
        }
        _ => {}
    }
}

/// Drop the date marks of what a write to `path` may have changed (#10034): the node there, or the
/// whole collection a step of `path` cannot name one member of (an index into a mapping, a key into a
/// sequence, a `<<`, a yq wildcard).
pub(crate) fn forget_date_marks(marks: &mut EncoderComments, path: &[OwnedValue]) {
    let Some((step, rest)) = path.split_first() else {
        marks.members = EncoderMembers::None;
        return;
    };
    match (&mut marks.members, step) {
        (EncoderMembers::Map(entries), OwnedValue::String(key))
            if key.as_str() != "<<" && !key.as_str().contains(['*', '?']) =>
        {
            for entry in entries.iter_mut().filter(|e| e.key == key.as_str()) {
                forget_date_marks(&mut entry.value, rest);
            }
        }
        (EncoderMembers::Seq(items), OwnedValue::Int(index)) => {
            // An index past the end pads the sequence and leaves its items alone.
            if let Some(item) = usize::try_from(*index).ok().and_then(|i| items.get_mut(i)) {
                forget_date_marks(item, rest);
            }
        }
        (members, _) => *members = EncoderMembers::None,
    }
}

/// Give the nodes of a written document the date marks left in `original`, the tree of the document it
/// was made from (#10034). An entry is found by its key, which a `del` of another leaves alone; a key the
/// document repeats marks nothing.
pub(crate) fn carry_date_marks(comments: &mut EncoderComments, original: &EncoderComments) {
    match (&mut comments.members, &original.members) {
        (EncoderMembers::Map(entries), EncoderMembers::Map(originals)) => {
            let mut by_key: BTreeMap<&str, Option<&EncoderComments>> = BTreeMap::new();
            for entry in originals {
                by_key
                    .entry(entry.key.as_str())
                    .and_modify(|found| *found = None)
                    .or_insert(Some(&entry.value));
            }
            for entry in entries {
                if let Some(Some(original)) = by_key.get(entry.key.as_str()) {
                    carry_date_marks(&mut entry.value, original);
                }
            }
        }
        (EncoderMembers::Seq(items), EncoderMembers::Seq(originals)) => {
            for (item, original) in items.iter_mut().zip(originals) {
                carry_date_marks(item, original);
            }
        }
        (members @ EncoderMembers::None, EncoderMembers::BareText) => {
            *members = EncoderMembers::BareText;
        }
        _ => {}
    }
}

/// Whether `text` is one of TOML's spellings of an infinity or a NaN (#10052).
///
/// yq writes any text under `!!float` bare, which is not all TOML: `Inf`, `infinity` and `NaN` are quoted
/// here (ADR-0018).
pub(crate) fn is_toml_nonfinite(text: &str) -> bool {
    matches!(text, "inf" | "+inf" | "-inf" | "nan" | "+nan" | "-nan")
}

/// Whether `text` is a TOML offset date-time, local date-time or local date (#10034).
///
/// yq writes any text go-yaml resolves to `!!timestamp` bare, which is not all TOML: `2020-1-2`,
/// a one-digit hour, a `,` before the fraction and an offset of `+24:60` are quoted here (ADR-0018).
/// The ranges of the date and time fields are go-yaml's to check; this checks the shape and the offset.
pub(crate) fn is_toml_datetime(text: &str) -> bool {
    /// `text` against `shape`, where `0` stands for a digit and any other byte for itself.
    fn shaped(text: &[u8], shape: &[u8]) -> bool {
        text.len() == shape.len()
            && text.iter().zip(shape).all(|(&b, &s)| match s {
                b'0' => b.is_ascii_digit(),
                _ => b == s,
            })
    }
    let Some((date, time)) = text.as_bytes().split_at_checked(10) else {
        return false;
    };
    if !shaped(date, b"0000-00-00") {
        return false;
    }
    let Some((&separator, time)) = time.split_first() else {
        return true;
    };
    let Some((clock, mut rest)) = time.split_at_checked(8) else {
        return false;
    };
    if !matches!(separator, b'T' | b't' | b' ') || !shaped(clock, b"00:00:00") {
        return false;
    }
    if let Some(fraction) = rest.strip_prefix(b".") {
        let digits = fraction.iter().take_while(|b| b.is_ascii_digit()).count();
        if digits == 0 {
            return false;
        }
        rest = &fraction[digits..];
    }
    match rest {
        [] | [b'Z' | b'z'] => true,
        [b'+' | b'-', offset @ ..] => {
            shaped(offset, b"00:00") && &offset[..2] <= b"23".as_slice() && offset[3] <= b'5'
        }
        _ => false,
    }
}

/// `comments` of `value` without the entries its mappings hide from an encoder
/// ([`JsonMergeView`](super::value::JsonMergeView), #5521), so that the entries left keep the position
/// [`EncoderComments::entry`] finds them by.
pub(crate) fn without_hidden_entries(
    comments: &EncoderComments,
    value: &OwnedValue,
) -> EncoderComments {
    let below = |comments: &EncoderComments, value: Option<&OwnedValue>| match value {
        Some(value) => without_hidden_entries(comments, value),
        None => comments.clone(),
    };
    let members = match (&comments.members, value) {
        (EncoderMembers::Map(entries), OwnedValue::Object(map)) => {
            let view = map.json_merge_view();
            let is_hidden = |key: &str| view.and_then(|v| v.get(key)) == Some(None);
            EncoderMembers::Map(
                entries
                    .iter()
                    .filter(|entry| !is_hidden(&entry.key))
                    .map(|entry| EncoderEntry {
                        key: entry.key.clone(),
                        key_comments: entry.key_comments.clone(),
                        value: below(&entry.value, map.get(entry.key.as_str())),
                    })
                    .collect(),
            )
        }
        (EncoderMembers::Seq(items), OwnedValue::Array(values)) => EncoderMembers::Seq(
            items
                .iter()
                .enumerate()
                .map(|(index, item)| below(item, values.get(index)))
                .collect(),
        ),
        (members, _) => members.clone(),
    };
    EncoderComments {
        own: comments.own.clone(),
        members,
    }
}

/// The comments of a document read with `-p toml`, moved to the value nodes yq's TOML decoder gave them to
/// (#7170). A TOML file has no comment of a key, so what the text holds above a key is its value's head
/// comment, and what follows a key whose value is a non-empty array on the next lines is the array's line
/// comment (the read writes it there, `input_toml::render_map_for_toml`). A sequence's items keep their own.
pub(crate) fn toml_value_comments(comments: &EncoderComments) -> EncoderComments {
    let members = match &comments.members {
        EncoderMembers::Map(entries) => EncoderMembers::Map(
            entries
                .iter()
                .map(|entry| {
                    let mut value = toml_value_comments(&entry.value);
                    value.own.head.clone_from(&entry.key_comments.head);
                    // Whatever the value is now: a write that replaced the array keeps its comment, as yq's does.
                    if !entry.key_comments.line.is_empty() {
                        value.own.line.clone_from(&entry.key_comments.line);
                    }
                    EncoderEntry {
                        key: entry.key.clone(),
                        key_comments: EncoderNodeComments::default(),
                        value,
                    }
                })
                .collect(),
        ),
        EncoderMembers::Seq(items) => {
            EncoderMembers::Seq(items.iter().map(toml_value_comments).collect())
        }
        EncoderMembers::None => EncoderMembers::None,
        EncoderMembers::BareText => EncoderMembers::BareText,
    };
    EncoderComments {
        own: comments.own.clone(),
        members,
    }
}

/// The comment lines of the leading block of a TOML file read with `-p toml`, split at the explicit `---`
/// the read writes after the root mapping's head comment (#7170). The YAML reader holds every comment before
/// the first key as one block, the first key's head comment among them, and spells the `---` in it
/// `$yqDocSeparator$`: what is ahead of the marker is the root's head, what follows it the first entry's (a
/// table whose comments follow its header and that has no key of its own).
fn toml_leading_blocks(leading: &str) -> (Vec<&str>, Vec<&str>) {
    let mut root = Vec::new();
    let mut entry = Vec::new();
    let mut after_marker = false;
    for line in leading.lines().map(str::trim) {
        if line == "$yqDocSeparator$" {
            after_marker = true;
        } else if line.starts_with('#') {
            if after_marker {
                entry.push(line);
            } else {
                root.push(line);
            }
        }
    }
    (root, entry)
}

/// The root mapping's head comment of a TOML file read with `-p toml`: the first block of its leading block.
pub(crate) fn toml_root_head(leading: &str) -> String {
    toml_leading_blocks(leading).0.join("\n")
}

/// Give the first entry's head comment, which the YAML reader folded into the leading block, back to the
/// entry it belonged to: `first_key`, the key that was first when the document was read (a write may have
/// sorted another one in front of it). It becomes the head of that key, as every other entry's is.
pub(crate) fn toml_first_entry_head(
    comments: &mut EncoderComments,
    leading: &str,
    first_key: Option<&str>,
) {
    let entry = toml_leading_blocks(leading).1;
    let (false, Some(first_key), EncoderMembers::Map(entries)) =
        (entry.is_empty(), first_key, &mut comments.members)
    else {
        return;
    };
    if let Some(found) = entries.iter_mut().find(|e| e.key == first_key) {
        found.key_comments.head = entry.join("\n");
    }
}

/// The key that comes first among `comments`' entries.
pub(crate) fn first_entry_key(comments: &EncoderComments) -> Option<&str> {
    match &comments.members {
        EncoderMembers::Map(entries) => entries.first().map(|entry| entry.key.as_str()),
        _ => None,
    }
}

/// A document read with `-p xml` and written as XML: the comments before the first element belong to
/// the first key, as yq's XML decoder attached them (#7202). The YAML reader holds them as the document's
/// leading block, which the XML encoder writes through the `# ` marker rules of a comment of its own and so
/// trims a first line's trailing blank where the key's head comment (what yq has) does not. They are moved
/// back to `first_key` (the key that was first when the document was read), unchanged, and the leading block
/// is left empty.
pub(crate) fn xml_first_entry_head(
    comments: &mut EncoderComments,
    leading: &mut String,
    first_key: Option<&str>,
) {
    let (Some(first_key), EncoderMembers::Map(entries)) = (first_key, &mut comments.members) else {
        return;
    };
    let Some(found) = entries.iter_mut().find(|e| e.key == first_key) else {
        return;
    };
    let head: Vec<&str> = leading
        .lines()
        .map(str::trim_start)
        .filter(|line| line.starts_with('#'))
        .collect();
    if head.is_empty() || !found.key_comments.head.is_empty() {
        return;
    }
    found.key_comments.head = head.join("\n");
    leading.clear();
}

/// What yq's XML decoder put on one node and its members: head, line and foot comment (#7212).
///
/// A document read with `-p xml` reaches the run as YAML text, in which a comment is attributed to a
/// slot by where it sits, and several slots of the decoder's (a comment after a closing tag, a foot of a
/// `null` value, a foot after a block) read back as another node's. The CLI keeps what the decoder gave each
/// node, and the XML encoder writes that, not what the text said.
#[derive(Debug, Clone, Default)]
pub struct XmlCommentNode {
    pub head: String,
    pub line: String,
    pub foot: String,
    pub members: XmlCommentMembers,
}

/// What an [`XmlCommentNode`]'s members are: a mapping's entries or a sequence's items.
#[derive(Debug, Clone, Default)]
pub enum XmlCommentMembers {
    #[default]
    None,
    Map(Vec<XmlCommentEntry>),
    Seq(Vec<XmlCommentNode>),
}

/// A mapping entry of the decoder's: the key node's comments and the value.
#[derive(Debug, Clone)]
pub struct XmlCommentEntry {
    pub key: String,
    pub head: String,
    pub line: String,
    pub foot: String,
    pub value: XmlCommentNode,
}

/// The comments of the one document a run read with `-p xml`, as the program's writes left them, and whether
/// its first entry had a head comment when it was read.
#[cfg(feature = "std")]
static XML_DECODER_COMMENTS: std::sync::RwLock<Option<(XmlCommentNode, bool)>> =
    std::sync::RwLock::new(None);

/// Register the comments of the one document a run read with `-p xml`, or `None` when the run read more than
/// one (no document's comments then say which is being written).
pub fn set_xml_decoder_comments(comments: Option<XmlCommentNode>) {
    #[cfg(feature = "std")]
    {
        *XML_DECODER_COMMENTS
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = comments.map(|root| {
            let headed = matches!(&root.members, XmlCommentMembers::Map(entries)
                if entries.first().is_some_and(|first| !first.head.is_empty()));
            (root, headed)
        });
    }
    #[cfg(not(feature = "std"))]
    let _ = comments;
}

/// Let `edit` change the comments [`set_xml_decoder_comments`] registered, if any (#10245).
///
/// A write of the program changes yq's nodes, and the XML encoder writes what they hold then.
pub fn edit_xml_decoder_comments(edit: &mut dyn FnMut(&mut XmlCommentNode)) {
    #[cfg(feature = "std")]
    {
        let mut guard = XML_DECODER_COMMENTS
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some((root, _)) = guard.as_mut() {
            edit(root);
        }
        drop(guard);
    }
    #[cfg(not(feature = "std"))]
    let _ = edit;
}

#[cfg(feature = "std")]
fn node_comments(into: &mut EncoderNodeComments, node: &XmlCommentNode) {
    into.head.clone_from(&node.head);
    into.line.clone_from(&node.line);
    into.foot.clone_from(&node.foot);
}

/// Lay the decoder's comments over `comments`, entry by entry by key: an entry a write added or renamed keeps
/// what the read attributed to it. Answers whether the first entry of the decoder's root mapping is still there.
#[cfg(feature = "std")]
fn overlay_members(comments: &mut EncoderComments, node: &XmlCommentNode) -> bool {
    let mut has_first = false;
    match (&mut comments.members, &node.members) {
        (EncoderMembers::Map(entries), XmlCommentMembers::Map(decoded)) => {
            // Entries keep their order, so each one is looked for after the one before it: a write that
            // deleted or added an entry leaves the others at the comments they had.
            let mut from = 0;
            for entry in entries.iter_mut() {
                let Some(at) = decoded[from..].iter().position(|d| d.key == entry.key) else {
                    continue;
                };
                let at = from + at;
                let d = &decoded[at];
                from = at + 1;
                entry.key_comments.head.clone_from(&d.head);
                entry.key_comments.line.clone_from(&d.line);
                entry.key_comments.foot.clone_from(&d.foot);
                node_comments(&mut entry.value.own, &d.value);
                overlay_members(&mut entry.value, &d.value);
                has_first |= at == 0;
            }
        }
        // A sequence has no key to say an item is the one it was: one a write added or removed moved the rest.
        (EncoderMembers::Seq(items), XmlCommentMembers::Seq(decoded))
            if items.len() == decoded.len() =>
        {
            for (item, d) in items.iter_mut().zip(decoded) {
                node_comments(&mut item.own, d);
                overlay_members(item, d);
            }
        }
        _ => {}
    }
    has_first
}

/// A document read with `-p xml` and written as XML: every node has the comments yq's decoder gave it
/// (#7212). The comments before the first element that the YAML reader holds as the document's leading block
/// are the first key's head, so `leading` is emptied when there were any, whatever the program wrote there.
pub(crate) fn xml_decoder_comments(comments: &mut EncoderComments, leading: &mut String) {
    #[cfg(feature = "std")]
    {
        let guard = XML_DECODER_COMMENTS
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some((root, headed)) = guard.as_ref() {
            // A comment the text leaves after the document is one of a node's, not the document's.
            if matches!(comments.members, EncoderMembers::Map(_)) {
                node_comments(&mut comments.own, root);
            }
            if overlay_members(comments, root) && *headed {
                leading.clear();
            }
        }
        drop(guard);
    }
    #[cfg(not(feature = "std"))]
    let _ = (comments, leading);
}

/// What yq's TOML decoder put on one value node and its members (#9494).
#[derive(Debug, Clone, Default)]
pub struct TomlCommentNode {
    pub head: String,
    pub line: String,
    pub members: TomlCommentMembers,
}

/// Members of a [`TomlCommentNode`]: a mapping's entries or a sequence's items.
#[derive(Debug, Clone, Default)]
pub enum TomlCommentMembers {
    #[default]
    None,
    Map(Vec<(String, TomlCommentNode)>),
    Seq(Vec<TomlCommentNode>),
}

#[cfg(feature = "std")]
#[derive(Debug, Clone, Copy)]
pub(crate) enum TomlCommentSlot {
    Head,
    Line,
    Foot,
}

#[cfg(feature = "std")]
pub(crate) enum TomlCommentStep {
    Key(String),
    Index(usize),
}

#[cfg(feature = "std")]
static HAS_TOML_DECODER_COMMENTS: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);
#[cfg(feature = "std")]
static TOML_DECODER_COMMENTS: std::sync::RwLock<Vec<(usize, Vec<u8>, TomlCommentNode)>> =
    std::sync::RwLock::new(Vec::new());

/// Clear registered TOML decoder comments at the start of a yq run (#9494).
pub fn clear_toml_decoder_comments() {
    #[cfg(feature = "std")]
    {
        HAS_TOML_DECODER_COMMENTS.store(false, std::sync::atomic::Ordering::Release);
        TOML_DECODER_COMMENTS
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clear();
    }
}

/// Register the decoded comments for a TOML input alongside its transcoded YAML bytes (#9494).
pub fn push_toml_decoder_comments(
    file_index: usize,
    yaml_bytes: Vec<u8>,
    comments: TomlCommentNode,
) {
    #[cfg(feature = "std")]
    {
        TOML_DECODER_COMMENTS
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push((file_index, yaml_bytes, comments));
        HAS_TOML_DECODER_COMMENTS.store(true, std::sync::atomic::Ordering::Release);
    }
    #[cfg(not(feature = "std"))]
    let _ = (file_index, yaml_bytes, comments);
}

#[cfg(feature = "std")]
#[inline]
pub(crate) fn has_toml_decoder_comments() -> bool {
    HAS_TOML_DECODER_COMMENTS.load(std::sync::atomic::Ordering::Acquire)
}

#[cfg(feature = "std")]
pub(crate) fn toml_decoder_comment(
    doc_text: &[u8],
    file_index: Option<usize>,
    slot: TomlCommentSlot,
    resolve: impl FnOnce() -> Option<Vec<TomlCommentStep>>,
) -> Option<String> {
    let guard = TOML_DECODER_COMMENTS
        .read()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let (_, _, root) = file_index
        .and_then(|fi| {
            guard
                .iter()
                .rev()
                .find(|(idx, b, _)| *idx == fi && b.as_slice() == doc_text)
        })
        .or_else(|| {
            guard
                .iter()
                .rev()
                .find(|(_, b, _)| b.as_slice() == doc_text)
        })?;
    if matches!(slot, TomlCommentSlot::Foot) {
        return Some(String::new());
    }
    let Some(path) = resolve() else {
        return Some(String::new());
    };
    let mut node = root;
    for step in &path {
        let next = match (step, &node.members) {
            (TomlCommentStep::Key(k), TomlCommentMembers::Map(entries)) => {
                entries.iter().rfind(|(ek, _)| ek == k).map(|(_, v)| v)
            }
            (TomlCommentStep::Index(i), TomlCommentMembers::Seq(items)) => items.get(*i),
            _ => None, // patchcov: coverage tolerate-line reason="unreachable: cursor path matches the transcoded TOML tree"
        };
        let Some(next) = next else {
            return Some(String::new()); // patchcov: coverage tolerate-line reason="unreachable: cursor path exists in the transcoded TOML tree"
        };
        node = next;
    }
    let raw = if matches!(slot, TomlCommentSlot::Head) {
        &node.head
    } else {
        &node.line
    };
    if raw.is_empty() {
        return Some(String::new());
    }
    let mut out = String::with_capacity(raw.len());
    for (i, line) in raw.split('\n').enumerate() {
        if i > 0 {
            out.push('\n');
        }
        out.push_str(line.strip_prefix("# ").unwrap_or(line));
    }
    Some(out)
}
