//! The document and file each result came from.

use super::*;

/// What a streamed query's branches answered, in order (#5283): the one result of a query that is
/// not a comma (no allocation, this is the per-document hot path), or those of a top-level comma.
pub(super) enum BranchResults<V: DocumentValue> {
    One(Option<GenericResult<V>>),
    Many(std::vec::IntoIter<GenericResult<V>>),
}

impl<V: DocumentValue> Iterator for BranchResults<V> {
    type Item = GenericResult<V>;

    fn next(&mut self) -> Option<Self::Item> {
        match self {
            Self::One(result) => result.take(),
            Self::Many(results) => results.next(),
        }
    }
}

/// An array of document nodes (#3475) that fails to decode is the failure, and prints nothing.
///
/// The streamers write each node as they read it, so a scalar that fails to decode (`"x\q"`), a
/// complex key that collides with another after its display form, or a node past the depth limit
/// would be found with the array already half written. The owned route this replaces found all
/// three before it wrote a byte; [`validate_streamed_cursors`] is that walk, instantiated to build nothing, which goes past the
/// evaluator's depth limit while the stack has room (#8513).
/// Every element of an [`is_array_of_nodes`] array is a cursor of a `from_cursors` source, so
/// gathering them copies pointers (the `select` ran while the array was built). Were that to fail,
/// the streamer gathers the same elements the same way before it writes a byte, so the failure is
/// its to report and there is nothing here to validate.
fn validated_array_of_nodes<V: DocumentValue>(result: GenericResult<V>) -> GenericResult<V> {
    if let GenericResult::LazySeq(seq) = &result {
        // #8444: a slice's cursors are read in place, where a drained copy holds them again.
        if let Some(nodes) = seq.slice_cursors() {
            if let Err(error) = validate_streamed_cursors::<YqSemantics, _>(nodes) {
                return GenericResult::Error(error);
            }
            return result;
        }
        if let Ok(items) = seq.as_ref().clone().drain_atomic() {
            let nodes = items.iter().filter_map(|item| match item {
                LazyElem::Cursor(node) => Some(node),
                _ => None,
            });
            if let Err(error) = validate_streamed_cursors::<YqSemantics, _>(nodes) {
                return GenericResult::Error(error);
            }
        }
    }
    result
}

/// Evaluate each of `branches` against `cursor` and collapse a partial failure the way a lone
/// query does (#2392).
///
/// A comma that fails in any branch prints nothing for the others (#2392, #4856), so the first
/// failed branch is the only result streamed and its diagnostic is the whole output. That covers a
/// failure the evaluation raised; one found while a later branch streams (an undecodable scalar)
/// comes after the earlier branches were written, as it does for `.[]`.
pub(super) fn stream_branch_results<C: DocumentCursor + Copy>(
    branches: &[&Expr],
    cursor: C,
    validate_nodes: bool,
) -> BranchResults<C::Value> {
    let eval = |branch: &Expr| {
        // #8444: a slice alone is the sequence of its element nodes, and atomic like an array of
        // nodes (#3475), so each is checked before the first byte is written.
        if validate_nodes {
            if let Some(nodes) = eval_yq_slice_of_nodes(branch, cursor) {
                return validated_array_of_nodes(nodes);
            }
        }
        let result =
            discard_yq_partial_prefix(eval_with_cursor_using::<YqSemantics, _>(branch, cursor));
        // #3475: an array of nodes reads its elements for the first time while they stream, and an
        // array is atomic, so each is checked before the first byte is written.
        if validate_nodes {
            validated_array_of_nodes(result)
        } else {
            result
        }
    };
    if let [only] = branches {
        return BranchResults::One(Some(eval(only)));
    }
    // #8522: settle any `LazySeq` branch (such as `map(...)`) before checking `is_failure()`
    // so a later branch that raises while draining (`a, map(.x.y)`) suppresses earlier branches
    // of the same document too, matching yq without touching the single-branch hot path above.
    let mut results: Vec<_> = branches
        .iter()
        .map(|branch| eval(branch).settle_lazy_seq())
        .collect();
    if let Some(at) = results.iter().position(GenericResult::is_failure) {
        results = vec![results.swap_remove(at)];
    }
    BranchResults::Many(results.into_iter())
}

/// Which document and file each result of a run is printed as part of, as far as the filter and the
/// flags decide it. Asked once, of the filter before `run_yq_inner` folds it and pipes the `-o`
/// encoder on.
#[derive(Clone, Copy)]
pub(super) struct OriginPolicy {
    /// Every result is one yq builds with no document (#7019).
    pub(super) results_have_no_document: bool,
    /// The same, but only over a document without aliases (#9200).
    pub(super) built_unless_aliased: bool,
    /// Every result is a node of its own input document (#2427).
    pub(super) input_document_results: bool,
    /// Several files of `input_document_results` print into one output.
    pub(super) files_share_output: bool,
    /// Each result's document and file are read one by one.
    pub(super) results_need_origins: bool,
    /// The same, for the one evaluation of `--eval-all`.
    pub(super) eval_all_origins: bool,
}

