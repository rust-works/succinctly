//! `--input-dsv`: a row of separated values as an input.

use super::*;

/// Validate that the DSV delimiter is acceptable.
/// Returns an error if the delimiter is a special CSV character.
pub(super) fn validate_dsv_delimiter(delimiter: char) -> Result<()> {
    // Disallow characters with special meaning in CSV parsing
    match delimiter {
        '"' => Err(anyhow::anyhow!(
            "Invalid delimiter '\"': quote character cannot be used as delimiter"
        )),
        '\n' | '\r' => Err(anyhow::anyhow!(
            "Invalid delimiter: newline characters cannot be used as delimiter"
        )),
        c if !c.is_ascii() => Err(anyhow::anyhow!(
            "Invalid delimiter '{c}': only ASCII characters are supported"
        )),
        _ => Ok(()),
    }
}

/// A file's text, as the two `--input-dsv` routes hold it: bytes, or a decoded string with the
/// index of the file it came from (#6601).
pub(super) trait DsvSource: Sized {
    fn bytes(&self) -> &[u8];
    /// Takes the text from `at` on out of `self`.
    fn split_off_at(&mut self, at: usize) -> Self;
    /// Puts `head` in front of `self`.
    fn prepend(&mut self, head: Self);
}

impl DsvSource for Vec<u8> {
    fn bytes(&self) -> &[u8] {
        self
    }
    fn split_off_at(&mut self, at: usize) -> Self {
        self.split_off(at)
    }
    fn prepend(&mut self, mut head: Self) {
        head.append(self);
        *self = head;
    }
}

impl DsvSource for (Option<usize>, String) {
    fn bytes(&self) -> &[u8] {
        self.1.as_bytes()
    }
    fn split_off_at(&mut self, at: usize) -> Self {
        (self.0, self.1.split_off(at))
    }
    fn prepend(&mut self, head: Self) {
        self.1.insert_str(0, &head.1);
    }
}

/// The configuration every `--input-dsv` reader indexes and parses with, and the join across files
/// (#6601) reads its quote byte from, so they cannot disagree about which byte toggles a quote.
pub(super) fn dsv_config(delimiter: char) -> DsvConfig {
    DsvConfig::default().with_delimiter(delimiter as u8)
}

/// Where the record a text ends inside starts, when it ends inside a quoted field (#6601): every
/// quote byte toggles the state the DSV index tracks, so the text ends inside a quote exactly when
/// it holds an odd number of them. `None` for a text whose last record is complete.
pub(super) fn open_dsv_record_start(text: &[u8], quote: u8) -> Option<usize> {
    if text.iter().filter(|&&byte| byte == quote).count() % 2 == 0 {
        return None;
    }
    let (mut quoted, mut start) = (false, 0);
    for (at, &byte) in text.iter().enumerate() {
        if byte == quote {
            quoted = !quoted;
        } else if byte == b'\n' && !quoted {
            start = at + 1;
        }
    }
    Some(start)
}

/// Reads the files `--input-dsv` is given as one stream of records, as jq reads its files (and as
/// `-R` joins a line to the next file's): a record whose quoted field runs past the end of its file
/// continues in the next file that opened, and is read, and named, there (#6601). A last record
/// with no newline stays its own row: only a quote that is still open joins, as one would in a
/// single file. The common run, of one file or of files that end on a record, pays a count of each
/// earlier file's quote bytes and no copy; a spanning record copies the next file once.
pub(super) fn join_dsv_records_across_files<T: DsvSource>(sources: &mut [T], quote: u8) {
    for at in 1..sources.len() {
        if let Some(start) = open_dsv_record_start(sources[at - 1].bytes(), quote) {
            let open = sources[at - 1].split_off_at(start);
            sources[at].prepend(open);
        }
    }
}

/// Parse DSV (delimiter-separated values) input into JSON arrays.
/// Each row becomes a JSON array of strings.
pub(super) fn parse_dsv_input(s: &str, delimiter: char) -> Vec<OwnedValue> {
    use succinctly::dsv::Dsv;

    let config = dsv_config(delimiter);

    let dsv = Dsv::parse_with_config(s.as_bytes(), &config);
    let mut values = Vec::with_capacity(dsv.row_count());

    for row in dsv.rows() {
        let fields: Vec<OwnedValue> = row
            .fields()
            .map(|field| {
                // Strip quotes from quoted fields and decode the content
                let field_str = strip_quotes_and_decode(field);
                OwnedValue::String(field_str.into())
            })
            .collect();
        values.push(OwnedValue::array_from(fields));
    }

    values
}

/// Strip surrounding quotes from a field and handle escaped quotes.
pub(super) fn strip_quotes_and_decode(field: &[u8]) -> String {
    let s = String::from_utf8_lossy(field);

    // Check if field is quoted
    if s.starts_with('"') && s.ends_with('"') && s.len() >= 2 {
        // Remove surrounding quotes
        let inner = &s[1..s.len() - 1];
        // Unescape doubled quotes ("" -> ")
        inner.replace("\"\"", "\"")
    } else {
        s.into_owned()
    }
}
