//! Reading an input's bytes: standard input, files, the header yq sets aside, and empty documents.

use super::*;

/// Whether yq's header slurp runs on input number `at` of a run (#6276): on every file, except
/// that `--eval-all` slurps the header of the first file only (`!dec.prefs.EvaluateTogether ||
/// dec.firstFile`). The one definition for every route that gathers an input.
pub(super) fn glue_leading_marker_for(eval_all: bool, at: usize) -> bool {
    !(eval_all && at > 0)
}

thread_local! {
    /// Whether this run's only document is the empty one [`empty_input_reads_as`] synthesizes
    /// (#5721). That document has no file behind it: `filename` is empty, where a file that
    /// merely holds a line break is named. Set by [`read_input_noting_empty_document`] and by
    /// [`gather_input_sources`], cleared when a run starts, and read by [`file_index_scope_for`].
    pub(super) static EMPTY_DOCUMENT_RUN: Cell<bool> = const { Cell::new(false) };
    /// The positions among the inputs of the front matters that came after a byte-order mark,
    /// as [`gather_input_sources`] found them; cleared when a run starts.
    pub(super) static MARKED_FRONT_MATTERS: std::cell::RefCell<Vec<usize>> =
        const { std::cell::RefCell::new(Vec::new()) };
    /// Whether the first file's front matter held no document and was synthesized (#7099).
    pub(super) static SYNTHESIZED_FRONT_MATTER: Cell<bool> = const { Cell::new(false) };
    /// Whether a document with no content of the file being printed prints no empty line of its own
    /// under `--unwrapScalar=false` (#8201, #8259), cleared when a run starts: a later file of an
    /// `--eval-all` run ([`glue_leading_marker_for`]), whose such document took the header route
    /// only to print its comments (#8154).
    pub(super) static NO_WRAPPED_EMPTY_LINE: Cell<bool> = const { Cell::new(false) };
}

/// [`empty_input_reads_as`] for the code that reads an input to evaluate it: it records that the
/// run reads the synthesized empty document (#5721).
pub(super) fn read_input_noting_empty_document(
    bytes: Vec<u8>,
    format: InputFormat,
    input_files: &[String],
    at: usize,
    front_matter: bool,
    glue_leading_marker: bool,
) -> Option<(Vec<u8>, InputFormat, bool)> {
    empty_input_reads_as(
        bytes,
        format,
        input_files,
        at,
        front_matter,
        glue_leading_marker,
    )
    .map(|(bytes, format, synthesized, had_bom)| {
        if synthesized {
            EMPTY_DOCUMENT_RUN.with(|run| run.set(true));
        }
        (bytes, format, had_bom)
    })
}

/// Whether `text` contains a byte sequence yq's YAML reader refuses (`0x00..=0x1F` other than
/// TAB, LF, CR, or UTF-8 `U+FFFE`/`U+FFFF`, #8804).
fn bytes_contain_yaml_refused_control(text: &[u8]) -> bool {
    text.iter()
        .any(|&b| b < 0x20 && !matches!(b, b'\t' | b'\n' | b'\r'))
        || text
            .windows(3)
            .any(|w| matches!(w, [0xEF, 0xBF, 0xBE | 0xBF]))
}

/// Iterate over lines of `text` separated by `\n` or a YAML Unicode line break
/// (U+0085 NEL, U+2028 LS, U+2029 PS) (#8817).
fn split_lf_or_unicode_lines(text: &[u8]) -> impl Iterator<Item = &[u8]> {
    let mut rest = Some(text);
    core::iter::from_fn(move || {
        let cur = rest?;
        let mut i = 0;
        while i < cur.len() {
            match cur[i] {
                b'\n' => {
                    rest = Some(&cur[i + 1..]);
                    return Some(&cur[..i]);
                }
                0xC2 if cur.get(i + 1) == Some(&0x85) => {
                    rest = Some(&cur[i + 2..]);
                    return Some(&cur[..i]);
                }
                0xE2 if matches!(cur.get(i + 1..i + 3), Some([0x80, 0xA8 | 0xA9])) => {
                    rest = Some(&cur[i + 3..]);
                    return Some(&cur[..i]);
                }
                _ => i += 1,
            }
        }
        rest = None;
        Some(cur)
    })
}

/// Whether `text` holds one document and no content: blank lines, `#` comment lines and at most
/// one `---` marker line (#5357). A tab or a `\r` is not blank here, so those keep the route they
/// had. A text containing a disallowed control byte is also excluded (#8804) so BOM-prefixed
/// comment-only files like `\xef\xbb\xbf# \x01\n` are rejected rather than collapsed to `\n`.
pub(super) fn holds_no_content(text: &[u8]) -> bool {
    if bytes_contain_yaml_refused_control(text) {
        return false;
    }
    let mut markers = 0;
    for line in split_lf_or_unicode_lines(text) {
        let end = line.iter().rposition(|&b| b != b' ').map_or(0, |at| at + 1);
        let line = &line[..end];
        let indent = line.iter().position(|&b| b != b' ').unwrap_or(line.len());
        if line.get(indent).is_none_or(|&b| b == b'#') {
            continue;
        }
        markers += usize::from(line == b"---");
        if line != b"---" || markers > 1 {
            return false;
        }
    }
    true
}

/// Whether `text` is one document that a `---` line makes and nothing else (#8154): that one
/// marker, alone on its line or with a comment, and every other line blank or a comment. A tab
/// outside the marker line is not blank here, nor is a marker that is indented, so those keep the
/// route they had, as does a second marker (yq reads two documents there).
///
/// Lines end in `\n` or `\r\n` here, so a text that ends one any other way keeps its route: what
/// follows a lone `\r` or a Unicode line break after a `#` is not part of the comment. So does a
/// text that is not UTF-8 or holds a character yq's reader refuses.
pub(super) fn holds_one_bare_marker_document(text: &[u8]) -> bool {
    let Ok(text) = core::str::from_utf8(text) else {
        return false;
    };
    if text
        .chars()
        .any(|c| yaml_reader_refuses(c) || is_unicode_line_break(c))
    {
        return false;
    }
    let mut markers = 0;
    for line in text.split('\n') {
        let line = line.strip_suffix('\r').unwrap_or(line);
        if line.contains('\r') {
            return false;
        }
        let (rest, marker) = match line.strip_prefix("---") {
            Some(rest) if rest.is_empty() || rest.starts_with([' ', '\t']) => (rest, true),
            _ => (line, false),
        };
        let blank: &[char] = if marker { &[' ', '\t'] } else { &[' '] };
        let content = rest.trim_start_matches(blank);
        if !content.is_empty() && !content.starts_with('#') {
            return false;
        }
        markers += usize::from(marker);
    }
    markers == 1
}