impl OriginPolicy {
    pub(super) fn of(
        args: &YqCommand,
        expr: &Expr,
        input_files: &[String],
        into_first_file: bool,
    ) -> Self {
        // #9200: a read through an alias collected into a built node is one of the document. A run
        // that evaluates owned copies of its documents (`--eval-all`, `--slurp`), or that prints a
        // front matter's body, has no such node to tell from a copy and keeps the answer for a
        // document without aliases.
        let unaliased = crate::cli::yq_result_document::results_have_no_document_unaliased(expr);
        let results_have_no_document = if args.eval_all || args.slurp || args.front_matter.is_some()
        {
            unaliased
        } else {
            crate::cli::yq_result_document::results_have_no_document(expr)
        };
        let built_unless_aliased = unaliased && !results_have_no_document;
        // #2427: yq separates every result of a file after the first printed result's when each is a
        // node of its own document; a run over several files only (`-i` writes each file on its own).
        // Under `--eval-all` only a run rerouted to the per-document route does (#9066), which is
        // known once the documents are read: `run_yq_inner` settles `files_share_output` and
        // `results_need_origins` there.
        let input_document_results =
            crate::cli::yq_result_document::results_are_input_documents(expr);
        let files_share_output = !args.inplace && input_files.len() > 1 && input_document_results;
        // ADR-0030 P3b (#2427): a filter that is neither has its results' documents and files read one
        // by one as the evaluator hands them over (`results_with_origins`), for every document but the
        // first file's first, whose results are all of document 0 and file 0.
        // Not under `--doc`, succinctly's own flag, whose document prints as if it were the only one.
        // `-i` over several files keeps every `---` (#9042): the first file must read back.
        let keeps_every_separator = into_first_file && built_unless_aliased;
        let results_need_origins = !args.inplace
            && args.document.is_none()
            && matches!(args.output_format, OutputFormat::Yaml | OutputFormat::Auto)
            && !results_have_no_document
            && !input_document_results
            && !keeps_every_separator
            && !contains_split_doc(expr);
        // The same for `--eval-all`, whose one evaluation hands its results over with their origins.
        // Its results interleave the documents (`.x, .x` is each document's `.x`, then each again), so
        // results that are all nodes of the input documents are read one by one too.
        let eval_all_origins = args.eval_all
            && !args.inplace
            && args.document.is_none()
            && (args.split_exp.is_some()
                || matches!(args.output_format, OutputFormat::Yaml | OutputFormat::Auto))
            && !results_have_no_document
            && !contains_split_doc(expr);
        Self {
            results_have_no_document,
            built_unless_aliased,
            input_document_results,
            files_share_output,
            results_need_origins,
            eval_all_origins,
        }
    }
}

/// A document's results with each one's document and file index, as yq's printer reads them to
/// place its `---` separators (ADR-0030 P3b, #2427), for a filter whose results may or may not be
/// nodes of the input document (`.a, "x"`, `.z // "x"`).
///
/// The results are the ones [`stream_branch_results`] would answer for the whole program, by the
/// sink route that knows each one's origin as it is pushed: a failure is the document's only
/// result (#2392), a lazy sequence is settled first when there are several (#8522), and a halt
/// ends the results it follows.
pub(super) fn results_with_origins<C: DocumentCursor + Copy>(
    expr: &Expr,
    cursor: C,
) -> (
    BranchResults<C::Value>,
    std::vec::IntoIter<jq::ResultOrigin>,
) {
    let (results, origins) = generic_results_with_origins(expr, cursor);
    (
        BranchResults::Many(results.into_iter()),
        origins.into_iter(),
    )
}

/// [`results_with_origins`]'s results and origins, for either output route. A failure or a halt
/// has no origin, so the origins can be fewer than the results.
pub(super) fn generic_results_with_origins<C: DocumentCursor + Copy>(
    expr: &Expr,
    cursor: C,
) -> (Vec<GenericResult<C::Value>>, Vec<jq::ResultOrigin>) {
    let mut results = Vec::new();
    let mut origins = Vec::new();
    let control = jq::eval_each_with_cursor_and_origins(expr, cursor, &mut |result, origin| {
        results.push(result);
        origins.push(origin);
        true
    });
    let failed = |result| (vec![result], Vec::new());
    let halt = match control {
        None => None,
        Some(jq::Control::Error(e)) => return failed(GenericResult::Error(e)),
        Some(jq::Control::Break(label)) => return failed(GenericResult::Break(label)),
        Some(jq::Control::Halt(code)) => Some(code),
    };
    if results.len() > 1 {
        let mut settled = Vec::with_capacity(results.len());
        for result in results {
            let result = result.settle_lazy_seq();
            match result {
                GenericResult::Error(_) | GenericResult::Break(_) => return failed(result),
                GenericResult::Halt(code) => {
                    origins.truncate(settled.len());
                    settled.push(GenericResult::Halt(code));
                    return (settled, origins);
                }
                other => settled.push(other),
            }
        }
        results = settled;
    }
    if let Some(code) = halt {
        results.push(GenericResult::Halt(code));
    }
    (results, origins)
}

/// How [`DomOrigins`] tracks per-result origins for a file (#2427, #9474).
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum DomOriginsMode {
    /// Ordinary stdout YAML run (#2427): only separates `---`, so document 0 of file 0 needs no
    /// per-result tracking (its results all compare as `(0, 0)`).
    SeparatorsOnly,
    /// `--split-exp` over a filter whose results are all nodes of the input document (#9474):
    /// records each non-empty document's real `local_document` index without running the
    /// origin-tracking evaluator.
    LocalOnly,
    /// `--split-exp` over a filter that may mix document nodes and fresh values (#9474): reads
    /// every result's `(document, file, detached)` origin, including document 0 of file 0.
    AllDocuments,
}

/// Whether a filter's results are all built with no document, as far as its text tells (#9200).
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum BuiltResults {
    /// Not known: the evaluation of each document says.
    Unknown,
    /// Where the document has no alias. In one that has, the results are evaluated as they are
    /// without origins, and the origins are read after them ([`ensure_dom_origins`]).
    UnlessAliased,
    /// In every document of this file, which has no alias.
    Always,
}

/// The DOM route's share of ADR-0030 P3b (#2427): while a file is evaluated, each document's
/// results' origins, in the order of its results.
pub(super) struct DomOrigins {
    pub(super) file: usize,
    pub(super) mode: DomOriginsMode,
    pub(super) built: BuiltResults,
    /// The documents' origins, filed so far.
    pub(super) origins: FileOrigins,
    /// Reusable scratch buffer holding the last evaluation's origins before
    /// [`file_dom_origins`] commits them into `origins`.
    pub(super) last: Vec<jq::ResultOrigin>,
    /// Whether `last` was populated by the current document's evaluation.
    pub(super) has_last: bool,
}

impl DomOrigins {
    /// Whether `document`'s results each have an origin of their own to read.
    fn wants_origins(&self, document: Option<usize>) -> bool {
        match self.mode {
            DomOriginsMode::SeparatorsOnly => self.file > 0 || document.is_some_and(|d| d > 0),
            DomOriginsMode::LocalOnly => false,
            DomOriginsMode::AllDocuments => true,
        }
    }
}

/// Tag byte for a document whose origins were not read (`None`).
const ORIGIN_TAG_ABSENT: u8 = 0;

/// Tag byte for a document with zero results.
const ORIGIN_TAG_EMPTY: u8 = 1;

/// Prefix tags `0x80..=0xBF` add `1..=64` to the decoder's `cur_doc`.
const ORIGIN_TAG_SKIP_BASE: u8 = 0x80;

const ORIGIN_TAG_SKIP_MAX: u8 = 0xBF;

/// Prefix tag followed by a LEB128 `usize` setting `cur_doc` directly.
const ORIGIN_TAG_SET_DOC: u8 = 0xC0;

/// LEB128 `len` results, all with origin `(0, 0)`.
const ORIGIN_TAG_ALL_ZERO: u8 = 0xC1;

/// LEB128 `len` results, all with origin `(local_doc, file)`.
const ORIGIN_TAG_ALL_LOCAL: u8 = 0xC2;

/// LEB128 `len` followed by `len.div_ceil(8)` LSB-first bitmask bytes
/// (bit 1 = `(local_doc, file)`, bit 0 = `(0, 0)`).
const ORIGIN_TAG_BITMASK: u8 = 0xC3;

/// LEB128 `len` results stored verbatim in `FileOrigins::extra` (lossless fallback).
const ORIGIN_TAG_EXTRA: u8 = 0xC4;

/// Inline tag (`2..=127`) + LEB128 `count` consecutive documents sharing that tag.
const ORIGIN_TAG_REPEAT: u8 = 0xC5;

fn write_origin_varint(out: &mut Vec<u8>, mut value: usize) {
    loop {
        let byte = (value & 0x7f) as u8;
        value >>= 7;
        if value == 0 {
            out.push(byte);
            break;
        }
        out.push(byte | 0x80);
    }
}

fn read_origin_varint(bytes: &mut &[u8]) -> Option<usize> {
    let mut value = 0usize;
    let mut shift = 0u32;
    loop {
        let (&byte, rest) = bytes.split_first()?;
        *bytes = rest;
        if shift >= usize::BITS {
            return None;
        }
        value |= ((byte & 0x7f) as usize) << shift;
        if (byte & 0x80) == 0 {
            return Some(value);
        }
        shift += 7;
    }
}