/// Whether `text` holds content that yq's decoder reads the same with or without a header set aside
/// (#8178): the lines ahead of it are blank lines, comments, `%` directives and `---` marker lines.
/// Those are what a header slurps, so a later `--eval-all` file that passes reads with no header the
/// documents it read with one, and keeps them apart from the lines above.
///
/// A second marker ahead of the content starts a document of its own in yq, which the header route
/// folds into the next (#8201). It passes when no comment stands ahead of the content, or when no
/// blank line does and `unwrapped` (scalars print bare): yq moves the comments of the documents with
/// no content below their blank line where a blank line is among them, and `--unwrapScalar=false`
/// prints them after the document's empty line, neither of which the no-header reading does. A `%`
/// line after the first marker keeps the route the file had.
///
/// So do a `...` line ahead of the content, a tab outside the marker lines, a lone `\r` after
/// anything but spaces on its line, a Unicode line break or byte-order mark, a text that is not
/// UTF-8, and a character yq's reader refuses, which were not captured. So do an indented `---` line, which yq reads as content of its own, and
/// a first sequence item with a comment after its `- ` (the no-header reading puts that comment above
/// the ones over the sequence). A text with no content passes only as
/// [`holds_one_bare_marker_document`] (#8154).
pub(super) fn reads_alike_with_no_header(text: &[u8], unwrapped: bool) -> bool {
    let (mut markers, mut comment, mut blank, mut directive) = (0, false, false, false);
    // Whether the documents ahead of the content read alike: one marker, or more as above.
    let documents_alike = |markers: usize, comment: bool, blank: bool, directive: bool| {
        markers < 2 || !(directive || (comment && (blank || !unwrapped)))
    };
    let mut lines = text.split(|&b| b == b'\n');
    loop {
        let Some(line) = lines.next() else {
            return holds_one_bare_marker_document(text);
        };
        let line = line.strip_suffix(b"\r").unwrap_or(line);
        let Ok(line) = core::str::from_utf8(line) else {
            return false;
        };
        // #8617: blank lines ending in a lone `\r` at the front of a line read as nothing, as the
        // empty lines ending in `\n` do.
        let blanks = line.len() - line.trim_start_matches([' ', '\r']).len();
        let line = line[..blanks]
            .rfind('\r')
            .map_or(line, |cr| &line[cr + 1..]);
        if line.chars().any(|c| {
            matches!(c, '\r' | '\u{feff}') || yaml_reader_refuses(c) || is_unicode_line_break(c)
        }) {
            return false;
        }
        let rest = line.trim_start_matches(' ');
        if rest.is_empty() || rest.starts_with('#') || line.starts_with('%') {
            blank |= rest.is_empty();
            comment |= rest.starts_with('#');
            directive |= markers > 0 && line.starts_with('%');
            continue;
        }
        let Some(after) = line
            .strip_prefix("---")
            .filter(|after| after.is_empty() || after.starts_with([' ', '\t']))
        else {
            // The first content line.
            return !(rest.starts_with('\t')
                || rest.starts_with("---")
                || line.starts_with("...")
                || is_item_with_a_comment(rest))
                && documents_alike(markers, comment, blank, directive);
        };
        markers += 1;
        let after = after.trim_start_matches([' ', '\t']);
        comment |= after.starts_with('#');
        if !after.is_empty() && !after.starts_with('#') {
            // Content on the marker line.
            return documents_alike(markers, comment, blank, directive);
        }
    }
}

/// Whether `line` is a sequence item whose `- ` a comment follows (#8178): `- # c`.
fn is_item_with_a_comment(line: &str) -> bool {
    line.strip_prefix('-')
        .filter(|after| after.starts_with([' ', '\t']))
        .is_some_and(|after| after.trim_start_matches([' ', '\t']).starts_with('#'))
}

/// Whether a document of `text` may repeat a key of its root mapping (#8178): two unindented
/// `key:` lines between the same markers name the same key, once an anchor, a tag and quotes are
/// set aside. The no-header reading drops the comments above such a mapping, so a later
/// `--eval-all` file that may hold one keeps its route. A line that only looks like a key counts
/// too, which keeps that route for it as well.
pub(super) fn may_repeat_a_root_key(text: &[u8]) -> bool {
    let Ok(text) = core::str::from_utf8(text) else {
        return true;
    };
    let mut seen = std::collections::HashSet::new();
    for line in text.split('\n') {
        let line = line.strip_suffix('\r').unwrap_or(line);
        if line.starts_with("---") || line.starts_with("...") {
            seen.clear();
            continue;
        }
        if line.is_empty() || line.starts_with([' ', '\t', '#', '-', '%']) {
            continue;
        }
        let end = line
            .find(": ")
            .into_iter()
            .chain(line.find(":\t"))
            .min()
            .or_else(|| line.ends_with(':').then(|| line.len() - 1));
        let Some(end) = end else {
            continue;
        };
        let mut key = line[..end].trim();
        while key.starts_with(['&', '!']) {
            let cut = key.find([' ', '\t']).unwrap_or(key.len());
            key = key[cut..].trim_start();
        }
        let key = key
            .strip_prefix('"')
            .and_then(|k| k.strip_suffix('"'))
            .or_else(|| key.strip_prefix('\'').and_then(|k| k.strip_suffix('\'')))
            .unwrap_or(key);
        if !seen.insert(key) {
            return true;
        }
    }
    false
}

/// A character yq's YAML reader fails on: a control character other than a tab or a line break, and
/// the two non-characters U+FFFE and U+FFFF.
fn yaml_reader_refuses(c: char) -> bool {
    match c {
        '\t' | '\n' | '\r' => false,
        '\u{fffe}' | '\u{ffff}' => true,
        c => c < ' ',
    }
}

/// A line break to YAML 1.1 that is not an ASCII one: NEL, and the line and paragraph separators.
fn is_unicode_line_break(c: char) -> bool {
    matches!(c, '\u{85}' | '\u{2028}' | '\u{2029}')
}

/// Whether `text` is only blank lines and comments, with no `---` or `...` line (#7025): under
/// `--header-preprocess=false` yq prints such an input back as it was, where one with a marker in
/// it is the empty document, as after a byte-order mark.
pub(super) fn is_header_only(text: &[u8]) -> bool {
    split_lf_or_unicode_lines(text).all(|line| {
        let end = line.iter().rposition(|&b| b != b' ').map_or(0, |at| at + 1);
        let line = &line[..end];
        let indent = line.iter().position(|&b| b != b' ').unwrap_or(line.len());
        line.get(indent).is_none_or(|&b| b == b'#')
    })
}