/// Compact byte-stream encoding of every result's origin across one file's documents (#2427,
/// #8940).
///
/// Most results in document `d` of file `f` have origin either `(0, 0)` (fresh/detached) or
/// `(d, f)` (a node of that document). Documents with 1..=6 such results pack into a single tag
/// byte `2..=127` (`(1 << len) | mask`), and consecutive documents sharing the same inline tag
/// run-length encode (`tail_run` / `ORIGIN_TAG_REPEAT`), keeping 600k-document streams to 0–1 MB
/// instead of 24–40 MB. Any non-standard `(document, file)` pair or `usize` index beyond `u32`
/// is preserved losslessly with no truncation.
pub(super) struct FileOrigins {
    pub(super) file: usize,
    pub(super) bytes: Vec<u8>,
    pub(super) extra: Vec<jq::ResultOrigin>,
    /// Next `local_document` that continues without a jump prefix (valid while `!next_doc_overflow`).
    pub(super) next_doc: usize,
    /// Trailing run count of consecutive documents sharing `tail_tag` (`0` = no active run).
    pub(super) tail_count: usize,
    /// Inline tag (`2..=127`) for the trailing run when `tail_count > 0`.
    pub(super) tail_tag: u8,
    /// Set after recording `local_document == usize::MAX` so the next document emits `SET_DOC`.
    pub(super) next_doc_overflow: bool,
}

const _: () = assert!(core::mem::size_of::<FileOrigins>() <= 80);

impl Default for FileOrigins {
    fn default() -> Self {
        Self::new(0)
    }
}

impl FileOrigins {
    pub(super) fn new(file: usize) -> Self {
        Self {
            file,
            bytes: Vec::new(),
            extra: Vec::new(),
            next_doc: 0,
            tail_count: 0,
            tail_tag: 0,
            next_doc_overflow: false,
        }
    }

    fn advance_next_doc(&mut self, local_document: usize) {
        match local_document.checked_add(1) {
            Some(next) => {
                self.next_doc = next;
                self.next_doc_overflow = false;
            }
            None => {
                self.next_doc = 0;
                self.next_doc_overflow = true;
            }
        }
    }

    fn inline_tag(&self, local_document: usize, origins: &[jq::ResultOrigin]) -> Option<u8> {
        let len = origins.len();
        if len == 0 || len > 6 {
            return None;
        }
        let mut mask = 0u8;
        for (i, origin) in origins.iter().enumerate() {
            if origin.detached && origin.document == 0 && origin.file == 0 {
                // bit stays 0 -> fresh/detached (0, 0, detached: true)
            } else if !origin.detached
                && origin.document == local_document
                && origin.file == self.file
            {
                mask |= 1u8 << i;
            } else {
                return None;
            }
        }
        Some((1u8 << len) | mask)
    }

    fn flush_tail_run(&mut self) {
        let count = core::mem::take(&mut self.tail_count);
        let tag = self.tail_tag;
        match count {
            0 => {}
            1 => self.bytes.push(tag),
            2 => {
                self.bytes.push(tag);
                self.bytes.push(tag);
            }
            _ => {
                self.bytes.push(ORIGIN_TAG_REPEAT);
                self.bytes.push(tag);
                write_origin_varint(&mut self.bytes, count);
            }
        }
    }

    fn emit_doc_jump(&mut self, local_document: usize) {
        if let Some(skip) = (!self.next_doc_overflow)
            .then(|| local_document.checked_sub(self.next_doc))
            .flatten()
            .filter(|skip| (1..=64).contains(skip))
        {
            self.bytes.push(ORIGIN_TAG_SKIP_BASE + (skip - 1) as u8);
            return;
        }
        self.bytes.push(ORIGIN_TAG_SET_DOC);
        write_origin_varint(&mut self.bytes, local_document);
    }

    fn push_inline_tag(&mut self, local_document: usize, tag: u8) {
        if !self.next_doc_overflow && self.next_doc == local_document {
            self.advance_next_doc(local_document);
            if self.tail_count > 0 && self.tail_tag == tag {
                self.tail_count += 1;
                return;
            }
            self.flush_tail_run();
            self.tail_tag = tag;
            self.tail_count = 1;
            return;
        }
        self.flush_tail_run();
        self.emit_doc_jump(local_document);
        self.advance_next_doc(local_document);
        self.tail_tag = tag;
        self.tail_count = 1;
    }

    fn prepare_non_inline(&mut self, local_document: usize) {
        self.flush_tail_run();
        if self.next_doc_overflow || self.next_doc != local_document {
            self.emit_doc_jump(local_document);
        }
        self.advance_next_doc(local_document);
    }

    pub(super) fn push_all_zero(&mut self, local_document: usize, len: usize) {
        if len == 0 {
            self.prepare_non_inline(local_document);
            self.bytes.push(ORIGIN_TAG_EMPTY);
        } else if len <= 6 {
            self.push_inline_tag(local_document, 1u8 << len);
        } else {
            self.prepare_non_inline(local_document);
            self.bytes.push(ORIGIN_TAG_ALL_ZERO);
            write_origin_varint(&mut self.bytes, len);
        }
    }

    pub(super) fn push_all_local(&mut self, local_document: usize, len: usize) {
        if len == 0 {
            self.prepare_non_inline(local_document);
            self.bytes.push(ORIGIN_TAG_EMPTY);
        } else if len <= 6 {
            self.push_inline_tag(local_document, (1u8 << len) | ((1u8 << len) - 1));
        } else {
            self.prepare_non_inline(local_document);
            self.bytes.push(ORIGIN_TAG_ALL_LOCAL);
            write_origin_varint(&mut self.bytes, len);
        }
    }

    pub(super) fn push_document(
        &mut self,
        local_document: usize,
        origins: Option<&[jq::ResultOrigin]>,
    ) {
        let Some(slice) = origins else {
            self.prepare_non_inline(local_document);
            self.bytes.push(ORIGIN_TAG_ABSENT);
            return;
        };
        if slice.is_empty() {
            self.prepare_non_inline(local_document);
            self.bytes.push(ORIGIN_TAG_EMPTY);
            return;
        }
        if let Some(tag) = self.inline_tag(local_document, slice) {
            self.push_inline_tag(local_document, tag);
            return;
        }
        self.prepare_non_inline(local_document);
        let len = slice.len();
        let is_zero = |o: &jq::ResultOrigin| o.detached && o.document == 0 && o.file == 0;
        let is_local = |o: &jq::ResultOrigin| {
            !o.detached && o.document == local_document && o.file == self.file
        };
        if slice.iter().all(is_zero) {
            self.bytes.push(ORIGIN_TAG_ALL_ZERO);
            write_origin_varint(&mut self.bytes, len);
        } else if slice.iter().all(is_local) {
            self.bytes.push(ORIGIN_TAG_ALL_LOCAL);
            write_origin_varint(&mut self.bytes, len);
        } else if slice.iter().all(|o| is_zero(o) || is_local(o)) {
            self.bytes.push(ORIGIN_TAG_BITMASK);
            write_origin_varint(&mut self.bytes, len);
            let start = self.bytes.len();
            self.bytes.resize(start + len.div_ceil(8), 0);
            for (i, o) in slice.iter().enumerate() {
                if is_local(o) {
                    self.bytes[start + (i >> 3)] |= 1u8 << (i & 7);
                }
            }
        } else {
            self.bytes.push(ORIGIN_TAG_EXTRA);
            write_origin_varint(&mut self.bytes, len);
            self.extra.extend_from_slice(slice);
        }
    }

    pub(super) fn iter(&self) -> FileOriginsIter<'_> {
        FileOriginsIter {
            file: self.file,
            bytes: &self.bytes,
            extra: &self.extra,
            cur_doc: 0,
            active_count: 0,
            active_tag: 0,
            tail_count: self.tail_count,
            tail_tag: self.tail_tag,
        }
    }

    #[cfg(test)]
    pub(super) fn heap_bytes(&self) -> usize {
        self.bytes.capacity() + self.extra.capacity() * core::mem::size_of::<jq::ResultOrigin>()
    }
}

pub(super) enum DocOriginsKind<'a> {
    Inline {
        mask: u8,
        index: u8,
        len: u8,
    },
    AllZero {
        remaining: usize,
    },
    AllLocal {
        remaining: usize,
    },
    Bitmask {
        bytes: &'a [u8],
        index: usize,
        len: usize,
    },
    Extra(core::slice::Iter<'a, jq::ResultOrigin>),
}

/// Iterator over one document's decoded [`jq::ResultOrigin`] values.
pub(super) struct DocOrigins<'a> {
    pub(super) local_doc: usize,
    pub(super) file: usize,
    pub(super) kind: DocOriginsKind<'a>,
}

impl Iterator for DocOrigins<'_> {
    type Item = jq::ResultOrigin;

    fn next(&mut self) -> Option<Self::Item> {
        match &mut self.kind {
            DocOriginsKind::Inline { mask, index, len } => {
                if *index >= *len {
                    return None;
                }
                let local = (*mask & (1u8 << *index)) != 0;
                *index += 1;
                Some(if local {
                    jq::ResultOrigin {
                        document: self.local_doc,
                        file: self.file,
                        detached: false,
                    }
                } else {
                    FRESH_RESULT
                })
            }
            DocOriginsKind::AllZero { remaining } => {
                if *remaining == 0 {
                    return None;
                }
                *remaining -= 1;
                Some(FRESH_RESULT)
            }
            DocOriginsKind::AllLocal { remaining } => {
                if *remaining == 0 {
                    return None;
                }
                *remaining -= 1;
                Some(jq::ResultOrigin {
                    document: self.local_doc,
                    file: self.file,
                    detached: false,
                })
            }
            DocOriginsKind::Bitmask { bytes, index, len } => {
                if *index >= *len {
                    return None;
                }
                let local = (bytes[*index >> 3] & (1u8 << (*index & 7))) != 0;
                *index += 1;
                Some(if local {
                    jq::ResultOrigin {
                        document: self.local_doc,
                        file: self.file,
                        detached: false,
                    }
                } else {
                    FRESH_RESULT
                })
            }
            DocOriginsKind::Extra(iter) => iter.next().copied(),
        }
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        let len = self.len();
        (len, Some(len))
    }
}

impl ExactSizeIterator for DocOrigins<'_> {
    fn len(&self) -> usize {
        match &self.kind {
            DocOriginsKind::Inline { index, len, .. } => (*len - *index) as usize,
            DocOriginsKind::AllZero { remaining } | DocOriginsKind::AllLocal { remaining } => {
                *remaining
            }
            DocOriginsKind::Bitmask { index, len, .. } => *len - *index,
            DocOriginsKind::Extra(iter) => iter.len(),
        }
    }
}