/// Whether yq's YAML decoder reads no document from `text` when no header was set aside from it
/// (#8127): nothing but spaces, line breaks and `#` comments, with no marker line. Such a text is
/// no document in an `--eval-all` run, unlike the `null` it is where the header is set aside.
///
/// Captured against yq v4.53.3. A tab outside a comment is accepted only on a line after the first
/// comment and ahead of another one, and not at all in a text with a Unicode line break; yq fails
/// to read the others, which `false` leaves to the route they had, as it does a control character.
/// A second byte-order mark (the reader drops the first) is read past only where a comment follows
/// it at once or none follows at all, in a text with no Unicode line break; elsewhere yq makes a
/// document of it.
pub(super) fn yaml_reads_no_document(text: &[u8]) -> bool {
    let Ok(text) = core::str::from_utf8(text) else {
        return false;
    };
    if text.chars().any(yaml_reader_refuses) {
        return false;
    }
    let tabs_after_a_comment = !text.contains(is_unicode_line_break);
    let text = match text.strip_prefix('\u{feff}') {
        Some(rest)
            if tabs_after_a_comment
                && (rest.trim_start_matches(' ').starts_with('#') || !rest.contains('#')) =>
        {
            rest
        }
        Some(_) => return false,
        None => text,
    };
    let (mut commented, mut open_tab) = (false, false);
    for line in text.split(|c: char| matches!(c, '\n' | '\r') || is_unicode_line_break(c)) {
        let rest = line.trim_start_matches([' ', '\t']);
        let tabbed = line[..line.len() - rest.len()].contains('\t');
        if tabbed && !(commented && tabs_after_a_comment) {
            return false;
        }
        if rest.starts_with('#') {
            (commented, open_tab) = (true, false);
        } else if rest.is_empty() {
            open_tab |= tabbed;
        } else {
            return false;
        }
    }
    !open_tab
}

/// Whether `--eval-all` reads no document from input number `at` of a run, `bytes` being what is
/// left of it after a byte-order mark (`after_bom`) was dropped (#8127).
///
/// For YAML: yq sets the leading comments of the first file aside as a header and makes a document
/// of them ([`glue_leading_marker_for`]); every later file, and a first one that starts with a
/// byte-order mark, goes to its YAML decoder as it is, which finds no document in a file of only
/// comments. Under `--header-preprocess=false` yq makes a document of any file that holds a byte.
///
/// For CSV and TSV, [`empty_input_reads_as`] has already read a file with no record as one with no
/// document, except under `--front-matter`, which leaves its `null` here.
pub(super) fn eval_all_reads_no_document(
    bytes: &[u8],
    format: InputFormat,
    at: usize,
    after_bom: bool,
) -> bool {
    match transcoded_input() {
        Some(TranscodedInput::Csv | TranscodedInput::Tsv) => bytes == b"null\n",
        Some(_) => false,
        None => {
            (!glue_leading_marker_for(true, at) || after_bom)
                && matches!(format, InputFormat::Yaml | InputFormat::Kyaml)
                && HEADER_PREPROCESS.load(std::sync::atomic::Ordering::Relaxed)
                && yaml_reads_no_document(bytes)
        }
    }
}

/// The index of a YAML source `succinctly yq` reads (#5357): `had_bom` is whether a byte-order mark
/// was dropped from its front, which leaves yq no header to set aside (see
/// [`YamlIndex::build_yq_after_bom`]).
pub(super) fn build_yq_source(
    bytes: &[u8],
    had_bom: bool,
) -> Result<YamlIndex<Vec<u64>>, succinctly::yaml::YamlError> {
    build_yq_source_with_controls(bytes, had_bom, false)
}

/// [`build_yq_source`], with `controls_no_head` forcing disallowed control characters to be checked
/// from byte 0 even when `had_bom` is `false` (#8804: later `--eval-all` files that keep
/// header-model formatting, and comment-only files under `--header-preprocess=false`).
///
/// Transcoded non-YAML inputs (`-p props`, `-p xml`, `-p csv`/`-p tsv`, `-p ini`, `-p toml`) opt
/// out of control-character rejection because `yq` accepts control bytes inside decoded comments
/// and scalars there.
pub(super) fn build_yq_source_with_controls(
    bytes: &[u8],
    had_bom: bool,
    controls_no_head: bool,
) -> Result<YamlIndex<Vec<u64>>, succinctly::yaml::YamlError> {
    // #8162: yq's `null` from an empty XML input has no header either (`-o=xml` writes nothing for
    // it, where it writes `<!--` / `-->` for the header of a blank YAML input). Nor has the empty
    // document of a CSV or TSV run that read no record (#10170): a line break is a text their
    // transcode never writes.
    let no_head = had_bom || is_xml_null_document(bytes) || (reads_a_table() && bytes == b"\n");
    let check_controls_no_head = no_head
        || controls_no_head
        || !HEADER_PREPROCESS.load(std::sync::atomic::Ordering::Relaxed)
        || FRONT_MATTER_AFTER_BOM.load(std::sync::atomic::Ordering::Relaxed);
    let mut index = if transcoded_input().is_some() {
        YamlIndex::build_yq_allow_controls(bytes, no_head)
    } else if no_head {
        YamlIndex::build_yq_after_bom(bytes)
    } else if check_controls_no_head {
        YamlIndex::build_yq_controls_no_head(bytes)
    } else {
        YamlIndex::build_yq(bytes)
    }?;
    // #10222: yq reads a `!!float` integer past `i64` as a float, and an arithmetic write to an alias
    // leaves the alias. A value shows neither.
    if index.has_aliases() || index.has_explicit_float_tag() {
        jq::set_yq_big_int_refusal(false);
    }
    if !had_bom && transcoded_input().is_none() {
        // yq reads a front matter as a file of its own, so its header is slurped as any
        // input's. Under `--header-preprocess=false`, and in a front matter after a byte-order
        // mark, yq slurps none and counts every line (#8665). A text that gets here with no
        // header to slurp is still parsed with the header model, so only its positions are told.
        if HEADER_PREPROCESS.load(std::sync::atomic::Ordering::Relaxed)
            && !FRONT_MATTER_AFTER_BOM.load(std::sync::atomic::Ordering::Relaxed)
        {
            index.mark_slurped_header();
        } else {
            index.mark_read_without_header();
        }
    }
    // #8790: `-N` drops leading `---` markers from `stream_yaml_as_document` and `to_yaml` too.
    if NO_DOC.load(std::sync::atomic::Ordering::SeqCst) {
        index.suppress_header_doc_markers();
    }
    // #7031: the text a `-p props` run reads records the quoting its transcode chose, where yq's
    // properties nodes have none.
    if transcoded_input() == Some(TranscodedInput::Props) {
        index.mark_style_less();
    }
    // #8162: yq's `null` from an empty XML input has no line or column, and a write over it prints
    // no blank line, as over the empty document.
    if is_xml_null_document(bytes) {
        index.mark_synthesized_empty();
    }
    Ok(index)
}

/// Decide, before any input is read, whether `program` refuses an integer past `i64` where yq does
/// (#10222). A value does not say whether yq holds its digits as an `!!int` or a `!!float`, so the
/// refusal is on only where nothing makes them a float: the input is YAML (`reads_yaml`), and the
/// program writes no tag or alias and decodes no text that may be tagged. An input with a `!!float`
/// tag or an alias turns it off as it is read ([`build_yq_source_with_controls`]).
pub(super) fn settle_big_int_refusal(program: &Expr, reads_yaml: bool) {
    let mut may_hold_a_float = |e: &Expr| match e {
        Expr::MetaAssign { slot, .. } => matches!(slot, MetaSlot::Tag | MetaSlot::Alias),
        Expr::Builtin(Builtin::EnvObject(name)) => {
            std::env::var(name).is_ok_and(|text| text.contains('!'))
        }
        Expr::Builtin(builtin) => matches!(
            builtin,
            Builtin::ToNumber
                | Builtin::FromYaml
                | Builtin::TextCodec(_)
                | Builtin::Load(..)
                | Builtin::EvalExpr(..)
        ),
        _ => false,
    };
    jq::set_yq_big_int_refusal(
        reads_yaml && !jq::walk::any_subexpr(program, &mut may_hold_a_float),
    );
}