/// Sequential decoder over the documents recorded in a [`FileOrigins`].
pub(super) struct FileOriginsIter<'a> {
    pub(super) file: usize,
    pub(super) bytes: &'a [u8],
    pub(super) extra: &'a [jq::ResultOrigin],
    pub(super) cur_doc: usize,
    pub(super) active_count: usize,
    pub(super) active_tag: u8,
    pub(super) tail_count: usize,
    pub(super) tail_tag: u8,
}

impl<'a> FileOriginsIter<'a> {
    fn decode_inline(&self, local_doc: usize, tag: u8) -> DocOrigins<'a> {
        let len = 7 - tag.leading_zeros() as u8;
        let mask = tag & ((1u8 << len) - 1);
        DocOrigins {
            local_doc,
            file: self.file,
            kind: DocOriginsKind::Inline {
                mask,
                index: 0,
                len,
            },
        }
    }
}

impl<'a> Iterator for FileOriginsIter<'a> {
    type Item = Option<DocOrigins<'a>>;

    fn next(&mut self) -> Option<Self::Item> {
        if self.active_count > 0 {
            let doc = self.cur_doc;
            self.cur_doc = self.cur_doc.wrapping_add(1);
            self.active_count -= 1;
            return Some(Some(self.decode_inline(doc, self.active_tag)));
        }

        while let Some((&tag, rest)) = self.bytes.split_first() {
            self.bytes = rest;
            match tag {
                ORIGIN_TAG_SKIP_BASE..=ORIGIN_TAG_SKIP_MAX => {
                    let skip = (tag - ORIGIN_TAG_SKIP_BASE) as usize + 1;
                    self.cur_doc = self.cur_doc.wrapping_add(skip);
                }
                ORIGIN_TAG_SET_DOC => {
                    self.cur_doc = read_origin_varint(&mut self.bytes)?;
                }
                ORIGIN_TAG_ABSENT => {
                    self.cur_doc = self.cur_doc.wrapping_add(1);
                    return Some(None);
                }
                ORIGIN_TAG_EMPTY => {
                    self.cur_doc = self.cur_doc.wrapping_add(1);
                    return Some(Some(DocOrigins {
                        local_doc: 0,
                        file: self.file,
                        kind: DocOriginsKind::AllZero { remaining: 0 },
                    }));
                }
                2..=127 => {
                    let doc = self.cur_doc;
                    self.cur_doc = self.cur_doc.wrapping_add(1);
                    return Some(Some(self.decode_inline(doc, tag)));
                }
                ORIGIN_TAG_REPEAT => {
                    let (&inline_tag, rest) = self.bytes.split_first()?;
                    self.bytes = rest;
                    let count = read_origin_varint(&mut self.bytes)?;
                    if count == 0 {
                        continue;
                    }
                    let doc = self.cur_doc;
                    self.cur_doc = self.cur_doc.wrapping_add(1);
                    if count > 1 {
                        self.active_tag = inline_tag;
                        self.active_count = count - 1;
                    }
                    return Some(Some(self.decode_inline(doc, inline_tag)));
                }
                ORIGIN_TAG_ALL_ZERO => {
                    let len = read_origin_varint(&mut self.bytes)?;
                    let doc = self.cur_doc;
                    self.cur_doc = self.cur_doc.wrapping_add(1);
                    return Some(Some(DocOrigins {
                        local_doc: doc,
                        file: self.file,
                        kind: DocOriginsKind::AllZero { remaining: len },
                    }));
                }
                ORIGIN_TAG_ALL_LOCAL => {
                    let len = read_origin_varint(&mut self.bytes)?;
                    let doc = self.cur_doc;
                    self.cur_doc = self.cur_doc.wrapping_add(1);
                    return Some(Some(DocOrigins {
                        local_doc: doc,
                        file: self.file,
                        kind: DocOriginsKind::AllLocal { remaining: len },
                    }));
                }
                ORIGIN_TAG_BITMASK => {
                    let len = read_origin_varint(&mut self.bytes)?;
                    let nbytes = len.div_ceil(8);
                    if self.bytes.len() < nbytes {
                        return None;
                    }
                    let (mask_bytes, rest) = self.bytes.split_at(nbytes);
                    self.bytes = rest;
                    let doc = self.cur_doc;
                    self.cur_doc = self.cur_doc.wrapping_add(1);
                    return Some(Some(DocOrigins {
                        local_doc: doc,
                        file: self.file,
                        kind: DocOriginsKind::Bitmask {
                            bytes: mask_bytes,
                            index: 0,
                            len,
                        },
                    }));
                }
                ORIGIN_TAG_EXTRA => {
                    let len = read_origin_varint(&mut self.bytes)?;
                    if self.extra.len() < len {
                        return None;
                    }
                    let (slice, rest) = self.extra.split_at(len);
                    self.extra = rest;
                    let doc = self.cur_doc;
                    self.cur_doc = self.cur_doc.wrapping_add(1);
                    return Some(Some(DocOrigins {
                        local_doc: doc,
                        file: self.file,
                        kind: DocOriginsKind::Extra(slice.iter()),
                    }));
                }
                _ => return None,
            }
        }

        if self.tail_count > 0 {
            let doc = self.cur_doc;
            self.cur_doc = self.cur_doc.wrapping_add(1);
            self.tail_count -= 1;
            return Some(Some(self.decode_inline(doc, self.tail_tag)));
        }

        None
    }
}