/// `bytes` and `had_bom` for a source the streaming routes index (#5357). With no header, a text
/// that holds no content is yq's one empty document, which it prints as a blank line (the comments
/// of a comment-only one are lost with the mark in front of them), where an index of such a text
/// prints nothing or its comment. A line break is the empty document the header route prints as
/// exactly that. A BOM document with a `---` marker and comments keeps its bytes so the parser
/// places those comments on the document's foot (`[.]` prints `-\n# lead\n`, while `.` still
/// prints `\n`, #7089).
pub(super) fn settle_bom_source(bytes: Vec<u8>, had_bom: bool) -> (Vec<u8>, bool) {
    if had_bom
        && !bytes.is_empty()
        && holds_no_content(&bytes)
        && (!bytes.contains(&b'#') || yaml_reads_no_document(&bytes))
    {
        (b"\n".to_vec(), false)
    } else {
        (bytes, had_bom)
    }
}

/// Tells an index built from the empty document the run made up that it was (#5008, #7099).
pub(super) fn note_synthesized_empty<W: AsRef<[u64]>>(index: &mut YamlIndex<W>) {
    if EMPTY_DOCUMENT_RUN.with(Cell::get)
        || FRONT_MATTER_SYNTHESIZED_EMPTY.load(std::sync::atomic::Ordering::Relaxed)
    {
        index.mark_synthesized_empty();
    }
}

/// The per-file origin scope for input number `file_index` (#2427), except that the synthesized
/// empty document has no file (#5721, #7099): no scope makes `filename` answer `""`, and
/// `file_index` and `document_index` fall back to the `0` yq gives it.
pub(super) fn file_index_scope_for(file_index: usize) -> Option<jq::FileIndexScope> {
    (!EMPTY_DOCUMENT_RUN.with(Cell::get)
        && !FRONT_MATTER_SYNTHESIZED_EMPTY.load(std::sync::atomic::Ordering::Relaxed))
    .then(|| jq::enter_file_index_scope(file_index))
}

/// `--eval-all` takes each document's origin from the list it evaluates, not from a per-file scope,
/// so for the synthesized empty document it empties the name table instead (#5721): the document
/// keeps its file number `0`, and `filename` finds no name for it.
/// Whether an `--eval-all` run prints its results as YAML, and so may keep the presentation of the
/// nodes it copies (ADR-0030 P2, #5429). The sources are YAML: `ea_presentation::enter` checks
/// each one.
pub(super) fn eval_all_presents(args: &YqCommand, input_files: &[String]) -> bool {
    resolve_output_format(
        args.output_format,
        resolve_run_input_format(args.input_format, input_files),
    ) == OutputFormat::Yaml
}

pub(super) fn eval_all_names_scope() -> Option<jq::FileNamesScope> {
    EMPTY_DOCUMENT_RUN
        .with(Cell::get)
        .then(|| jq::enter_file_names_scope(Vec::new()))
}

/// How an input with no document in it is read (#4099): yq reads no document from it, except that a
/// run which read no document at all evaluates once against one empty document (`printf '' | yq
/// '.a'` is `null`, `.a = 1` is `a: 1`, and so is `yq '.a' empty.yaml`). `None` is "skip this input".
///
/// The empty document is the one an input holding a line break is: YAML's, whatever format the
/// input was read as (#5478). yq reads an empty or whitespace-only `-p=json` input as the same
/// document, not as a JSON `null`: it prints as a blank line, `[.]` is `-`, and only a JSON
/// output spells it `null`. The format that comes back is therefore `Yaml` for a JSON input that
/// held no document, and `format` otherwise. An input that is not empty is returned as read; so
/// is an empty one under `--front-matter`, whose own error stands. `at` is the input's place
/// among `input_files` (0 for stdin with none). An empty input that is not the run's first
/// counts as the empty document only when every input is a file holding no document; `-` cannot
/// be known to be empty before it is read, so a run mixing it with empty files reads nothing from
/// those (`--eval-all` settles that once everything is read, [`gather_input_sources`]).
///
/// The last two elements are whether the document is that synthesized empty one (the input held
/// none), not one the input spelled, and whether the YAML input still holds a document that yq
/// reads with no header (see [`YamlIndex::build_yq_after_bom`]): a UTF-8 byte-order mark was
/// dropped from its front (#5357), `--header-preprocess=false` was given (#7025), or it is the
/// lone `---` document of a later `--eval-all` file (#8154), or such a file's content that
/// [`reads_alike_with_no_header`] (#8178).
pub(super) fn empty_input_reads_as(
    mut bytes: Vec<u8>,
    format: InputFormat,
    input_files: &[String],
    at: usize,
    front_matter: bool,
    glue_leading_marker: bool,
) -> Option<(Vec<u8>, InputFormat, bool, bool)> {
    let mut had_bom = false;
    // #7025: `--header-preprocess=false` reads every YAML input as one with no header, the
    // reading a byte-order mark gives (see below): no leading text is slurped, and no break
    // after a leading `--- text` line is lost.
    let header_off = !HEADER_PREPROCESS.load(std::sync::atomic::Ordering::Relaxed);
    // #8154: yq slurps no header from a file after the first of an `--eval-all` run.
    let later_eval_all_file = !glue_leading_marker && !header_off;
    let glue_leading_marker = glue_leading_marker && !header_off;
    // #5356: yq reads past a UTF-8 byte-order mark at the front of a YAML stream, each file
    // being a stream of its own; it was becoming part of the first key. A JSON document with
    // one is `invalid character 'ï'` in yq, so JSON keeps its mark and is refused as before.
    // Done here, where every route's bytes pass before anything is indexed, and ahead of the
    // emptiness test: a file that is only the mark reads as an empty one.
    if format != InputFormat::Json {
        let bom_len = crate::cli::front_matter::leading_bom_len(&bytes);
        bytes.drain(..bom_len);
        had_bom = bom_len > 0;
        // #6276: the break after a leading `--- text` line is lost to yq's header slurp. Not after
        // a byte-order mark, which leaves yq no header to slurp (`--- x` / `y` is `"x y"`), and not
        // here under `--front-matter`, which loses it in the front matter alone (`apply_front_matter`).
        if !front_matter && glue_leading_marker && !had_bom {
            if let Some(glued) = succinctly::yaml::glue_after_leading_marker_text(&bytes) {
                bytes = glued;
            }
        }
    } else if bytes.contains(&0) {
        // #5721: yq's JSON reader stops at the first NUL (`printf '\0' | yq -p=json .` is the
        // empty document, `1<NUL>2` is `1`); the rest of the input is never read. The
        // `contains` probe is std's word-at-a-time byte search: a byte-by-byte `position` here
        // cost +8% instructions on `users_yq_keys_unsorted` (a 2 MB JSON file) in the perf guard.
        if let Some(nul) = bytes.iter().position(|&b| b == 0) {
            bytes.truncate(nul);
        }
    }
    // #7089: after a byte-order mark yq sets no header aside, so a YAML text holding only
    // comments and blank lines (no `---` or `...` line) decodes to no document at all -- the same
    // synthesized empty document as an empty file. Under `--header-preprocess=false`, yq instead
    // keeps the raw input bytes (BOM included) as the empty document's head comment, prefixing
    // `# ` onto line 1 (`# \u{feff}# lead`).
    if !front_matter
        && had_bom
        && transcoded_input().is_none()
        && matches!(format, InputFormat::Yaml | InputFormat::Kyaml)
        && yaml_reads_no_document(&bytes)
    {
        if header_off {
            let mut commented = Vec::with_capacity(bytes.len() + 6);
            commented.extend_from_slice(b"# \xef\xbb\xbf");
            commented.extend_from_slice(&bytes);
            if !commented.ends_with(b"\n") {
                commented.push(b'\n');
            }
            bytes = commented;
            had_bom = false;
        } else {
            bytes.clear();
        }
    }
    // #10170: yq's CSV and TSV decoder reads no document from a text with no record, which is the
    // one input the transcode writes `null` for (a header alone is `[]`).
    let no_record = reads_a_table() && bytes == b"null\n";
    if !(holds_no_document(&bytes, format) || no_record) || front_matter {
        // Under `--front-matter` the extraction reads the input first, and a BOM there was not
        // captured: it keeps the header model it had.
        // #8154: such a file's lone `---` document goes to yq's decoder, which prints it as the
        // empty line of any document with no content, under `-N` too, and without the comments
        // around the marker. `--unwrapScalar=false` prints some of those comments, which the
        // header route comes closer to, so a file with a `#` keeps that route there.
        // #8178: so is a later file with content, whose leading blank lines, comments and marker
        // were printed as a first file's header.
        let wrap_scalars = WRAP_SCALARS.load(std::sync::atomic::Ordering::SeqCst);
        let later_document = later_eval_all_file
            && matches!(format, InputFormat::Yaml | InputFormat::Kyaml)
            && (holds_one_bare_marker_document(&bytes)
                || (reads_alike_with_no_header(&bytes, !wrap_scalars)
                    // A merge key's map is printed through a route that drops a no-header
                    // document's head comment, so a file with content that may hold one keeps its
                    // route, as does one that may repeat a root key.
                    && !bytes.windows(2).any(|pair| pair == b"<<")
                    && !may_repeat_a_root_key(&bytes)))
            && !(wrap_scalars && bytes.contains(&b'#') && holds_one_bare_marker_document(&bytes));
        let no_header = had_bom
            || later_document
            || (header_off && format == InputFormat::Yaml && !is_header_only(&bytes))
            // #9405: yq's XML decoder has no header to slurp. A comment before the root element is
            // the first key's head comment, as the YAML reader gives it with no header.
            || (transcoded_input() == Some(TranscodedInput::Xml) && !is_header_only(&bytes));
        return Some((bytes, format, false, no_header && !front_matter));
    }
    // `at == 0` first: it settles every input but the first without opening a file.
    (at == 0
        && (input_files.len() <= 1
            || input_files
                .iter()
                .all(|file| input_file_holds_no_document_bytes(file, format))))
    .then(|| {
        let (bytes, format) = synthesized_empty_document(format);
        (bytes, format, true, false)
    })
}

/// The empty document a run that reads none evaluates against, in a run reading `format` (#4099):
/// the one an input holding a line break is, and YAML's for a JSON run (#5478).
pub(super) fn synthesized_empty_document(format: InputFormat) -> (Vec<u8>, InputFormat) {
    let format = match format {
        InputFormat::Json => InputFormat::Yaml,
        other => other,
    };
    (b"\n".to_vec(), format)
}

/// Whether `byte` is whitespace to yq's JSON reader (#5478): a space, tab, line feed or carriage
/// return. A form feed, vertical tab, no-break space or byte-order mark is not, and is refused.
/// The same four bytes jq's lexer skips, so the one definition is `jq_runner`'s.
fn is_json_whitespace(byte: u8) -> bool {
    crate::cli::jq_runner::is_json_whitespace(char::from(byte))
}

/// Whether `bytes` hold no document as `format` reads them (#5478): nothing at all, or, for JSON,
/// nothing but whitespace. yq answers a whitespace-only JSON input exactly as it does an empty
/// one (`printf '  \n' | yq -p=json .` is the empty document), while a YAML input of only blanks is
/// a document of its own.
fn holds_no_document(bytes: &[u8], format: InputFormat) -> bool {
    bytes.is_empty()
        || (format == InputFormat::Json && bytes.iter().copied().all(is_json_whitespace))
}

/// The format `-o auto` resolves against for a gathered source of `source` format (#5478).
///
/// A JSON input that held no document is read as YAML's empty document (see
/// [`empty_input_reads_as`]), but yq still answers `-o auto` from the input it was given: JSON
/// (an explicit `-p=json` is the exception, #5721: `OutputConfig::from_args` already made it YAML).
/// Every source of a run is read in the run's own format (#4394), so a `Yaml` source in a JSON
/// run can only be that document, or one `--front-matter` forced to YAML, which keeps YAML.
pub(super) fn output_basis_format(
    args: &YqCommand,
    input_files: &[String],
    source: InputFormat,
) -> InputFormat {
    if source == InputFormat::Yaml
        && args.front_matter.is_none()
        && resolve_run_input_format(args.input_format, input_files) == InputFormat::Json
    {
        InputFormat::Json
    } else {
        source
    }
}

/// Whether the run reads `-p csv` or `-p tsv`.
fn reads_a_table() -> bool {
    matches!(
        transcoded_input(),
        Some(TranscodedInput::Csv | TranscodedInput::Tsv)
    )
}

/// Whether the CSV or TSV text `reader` yields has no record (#10170): nothing but, at most, a
/// byte-order mark and the empty lines Go's `csv.Reader` skips (a last one may be a lone `\r`).
/// Reads no further than the first record.
fn holds_no_record(mut reader: impl std::io::BufRead) -> bool {
    let mut line = Vec::new();
    let mut first = true;
    loop {
        line.clear();
        match reader.read_until(b'\n', &mut line) {
            Ok(0) => return true,
            Ok(_) => {}
            Err(_) => return false,
        }
        let mut text = line.as_slice();
        if core::mem::take(&mut first) {
            text = text.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(text);
        }
        if !matches!(text, b"" | b"\n" | b"\r\n" | b"\r") {
            return false;
        }
    }
}