thread_local! {
    static DOM_ORIGINS: core::cell::RefCell<Option<DomOrigins>> =
        const { core::cell::RefCell::new(None) };
}

/// Collects [`DomOrigins`] for one file until dropped.
#[must_use]
pub(super) struct DomOriginsScope;

impl DomOriginsScope {
    pub(super) fn enter(file: usize) -> Self {
        Self::enter_mode(file, DomOriginsMode::SeparatorsOnly)
    }

    pub(super) fn enter_local(file: usize) -> Self {
        Self::enter_mode(file, DomOriginsMode::LocalOnly)
    }

    pub(super) fn enter_all(file: usize) -> Self {
        Self::enter_mode(file, DomOriginsMode::AllDocuments)
    }

    fn enter_mode(file: usize, mode: DomOriginsMode) -> Self {
        DOM_ORIGINS.with(|origins| {
            *origins.borrow_mut() = Some(DomOrigins {
                file,
                mode,
                built: BuiltResults::Unknown,
                origins: FileOrigins::new(file),
                last: Vec::new(),
                has_last: false,
            });
        });
        Self
    }

    /// Notes a filter that builds every result unless the document has an alias (#9200).
    pub(super) fn built_unless_aliased(self, built: bool) -> Self {
        if built {
            DOM_ORIGINS.with(|origins| {
                if let Some(origins) = origins.borrow_mut().as_mut() {
                    origins.built = BuiltResults::UnlessAliased;
                }
            });
        }
        self
    }

    /// The origins of each document of the file with results.
    pub(super) fn take_documents() -> FileOrigins {
        DOM_ORIGINS.with(|origins| {
            origins
                .borrow_mut()
                .as_mut()
                .map(|origins| std::mem::take(&mut origins.origins))
                .unwrap_or_default()
        })
    }
}

impl Drop for DomOriginsScope {
    fn drop(&mut self) {
        DOM_ORIGINS.with(|origins| *origins.borrow_mut() = None);
    }
}

/// Suspends [`DOM_ORIGINS`] while evaluating a re-indexed sub-document so its synthetic document-0
/// cursor cannot overwrite the caller document's per-result origins (#9474).
#[must_use]
pub(super) struct PauseDomOrigins(pub(super) Option<DomOrigins>);

impl PauseDomOrigins {
    pub(super) fn enter() -> Self {
        Self(DOM_ORIGINS.with(|origins| origins.borrow_mut().take()))
    }
}

impl Drop for PauseDomOrigins {
    fn drop(&mut self) {
        if let Some(saved) = self.0.take() {
            DOM_ORIGINS.with(|origins| *origins.borrow_mut() = Some(saved));
        }
    }
}

/// Settles [`BuiltResults::UnlessAliased`] for a file that has no alias (#9200).
pub(super) fn note_unaliased_file() {
    DOM_ORIGINS.with(|origins| {
        if let Some(origins) = origins.borrow_mut().as_mut() {
            if origins.built == BuiltResults::UnlessAliased {
                origins.built = BuiltResults::Always;
            }
        }
    });
}

/// Whether the DOM route reads the origin of each result of `document` (#2427, #9474): in
/// `SeparatorsOnly` mode not for the first file's first document, whose results all compare as
/// `(0, 0)`; in `AllDocuments` mode (`--split-exp`) for every document so fresh values read
/// `filename == ""`; in `LocalOnly` mode never (each document's results are all local). Nor for a
/// filter that builds its results ([`BuiltResults`], #9200).
pub(super) fn dom_reads_origins(document: Option<usize>) -> bool {
    DOM_ORIGINS.with(|origins| {
        origins.borrow().as_ref().is_some_and(|origins| {
            origins.built == BuiltResults::Unknown && origins.wants_origins(document)
        })
    })
}

/// Fast pre-check before reading `cursor.document_index()` (#4871): whether `DOM_ORIGINS` is active
/// in a per-result mode and does not yet hold `results` origins (#9474).
pub(super) fn dom_may_miss_origins(results: usize) -> bool {
    DOM_ORIGINS.with(|origins| {
        origins.borrow().as_ref().is_some_and(|origins| {
            origins.mode != DomOriginsMode::LocalOnly
                && origins.built != BuiltResults::Always
                && (!origins.has_last || origins.last.len() != results)
        })
    })
}

/// Whether `DOM_ORIGINS` expected `results` per-result origins for `document` and does not hold a
/// matching batch yet (#9474).
pub(super) fn dom_missing_origins(document: Option<usize>, results: usize) -> bool {
    DOM_ORIGINS.with(|origins| {
        origins.borrow().as_ref().is_some_and(|origins| {
            origins.built != BuiltResults::Always
                && origins.wants_origins(document)
                && (!origins.has_last || origins.last.len() != results)
        })
    })
}