/// Whether `file` is a regular file with no document in it as `format` reads it (#5478): for JSON
/// that is nothing but whitespace (scanned until the first byte that is not, so a large file is
/// not read whole); otherwise nothing in it but, at most, a byte-order mark (#5356), which is not
/// data, so a file of only that is as empty as a zero-byte one.
fn input_file_holds_no_document_bytes(file: &str, format: InputFormat) -> bool {
    // A CSV or TSV file holds no document where it has no record (#10170). Else an empty input
    // decodes to the empty string, which is a document; a props file is decoded whole, so only an
    // empty one holds no document, a byte-order mark being a key (#6925).
    if reads_a_table() {
        return std::fs::metadata(file).is_ok_and(|m| m.is_file())
            && std::fs::File::open(file)
                .is_ok_and(|f| holds_no_record(std::io::BufReader::new(f)));
    }
    if let Some(format) = transcoded_input() {
        return !format.empty_is_document()
            && std::fs::metadata(file).is_ok_and(|m| m.is_file() && m.len() == 0);
    }
    let Ok(metadata) = std::fs::metadata(file) else {
        return false;
    };
    if !metadata.is_file() {
        return false;
    }
    if format == InputFormat::Json {
        return std::fs::File::open(file).is_ok_and(|mut f| {
            let mut chunk = [0u8; 8192];
            loop {
                match f.read(&mut chunk) {
                    Ok(0) => return true,
                    // A NUL ends yq's JSON input (#5721): what follows it is never read.
                    Ok(n) if chunk[..n].contains(&0) => {
                        let end = chunk[..n].iter().position(|&b| b == 0).unwrap_or(n);
                        return chunk[..end].iter().copied().all(is_json_whitespace);
                    }
                    Ok(n) if chunk[..n].iter().copied().all(is_json_whitespace) => {}
                    Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
                    _ => return false,
                }
            }
        });
    }
    metadata.len() == 0
        || (metadata.len() >= crate::cli::front_matter::UTF8_BOM.len() as u64
            && HEADER_PREPROCESS.load(std::sync::atomic::Ordering::Relaxed)
            && std::fs::File::open(file).is_ok_and(|mut f| {
                let mut prefix = [0u8; 3];
                f.read_exact(&mut prefix).is_ok()
                    && prefix == crate::cli::front_matter::UTF8_BOM
                    && (metadata.len() == prefix.len() as u64
                        || (matches!(format, InputFormat::Yaml | InputFormat::Kyaml) && {
                            let mut rest = Vec::new();
                            f.read_to_end(&mut rest).is_ok() && yaml_reads_no_document(&rest)
                        }))
            }))
}

/// Whether this run is `-n`, which reads nothing and evaluates against yq's empty node (#7052).
/// That node is the one an input holding no document is, so the run reads an empty stdin
/// (`yq -n .` and `printf '' | yq .` print the same blank line). Set once by [`run_yq_inner`];
/// stdin is then never touched, so `-n` cannot block on a terminal.
pub(super) static NULL_INPUT_IS_EMPTY_STDIN: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

fn null_input_is_empty_stdin() -> bool {
    NULL_INPUT_IS_EMPTY_STDIN.load(std::sync::atomic::Ordering::SeqCst)
}

thread_local! {
    /// What each read of an input returned during an `-i` run over several files (#9042), so the
    /// checks made before the write, and a run made again, read the same bytes: a pipe or standard
    /// input is empty the second time. `None` in every other run, which keeps nothing.
    pub(super) static KEPT_INPUTS: std::cell::RefCell<Option<Vec<KeptInput>>> =
        const { std::cell::RefCell::new(None) };
}

/// One read [`KEPT_INPUTS`] holds: the raw bytes, and whether this reading has had them.
pub(super) struct KeptInput {
    pub(super) path: std::path::PathBuf,
    pub(super) bytes: Vec<u8>,
    pub(super) replayed: bool,
}

/// `read`, through [`KEPT_INPUTS`].
fn read_kept(path: &Path, read: impl FnOnce() -> Result<Vec<u8>>) -> Result<Vec<u8>> {
    KEPT_INPUTS.with(|kept| {
        let mut kept = kept.borrow_mut();
        let Some(inputs) = kept.as_mut() else {
            return read();
        };
        if let Some(input) = inputs
            .iter_mut()
            .find(|input| !input.replayed && input.path == path)
        {
            input.replayed = true;
            return Ok(input.bytes.clone());
        }
        let bytes = read()?;
        inputs.push(KeptInput {
            path: path.to_path_buf(),
            bytes: bytes.clone(),
            replayed: true,
        });
        Ok(bytes)
    })
}

/// Starts another reading of the kept inputs, from the first.
pub(super) fn rewind_kept_inputs() {
    KEPT_INPUTS.with(|kept| {
        for input in kept.borrow_mut().iter_mut().flatten() {
            input.replayed = false;
        }
    });
    STDIN_FILE_ARGUMENT_READ.store(false, std::sync::atomic::Ordering::SeqCst);
}

/// Read input from stdin as bytes, decoded when the run reads a string format (#6925).
pub(super) fn read_stdin() -> Result<Vec<u8>> {
    read_stdin_at(0)
}

fn read_stdin_at(file_index: usize) -> Result<Vec<u8>> {
    if null_input_is_empty_stdin() {
        return decode_transcoded_input(Vec::new(), "-", file_index);
    }
    let buffer = read_kept(Path::new("-"), || {
        let mut buffer = Vec::new();
        std::io::stdin()
            .read_to_end(&mut buffer)
            .context("failed to read from stdin")?;
        Ok(buffer)
    })?;
    decode_transcoded_input(buffer, "-", file_index)
}

/// The run's transcoded input format (#6925), set once by [`run_yq_inner`]: `-p base64` / `-p uri`
/// read every input through yq's decoder and then as the JSON string holding the result, and
/// `-p props` as the YAML text of the document yq decodes.
pub(super) static TRANSCODED_INPUT: std::sync::atomic::AtomicU8 =
    std::sync::atomic::AtomicU8::new(0);

pub(super) fn transcoded_input() -> Option<TranscodedInput> {
    TranscodedInput::from_code(TRANSCODED_INPUT.load(std::sync::atomic::Ordering::SeqCst))
}

/// `--properties-array-brackets`, which yq's properties decoder reads as well as its encoder
/// (`name[0]` is a name and an index, #6925).
pub(super) static PROPS_ARRAY_BRACKETS: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

/// `--csv-separator` (a byte), `--csv-auto-parse` and `--tsv-auto-parse`, which `-p csv` and
/// `-p tsv` read (#6925).
pub(super) static CSV_SEPARATOR: std::sync::atomic::AtomicU8 =
    std::sync::atomic::AtomicU8::new(b',');

/// `--unwrapScalar=false` over YAML output (#7093): a scalar result is printed as the node it is, with its
/// own style and comments, where yq's default unwraps it to its bare text. Set once from the flags.
pub(super) static WRAP_SCALARS: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

/// `-r` (`--unwrapScalar`) given as true: a scalar result is printed as its own text, which yq's JSON
/// encoder then never reads (#10097). Set once from the flags.
pub(super) static RAW_SCALARS: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

/// Temporarily enables [`WRAP_SCALARS`] (matching `--unwrapScalar=false`) for a single in-place
/// re-render and restores the previous flag on drop (#8520).
pub(super) struct WrapScalarsGuard(pub(super) bool);

impl WrapScalarsGuard {
    pub(super) fn enable() -> Self {
        let prev = WRAP_SCALARS.swap(true, std::sync::atomic::Ordering::SeqCst);
        Self(prev)
    }
}

impl Drop for WrapScalarsGuard {
    fn drop(&mut self) {
        WRAP_SCALARS.store(self.0, std::sync::atomic::Ordering::SeqCst);
    }
}

/// `-N` / `--no-doc` (#8790): suppresses leading `---` markers in `to_yaml` / `@yaml` as well as
/// direct document streaming. Set once from the flags.
pub(super) static NO_DOC: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub(super) static CSV_AUTO_PARSE: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(true);

pub(super) static TSV_AUTO_PARSE: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(true);

/// Whether the run writes TOML (`-o toml`, or `-i` on a `*.toml` file) or properties: `-p toml` then places
/// each comment where yq's encoder for that format reads it (#7170, #9406).
pub(super) static TOML_OUTPUT: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

/// Whether the run writes YAML that keeps its quotes (not JSON, props, ... and not `-P`, which drops
/// them): only there is a quoted scalar whose tag a write cleared printed as the string it was
/// written as, `"0"`, where yq's other encoders read the text back as what it resolves to
/// (`-o=json` and `-P` print `0`, #9441).
pub(super) static YAML_OUTPUT: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(true);

/// `--ini-preserve-quotes`, which `-p ini` reads (#6925).
pub(super) static INI_PRESERVE_QUOTES: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

/// The flags `-p xml` reads (#6925), set once from the arguments.
pub(super) static XML_INPUT_OPTIONS: std::sync::Mutex<Option<input_xml::XmlOptions>> =
    std::sync::Mutex::new(None);

/// Whether an empty input reads as a document: under a string format it is the empty string.
fn empty_input_is_transcoded_document() -> bool {
    transcoded_input().is_some_and(TranscodedInput::empty_is_document)
}

/// The format whose `-p` decoder `codec` names.
fn codec_format(codec: jq::TextCodec) -> std::result::Result<TranscodedInput, String> {
    Ok(match codec {
        jq::TextCodec::FromProps => TranscodedInput::Props,
        jq::TextCodec::FromCsv => TranscodedInput::Csv,
        jq::TextCodec::FromTsv => TranscodedInput::Tsv,
        jq::TextCodec::FromXml => TranscodedInput::Xml,
        jq::TextCodec::ToXml(_) => return Err("to_xml is an encoder".to_string()),
    })
}

/// The decoder of `load_props` and `load_xml` (#10234): yq's loaders keep the default decoder
/// options, so no `--xml-*` flag or `--properties-array-brackets` of the run applies.
pub(super) fn yq_load_decoder(
    codec: jq::TextCodec,
    bytes: &[u8],
) -> std::result::Result<Vec<u8>, String> {
    codec_format(codec)?.transcode(
        bytes,
        &TranscodeOptions {
            xml: None,
            array_brackets: false,
            csv_separator: ',',
            csv_auto_parse: true,
            tsv_auto_parse: true,
            ini_preserve_quotes: false,
            toml_output: false,
        },
    )
}

/// The decoder of `-p props|csv|tsv|xml` over a string, for `from_props`, `from_csv`, `from_tsv`
/// and `from_xml` (#6998): the flags of the run apply, as in yq.
pub(super) fn yq_text_decoder(
    codec: jq::TextCodec,
    bytes: &[u8],
) -> std::result::Result<Vec<u8>, String> {
    let format = codec_format(codec)?;
    let xml = XML_INPUT_OPTIONS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone();
    format.transcode(
        bytes,
        &TranscodeOptions {
            xml: xml.as_ref(),
            array_brackets: PROPS_ARRAY_BRACKETS.load(std::sync::atomic::Ordering::SeqCst),
            csv_separator: char::from(CSV_SEPARATOR.load(std::sync::atomic::Ordering::SeqCst)),
            csv_auto_parse: CSV_AUTO_PARSE.load(std::sync::atomic::Ordering::SeqCst),
            tsv_auto_parse: TSV_AUTO_PARSE.load(std::sync::atomic::Ordering::SeqCst),
            ini_preserve_quotes: INI_PRESERVE_QUOTES.load(std::sync::atomic::Ordering::SeqCst),
            toml_output: false,
        },
    )
}

/// How many files a run has read with `-p xml`: the comments the decoder gave a document are the encoder's
/// only when the run read that one (#7212).
static XML_INPUTS_READ: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// The text a `-p xml` input reads as when its document has none: yq's XML decoder reads one
/// document from every input, a `null` from one that is empty, blank or only comments, and prints
/// that as an empty line (#8162). In the runs [`reads_xml_null_document`] names it is a document
/// like any other, with its own file name and place on the command line, where an empty YAML input
/// among several is none.
const XML_NULL_DOCUMENT: &[u8] = b"\n";

/// Whether this `-p xml` run reads such an input as [`XML_NULL_DOCUMENT`]
/// ([`reads_xml_null_document`], #8162). Set once by [`run_yq_inner`].
pub(super) static XML_NULL_IS_DOCUMENT: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

pub(super) fn xml_null_is_document() -> bool {
    XML_NULL_IS_DOCUMENT.load(std::sync::atomic::Ordering::SeqCst)
}

/// Whether a `-p xml` run reads an input with no document as [`XML_NULL_DOCUMENT`] (#8162): a run
/// that writes only to stdout and takes every document. `-e` counts the `null` as no match, under
/// an `-o=<format>` encoder too (#8177). The others read it as the empty text it decodes to, as
/// before, where the `null` would answer further from yq:
///
/// - `-i` and `--split-exp` write files, and a write over the `null` is not yq's bytes (it loses a
///   comment-only file's comment, `-o=xml` writes nothing for it where yq writes `null`, among
///   others), so a file could be written where yq leaves it alone;
/// - `--doc` picks among the documents of both, so it counts the same ones either way;
/// - a `del()` of the root spelled with parentheses or a pipe (`del((.))`) prints the document it
///   deletes as `null` here, without `--eval-all`.
pub(super) fn reads_xml_null_document(args: &YqCommand, expr: &Expr) -> bool {
    !args.inplace
        && args.split_exp.is_none()
        && args.document.is_none()
        && (args.eval_all
            || !jq::walk::any_subexpr(expr, &mut |e| {
                matches!(e, Expr::Builtin(Builtin::Del(target))
                    if !matches!(**target, Expr::Identity) && names_only_the_root(target))
            }))
}

/// Whether `target` is `.` however it is wrapped: in parentheses, behind a `?`, or piped to itself.
fn names_only_the_root(target: &Expr) -> bool {
    match target {
        Expr::Identity => true,
        Expr::Paren(inner) | Expr::Optional(inner) => names_only_the_root(inner),
        Expr::Pipe(stages) => stages.iter().all(names_only_the_root),
        _ => false,
    }
}

/// Whether `bytes`, read from an input of the run, are [`XML_NULL_DOCUMENT`] (#8162).
fn is_xml_null_document(bytes: &[u8]) -> bool {
    xml_null_is_document()
        && transcoded_input() == Some(TranscodedInput::Xml)
        && bytes == XML_NULL_DOCUMENT
}