/// If `DOM_ORIGINS` wanted per-result origins for `cursor`'s document but a presentation-preserving
/// shortcut inside [`evaluate_yaml_cursor_in_document`] returned without recording them (or
/// recorded origins for a rewritten expression), compute them from the authoritative
/// origin-tracking evaluator while [`evaluate_yaml_cursor`]'s document scopes are still active
/// (#9474).
#[cold]
#[inline(never)]
pub(super) fn ensure_dom_origins<W: AsRef<[u64]> + Clone>(
    cursor: YamlCursor<'_, W>,
    expr: &Expr,
    local_idx: usize,
    results_len: usize,
) {
    if !dom_missing_origins(Some(local_idx), results_len) {
        return;
    }
    if jq::walk::any_subexpr(expr, &mut |e| {
        matches!(
            e,
            Expr::Builtin(
                Builtin::Debug | Builtin::DebugMsg(_) | Builtin::Stderr | Builtin::System(..)
            )
        )
    }) {
        return;
    }
    let (_, origins) = generic_results_with_origins(expr, cursor);
    if origins.len() == results_len {
        set_last_dom_origins(origins);
    }
}

/// The origin of every result of each top-level comma branch of `expr` over `document`, where each
/// branch's is known from its text (#2427): a branch whose results are all nodes of the document
/// has the document's own, one whose results are all built with no document has document and
/// file 0 (`"x"` in a later file is still file 0 in yq). `None` when any branch is neither, whose
/// results' origins only the evaluation knows (`.a + 1` takes the literal's when `.a` is null, and
/// `[.c] | .[0][0]` the document's when `.c` is an alias, so `aliased` asks for the evaluation).
pub(super) fn dom_branch_origins(
    branches: &[&Expr],
    document: Option<usize>,
    aliased: bool,
) -> Option<Vec<jq::ResultOrigin>> {
    let built = if aliased {
        crate::cli::yq_result_document::results_have_no_document
    } else {
        crate::cli::yq_result_document::results_have_no_document_unaliased
    };
    let file = DOM_ORIGINS.with(|origins| origins.borrow().as_ref().map(|origins| origins.file))?;
    branches
        .iter()
        .map(|branch| {
            if crate::cli::yq_result_document::results_are_input_documents(branch) {
                Some(jq::ResultOrigin {
                    document: document.unwrap_or(0),
                    file,
                    detached: false,
                })
            } else if built(branch) {
                Some(FRESH_RESULT)
            } else {
                None
            }
        })
        .collect()
}

/// Discards any pending origins recorded for a document that produced no results.
pub(super) fn clear_last_dom_origins() {
    DOM_ORIGINS.with(|origins| {
        if let Some(origins) = origins.borrow_mut().as_mut() {
            origins.has_last = false;
            origins.last.clear();
        }
    });
}

/// Records the origin of a document's one result for each of the `times` it is printed (#10137).
pub(super) fn repeat_last_dom_origin(times: usize) {
    DOM_ORIGINS.with(|origins| {
        if let Some(origins) = origins.borrow_mut().as_mut() {
            if let Some(origin) = origins.last.pop().filter(|_| origins.last.is_empty()) {
                origins.last.resize(times, origin);
            }
        }
    });
}

/// Files the origins of the results a document's evaluation answered: `results` of them, or none
/// when they cannot be paired with the results (the caller then separates as before).
pub(super) fn file_dom_origins(local_document: usize, results: usize) {
    DOM_ORIGINS.with(|origins| {
        if let Some(origins) = origins.borrow_mut().as_mut() {
            if origins.mode == DomOriginsMode::LocalOnly {
                origins.has_last = false;
                origins.last.clear();
                origins.origins.push_all_local(local_document, results);
                return;
            }
            if origins.built == BuiltResults::Always {
                origins.origins.push_all_zero(local_document, results);
                return;
            }
            let first_document = origins.mode == DomOriginsMode::SeparatorsOnly
                && origins.file == 0
                && local_document == 0;
            let has_last = origins.has_last;
            origins.has_last = false;
            if has_last && origins.last.len() == results {
                origins
                    .origins
                    .push_document(local_document, Some(&origins.last));
            } else if first_document || origins.built == BuiltResults::UnlessAliased {
                origins.origins.push_all_zero(local_document, results);
            } else {
                origins.origins.push_document(local_document, None);
            }
            origins.last.clear();
        }
    });
}

/// Records the origins of the results the DOM route converted from one evaluation, replacing any
/// an earlier evaluation of the same document recorded.
pub(super) fn set_last_dom_origins(last: impl IntoIterator<Item = jq::ResultOrigin>) {
    DOM_ORIGINS.with(|origins| {
        if let Some(origins) = origins.borrow_mut().as_mut() {
            origins.last.clear();
            origins.last.extend(last);
            origins.has_last = true;
        }
    });
}