/// A file read with `-p xml`: its YAML text, and its decoder comments registered for the XML encoder.
fn decode_xml_input(
    raw: &[u8],
    xml: Option<&input_xml::XmlOptions>,
    name: &str,
) -> Result<Vec<u8>> {
    let defaults;
    let xml = match xml {
        Some(xml) => xml,
        None => {
            defaults = input_xml::XmlOptions::default();
            &defaults
        }
    };
    let (text, comments) = input_xml::transcode_with_comments(raw, xml)
        .map_err(|message| anyhow::anyhow!("bad file '{name}': {message}"))?;
    let first = XML_INPUTS_READ.fetch_add(1, std::sync::atomic::Ordering::SeqCst) == 0;
    jq::set_xml_decoder_comments(first.then_some(comments));
    if text.is_empty() && xml_null_is_document() {
        return Ok(XML_NULL_DOCUMENT.to_vec());
    }
    Ok(text)
}

/// A file read with `-p toml`: its YAML text, and its decoder comments registered for comment
/// reads (`head_comment`, `line_comment`, `foot_comment`, #9494).
fn decode_toml_input(raw: &[u8], name: &str, file_index: usize) -> Result<Vec<u8>> {
    let for_toml_output = TOML_OUTPUT.load(std::sync::atomic::Ordering::SeqCst);
    let (text, comments) = input_toml::transcode_with_comments(raw, for_toml_output)
        .map_err(|message| anyhow::anyhow!("bad file '{name}': {message}"))?;
    if let Some(comments) = comments {
        jq::push_toml_decoder_comments(file_index, text.clone(), comments);
    }
    Ok(text)
}

/// `raw`, read from the input yq names `name` (`-` for stdin), as the run reads it: under a
/// transcoded input format the text it decodes to, or yq's `bad file '<name>': ...` when it does
/// not decode (#6925). Every other run reads the bytes as they are.
fn decode_transcoded_input(raw: Vec<u8>, name: &str, file_index: usize) -> Result<Vec<u8>> {
    match transcoded_input() {
        None => Ok(raw),
        Some(format) => {
            let xml = XML_INPUT_OPTIONS
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .clone();
            if format == TranscodedInput::Xml {
                return decode_xml_input(&raw, xml.as_ref(), name);
            }
            if format == TranscodedInput::Toml {
                return decode_toml_input(&raw, name, file_index);
            }
            format
                .transcode(
                    &raw,
                    &TranscodeOptions {
                        xml: xml.as_ref(),
                        array_brackets: PROPS_ARRAY_BRACKETS
                            .load(std::sync::atomic::Ordering::SeqCst),
                        csv_separator: char::from(
                            CSV_SEPARATOR.load(std::sync::atomic::Ordering::SeqCst),
                        ),
                        csv_auto_parse: CSV_AUTO_PARSE.load(std::sync::atomic::Ordering::SeqCst),
                        tsv_auto_parse: TSV_AUTO_PARSE.load(std::sync::atomic::Ordering::SeqCst),
                        ini_preserve_quotes: INI_PRESERVE_QUOTES
                            .load(std::sync::atomic::Ordering::SeqCst),
                        toml_output: TOML_OUTPUT.load(std::sync::atomic::Ordering::SeqCst),
                    },
                )
                .map_err(|message| anyhow::anyhow!("bad file '{name}': {message}"))
        }
    }
}

/// Read input from stdin as a string.
pub(super) fn read_stdin_string() -> Result<String> {
    if null_input_is_empty_stdin() {
        return Ok(String::new());
    }
    let mut buffer = String::new();
    std::io::stdin()
        .read_to_string(&mut buffer)
        .context("failed to read from stdin")?;
    Ok(buffer)
}

/// Whether a `-` file argument has already read stdin (#4367).
static STDIN_FILE_ARGUMENT_READ: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

/// Whether `path` is the `-` file argument, which real yq reads from stdin (its help: "use '-'
/// as a filename to pipe from STDIN", #4367).
pub(super) fn is_stdin_file_argument(path: &Path) -> bool {
    path == Path::new("-")
}

/// Whether `path` is a `-` file argument that stdin has already been read for (#4367): yq reads
/// the stream for the first and finds it drained for a second, which contributes no document
/// (`yq '.' - -` prints one), so the per-file loops skip it.
///
/// Under a string input format a drained `-` is not skipped: yq's decoder reads the empty stream as
/// the empty string, a document (#6925).
pub(super) fn is_drained_stdin_file_argument(path: &Path) -> bool {
    is_stdin_file_argument(path)
        && !empty_input_is_transcoded_document()
        && STDIN_FILE_ARGUMENT_READ.load(std::sync::atomic::Ordering::SeqCst)
}

/// Read stdin as the contents of a `-` file argument (#4367). Stdin is read once: yq reads the
/// stream for the first `-` and a second one finds it drained, so it contributes an empty
/// source (`yq '.' - -` prints one document).
pub(super) fn read_stdin_file_argument(file_index: usize) -> Result<Vec<u8>> {
    if STDIN_FILE_ARGUMENT_READ.swap(true, std::sync::atomic::Ordering::SeqCst) {
        return decode_transcoded_input(Vec::new(), "-", file_index);
    }
    read_stdin_at(file_index)
}

/// Read input from a file; a `-` argument reads stdin like yq's (#4367).
pub(super) fn read_file(path: &Path, file_index: usize) -> Result<Vec<u8>> {
    if is_stdin_file_argument(path) {
        return read_stdin_file_argument(file_index);
    }
    let raw = read_kept(path, || {
        std::fs::read(path).with_context(|| format!("failed to read file: {}", path.display()))
    })?;
    decode_transcoded_input(raw, &path.display().to_string(), file_index)
}

/// Substitutes invalid UTF-8 in a `-p json` document when the output is JSON
/// (#1616); every other combination returns `bytes` untouched.
///
/// Real yq's JSON reader turns each invalid byte into U+FFFD, and what it does
/// next depends on the *output* encoder: `-o json` prints the substituted text
/// (`{"a":"x\ufffdy"}`, exit 0), while the YAML encoder refuses to marshal the
/// string (`yaml: cannot marshal invalid UTF-8 data as !!str`). Only the first
/// half needs the bytes rewritten. The refusal is left to the decode error the
/// string already raises when it is printed, which is also what keeps
/// `-p json '.b'` working on a document whose `.a` is bad -- a whole-input
/// refusal here would fail it where yq prints `1`.
///
/// Done on the bytes, before indexing, rather than in `yaml/light.rs`: that
/// scalar decoder is shared with genuine YAML documents, whose rejection
/// (#1242) must stay unconditional and never learns the output format.
///
/// The index is built over the substituted buffer, so a byte offset
/// (`at_offset`) counts each replacement as three bytes.
pub(super) fn substitute_json_utf8(
    bytes: Vec<u8>,
    format: InputFormat,
    output_format: OutputFormat,
) -> Vec<u8> {
    if format != InputFormat::Json
        || resolve_output_format(output_format, format) != OutputFormat::Json
        || succinctly::text::utf8::validate_utf8(&bytes).is_ok()
    {
        return bytes;
    }
    succinctly::text::utf8::substitute_invalid_utf8_per_byte(&bytes)
}
