//! Classify one difference between `succinctly jq` and the two jq releases.
//!
//! The owner's decisions (2026-11-27, ADR-0018 amendment #7963) set the classes:
//! - the reader follows **jq 1.7.1**, the pinned release, except for recorded 1.8.2 adoptions;
//! - **E1:** after the first fault, output is best effort above a floor;
//! - **E2:** a NUL outside a string is a parse error.
//!
//! The predicates are spike E's (`preds.py`), ported to run on whole transcripts and tightened
//! to the amendment:
//! - **E1** ([`e1_clean`]): through and including the first fault, per channel, succinctly
//!   equals the release: the values the release's reader gave before the fault ([`Facts`]), the
//!   message and its position, and the exit status when that fault ends the run. The exit status
//!   is zero exactly when jq 1.7.1's is. The release must have a fault.
//! - **E2** ([`e2_consistent`]): the stream holds a NUL outside a string. Where a release's first
//!   fault comes before the NUL, succinctly meets E1 against that release; otherwise succinctly's
//!   first fault is at the NUL's own line and column, and the values before it are jq 1.7.1's
//!   from the bytes before the NUL ([`values_before_nul`]).
//! - The floor of both: a value neither release prints is never accepted ([`wrong_value`]).

use std::sync::OnceLock;

use regex::bytes::Regex;
use serde_json::Value;

use crate::reader::Transcript;

/// How a case's standard output carries its values.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Shape {
    /// The `-n` trace program: one `["V", v, ...]` or `["E", msg, ...]` line per item.
    pub trace: bool,
    /// `-s`: each value is a slurped array, compared member by member.
    pub slurp: bool,
    /// `--seq`: a parse error does not end the run.
    pub seq: bool,
    /// Spike E's line-prefix E1 ([`e1_clean`]); off by default.
    pub lenient_e1: bool,
}

/// What the oracle knows about a case beyond the three transcripts.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Facts {
    /// How many items jq 1.7.1's and jq 1.8.2's readers gave before their first parse error;
    /// `None` when a reader gave none (or it is not known).
    pub before_fault: [Option<usize>; 2],
    /// What jq 1.7.1's reader gives from the bytes wholly before the first NUL outside a string
    /// ([`values_before_nul`]), as `jq -c` prints each value; `None` without such a NUL.
    pub before_nul: Option<Vec<Vec<u8>>>,
    /// jq 1.7.1's and jq 1.8.2's transcripts for the case with every invalid escape made valid
    /// ([`escapes_made_valid`]), when the stream has one: what they print where succinctly
    /// forwards the string (#5308).
    pub escapes_valid: Option<(Transcript, Transcript)>,
    /// jq 1.7.1's and jq 1.8.2's transcripts for the case with its first NUL outside a string
    /// replaced by a byte that faults there ([`nul_twin`]): what jq does after a fault at the NUL,
    /// where the releases themselves read the NUL as data.
    pub nul_twin: Option<(Transcript, Transcript)>,
    /// How many items jq 1.7.1's and jq 1.8.2's readers gave over the twin before their first
    /// parse error, as [`Facts::before_fault`] is over the stream.
    pub twin_before_fault: [Option<usize>; 2],
    /// jq 1.7.1's last read, the one that reaches the end of the last file, holds an RS
    /// ([`last_read_holds_rs`]): the ground of #2998's drop under `--seq`.
    pub last_read_holds_rs: bool,
    /// Byte lengths of the files jq reads separately (`Entry::Files`), summing to `stream.len()`.
    /// Empty means `stream` is read as one input (a single file or standard input).
    pub file_lens: Vec<usize>,
}

/// Split `stream` into the per-file slices jq reads separately (`Facts::file_lens`).
fn stream_files<'a>(stream: &'a [u8], file_lens: &[usize]) -> Vec<&'a [u8]> {
    if file_lens.is_empty() {
        return vec![stream];
    }
    let mut out = Vec::with_capacity(file_lens.len());
    let mut at = 0;
    for &len in file_lens {
        let end = (at + len).min(stream.len());
        out.push(&stream[at..end]);
        at = end;
    }
    if at < stream.len() {
        out.push(&stream[at..]);
    }
    out
}

/// Whether jq 1.7.1's last read of `last` (the last file's bytes, or standard input's) holds an RS.
/// `fgets` reads a line, or 4,095 bytes of one; the read that sets `is_last` is the one that meets
/// the end of the file, which a file ending in a newline meets only with an empty read. An RS
/// that resets the parser without completing a value (nothing pending, or an unfinished container
/// it drops) makes `jv_parser_next` return an invalid with no message, and in the call that made
/// that read `jq_util_input_next_input` takes it for "no more input" (#2998), so the stream ends
/// there under `--seq`. Case 1810: `\x1e0\n[ \x1e"a"`, a NUL, `7 8,1]` ends after `0`.
pub fn last_read_holds_rs(last: &[u8]) -> bool {
    let start = last.iter().rposition(|&b| b == b'\n').map_or(0, |i| i + 1);
    let len = last.len() - start;
    if len == 0 || len.is_multiple_of(4095) {
        return false;
    }
    last[start + 4095 * ((len - 1) / 4095)..].contains(&0x1e)
}

/// The verdict on one case.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Class {
    /// Succinctly equals both releases, which agree.
    Same,
    /// The releases differ and succinctly equals 1.7.1, the pinned one.
    Split171,
    /// The releases differ and succinctly equals 1.8.2 only: a release split, which is a
    /// deviation from the pin unless it is a recorded 1.8.2 adoption.
    Split182,
    /// Covered by E2: a NUL outside a string, reported as a fault at its own line and column.
    E2,
    /// Covered by E1: equal through the first fault, best effort after it.
    E1,
    /// A NUL outside a string that is the first fault, which succinctly does not report there,
    /// with no fault before it, the values before it kept and no value neither release prints:
    /// E2's ground, not implemented yet (#7966).
    E2Pending,
    /// A divergence `docs/compliance/jq/limitations.md` already records ([`recorded`] names it).
    Recorded,
    /// The releases agree and succinctly differs, outside E1 and E2: a bug.
    BugAgree,
    /// The releases differ and succinctly equals neither, outside E1 and E2.
    BugSplit,
}

impl Class {
    pub const ALL: [Class; 9] = [
        Class::Same,
        Class::Split171,
        Class::Split182,
        Class::E2,
        Class::E1,
        Class::E2Pending,
        Class::Recorded,
        Class::BugAgree,
        Class::BugSplit,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Class::Same => "same",
            Class::Split171 => "split=1.7.1",
            Class::Split182 => "split=1.8.2",
            Class::E2 => "E2",
            Class::E1 => "E1",
            Class::E2Pending => "E2-pending",
            Class::Recorded => "recorded",
            Class::BugAgree => "BUG(agree)",
            Class::BugSplit => "BUG(split)",
        }
    }

    pub fn is_bug(self) -> bool {
        matches!(self, Class::BugAgree | Class::BugSplit)
    }
}

/// How succinctly's transcript differs from a release's.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Kind {
    /// Standard output is a strict line prefix of the release's: values lost.
    ValueLost,
    /// The release's standard output is a strict line prefix of succinctly's: values added.
    ExtraValue,
    /// Standard output differs otherwise.
    DifferentValue,
    /// Same standard output; standard error differs (a message or its position).
    Stderr,
    /// Only the exit status differs.
    Status,
    /// No difference.
    None,
}

impl Kind {
    pub fn name(self) -> &'static str {
        match self {
            Kind::ValueLost => "value lost",
            Kind::ExtraValue => "extra value",
            Kind::DifferentValue => "different value",
            Kind::Stderr => "stderr only",
            Kind::Status => "status only",
            Kind::None => "none",
        }
    }
}

/// How `s` differs from `r`.
pub fn kind(s: &Transcript, r: &Transcript) -> Kind {
    if s.stdout != r.stdout {
        let (sl, rl) = (lines(&s.stdout), lines(&r.stdout));
        if sl.len() < rl.len() && rl.starts_with(&sl) {
            Kind::ValueLost
        } else if rl.len() < sl.len() && sl.starts_with(&rl) {
            Kind::ExtraValue
        } else {
            Kind::DifferentValue
        }
    } else if s.stderr != r.stderr {
        Kind::Stderr
    } else if s.status != r.status {
        Kind::Status
    } else {
        Kind::None
    }
}

fn lines(b: &[u8]) -> Vec<&[u8]> {
    b.split(|&c| c == b'\n').filter(|l| !l.is_empty()).collect()
}

/// One jq parse-error message (spike E's `FAULT`, with jq's whole message list). The Rust regex has no look-ahead, so a match
/// may end on the `"` or `\n` after the message; [`first_fault`] trims and checks those.
fn fault_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(concat!(
            // Every message of jv_parse.c in both releases (spike E's list lacked a dozen, such
            // as `Expected another array element`), and succinctly's `Invalid JSON text`.
            r"(?-u)(?:Invalid |Unfinished |Expected |Unmatched '|Objects must|Object keys must",
            r"|Potentially truncated|Truncated value|Malformed BOM|Missing value in key:value pair",
            r"|Exceeds depth limit|Token too long|',' not as part|':' not as part|':' should follow|Comma not)",
            r#"[^"\n]*?(?:line \d+, column \d+(?: \(need RS to resync\))?|BOM|"|\n|\z)"#,
        ))
        .expect("a valid regex")
    })
}

/// The first parse-error message in `text`: (start, end) of the message, as Python's
/// `FAULT.search` finds it (its `(?=")` and `$` alternatives end the message before a `"`, and at
/// the end of the text or before a final `\n`).
pub fn first_fault(text: &[u8]) -> Option<(usize, usize)> {
    let re = fault_regex();
    let mut from = 0;
    while let Some(m) = re.find_at(text, from) {
        let end = m.end();
        match text[..end].last() {
            Some(b'"') => return Some((m.start(), end - 1)),
            Some(b'\n') if end == text.len() => return Some((m.start(), end - 1)),
            Some(b'\n') => from = m.start() + 1,
            _ => return Some((m.start(), end)),
        }
    }
    None
}

/// The text up to the end of the first fault message, or `None` when there is none.
fn head(text: &[u8]) -> Option<&[u8]> {
    first_fault(text).map(|(_, end)| &text[..end])
}

/// Python's `str.splitlines` over the latin-1 view, compared on the common prefix.
fn lines_prefix(a: &[u8], b: &[u8]) -> bool {
    let split = |t: &[u8]| -> Vec<Vec<u8>> {
        let mut v = Vec::new();
        let mut cur = Vec::new();
        let mut i = 0;
        while i < t.len() {
            match t[i] {
                b'\n' | b'\r' | 0x0b | 0x0c | 0x1c | 0x1d | 0x1e | 0x85 => {
                    if t[i] == b'\r' && t.get(i + 1) == Some(&b'\n') {
                        i += 1;
                    }
                    v.push(std::mem::take(&mut cur));
                }
                c => cur.push(c),
            }
            i += 1;
        }
        if !cur.is_empty() {
            v.push(cur);
        }
        v
    };
    let (la, lb) = (split(a), split(b));
    let n = la.len().min(lb.len());
    la[..n] == lb[..n]
}

fn terminating(stderr: &[u8]) -> bool {
    stderr.starts_with(b"jq: parse error") || stderr.windows(16).any(|w| w == b"\njq: parse error")
}

/// E1 against one release `r`, which must have a fault. `k` is how many items `r`'s reader gave
/// before its first error ([`Facts::before_fault`]); `r171` is the pinned release.
///
/// Through `r`'s first fault, per channel, succinctly equals `r`:
/// - a channel holding the fault (stderr for `jq -c .`, stdout for the `-n` trace) must have the
///   same text up to the end of its first fault message;
/// - standard output with no fault on either side must be `r`'s exactly when that fault ended
///   `r`'s run (`jq: parse error`), and otherwise start with the `k` values `r` printed before
///   the fault (`--seq`, where the run goes on);
/// - standard error with no fault on either side only needs one to be a line prefix of the other.
///
/// The exit status is `r`'s exactly when its fault ended the run, and in every case zero exactly
/// when jq 1.7.1's is (ADR-0018's #7963 amendment). Spike E's form (`lenient`) lets standard
/// output be any line prefix, which accepts values lost before the fault.
pub fn e1_clean(
    s: &Transcript,
    r: &Transcript,
    k: Option<usize>,
    r171: &Transcript,
    lenient: bool,
) -> bool {
    let (hr_o, hr_e) = (head(&r.stdout), head(&r.stderr));
    if hr_o.is_none() && hr_e.is_none() {
        return false;
    }
    for (out, sc, rc, hr) in [
        (true, &s.stdout, &r.stdout, hr_o),
        (false, &s.stderr, &r.stderr, hr_e),
    ] {
        match (hr, head(sc)) {
            (None, None) => {
                let ok = if lenient || !out {
                    lines_prefix(sc, rc)
                } else if terminating(&r.stderr) {
                    sc == rc
                } else {
                    let (sl, rl) = (lines(sc), lines(rc));
                    let k = k.unwrap_or(rl.len()).min(rl.len());
                    sl.len() >= k && sl[..k] == rl[..k]
                };
                if !ok {
                    return false;
                }
            }
            (a, b) if a == b => {}
            _ => return false,
        }
    }
    (!terminating(&r.stderr) || s.status == r.status) && (s.status == 0) == (r171.status == 0)
}

/// A jq error string the trace program can see as an item's payload.
fn is_err_value(v: &Value) -> bool {
    static RE: OnceLock<regex::Regex> = OnceLock::new();
    let re = RE.get_or_init(|| {
        regex::Regex::new(
            r"at line \d+|break|Malformed BOM|Invalid|Unfinished|Potentially|Expected|Unmatched|Truncated|Objects must|Cannot",
        )
        .expect("a valid regex")
    });
    matches!(v, Value::String(s) if re.is_match(s))
}

fn latin1(b: &[u8]) -> String {
    b.iter().map(|&c| c as char).collect()
}

/// One value of a transcript's standard output: a JSON value, or a line that is not one, kept as
/// its bytes so that it equals only the same line.
#[derive(Debug, Clone, PartialEq)]
enum Val {
    Json(Value),
    Raw(Vec<u8>),
}

/// The values a transcript's standard output carries, in order: each line of `jq -c .`, or the
/// payload of each `["V", v, ...]` line of the trace program. A line that does not parse, or a
/// trace line that is neither `V` nor `E`, is a [`Val::Raw`]. With `until_fault`, it stops at the
/// trace's first `E` line (outside the trace, standard output holds no faults).
fn values(stdout: &[u8], shape: Shape, until_fault: bool) -> Vec<Val> {
    let mut out = Vec::new();
    let mut faulted = false;
    for line in stdout.split(|&c| c == b'\n') {
        let line: Vec<u8> = line.iter().copied().filter(|&c| c != 0x1e).collect();
        if line.is_empty() {
            continue;
        }
        let Ok(v) = serde_json::from_str::<Value>(&latin1(&line)) else {
            out.push(Val::Raw(line));
            continue;
        };
        let v = if shape.trace {
            match v {
                // After a fault under `-n -s`, both releases' next `input` slurps what is left,
                // often nothing: that `[]` is jq's own answer, not a value of the input.
                Value::Array(a)
                    if a.len() >= 2
                        && a[0] == "V"
                        && faulted
                        && a[1] == Value::Array(Vec::new()) =>
                {
                    continue
                }
                Value::Array(mut a) if a.len() >= 2 && a[0] == "V" => {
                    let v = a.swap_remove(1);
                    if is_err_value(&v) {
                        continue;
                    }
                    v
                }
                Value::Array(a) if !a.is_empty() && a[0] == "E" => {
                    if until_fault {
                        break;
                    }
                    faulted = true;
                    continue;
                }
                _ => {
                    out.push(Val::Raw(line));
                    continue;
                }
            }
        } else {
            v
        };
        match v {
            // A slurped array is compared by its members, so one cut short by a fault is a
            // prefix, not another value.
            Value::Array(members) if shape.slurp => out.extend(members.into_iter().map(Val::Json)),
            v => out.push(Val::Json(v)),
        }
    }
    out
}

/// A JSON number as sign, significant digits (no leading or trailing zeros) and exponent, so that
/// `1`, `1.0` and `10e-1` are one number and `1.000000000000000000001` is not `1`. `None` when
/// the text is not a JSON number or its exponent does not fit.
fn decimal(text: &str) -> Option<(bool, String, i64)> {
    let (neg, t) = match text.strip_prefix('-') {
        Some(t) => (true, t),
        None => (false, text),
    };
    let (mant, exp) = match t.find(['e', 'E']) {
        Some(i) => (&t[..i], t[i + 1..].parse::<i64>().ok()?),
        None => (t, 0),
    };
    let (int, frac) = mant.split_once('.').unwrap_or((mant, ""));
    if int.is_empty() || !int.bytes().chain(frac.bytes()).all(|b| b.is_ascii_digit()) {
        return None;
    }
    let digits = format!("{int}{frac}");
    let lead = digits.len() - digits.trim_start_matches('0').len();
    let digits = digits.trim_start_matches('0');
    let trimmed = digits.trim_end_matches('0');
    if trimmed.is_empty() {
        return Some((false, String::new(), 0));
    }
    // The value is 0.<digits> x 10^(exp + len(int) - lead): normalise to that exponent.
    let point = i64::try_from(int.len()).ok()? - i64::try_from(lead).ok()?;
    Some((neg, trimmed.to_string(), exp.checked_add(point)?))
}

/// JSON equality with numbers compared as decimals (`1` == `1.0`, `1E1000` == `1E+1000`), never
/// through `f64`.
fn same_value(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Number(x), Value::Number(y)) => {
            let (x, y) = (x.to_string(), y.to_string());
            x == y || decimal(&x).is_some_and(|d| Some(d) == decimal(&y))
        }
        (Value::Array(x), Value::Array(y)) => {
            x.len() == y.len() && x.iter().zip(y).all(|(p, q)| same_value(p, q))
        }
        (Value::Object(x), Value::Object(y)) => {
            x.len() == y.len()
                && x.iter()
                    .zip(y)
                    .all(|((k1, v1), (k2, v2))| k1 == k2 && same_value(v1, v2))
        }
        _ => a == b,
    }
}

fn same_val(a: &Val, b: &Val) -> bool {
    match (a, b) {
        (Val::Json(x), Val::Json(y)) => same_value(x, y),
        (Val::Raw(x), Val::Raw(y)) => x == y,
        _ => false,
    }
}

fn subsequence(p: &[Val], q: &[Val]) -> bool {
    let mut it = q.iter();
    p.iter().all(|e| it.by_ref().any(|f| same_val(e, f)))
}

fn starts_with(p: &[Val], q: &[Val]) -> bool {
    p.len() >= q.len() && p.iter().zip(q).all(|(a, b)| same_val(a, b))
}

/// Succinctly prints a value `r` does not: its values are not a subsequence of `r`'s.
fn wrong_value_vs(s: &Transcript, r: &Transcript, shape: Shape) -> bool {
    !subsequence(
        &values(&s.stdout, shape, false),
        &values(&r.stdout, shape, false),
    )
}

/// The floor: succinctly prints a value neither release prints (not merely a missing one). A
/// line that is not JSON is a value too, so it counts unless a release prints that same line.
///
/// This approximates the floor's first two bullets (resume at the next line or record; every
/// value lies wholly after the fault): a value assembled across the fault, or read from a
/// resume point jq does not use, is caught only when no release prints an equal value.
pub fn wrong_value(s: &Transcript, r171: &Transcript, r182: &Transcript, shape: Shape) -> bool {
    wrong_value_vs(s, r171, shape) && wrong_value_vs(s, r182, shape)
}

/// Does jq's parser take `token` (a run of literal bytes) as a value? Asked of jq 1.7.1's own reader,
/// so a number, `true`, `nan` and the rest are whatever jq says they are. Prefixed with a space so
/// a mid-stream UTF-8 BOM (`\xef\xbb\xbf1`) is not stripped as a stream-leading BOM (#7971).
fn literal_ok(token: &[u8]) -> bool {
    use crate::reader::{Item, Opts, PortReader, Reader, Release, Source};
    let opts = Opts {
        flags: 0,
        raw: false,
        slurp: false,
    };
    let mut data = Vec::with_capacity(token.len() + 1);
    data.push(b' ');
    data.extend_from_slice(token);
    let source = Source {
        name: "literal".into(),
        data: Some(data),
    };
    let Ok(mut r) = PortReader::new(Release::V171, opts, vec![source]) else {
        return true;
    };
    matches!(r.next(), Ok(Some(Item::Value(_)))) && matches!(r.next(), Ok(None))
}

/// How many of `files`' leading bytes (concatenated) are a BOM or the start of one, together with
/// their total byte length.
fn bom_prefix_len_in(files: &[&[u8]]) -> (usize, usize) {
    let mut total = 0usize;
    let mut matched = 0usize;
    let mut matching = true;
    for &f in files {
        total += f.len();
        if matching {
            for &b in f {
                if matched < 3 && b == b"\xef\xbb\xbf"[matched] {
                    matched += 1;
                } else {
                    matching = false;
                    break;
                }
            }
        }
    }
    (matched, total)
}

/// Every NUL that jq's tokenizer would see outside a string across `files`, each with its byte
/// index in the concatenated stream and the byte that jq's parser rejects at that same position:
/// `]` where the innermost open container is an object, `}` anywhere else.
///
/// The model is jq's string state plus the fault and reset rules that move it:
/// - a quote that ends an invalid literal (`a"`) is consumed by that literal's fault and opens no
///   string, where one after a valid literal (`1"`, `true"`) does (captured from jq 1.7.1 and 1.8.2
///   under `--seq`);
/// - a fault resets the parser, so the containers open before a NUL are forgotten after it;
/// - under `--seq` an RS resets it too, inside a string or not (jq abandons the text before it);
/// - under `--seq`, a malformed BOM (1 or 2 BOM bytes followed by a non-BOM byte) leaves
///   `bom_strip_position == 0xff` forever, so every later `jv_parser_next` call starts with
///   `parser_reset` (`jv_parse.c:731-746, 770-775`). Any string, container, or literal left open
///   when a call returns — at every jq 1.7.1 `fgets(buf, 4096, f)` boundary (a newline, 4,095
///   bytes without one, or end of file) and after every completed value or fault — is dropped
///   (#8401).
///
/// A leading BOM, or the start of one, is the parser's BOM state, not literal bytes.
fn nuls_outside_in(files: &[&[u8]], seq: bool) -> Vec<(usize, u8)> {
    let mut out = Vec::new();
    let mut open = Vec::new();
    let mut token = Vec::new();
    let mut st = 0; // 0 normal, 1 string, 2 escape
                    // jq's parser takes a leading BOM, or the start of one, off the stream before it tokenizes.
    let (bom, total) = bom_prefix_len_in(files);
    let bom_reset = seq && (bom == 1 || bom == 2) && bom < total;
    let mut base = 0usize;
    for &file in files {
        let mut pos = 0usize;
        while pos < file.len() {
            let chunk_end = if bom_reset {
                let limit = (pos + 4095).min(file.len());
                match file[pos..limit].iter().position(|&b| b == b'\n') {
                    Some(nl) => pos + nl + 1,
                    None => limit,
                }
            } else {
                file.len()
            };
            if bom_reset {
                st = 0;
                open.clear();
                token.clear();
            }
            for (offset, &b) in file[pos..chunk_end].iter().enumerate() {
                let i = base + pos + offset;
                if i < bom {
                    continue;
                }
                if seq && b == 0x1e {
                    st = 0;
                    open.clear();
                    token.clear();
                    continue;
                }
                match st {
                    0 => {
                        if b == 0 {
                            let twin = if open.last() == Some(&b'{') {
                                b']'
                            } else {
                                b'}'
                            };
                            out.push((i, twin));
                            open.clear();
                            token.clear();
                        } else if b == b'"' {
                            let had_token = !token.is_empty();
                            let ok = !had_token || literal_ok(&token);
                            token.clear();
                            if !ok {
                                open.clear();
                            } else if !(bom_reset && had_token && open.is_empty()) {
                                // A top-level valid literal before `"` finishes a value and
                                // returns from `jv_parser_next`; under `bom_reset`, the next call
                                // runs `parser_reset` and drops the string the `"` opened.
                                st = 1;
                            }
                        } else if literal_byte(b) {
                            token.push(b);
                        } else {
                            let had_token = !token.is_empty();
                            let literal_faults = had_token && bom_reset && !literal_ok(&token);
                            let literal_done =
                                had_token && bom_reset && open.is_empty() && !literal_faults;
                            token.clear();
                            if literal_faults {
                                open.clear();
                            } else {
                                match b {
                                    b'[' | b'{' => {
                                        if !literal_done {
                                            open.push(b);
                                        }
                                    }
                                    b']' | b'}' => {
                                        let matches = matches!(
                                            (open.last(), b),
                                            (Some(b'['), b']') | (Some(b'{'), b'}')
                                        );
                                        if bom_reset && !matches {
                                            open.clear();
                                        } else {
                                            open.pop();
                                        }
                                    }
                                    _ => {}
                                }
                            }
                        }
                    }
                    1 if b == b'\\' => st = 2,
                    1 if b == b'"' => st = 0,
                    2 => st = 1,
                    _ => {}
                }
            }
            pos = chunk_end;
        }
        base += file.len();
    }
    out
}

/// The first NUL outside a string ([`nuls_outside_in`]): its index in the concatenated stream, and
/// its line and column as jq's parser counts them (a line's first byte is column 1; a leading BOM
/// is not counted).
fn nul_outside_in(files: &[&[u8]], seq: bool) -> Option<(usize, (u64, u64))> {
    let i = nuls_outside_in(files, seq).first()?.0;
    // A leading BOM, or the start of one, is not counted (jq 1.7.1 and 1.8.2: `\xef}` faults at
    // line 1, column 1).
    let (bom, _) = bom_prefix_len_in(files);
    let mut line = 1u64;
    let mut col = 0u64;
    let mut base = 0usize;
    'outer: for &file in files {
        for (offset, &b) in file.iter().enumerate() {
            let idx = base + offset;
            if idx >= i {
                break 'outer;
            }
            if idx < bom {
                continue;
            }
            if b == b'\n' {
                line += 1;
                col = 0;
            } else {
                col += 1;
            }
        }
        base += file.len();
    }
    Some((i, (line, col + 1)))
}

/// E2's trigger: a NUL that jq's tokenizer would see outside a string (`nul_outside_in`).
pub fn nul_outside_string(stream: &[u8], seq: bool) -> bool {
    nul_outside_in(&[stream], seq).is_some()
}

/// The stream as E2 reads it, for the releases to run: every NUL outside a string
/// ([`nuls_outside_in`]) replaced by a byte that jq's parser rejects at that same position, and
/// every NUL inside one by `0x01`, another control character.
/// - **Outside a string:** jq master's NUL rule (jqlang/jq#3606) gives the column such a byte gives,
///   on every shape captured for #7966 (`1\0`, `[1\0x`, `true\0`, `tr\0ue`, `[[1]1\0]`). So the
///   releases' run over the twin is jq's answer after a fault at each NUL: E2's floor for what
///   follows the first.
/// - **Inside a string:** E2 leaves a NUL there to the control-character error, with no cut at it.
///   So jq 1.7.1's run over the twin is the pin's answer for it.
///
/// `None` without a NUL.
pub fn nul_twin_in(files: &[&[u8]], seq: bool) -> Option<Vec<u8>> {
    if !files.iter().any(|f| f.contains(&0)) {
        return None;
    }
    let mut twin: Vec<u8> = files
        .iter()
        .flat_map(|f| f.iter().map(|&b| if b == 0 { 1 } else { b }))
        .collect();
    for (at, byte) in nuls_outside_in(files, seq) {
        twin[at] = byte;
    }
    Some(twin)
}

/// [`nul_twin_in`] for a single file or standard input.
pub fn nul_twin(stream: &[u8], seq: bool) -> Option<Vec<u8>> {
    nul_twin_in(&[stream], seq)
}

/// A byte jq's tokenizer adds to a literal (a number, `true`, ...): anything but whitespace, a
/// structural character, a quote, an RS or a NUL.
fn literal_byte(b: u8) -> bool {
    !matches!(
        b,
        b' ' | b'\t' | b'\r' | b'\n' | b'[' | b']' | b'{' | b'}' | b',' | b':' | b'"' | 0x1e | 0
    )
}

/// What jq 1.7.1's reader gives from the bytes wholly before the first NUL outside a string, up to
/// its first parse error, as `jq -c` prints each value. A literal the NUL ends is not one of them:
/// E2 makes the NUL a parse error, so there is no NUL-ended number. `None` without such a NUL.
pub fn values_before_nul_in(
    files: &[&[u8]],
    seq: bool,
) -> crate::reader::Result<Option<Vec<Vec<u8>>>> {
    use crate::reader::{Item, Opts, PortReader, Reader, Release, Source, PARSE_SEQ};
    let Some((i, _)) = nul_outside_in(files, seq) else {
        return Ok(None);
    };
    let stream: Vec<u8> = files.iter().flat_map(|f| f.iter().copied()).collect();
    let mut end = i;
    while end > 0 && literal_byte(stream[end - 1]) {
        end -= 1;
    }
    let mut sources = Vec::new();
    let mut left = end;
    let mut cut_idx = 0usize;
    let mut cut_pos = 0usize;
    for (idx, &f) in files.iter().enumerate() {
        let take = left.min(f.len());
        sources.push(Source {
            name: format!("before-nul-{idx}"),
            data: Some(f[..take].to_vec()),
        });
        left -= take;
        if left == 0 {
            cut_idx = idx;
            cut_pos = take;
            break;
        }
    }
    if sources.is_empty() {
        sources.push(Source {
            name: "before-nul".into(),
            data: Some(Vec::new()),
        });
    } else if seq {
        // Under `--seq`, truncating `files` at `end` removes the bytes after the NUL (such as a
        // trailing `\n` or later files), which can turn a non-final `fgets` read into jq 1.7.1's
        // `is_last` read and trigger a spurious `#2998` drop on the prefix (#7971). When the read
        // holding `end` was not `is_last` in `files`, terminate it with `\n` so jq 1.7.1 hits EOF
        // on the empty read after it instead.
        let f = files[cut_idx];
        let line_start = f[..cut_pos]
            .iter()
            .rposition(|&b| b == b'\n')
            .map_or(0, |p| p + 1);
        let chunk_len = cut_pos - line_start;
        let chunk_limit = line_start + ((chunk_len.saturating_sub(1) / 4095) + 1) * 4095;
        let read_was_not_last =
            cut_idx + 1 < files.len() || f[cut_pos..].contains(&b'\n') || f.len() >= chunk_limit;
        if read_was_not_last {
            if let Some(Some(data)) = sources.last_mut().map(|s| &mut s.data) {
                if !data.is_empty() && !data.ends_with(b"\n") {
                    data.push(b'\n');
                }
            }
        }
    }
    let opts = Opts {
        flags: if seq { PARSE_SEQ } else { 0 },
        raw: false,
        slurp: false,
    };
    let mut r = PortReader::new(Release::V171, opts, sources)?;
    let mut out = Vec::new();
    while let Some(Item::Value(v)) = r.next()? {
        out.push(v);
    }
    Ok(Some(out))
}

/// [`values_before_nul_in`] for a single file or standard input.
pub fn values_before_nul(stream: &[u8], seq: bool) -> crate::reader::Result<Option<Vec<Vec<u8>>>> {
    values_before_nul_in(&[stream], seq)
}

fn position(msg: &[u8]) -> Option<(u64, u64)> {
    static RE: OnceLock<Regex> = OnceLock::new();
    let re = RE.get_or_init(|| Regex::new(r"line (\d+), column (\d+)").expect("a valid regex"));
    let c = re.captures(msg)?;
    let n = |i: usize| std::str::from_utf8(&c[i]).ok()?.parse().ok();
    Some((n(1)?, n(2)?))
}

/// Does `r`'s first fault come strictly before the NUL at `npos` (jq's line and column)? A
/// `Malformed BOM` always does; a fault `at EOF` never does.
fn fault_before_nul(r: &Transcript, npos: (u64, u64)) -> bool {
    for t in [&r.stdout, &r.stderr] {
        let Some((a, b)) = first_fault(t) else {
            continue;
        };
        let msg = &t[a..b];
        if msg.windows(13).any(|w| w == b"Malformed BOM") {
            return true;
        }
        if msg.windows(7).any(|w| w == b" at EOF") {
            continue;
        }
        if position(msg).is_some_and(|p| p < npos) {
            return true;
        }
    }
    false
}

/// The first fault message of a run: in the trace's standard output under `-n`, else on standard
/// error.
fn fault_msg(t: &Transcript, shape: Shape) -> Option<&[u8]> {
    let text = if shape.trace { &t.stdout } else { &t.stderr };
    first_fault(text).map(|(a, b)| &text[a..b])
}

/// The values succinctly owes before a NUL that is the first fault: jq 1.7.1's from the bytes
/// before it, none at all when a slurp ends there (`-s` prints nothing at a fault, `-n -s` reports
/// it on the first `input`). `prefix` accepts more values after them: under `--seq` the run goes
/// on past the fault, and E2-pending may read past the NUL as a release does.
fn kept_before_nul(s: &Transcript, shape: Shape, facts: &Facts, prefix: bool) -> bool {
    let Some(pre) = &facts.before_nul else {
        return false;
    };
    let pre: Vec<Val> = pre
        .iter()
        .flat_map(|v| {
            let one = Shape {
                trace: false,
                slurp: false,
                ..shape
            };
            values(v, one, false)
        })
        .collect();
    let runs_on = shape.seq && !shape.trace;
    let owed = if shape.slurp && !runs_on {
        Vec::new()
    } else {
        pre.clone()
    };
    let got = values(&s.stdout, shape, true);
    if prefix || runs_on {
        starts_with(&got, &owed) || (prefix && starts_with(&got, &pre))
    } else {
        got.len() == owed.len() && starts_with(&got, &owed)
    }
}

/// E2 for this case. Where a release's first fault comes before the NUL, that fault is the first
/// fault and succinctly must meet E1 against that release. Otherwise the NUL is the first fault:
/// succinctly reports a fault at the NUL's own line and column, prints exactly the values before
/// it (`kept_before_nul`), no value neither release prints, and exits non-zero when that fault
/// ends the run (`jq -c .` without `--seq`), else zero exactly when jq 1.7.1 does.
pub fn e2_consistent(
    stream: &[u8],
    s: &Transcript,
    r171: &Transcript,
    r182: &Transcript,
    shape: Shape,
    facts: &Facts,
) -> bool {
    let files = stream_files(stream, &facts.file_lens);
    let Some((_, npos)) = nul_outside_in(&files, shape.seq) else {
        return false;
    };
    // What follows a fault is E1's best effort. Its floor is the releases' answer, over the stream
    // as it is or over the twin (`nul_twin`): the releases read the NUL itself as data, and the
    // twin is their answer after a fault at it.
    let twin = facts.nul_twin.as_ref();
    let floor = !wrong_value(s, r171, r182, shape)
        || twin.is_some_and(|(t171, t182)| !wrong_value(s, t171, t182, shape));
    let early: Vec<(&Transcript, Option<usize>)> = [r171, r182]
        .into_iter()
        .zip(facts.before_fault)
        .filter(|(r, _)| fault_before_nul(r, npos))
        .collect();
    if !early.is_empty() {
        return floor
            && early
                .into_iter()
                .all(|(r, k)| e1_clean(s, r, k, r171, shape.lenient_e1));
    }
    // The NUL is the first fault.
    // Where the run goes on past the fault (a trace or `--seq`), its status is zero exactly when
    // jq 1.7.1's is, over the stream or over the twin.
    let goes_on = shape.trace || shape.seq;
    let status = e2_status(s, r171, shape)
        || (goes_on && twin.is_some_and(|(t171, _)| (s.status == 0) == (t171.status == 0)));
    let at_nul = fault_msg(s, shape).and_then(position) == Some(npos);
    // The values owed: those before the NUL, or exactly what a release prints over the twin (a
    // slurp that a later fault or a file that will not open empties, say).
    let kept = kept_before_nul(s, shape, facts, false)
        || twin.is_some_and(|(t171, t182)| s.stdout == t171.stdout || s.stdout == t182.stdout)
        || (shape.seq
            && facts.last_read_holds_rs
            && twin.is_some_and(|(t171, t182)| reads_past_the_drop(s, t171, t182, shape)));
    floor && at_nul && status && kept
}

/// Under `--seq`, the values are jq 1.8.2's over the twin, and jq 1.7.1's over it are a prefix of
/// them: jq 1.7.1 ended the stream early at an RS with nothing pending that opened its last read
/// (#2998), which the reader reads past as jq 1.8.2 does (the #7718 exception). `before_nul`, from
/// jq 1.7.1's reader, owes nothing there (seed 2, case 1810). The caller also requires
/// [`Facts::last_read_holds_rs`]; which RS of that read resets the parser without a value is not
/// modelled, so a stream whose last read holds any RS is let through on the prefix alone.
fn reads_past_the_drop(s: &Transcript, t171: &Transcript, t182: &Transcript, shape: Shape) -> bool {
    let (got, v182) = (
        values(&s.stdout, shape, false),
        values(&t182.stdout, shape, false),
    );
    got.len() == v182.len()
        && starts_with(&got, &v182)
        && starts_with(&v182, &values(&t171.stdout, shape, false))
}

/// E2's ground that succinctly does not implement yet (#7966): the NUL is the first fault (no
/// release faults before it), succinctly reports no fault before it (one `at EOF` on the byte
/// before the NUL is its end of input), keeps the values before it (reading past it as a release
/// may), prints no value neither release prints, and exits as a release does or, reporting a
/// fault, as E2 says.
fn e2_pending(
    stream: &[u8],
    s: &Transcript,
    r171: &Transcript,
    r182: &Transcript,
    shape: Shape,
    facts: &Facts,
) -> bool {
    let files = stream_files(stream, &facts.file_lens);
    let Some((_, npos)) = nul_outside_in(&files, shape.seq) else {
        return false;
    };
    if [r171, r182].iter().any(|r| fault_before_nul(r, npos)) {
        return false;
    }
    // A fault `at EOF` on the byte before the NUL is succinctly reading the NUL as the end of the
    // input (jq 1.7.1's cut), not a fault before it.
    if let Some(msg) = fault_msg(s, shape) {
        let eof_at_nul =
            |p: (u64, u64)| contains(msg, b" at EOF") && p.0 == npos.0 && p.1 + 1 == npos.1;
        if position(msg).is_some_and(|p| p < npos && !eof_at_nul(p)) {
            return false;
        }
    }
    // Not reporting the NUL, succinctly exits as a release does; reporting it somewhere (without
    // its position, say), it exits as E2 says.
    let status = if fault_msg(s, shape).is_some() {
        e2_status(s, r171, shape)
    } else {
        [r171, r182]
            .iter()
            .any(|r| (s.status == 0) == (r.status == 0))
    };
    !wrong_value(s, r171, r182, shape) && kept_before_nul(s, shape, facts, true) && status
}

/// E2's exit status: non-zero when the NUL's fault ends the run (`jq -c .` without `--seq`),
/// else zero exactly when jq 1.7.1's is.
fn e2_status(s: &Transcript, r171: &Transcript, shape: Shape) -> bool {
    if !shape.trace && !shape.seq {
        s.status != 0
    } else {
        (s.status == 0) == (r171.status == 0)
    }
}

/// The full verdict: equal to a release first, then E2, then E1 (against 1.7.1, then 1.8.2),
/// then a bug. `shape` says how to read the values out of standard output; `facts` is what the
/// oracle adds.
pub fn classify(
    stream: &[u8],
    s: &Transcript,
    r171: &Transcript,
    r182: &Transcript,
    shape: Shape,
    facts: &Facts,
) -> Class {
    let agree = r171 == r182;
    if s == r171 {
        return if agree { Class::Same } else { Class::Split171 };
    }
    // E2 read every NUL as the twin spells it, and jq 1.7.1 gave the rest: the pin's answer. The
    // line and column of a fault after the first are E1's best effort (#7967), so they are masked.
    if facts
        .nul_twin
        .as_ref()
        .is_some_and(|(t171, _)| s == t171 || same_but_later_positions(s, t171))
    {
        return Class::E2;
    }
    if e2_consistent(stream, s, r171, r182, shape, facts) {
        return Class::E2;
    }
    // A NUL inside a string is read as the twin's `0x01`, so jq 1.7.1's run over the twin is the
    // pin's answer through its first fault, and E1's best effort above the floor after it, the
    // floor judged over the twin too (#7991). The exact-twin check above misses a case whose
    // later fault is a NUL outside a string: E2 words it `Invalid character`, where the twin's
    // byte is worded as that byte (seed 1, case 10439).
    if let Some((t171, t182)) = facts.nul_twin.as_ref() {
        let [k171, _] = facts.twin_before_fault;
        if !wrong_value(s, t171, t182, shape) && e1_clean(s, t171, k171, t171, shape.lenient_e1) {
            return Class::E2;
        }
    }
    let floor = !wrong_value(s, r171, r182, shape);
    let [k171, k182] = facts.before_fault;
    let lenient = shape.lenient_e1;
    if s == r182 {
        // Equal to 1.8.2 only. Against the pinned 1.7.1, a difference after the first fault is
        // E1's; any other is a deviation from the pin (a recorded adoption, or not).
        return if floor && e1_clean(s, r171, k171, r171, lenient) {
            Class::E1
        } else {
            Class::Split182
        };
    }
    if floor && (e1_clean(s, r171, k171, r171, lenient) || e1_clean(s, r182, k182, r171, lenient)) {
        return Class::E1;
    }
    if e2_pending(stream, s, r171, r182, shape, facts) {
        return Class::E2Pending;
    }
    if recorded(stream, s, r171, r182, shape, facts).is_some() {
        return Class::Recorded;
    }
    if agree {
        Class::BugAgree
    } else {
        Class::BugSplit
    }
}

/// `text` with the `line N, column M` of every parse error after the first replaced by
/// `line _, column _`: ADR-0018's #7963 amendment E1 owes the first fault's position, and leaves a
/// later fault's best effort (#7967). Standard output goes first, as a trace's caught faults come
/// before the one that ends a run.
fn later_positions_masked(t: &Transcript) -> Vec<u8> {
    static RE: OnceLock<Regex> = OnceLock::new();
    let re = RE.get_or_init(|| Regex::new(r"line \d+, column \d+").expect("a valid regex"));
    let text = [t.stdout.as_slice(), b"\0", t.stderr.as_slice()].concat();
    let mut first = true;
    re.replace_all(&text, |m: &regex::bytes::Captures<'_>| {
        if std::mem::take(&mut first) {
            m[0].to_vec()
        } else {
            b"line _, column _".to_vec()
        }
    })
    .into_owned()
}

/// `s` is `r` but for the positions of the faults after the first (#7967), with `r`'s status.
fn same_but_later_positions(s: &Transcript, r: &Transcript) -> bool {
    s.status == r.status && later_positions_masked(s) == later_positions_masked(r)
}

fn contains(hay: &[u8], needle: &[u8]) -> bool {
    hay.windows(needle.len()).any(|w| w == needle)
}

fn count(hay: &[u8], needle: &[u8]) -> usize {
    hay.windows(needle.len()).filter(|w| *w == needle).count()
}

/// Where the strings of `text` hold an escape jq's parser rejects: `\x`, `\q`, a backslash
/// before a raw control character or at the end, a `\u` without four hex digits, and a high
/// surrogate `\uD800`-`\uDBFF` not followed by a low one (a lone low surrogate jq accepts, as
/// U+FFFD). Each is the index of the backslash and the length to overwrite with `\\` to make the
/// string valid without moving a byte.
fn bad_escapes(text: &[u8]) -> Vec<(usize, usize)> {
    let hex4 = |i: usize| -> Option<u32> {
        let h = text.get(i..i + 4)?;
        if !h.iter().all(u8::is_ascii_hexdigit) {
            return None;
        }
        u32::from_str_radix(std::str::from_utf8(h).ok()?, 16).ok()
    };
    let mut out = Vec::new();
    let mut in_string = false;
    let mut i = 0;
    while i < text.len() {
        match (in_string, text[i]) {
            (false, b'"') => in_string = true,
            (true, b'"') => in_string = false,
            (true, b'\\') => {
                match text.get(i + 1) {
                    Some(b'"' | b'\\' | b'/' | b'b' | b'f' | b'n' | b'r' | b't') => {}
                    Some(b'u') => match hex4(i + 2) {
                        None => out.push((i, 2)),
                        Some(0xd800..=0xdbff) => {
                            let low = text.get(i + 6..i + 8) == Some(b"\\u")
                                && matches!(hex4(i + 8), Some(0xdc00..=0xdfff));
                            if low {
                                i += 6;
                            } else {
                                out.push((i, 2));
                            }
                            i += 4;
                        }
                        Some(_) => i += 4,
                    },
                    Some(_) => out.push((i, 2)),
                    None => out.push((i, 1)),
                }
                i += 1;
            }
            _ => {}
        }
        i += 1;
    }
    out
}

/// Does `text` hold an escape jq's parser rejects (`bad_escapes`)?
pub fn bad_escape(text: &[u8]) -> bool {
    !bad_escapes(text).is_empty()
}

/// `stream` with every escape jq rejects overwritten with `\\` (`bad_escapes`): the same length
/// and line breaks except where a backslash ended a line, and every string valid. Run through jq,
/// it shows what jq prints where succinctly forwards such a string (#5308).
pub fn escapes_made_valid(stream: &[u8]) -> Vec<u8> {
    let mut out = stream.to_vec();
    for (i, n) in bad_escapes(stream) {
        for b in &mut out[i..i + n] {
            *b = b'\\';
        }
    }
    out
}

/// Standard output without the lines that forward a string jq's parser rejects. A string echoed
/// with a backslash before a raw newline spans two lines, and both go.
fn without_echoes(stdout: &[u8]) -> Vec<u8> {
    let bad = bad_escapes(stdout);
    // The strings of the output, as (first byte, last byte), and which of them hold a bad escape.
    let mut spans = Vec::new();
    let (mut start, mut i) = (None, 0);
    while i < stdout.len() {
        match (start, stdout[i]) {
            (None, b'"') => start = Some(i),
            (Some(a), b'"') => {
                spans.push((a, i));
                start = None;
            }
            (Some(_), b'\\') => i += 1,
            _ => {}
        }
        i += 1;
    }
    if let Some(a) = start {
        spans.push((a, stdout.len().saturating_sub(1)));
    }
    let echoed: Vec<(usize, usize)> = spans
        .into_iter()
        .filter(|&(a, b)| bad.iter().any(|&(j, _)| a < j && j <= b))
        .collect();
    let mut out = Vec::new();
    let mut at = 0;
    for line in stdout.split_inclusive(|&c| c == b'\n') {
        let (a, b) = (at, at + line.len());
        at = b;
        if !echoed.iter().any(|&(x, y)| x < b && a <= y) {
            out.extend_from_slice(line);
        }
    }
    out
}

fn escape_fault(msg: &[u8]) -> bool {
    contains(msg, b"Invalid escape")
        || contains(msg, b"Invalid \\uXXXX escape")
        || contains(msg, b"surrogate pair escape")
}

/// #5308's echo against release `r`, whose first fault must be the escape. With the lines that
/// forward a rejected string taken out of succinctly's standard output:
/// - the head through `r`'s fault is exact: the output `r` printed before it (all of it when the
///   fault ended `r`'s run, else its first `k` values), and its standard error before it;
/// - no value is one neither release prints once the escapes are valid ([`Facts::escapes_valid`],
///   or the releases themselves when it is not known);
/// - the exit status is zero exactly when jq 1.7.1's is on that valid stream: the documented echo
///   exits 0 where jq rejects the document.
fn escape_echo(
    s: &Transcript,
    r: &Transcript,
    k: Option<usize>,
    valid: (&Transcript, &Transcript),
    shape: Shape,
) -> bool {
    let Some(msg) = fault_msg(r, shape) else {
        return false;
    };
    if !escape_fault(msg) {
        return false;
    }
    let s2 = Transcript {
        stdout: without_echoes(&s.stdout),
        stderr: s.stderr.clone(),
        status: s.status,
    };
    // The status of the valid stream, or, where succinctly reports jq's own escape fault after
    // the echo, jq's status for it.
    let reports_it = head(&s.stderr).is_some() && head(&s.stderr) == head(&r.stderr);
    let status = (s.status == 0) == (valid.0.status == 0) || (reports_it && s.status == r.status);
    if wrong_value(&s2, valid.0, valid.1, shape) || !status {
        return false;
    }
    let (sl, rl) = (lines(&s2.stdout), lines(&r.stdout));
    let owed = if shape.trace {
        rl.iter()
            .position(|l| first_fault(l).is_some())
            .unwrap_or(rl.len())
    } else if terminating(&r.stderr) {
        rl.len()
    } else {
        k.unwrap_or(rl.len()).min(rl.len())
    };
    let err_head = match first_fault(&r.stderr) {
        Some((a, _)) => {
            let line = r.stderr[..a]
                .iter()
                .rposition(|&c| c == b'\n')
                .map_or(0, |i| i + 1);
            s.stderr.starts_with(&r.stderr[..line])
        }
        None => lines_prefix(&s.stderr, &r.stderr),
    };
    sl.len() >= owed && sl[..owed] == rl[..owed] && err_head
}

/// Under `--seq`, `s` keeps jq 1.7.1's exact lines (including its 4,095-byte read line numbers) up
/// to where jq 1.7.1's `#2998` drop ended the stream, and then prints jq 1.8.2's exact `#7718`
/// continuation past that drop (seed 1, case 77297; #7971).
fn seq_pin_with_7718_tail(
    s: &Transcript,
    r171: &Transcript,
    r182: &Transcript,
    shape: Shape,
) -> bool {
    if s.status != r182.status || r171.status != r182.status || wrong_value(s, r171, r182, shape) {
        return false;
    }
    fn split(b: &[u8]) -> Vec<&[u8]> {
        b.split_inclusive(|&c| c == b'\n').collect()
    }
    let channel = |sc: &[u8], c171: &[u8], c182: &[u8]| -> Option<bool> {
        let (sl, l171, l182) = (split(sc), split(c171), split(c182));
        let n = l171.len();
        if sl.len() == l182.len() && n <= sl.len() && sl[..n] == l171[..] && sl[n..] == l182[n..] {
            Some(n < l182.len())
        } else {
            None
        }
    };
    match (
        channel(&s.stdout, &r171.stdout, &r182.stdout),
        channel(&s.stderr, &r171.stderr, &r182.stderr),
    ) {
        (Some(out_dropped), Some(err_dropped)) => out_dropped || err_dropped,
        _ => false,
    }
}

/// The recorded divergence a difference falls under, if any. Each is a deliberate, documented
/// difference of the whole jq front end, not of the reader's edges:
/// - `#5804`: jq words a text that opens with part of a BOM `Malformed BOM`; the primary input
///   here words it as the token it reads (limitations.md, "Malformed BOM"). E6 in spike E.
/// - `#5308`: a string with an invalid escape (`"\x"`, `"\u12"`, a backslash before a raw control
///   character, a lone high surrogate) is echoed by a filter that only forwards it,
///   where jq's parser rejects it (limitations.md, #5308); see `escape_echo`.
/// - `#2103`: a fault inside a value is found when something reads it, and worded `Invalid JSON
///   text: ...` as a runtime error, where jq's parser reports it (ADR-0018's #2103 amendment,
///   limitations.md "A fault found by walking to it leaves the prefix on stdout").
/// - `#7718`: under `--seq`, the reader keeps jq 1.7.1's exact output up to `#2998`'s drop
///   (including 4,095-byte read line numbers) and continues with jq 1.8.2's `#7718` tail past it.
///
/// The floor holds for all of them: a value neither release prints is a bug.
pub fn recorded(
    stream: &[u8],
    s: &Transcript,
    r171: &Transcript,
    r182: &Transcript,
    shape: Shape,
    facts: &Facts,
) -> Option<&'static str> {
    let either = |f: &dyn Fn(&Transcript) -> bool| f(r171) || f(r182);
    let floor = !wrong_value(s, r171, r182, shape);
    let status_like = |r: &Transcript| (s.status == 0) == (r.status == 0);
    let boms =
        |t: &Transcript| count(&t.stdout, b"Malformed BOM") + count(&t.stderr, b"Malformed BOM");
    // Only the first read of the fault is worded differently: jq's parser stays in it, and every
    // later `input` says `Malformed BOM` here too.
    if floor && either(&|r| boms(r) > boms(s) && status_like(r)) {
        return Some("#5804 BOM wording");
    }
    if bad_escape(stream) {
        let valid = match &facts.escapes_valid {
            Some((a, b)) => (a, b),
            None => (r171, r182),
        };
        let [k171, k182] = facts.before_fault;
        if escape_echo(s, r171, k171, valid, shape) || escape_echo(s, r182, k182, valid, shape) {
            return Some("#5308 invalid escape forwarded");
        }
    }
    if floor
        && contains(&s.stderr, b"Invalid JSON text")
        && either(&|r| contains(&r.stderr, b"jq: parse error") && r.status == s.status)
    {
        return Some("#2103 fault found by the walk");
    }
    if shape.seq
        && facts.last_read_holds_rs
        && (seq_pin_with_7718_tail(s, r171, r182, shape)
            || facts
                .nul_twin
                .as_ref()
                .is_some_and(|(t171, t182)| seq_pin_with_7718_tail(s, t171, t182, shape)))
    {
        return Some("#7718 --seq reads past 1.7.1 drop");
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn t(o: &str, e: &str, rc: i32) -> Transcript {
        Transcript {
            stdout: o.as_bytes().to_vec(),
            stderr: e.as_bytes().to_vec(),
            status: rc,
        }
    }

    #[test]
    fn first_fault_ends_at_the_position_a_quote_or_the_end() {
        let e = b"jq: parse error: Invalid numeric literal at line 1, column 5\n";
        let (a, b) = first_fault(e).expect("a fault");
        assert_eq!(&e[a..b], b"Invalid numeric literal at line 1, column 5");
        let o = br#"["E","Unfinished string at EOF at line 2, column 0","f",1]"#;
        let (a, b) = first_fault(o).expect("a fault");
        assert_eq!(&o[a..b], b"Unfinished string at EOF at line 2, column 0");
        // As Python's `$`, a message that runs into a newline before the end does not match.
        assert_eq!(first_fault(b"Malformed BOM (while parsing)\nmore"), None);
        let m = b"x Malformed BOM (while parsing)\n";
        let (a, b) = first_fault(m).expect("a fault");
        assert_eq!(&m[a..b], b"Malformed BOM (while parsing)");
        assert_eq!(first_fault(b"1\n2\n"), None);
    }

    #[test]
    fn e1_accepts_a_difference_after_the_fault_only() {
        let r = t(
            "1\n",
            "jq: ignoring parse error: Invalid literal at line 2, column 3\n",
            0,
        );
        // Lost a value after the fault: accepted.
        let s = t(
            "",
            "jq: ignoring parse error: Invalid literal at line 2, column 3\n",
            0,
        );
        assert!(e1_clean(&s, &r, Some(0), &r, false));
        // ... but not when the reader gave it before the fault.
        assert!(!e1_clean(&s, &r, Some(1), &r, false));
        // A different fault position: not accepted.
        let s = t(
            "1\n",
            "jq: ignoring parse error: Invalid literal at line 2, column 4\n",
            0,
        );
        assert!(!e1_clean(&s, &r, Some(0), &r, false));
        // No fault in the release: E1 does not apply.
        let r = t("1\n", "", 0);
        assert!(!e1_clean(&t("", "", 0), &r, None, &r, false));
    }

    #[test]
    fn a_value_neither_release_prints_is_a_bug() {
        let r = t(
            "1\n",
            "jq: parse error: Invalid literal at line 1, column 3\n",
            5,
        );
        let s = t(
            "1\n2\n",
            "jq: parse error: Invalid literal at line 1, column 3\n",
            5,
        );
        assert_eq!(
            classify(b"1 x", &s, &r, &r, Shape::default(), &Facts::default()),
            Class::BugAgree
        );
        let s = t(
            "",
            "jq: parse error: Invalid literal at line 1, column 3\n",
            5,
        );
        // A value lost before the fault that ended jq's run is not E1's: jq printed it first.
        assert_eq!(
            classify(b"1 x", &s, &r, &r, Shape::default(), &Facts::default()),
            Class::BugAgree
        );
        let lenient = Shape {
            lenient_e1: true,
            ..Shape::default()
        };
        assert_eq!(
            classify(b"1 x", &s, &r, &r, lenient, &Facts::default()),
            Class::E1
        );
        // Under `--seq` the run goes on past a fault, so standard output is only a line prefix.
        let r = t(
            "1\n2\n",
            "jq: ignoring parse error: Invalid literal at line 1, column 3\n",
            0,
        );
        let s = t(
            "1\n",
            "jq: ignoring parse error: Invalid literal at line 1, column 3\n",
            0,
        );
        assert_eq!(
            classify(b"1 x 2", &s, &r, &r, Shape::default(), &k(1)),
            Class::E1
        );
    }

    #[test]
    fn e2_needs_a_nul_outside_a_string_and_a_fault() {
        assert!(nul_outside_string(b"1\x00", false));
        assert!(!nul_outside_string(b"\"a\x00\"", false));
        assert!(nul_outside_string(b"\"a\\\"\" \x00", false));
        let r = t("1\n", "", 0);
        let s = t(
            "",
            "jq: parse error: Invalid numeric literal at line 1, column 2\n",
            5,
        );
        // The `1` the NUL ends is not a value of E2's (no NUL-ended number).
        let before_nul = values_before_nul(b"1\x00", false).expect("the 1.7.1 reader");
        assert_eq!(before_nul, Some(Vec::new()));
        let facts = Facts {
            before_nul,
            ..Facts::default()
        };
        assert_eq!(
            classify(b"1\x00", &s, &r, &r, Shape::default(), &facts),
            Class::E2
        );
        assert_eq!(
            values_before_nul(b"1 [2]\n\"a\x00\" 3", false).expect("the 1.7.1 reader"),
            None,
            "a NUL inside a string is not E2's"
        );
        assert_eq!(
            values_before_nul(b"1 [2]\n\"a\" 3 \x00", false).expect("the 1.7.1 reader"),
            Some(vec![
                b"1".to_vec(),
                b"[2]".to_vec(),
                b"\"a\"".to_vec(),
                b"3".to_vec()
            ])
        );
        assert_eq!(
            classify(
                b"\"1\x00\"",
                &s,
                &r,
                &r,
                Shape::default(),
                &Facts::default()
            ),
            Class::BugAgree
        );
    }

    #[test]
    fn splits_follow_the_pin() {
        let a = t("1\n", "", 0);
        let b = t("2\n", "", 0);
        assert_eq!(
            classify(b"", &a, &a, &b, Shape::default(), &Facts::default()),
            Class::Split171
        );
        assert_eq!(
            classify(b"", &b, &a, &b, Shape::default(), &Facts::default()),
            Class::Split182
        );
        assert_eq!(
            classify(
                b"",
                &t("3\n", "", 0),
                &a,
                &b,
                Shape::default(),
                &Facts::default()
            ),
            Class::BugSplit
        );
        assert_eq!(
            classify(b"", &a, &a, &a, Shape::default(), &Facts::default()),
            Class::Same
        );
    }

    #[test]
    fn trace_values_are_the_payloads() {
        let o = "[\"V\",1,\"f\",1]\n[\"E\",\"Invalid literal at line 1, column 2\",\"f\",1]\n[\"V\",[2],\"f\",2]\n";
        let v = values(
            o.as_bytes(),
            Shape {
                trace: true,
                ..Shape::default()
            },
            false,
        );
        assert_eq!(
            v,
            vec![
                Val::Json(serde_json::json!(1)),
                Val::Json(serde_json::json!([2]))
            ]
        );
    }

    /// `before_fault` for releases that both gave `n` items before their first error.
    fn k(n: usize) -> Facts {
        Facts {
            before_fault: [Some(n), Some(n)],
            ..Facts::default()
        }
    }

    fn tb(o: &[u8], e: &[u8], rc: i32) -> Transcript {
        Transcript {
            stdout: o.to_vec(),
            stderr: e.to_vec(),
            status: rc,
        }
    }

    // Review finding 1: the #5308 branch caught any difference on a stream with a bad escape.
    #[test]
    fn a_recorded_escape_echo_keeps_the_head_the_floor_and_the_status() {
        let d = Shape::default();
        // The reviewer's probe: a different value, message and status is not the echo.
        let r = tb(
            b"1\n2\n",
            b"jq: ignoring parse error: Invalid escape at line 3, column 4\n",
            0,
        );
        let s = tb(b"7\n", b"wrong\n", 3);
        assert_eq!(
            classify(b"1\n2\n\"\\x\"\n", &s, &r, &r, d, &k(2)),
            Class::BugAgree
        );
        // The recorded echo: the value before the escape, then the string as it was written,
        // exit 0, as jq exits on the stream with the escape made valid.
        let stream = b"1\n\"\\x\"\n";
        let r = tb(
            b"1\n",
            b"jq: parse error: Invalid escape at line 2, column 4\n",
            5,
        );
        let valid = tb(b"1\n\"\\\\\"\n", b"", 0);
        let facts = Facts {
            escapes_valid: Some((valid.clone(), valid)),
            ..k(1)
        };
        let s = tb(b"1\n\"\\x\"\n", b"", 0);
        assert_eq!(classify(stream, &s, &r, &r, d, &facts), Class::Recorded);
        // ... but not with a value lost before it, a value no release prints, or a failing status.
        let s = tb(b"\"\\x\"\n", b"", 0);
        assert_eq!(classify(stream, &s, &r, &r, d, &facts), Class::BugAgree);
        let s = tb(b"1\n\"\\x\"\n9\n", b"", 0);
        assert_eq!(classify(stream, &s, &r, &r, d, &facts), Class::BugAgree);
        let s = tb(b"1\n\"\\x\"\n", b"", 5);
        assert_eq!(classify(stream, &s, &r, &r, d, &facts), Class::BugAgree);
    }

    // Review finding 2: E2 accepted lost values and a fault away from the NUL.
    #[test]
    fn e2_needs_the_fault_at_the_nul_and_every_value_before_it() {
        let d = Shape::default();
        let stream = b"1\n2\n\x00";
        let r = tb(b"1\n2\n", b"", 0);
        let facts = Facts {
            before_nul: Some(vec![b"1".to_vec(), b"2".to_vec()]),
            ..Facts::default()
        };
        // The reviewer's probe: no values, a fault at line 1, column 1.
        let s = tb(
            b"",
            b"jq: parse error: Invalid numeric literal at line 1, column 1\n",
            5,
        );
        assert_eq!(classify(stream, &s, &r, &r, d, &facts), Class::BugAgree);
        // The fault at the NUL's own line and column, but the values before it lost.
        let at_nul = b"jq: parse error: Invalid character at line 3, column 1\n";
        let s = tb(b"", at_nul, 5);
        assert_eq!(classify(stream, &s, &r, &r, d, &facts), Class::BugAgree);
        // E2 itself.
        let s = tb(b"1\n2\n", at_nul, 5);
        assert_eq!(classify(stream, &s, &r, &r, d, &facts), Class::E2);
    }

    // Review finding 3: E1 accepted values lost before a fault that does not end the run.
    #[test]
    fn e1_keeps_every_item_before_a_fault_that_does_not_end_the_run() {
        let d = Shape::default();
        // The reviewer's `--seq` probe.
        let stream = b"\x1e1\n\x1e2\n\x1ex\n\x1e3\n";
        let fault = b"jq: ignoring parse error: Invalid literal at line 3, column 2\n";
        let r = tb(b"\x1e1\n\x1e2\n\x1e3\n", fault, 0);
        let s = tb(b"\x1e1\n", fault, 0);
        assert_eq!(classify(stream, &s, &r, &r, d, &k(2)), Class::BugAgree);
        // Losing the value after the fault is E1's.
        let s = tb(b"\x1e1\n\x1e2\n", fault, 0);
        assert_eq!(classify(stream, &s, &r, &r, d, &k(2)), Class::E1);
        // The reviewer's other probe: only 1.8.2 has the fault, one item before it.
        let r171 = tb(b"1\n", b"", 0);
        let fault = b"jq: ignoring parse error: Unfinished string at EOF at line 2, column 0\n";
        let r182 = tb(b"1\n", fault, 0);
        let s = tb(b"", fault, 0);
        let facts = Facts {
            before_fault: [None, Some(1)],
            ..Facts::default()
        };
        assert_eq!(
            classify(b"1\n\"a", &s, &r171, &r182, d, &facts),
            Class::BugSplit
        );
    }

    // Review finding 4: a line that is not JSON switched the floor off.
    #[test]
    fn a_line_that_is_not_json_is_a_wrong_value() {
        let fault = b"jq: ignoring parse error: Invalid literal at line 2, column 2\n";
        let r = tb(b"\x1e1\n", fault, 0);
        let s = tb(b"\x1e1\n\x1e[1,\n", fault, 0);
        assert_eq!(
            classify(b"\x1e1\n\x1ex\n", &s, &r, &r, Shape::default(), &k(1)),
            Class::BugAgree
        );
    }

    // Review finding 5: a string that looked like an error message escaped the floor.
    #[test]
    fn an_ordinary_string_is_a_value_even_if_it_reads_like_an_error() {
        let fault = b"jq: ignoring parse error: Invalid literal at line 2, column 2\n";
        let r = tb(b"1\n", fault, 0);
        let s = tb(b"1\n\"breakfast\"\n", fault, 0);
        assert_eq!(
            classify(b"1\nx\n", &s, &r, &r, Shape::default(), &k(1)),
            Class::BugAgree
        );
    }

    // Review finding 6: E1 and E2 compared the exit status with the release they matched, not 1.7.1.
    #[test]
    fn the_exit_status_is_zero_exactly_when_jq_1_7_1_s_is() {
        let d = Shape::default();
        // E1 through 1.8.2's fault, which ends its run; jq 1.7.1 has none and exits 0.
        let r171 = tb(b"1\n", b"", 0);
        let fault = b"jq: parse error: Unfinished string at EOF at line 2, column 0\n";
        let r182 = tb(b"1\n", fault, 5);
        let s = tb(b"1\n", &[&fault[..], b"more\n"].concat(), 5);
        let facts = Facts {
            before_fault: [None, Some(1)],
            ..Facts::default()
        };
        assert_eq!(
            classify(b"1\n\"a", &s, &r171, &r182, d, &facts),
            Class::BugSplit
        );
        // E2's E1 branch: 1.8.2's fault comes before the NUL; jq 1.7.1 exits 0.
        let fault = b"jq: parse error: Invalid literal at line 1, column 2\n";
        let r182 = tb(b"", fault, 5);
        let r171 = tb(b"", b"", 0);
        let s = tb(b"", &[&fault[..], b"more\n"].concat(), 5);
        let facts = Facts {
            before_fault: [None, Some(0)],
            before_nul: Some(Vec::new()),
            ..Facts::default()
        };
        assert_eq!(
            classify(b"x\n\x00", &s, &r171, &r182, d, &facts),
            Class::BugSplit
        );
    }

    // Review finding 7: numbers compared as f64, and `1E1000` switched the floor off.
    #[test]
    fn numbers_compare_as_decimals() {
        let n = |t: &str| serde_json::from_str::<Value>(t).expect("a number");
        assert!(!same_value(&n("1.000000000000000000001"), &n("1")));
        assert!(same_value(&n("1"), &n("1.0")));
        assert!(same_value(&n("100"), &n("1e2")));
        assert!(same_value(&n("1E1000"), &n("1E+1000")));
        assert!(same_value(&n("-0.5"), &n("-5e-1")));
        assert!(!same_value(&n("1E1000"), &n("1.7976931348623157e+308")));
        let r = tb(b"1E1000\n", b"", 0);
        assert!(wrong_value(
            &tb(b"1E1001\n", b"", 0),
            &r,
            &r,
            Shape::default()
        ));
        assert!(!wrong_value(
            &tb(b"1E+1000\n", b"", 0),
            &r,
            &r,
            Shape::default()
        ));
    }

    // Found by the rerun of the scale triage: shapes of the #5308 echo and of E2's pending ground.
    #[test]
    fn the_escape_echo_spans_lines_and_may_end_in_jq_s_fault() {
        let d = Shape::default();
        let valid = |o: &[u8]| {
            let v = tb(o, b"", 0);
            Facts {
                escapes_valid: Some((v.clone(), v)),
                ..k(0)
            }
        };
        // A backslash before a raw newline: the echoed string takes two lines.
        let stream = b"\"\\\n\"";
        assert_eq!(escapes_made_valid(stream), b"\"\\\\\"");
        let r = tb(
            b"",
            b"jq: parse error: Invalid escape at line 2, column 1\n",
            5,
        );
        let s = tb(b"\"\\\n\"\n", b"", 0);
        assert_eq!(
            classify(stream, &s, &r, &r, d, &valid(b"\"\\\\\"\n")),
            Class::Recorded
        );
        // The echo, then jq's own escape fault with jq's status.
        let stream = b"\"\\x\"\x00";
        let fault = b"jq: parse error: Invalid escape at line 1, column 4\n";
        let r = tb(b"", fault, 5);
        let s = tb(b"\"\\x\"\n", fault, 5);
        assert_eq!(
            classify(stream, &s, &r, &r, d, &valid(b"\"\\\\\"\n")),
            Class::Recorded
        );
        let s = tb(b"\"\\x\"\n", fault, 2);
        assert_eq!(
            classify(stream, &s, &r, &r, d, &valid(b"\"\\\\\"\n")),
            Class::BugAgree
        );
    }

    #[test]
    fn a_nul_reported_without_its_position_is_e2_pending_when_the_values_before_it_stay() {
        let d = Shape::default();
        let stream = b"\"\"1\x00";
        let r = tb(b"\"\"\n1\n", b"", 0);
        let facts = Facts {
            before_nul: values_before_nul(stream, false).expect("the 1.7.1 reader"),
            ..Facts::default()
        };
        let err = b"jq: error (at a.json:0): Invalid JSON text\n";
        let s = tb(b"\"\"\n", err, 5);
        assert_eq!(classify(stream, &s, &r, &r, d, &facts), Class::E2Pending);
        // Losing the `""` before the NUL is a bug, and so is exiting 0 at a fault that ends the run.
        assert_eq!(
            classify(stream, &tb(b"", err, 5), &r, &r, d, &facts),
            Class::BugAgree
        );
        assert_eq!(
            classify(stream, &tb(b"\"\"\n", err, 0), &r, &r, d, &facts),
            Class::BugAgree
        );
    }

    #[test]
    fn a_nul_read_as_the_end_of_input_is_e2_pending() {
        let seq = Shape {
            seq: true,
            ..Shape::default()
        };
        // Captured from jq 1.7.1 and 1.8.2: 1.7.1 cuts the read at the NUL (line 2, column 4);
        // 1.8.2 reads through it and reports the number there.
        let stream = b"\x1e0\n\x1e12\x00";
        let at = |col: u8| {
            let e = format!(
                "jq: ignoring parse error: Potentially truncated top-level numeric value at EOF at line 2, column {}\n",
                char::from(col)
            );
            tb(b"\x1e0\n", e.as_bytes(), 0)
        };
        let r171 = tb(b"\x1e0\n", b"", 0);
        let r182 = at(b'4');
        let facts = Facts {
            before_fault: [None, Some(1)],
            before_nul: values_before_nul(stream, true).expect("the 1.7.1 reader"),
            ..Facts::default()
        };
        // Succinctly cuts there too, and reports the cut number at EOF on the byte before the NUL.
        assert_eq!(
            classify(stream, &at(b'3'), &r171, &r182, seq, &facts),
            Class::E2Pending
        );
        // Two bytes before the NUL is a fault before it.
        assert_eq!(
            classify(stream, &at(b'2'), &r171, &r182, seq, &facts),
            Class::BugSplit
        );
    }

    #[test]
    fn a_nul_twin_faults_where_the_nul_is() {
        // `]` inside an object, `}` anywhere else; only the first NUL outside a string.
        assert_eq!(nul_twin(b"1\x00", false), Some(b"1}".to_vec()));
        assert_eq!(nul_twin(b"[1\x00x,2]", false), Some(b"[1}x,2]".to_vec()));
        assert_eq!(
            nul_twin(b"{\"a\":1\x00}", false),
            Some(b"{\"a\":1]}".to_vec())
        );
        assert_eq!(nul_twin(b"[{}\x00]", false), Some(b"[{}}]".to_vec()));
        assert_eq!(
            nul_twin(b"\"{\\\"\x00\" \x00", false),
            Some(b"\"{\\\"\x01\" }".to_vec())
        );
        assert_eq!(nul_twin(b"\"a\x00b\"", false), Some(b"\"a\x01b\"".to_vec()));
        assert_eq!(nul_twin(b"[1]", false), None);
        // A quote that ends an invalid literal opens no string; one after a valid literal does.
        assert_eq!(
            nul_twin(b"\x1ea\"\x00\"\"\n", true),
            Some(b"\x1ea\"}\"\"\n".to_vec())
        );
        assert_eq!(
            nul_twin(b"\x1e1\"\x00\"\n", true),
            Some(b"\x1e1\"\x01\"\n".to_vec())
        );
        // Every NUL outside a string, and a fault forgets the open containers.
        assert_eq!(
            nul_twin(b"\x1e\x00\x00\"\"\n", true),
            Some(b"\x1e}}\"\"\n".to_vec())
        );
        assert_eq!(nul_twin(b"{\x00\x00", false), Some(b"{]}".to_vec()));
        // Under `--seq` an RS ends an open string; a partial BOM is no literal.
        assert_eq!(
            nul_twin(b"\"\x1e\"\"\x00\"3\n", true),
            Some(b"\"\x1e\"\"}\"3\n".to_vec())
        );
        assert_eq!(
            nul_twin(b"\xef\x00\"9\n", true),
            Some(b"\xef}\"9\n".to_vec())
        );
        // A leading BOM is no literal: the quote after it opens a string.
        assert_eq!(
            nul_twin(b"\xef\xbb\xbf\"\"\x00", false),
            Some(b"\xef\xbb\xbf\"\"}".to_vec())
        );
    }

    // #7966: after the NUL's fault, succinctly does what jq does after a fault at that byte. The
    // releases read the NUL as data, so their run over the stream is not E2's floor; the twin's is.
    /// #7967: over the twin, E1 lets the positions after the first fault differ (seed 3, case 1707:
    /// a NUL inside a string, the twin's later fault two columns on), and nothing else: a value the
    /// twin's run does not print, or another first fault, is not E2.
    #[test]
    fn the_twins_answer_is_e1s_after_its_first_fault_7967() {
        let trace = Shape {
            trace: true,
            ..Shape::default()
        };
        let stream = b"\"a\x00\" }\n2\n";
        let real = tb(
            b"[\"E\",\"Invalid string at line 1, column 4\",\"<stdin>\",1]\n",
            b"",
            0,
        );
        let t = tb(
            b"[\"E\",\"Invalid string at line 1, column 4\",\"<stdin>\",1]\n[\"E\",\"Unmatched '}' at line 1, column 6\",\"<stdin>\",1]\n[\"V\",2,\"<stdin>\",2]\n",
            b"",
            0,
        );
        let facts = Facts {
            nul_twin: Some((t.clone(), t.clone())),
            ..Facts::default()
        };
        let later = tb(
            b"[\"E\",\"Invalid string at line 1, column 4\",\"<stdin>\",1]\n[\"E\",\"Unmatched '}' at line 1, column 8\",\"<stdin>\",1]\n[\"V\",2,\"<stdin>\",2]\n",
            b"",
            0,
        );
        assert_eq!(
            classify(stream, &later, &real, &real, trace, &facts),
            Class::E2
        );
        let extra = tb(
            b"[\"E\",\"Invalid string at line 1, column 4\",\"<stdin>\",1]\n[\"V\",7,\"<stdin>\",1]\n[\"V\",2,\"<stdin>\",2]\n",
            b"",
            0,
        );
        assert_ne!(
            classify(stream, &extra, &real, &real, trace, &facts),
            Class::E2
        );
        let first = tb(
            b"[\"E\",\"Invalid string at line 1, column 5\",\"<stdin>\",1]\n[\"V\",2,\"<stdin>\",2]\n",
            b"",
            0,
        );
        assert_ne!(
            classify(stream, &first, &real, &real, trace, &facts),
            Class::E2
        );
    }

    /// #7991, seed 1 case 10439: a NUL inside a string, then one outside it. The first fault is the
    /// twin's; the second is E2's `Invalid character` where the twin's `}` is `Unmatched '}'`, and
    /// jq 1.8.2 differs from both before the first fault, so neither the exact-twin check nor E1
    /// against a release holds. E1 against the twin's own run does; a value the twin does not print,
    /// or another first fault, still does not.
    #[test]
    fn a_later_e2_fault_after_the_twins_first_is_e1_over_the_twin_7991() {
        let trace = Shape {
            trace: true,
            ..Shape::default()
        };
        let stream = b"\"a\x00\" \x00\n2\n";
        let r171 = tb(
            b"[\"E\",\"Unfinished string at EOF at line 1, column 2\",\"<stdin>\",1]\n",
            b"",
            0,
        );
        let r182 = tb(
            b"[\"E\",\"Invalid string: control characters from U+0000 through U+001F must be escaped at line 1, column 5\",\"<stdin>\",2]\n[\"E\",\"Invalid character at line 1, column 6\",\"<stdin>\",2]\n",
            b"",
            0,
        );
        let t = tb(
            b"[\"E\",\"Invalid string: control characters from U+0000 through U+001F must be escaped at line 1, column 4\",\"<stdin>\",1]\n[\"E\",\"Unmatched '}' at line 1, column 6\",\"<stdin>\",1]\n[\"V\",2,\"<stdin>\",2]\n",
            b"",
            0,
        );
        let facts = Facts {
            before_fault: [Some(0), Some(0)],
            nul_twin: Some((t.clone(), t.clone())),
            twin_before_fault: [Some(0), Some(0)],
            ..Facts::default()
        };
        let s = tb(
            b"[\"E\",\"Invalid string: control characters from U+0000 through U+001F must be escaped at line 1, column 4\",\"<stdin>\",1]\n[\"E\",\"Invalid character at line 1, column 6\",\"<stdin>\",1]\n[\"V\",2,\"<stdin>\",2]\n",
            b"",
            0,
        );
        assert_eq!(classify(stream, &s, &r171, &r182, trace, &facts), Class::E2);
        let without = Facts {
            twin_before_fault: [None, None],
            nul_twin: None,
            ..facts.clone()
        };
        assert_ne!(
            classify(stream, &s, &r171, &r182, trace, &without),
            Class::E2
        );
        let extra = tb(
            &[&s.stdout[..], b"[\"V\",7,\"<stdin>\",2]\n"].concat(),
            b"",
            0,
        );
        assert_ne!(
            classify(stream, &extra, &r171, &r182, trace, &facts),
            Class::E2
        );
        let first = tb(
            b"[\"E\",\"Invalid character at line 1, column 3\",\"<stdin>\",1]\n[\"V\",2,\"<stdin>\",2]\n",
            b"",
            0,
        );
        assert_ne!(
            classify(stream, &first, &r171, &r182, trace, &facts),
            Class::E2
        );
    }

    /// Seed 2, case 1810 (`--seq -n`, captured from jq 1.7.1 and 1.8.2): RS, RS, `""`, NUL, `7`.
    /// Under this trace (`label $d | ... break $d`), jq 1.7.1 prints nothing over the stream or the
    /// twin: its first `input` meets the empty record opening its last read (#2998), and the
    /// program stops at that `break`. The reader reads past that drop
    /// (#7718), so its values are jq 1.8.2's over the twin. A value jq 1.8.2's twin run does not
    /// print is still not E2, and without `--seq` there is no drop to read past.
    #[test]
    fn under_seq_the_values_owed_read_past_the_2998_drop_1810() {
        let shape = Shape {
            trace: true,
            seq: true,
            ..Shape::default()
        };
        let stream = b"\x1e\x1e\"\"\x007 ";
        let r171 = tb(b"", b"", 0);
        let r182 = tb(
            b"\x1e[\"V\",\"\",\"a.json\",0]\n\x1e[\"E\",\"Invalid numeric literal at line 1, column 7 (need RS to resync)\",\"a.json\",0]\n",
            b"",
            0,
        );
        let t171 = tb(b"", b"", 0);
        let t182 = tb(
            b"\x1e[\"V\",\"\",\"a.json\",0]\n\x1e[\"E\",\"Unmatched '}' at line 1, column 5 (need RS to resync)\",\"a.json\",0]\n\x1e[\"V\",7,\"a.json\",0]\n",
            b"",
            0,
        );
        let facts = Facts {
            before_nul: values_before_nul(stream, true).expect("the 1.7.1 reader"),
            nul_twin: Some((t171, t182)),
            last_read_holds_rs: last_read_holds_rs(stream),
            ..Facts::default()
        };
        assert!(facts.last_read_holds_rs);
        let s = tb(
            b"\x1e[\"V\",\"\",\"a.json\",0]\n\x1e[\"E\",\"Invalid character at line 1, column 5 (need RS to resync)\",\"a.json\",0]\n\x1e[\"V\",7,\"a.json\",0]\n",
            b"",
            0,
        );
        assert_eq!(classify(stream, &s, &r171, &r182, shape, &facts), Class::E2);
        let no_seq = Shape {
            seq: false,
            ..shape
        };
        assert_ne!(
            classify(stream, &s, &r171, &r182, no_seq, &facts),
            Class::E2
        );
        // Without the drop's ground, a shorter jq 1.7.1 run is not the drop.
        let no_drop = Facts {
            last_read_holds_rs: false,
            ..facts.clone()
        };
        assert_ne!(
            classify(stream, &s, &r171, &r182, shape, &no_drop),
            Class::E2
        );
        let extra = tb(
            &[&s.stdout[..], b"\x1e[\"V\",8,\"a.json\",0]\n"].concat(),
            b"",
            0,
        );
        assert_ne!(
            classify(stream, &extra, &r171, &r182, shape, &facts),
            Class::E2
        );
    }

    #[test]
    fn the_last_read_is_the_one_that_meets_the_end_of_the_file() {
        assert!(last_read_holds_rs(b"\x1e\x1e\"\"\x007 "));
        // Seed 2 case 1810: the RS drops the open `[`.
        assert!(last_read_holds_rs(b"\x1e0\n[ \x1e\"a\"\x007 8,1]"));
        assert!(last_read_holds_rs(b"\x1e1\n\x1e[1"));
        // A file ending in a newline meets its end with an empty read.
        assert!(!last_read_holds_rs(b"\x1e1\n\x1e[1\n"));
        assert!(!last_read_holds_rs(b"\x1e1\n [1 2"));
        assert!(!last_read_holds_rs(b""));
        // A line longer than a read: its last 4,095-byte piece, or none when it fills its reads.
        let mut long = vec![b' '; 4095];
        long.extend_from_slice(b"\x1e1");
        assert!(last_read_holds_rs(&long));
        assert!(!last_read_holds_rs(&long[..4095]));
        let mut early = b"\x1e".to_vec();
        early.extend_from_slice(&[b' '; 4096]);
        early.push(b'1');
        assert!(!last_read_holds_rs(&early));
    }

    #[test]
    fn e2s_floor_after_the_fault_is_the_twins() {
        let seq = Shape {
            seq: true,
            ..Shape::default()
        };
        // Captured from jq 1.7.1 and 1.8.2 (case 2315, seed 3): RS, NUL, `9`, a newline.
        let stream = b"\x1e\x009\n";
        let r = tb(
            b"",
            b"jq: ignoring parse error: Invalid numeric literal at line 2, column 0 (need RS to resync)\n",
            0,
        );
        // The twin `\x1e}9\n`, the same in both.
        let t = tb(
            b"\x1e9\n",
            b"jq: ignoring parse error: Unmatched '}' at line 1, column 2 (need RS to resync)\n",
            0,
        );
        let s = tb(
            b"\x1e9\n",
            b"jq: ignoring parse error: Invalid character at line 1, column 2 (need RS to resync)\n",
            0,
        );
        let without = Facts {
            before_nul: values_before_nul(stream, true).expect("the 1.7.1 reader"),
            ..Facts::default()
        };
        assert_eq!(classify(stream, &s, &r, &r, seq, &without), Class::BugAgree);
        let with = Facts {
            nul_twin: Some((t.clone(), t)),
            ..without
        };
        assert_eq!(classify(stream, &s, &r, &r, seq, &with), Class::E2);
        // A value the twin does not print either is still a bug.
        let s8 = tb(b"\x1e8\n", &s.stderr, 0);
        assert_eq!(classify(stream, &s8, &r, &r, seq, &with), Class::BugAgree);
    }

    /// #8401, seed 1 case 6094 (`--seq -s` over three files): a malformed BOM leaves
    /// `bom_strip_position == 0xff`, so every later `jv_parser_next` call starts with
    /// `parser_reset`. The string opened in `a.json` is dropped at the read boundary, so the NUL
    /// in `b.json` is outside a string (twin `}`), and `succinctly jq` matches E2.
    #[test]
    fn malformed_bom_under_seq_resets_across_reads_8401() {
        let a: &[u8] = b"\xef \"\\u00";
        let m: &[u8] = b"\n";
        let b: &[u8] = b"00\x00\" 9\n";
        let files = [a, m, b];
        let stream: Vec<u8> = files.iter().flat_map(|f| f.iter().copied()).collect();
        assert_eq!(nuls_outside_in(&files, true), vec![(10, b'}')]);
        assert_eq!(nul_outside_in(&files, true), Some((10, (2, 3))));
        assert_eq!(
            nul_twin_in(&files, true),
            Some(b"\xef \"\\u00\n00}\" 9\n".to_vec())
        );

        let shape = Shape {
            slurp: true,
            seq: true,
            ..Shape::default()
        };
        let r = tb(b"\x1e[0,9]\n", b"", 0);
        let twin = tb(
            b"\x1e[]\n",
            b"jq: ignoring parse error: Unmatched '}' at line 2, column 3 (need RS to resync)\n",
            0,
        );
        let s = tb(
            b"\x1e[]\n",
            b"jq: ignoring parse error: Invalid character at line 2, column 3 (need RS to resync)\n",
            0,
        );
        let facts = Facts {
            before_nul: values_before_nul_in(&files, true).expect("the 1.7.1 reader"),
            nul_twin: Some((twin.clone(), twin)),
            twin_before_fault: [Some(0), Some(0)],
            file_lens: files.iter().map(|f| f.len()).collect(),
            ..Facts::default()
        };
        assert_eq!(classify(&stream, &s, &r, &r, shape, &facts), Class::E2);

        // Control with no BOM: the string stays open across `a.json`/`m.json`/`b.json`, so the
        // NUL is inside the string and gets the `0x01` twin.
        let no_bom: [&[u8]; 3] = [b"\"\\u00", b"\n", b"00\x00\" 9\n"];
        assert_eq!(nuls_outside_in(&no_bom, true), Vec::new());
        assert_eq!(
            nul_twin_in(&no_bom, true),
            Some(b"\"\\u00\n00\x01\" 9\n".to_vec())
        );

        // Non-`--seq` mode is unchanged (a malformed BOM faults before scanning, no read resets).
        assert_eq!(nuls_outside_in(&files, false), Vec::new());
        assert_eq!(
            nul_twin_in(&files, false),
            Some(b"\xef \"\\u00\n00\x01\" 9\n".to_vec())
        );
    }

    #[test]
    fn malformed_bom_reset_boundaries_and_bom_variants_8401() {
        // 2-byte malformed BOM (`\xef\xbb` + non-`\xbf`): same reset under `--seq`.
        assert_eq!(
            nul_twin(b"\xef\xbb \"a\nb\x00\"\n", true),
            Some(b"\xef\xbb \"a\nb}\"\n".to_vec())
        );
        // Split 2-byte malformed BOM across files, no newline before the NUL.
        let split_bom: [&[u8]; 4] = [b"\xef", b"\xbb", b" \"a", b"b\x00\"\n"];
        assert_eq!(nuls_outside_in(&split_bom, true), vec![(6, b'}')]);
        assert_eq!(
            nul_twin_in(&split_bom, true),
            Some(b"\xef\xbb \"ab}\"\n".to_vec())
        );

        // Valid 3-byte BOM (`\xef\xbb\xbf`): no malformed-BOM reset; string stays open across
        // files and newlines.
        let valid_bom: [&[u8]; 3] = [b"\xef\xbb\xbf\x1e\"a", b"\n", b"b\x00\"\n"];
        assert_eq!(nuls_outside_in(&valid_bom, true), Vec::new());
        assert_eq!(
            nul_twin_in(&valid_bom, true),
            Some(b"\xef\xbb\xbf\x1e\"a\nb\x01\"\n".to_vec())
        );

        // File seam with no newline: separate files cut `fgets`, concatenated stdin does not.
        let seam: [&[u8]; 2] = [b"\xef \"a", b"b\x00\"\n"];
        assert_eq!(nuls_outside_in(&seam, true), vec![(5, b'}')]);
        assert_eq!(nul_twin_in(&seam, true), Some(b"\xef \"ab}\"\n".to_vec()));
        assert_eq!(nuls_outside_in(&[b"\xef \"ab\x00\"\n"], true), Vec::new());
        assert_eq!(
            nul_twin(b"\xef \"ab\x00\"\n", true),
            Some(b"\xef \"ab\x01\"\n".to_vec())
        );

        // Escape state dropped at a file seam: the quote opening the second file starts a string.
        let esc_seam: [&[u8]; 2] = [b"\xef \"\\", b"\"\x00\"\n"];
        assert_eq!(nuls_outside_in(&esc_seam, true), Vec::new());
        assert_eq!(
            nul_twin_in(&esc_seam, true),
            Some(b"\xef \"\\\"\x01\"\n".to_vec())
        );

        // 4,095-byte no-newline `fgets` boundary (counting from raw byte 0, including the BOM
        // prefix byte): byte 4,094 stays in the string; byte 4,095 starts the next read after
        // `parser_reset`, outside the string.
        let mut at_4094 = b"\xef \"a".to_vec();
        at_4094.resize(4094, b'x');
        at_4094.extend_from_slice(b"\x00\"\n");
        assert_eq!(nuls_outside_in(&[&at_4094], true), Vec::new());
        assert_eq!(nul_twin(&at_4094, true).expect("has NUL")[4094], 1);

        let mut at_4095 = b"\xef \"a".to_vec();
        at_4095.resize(4095, b'x');
        at_4095.extend_from_slice(b"\x00\"\n");
        assert_eq!(nuls_outside_in(&[&at_4095], true), vec![(4095, b'}')]);
        assert_eq!(nul_twin(&at_4095, true).expect("has NUL")[4095], b'}');

        // Open object container is dropped across a read boundary (`}` twin, not `]`), but kept
        // on the same read (`]` twin).
        assert_eq!(
            nul_twin_in(&[b"\xef {\"a\":1", b"\x00}\n"], true),
            Some(b"\xef {\"a\":1}}\n".to_vec())
        );
        assert_eq!(
            nul_twin(b"\xef {\"a\":1\x00}\n", true),
            Some(b"\xef {\"a\":1]}\n".to_vec())
        );

        // Mid-read completed top-level literal before `"` or `{`: `jv_parser_next` returns the
        // value, and the next call resets the parser, dropping the quote or `{`.
        assert_eq!(
            nul_twin(b"\xef 1\"a\x00\"\n", true),
            Some(b"\xef 1\"a}\"\n".to_vec())
        );
        assert_eq!(
            nul_twin(b"\xef 1{\x00\n", true),
            Some(b"\xef 1{}\n".to_vec())
        );
        // Inside an open array, `1` does not complete a top-level value, so `"` stays open.
        assert_eq!(
            nul_twin(b"\xef [1\"a\x00\"]\n", true),
            Some(b"\xef [1\"a\x01\"]\n".to_vec())
        );
    }

    /// #7971, seed 1 cases 74931, 94492, 56294 (`--seq` / `--seq -s`): a UTF-8 BOM `\xef\xbb\xbf`
    /// appearing mid-stream (after `\x1e`) is part of an invalid literal `\xef\xbb\xbf1`, NOT a
    /// stream-leading BOM. `literal_ok` must not strip it, so `"` is consumed by that literal's
    /// fault and the following NUL is outside a string (twin `}`).
    #[test]
    fn literal_ok_does_not_strip_mid_stream_bom_7971() {
        assert!(!literal_ok(b"\xef\xbb\xbf1"));
        assert!(literal_ok(b"1"));

        let stream = b"\x1e\xef\xbb\xbf1\"\x00\"\"";
        assert_eq!(nuls_outside_in(&[stream], true), vec![(6, b'}')]);
        assert_eq!(nul_outside_in(&[stream], true), Some((6, (1, 7))));
        assert_eq!(
            nul_twin(stream, true),
            Some(b"\x1e\xef\xbb\xbf1\"}\"\"".to_vec())
        );

        let shape = Shape {
            slurp: true,
            seq: true,
            ..Shape::default()
        };
        let r171 = tb(
            b"\x1e[]\n",
            b"jq: ignoring parse error: Invalid numeric literal at line 1, column 6 (need RS to resync)\n",
            0,
        );
        let r182 = tb(
            b"\x1e[]\n",
            b"jq: ignoring parse error: Invalid numeric literal at line 1, column 6 (need RS to resync)\n\
              jq: ignoring parse error: Invalid numeric literal at line 1, column 8 (need RS to resync)\n\
              jq: ignoring parse error: Unfinished string at EOF at line 1, column 9\n",
            0,
        );
        let twin = tb(
            b"\x1e[\"\"]\n",
            b"jq: ignoring parse error: Invalid numeric literal at line 1, column 6 (need RS to resync)\n\
              jq: ignoring parse error: Unmatched '}' at line 1, column 7 (need RS to resync)\n",
            0,
        );
        let s = tb(
            b"\x1e[\"\"]\n",
            b"jq: ignoring parse error: Invalid numeric literal at line 1, column 6 (need RS to resync)\n\
              jq: ignoring parse error: Invalid character at line 1, column 7 (need RS to resync)\n",
            0,
        );
        let facts = Facts {
            before_fault: [Some(0), Some(0)],
            before_nul: values_before_nul(stream, true).expect("the 1.7.1 reader"),
            nul_twin: Some((twin.clone(), twin)),
            twin_before_fault: [Some(0), Some(0)],
            ..Facts::default()
        };
        assert_eq!(classify(stream, &s, &r171, &r182, shape, &facts), Class::E2);

        // A value not printed by the twin is still a bug.
        let bad = tb(b"\x1e[\"x\"]\n", &s.stderr, 0);
        assert_eq!(
            classify(stream, &bad, &r171, &r182, shape, &facts),
            Class::BugSplit
        );
    }

    /// #7971, seed 1 cases 96982, 103526; seed 2 case 76082; seed 3 cases 16815, 34112, 66378
    /// (`--seq -n`): truncating a `--seq` stream at the NUL must not artificially turn a non-final
    /// `fgets` read (one followed by `\n`, another file, or a full 4,095-byte read) into jq
    /// 1.7.1's `is_last` read and trigger a spurious `#2998` drop on `values_before_nul_in`.
    #[test]
    fn values_before_nul_under_seq_keeps_non_last_read_7971() {
        // Case 96982: `\n` follows the NUL, so the read holding `""` was not `is_last`.
        let stream = b"\x1e\x1e\"\"\x009\n";
        assert_eq!(
            values_before_nul(stream, true).expect("the 1.7.1 reader"),
            Some(vec![b"\"\"".to_vec()])
        );
        // Case 1810: no `\n` and short last file, so the read genuinely was `is_last` (#2998).
        assert_eq!(
            values_before_nul(b"\x1e\x1e\"\"\x007 ", true).expect("the 1.7.1 reader"),
            Some(Vec::new())
        );
        // Multi-file seam: another file follows the file holding the NUL, so not `is_last`.
        let files: [&[u8]; 2] = [b"\x1e\x1e\"\"\x00", b"9"];
        assert_eq!(
            values_before_nul_in(&files, true).expect("the 1.7.1 reader"),
            Some(vec![b"\"\"".to_vec()])
        );
        // 4,095-byte read boundary: 4,095 bytes fill the read (not `is_last`), whereas 4,094 bytes
        // hit EOF inside the read (`is_last`, triggering `#2998`).
        let mut short = b"\x1e\x1e\"\"\x00".to_vec();
        short.resize(4094, b' ');
        assert_eq!(
            values_before_nul(&short, true).expect("the 1.7.1 reader"),
            Some(Vec::new())
        );
        let mut long = b"\x1e\x1e\"\"\x00".to_vec();
        long.resize(4095, b' ');
        assert_eq!(
            values_before_nul(&long, true).expect("the 1.7.1 reader"),
            Some(vec![b"\"\"".to_vec()])
        );

        let shape = Shape {
            trace: true,
            seq: true,
            ..Shape::default()
        };
        let r = tb(
            b"\x1e[\"V\",\"\",\"<stdin>\",1]\n\
              \x1e[\"E\",\"Invalid numeric literal at line 2, column 0 (need RS to resync)\",\"<stdin>\",1]\n",
            b"",
            0,
        );
        let twin = tb(
            b"\x1e[\"V\",\"\",\"<stdin>\",1]\n\
              \x1e[\"E\",\"Unmatched '}' at line 1, column 5 (need RS to resync)\",\"<stdin>\",1]\n\
              \x1e[\"V\",9,\"<stdin>\",1]\n",
            b"",
            0,
        );
        let s = tb(
            b"\x1e[\"V\",\"\",\"<stdin>\",1]\n\
              \x1e[\"E\",\"Invalid character at line 1, column 5 (need RS to resync)\",\"<stdin>\",1]\n\
              \x1e[\"V\",9,\"<stdin>\",1]\n",
            b"",
            0,
        );
        let facts = Facts {
            before_fault: [Some(1), Some(1)],
            before_nul: values_before_nul(stream, true).expect("the 1.7.1 reader"),
            nul_twin: Some((twin.clone(), twin)),
            twin_before_fault: [Some(1), Some(1)],
            ..Facts::default()
        };
        assert_eq!(classify(stream, &s, &r, &r, shape, &facts), Class::E2);
    }

    /// #7971, seed 1 case 77297 (`--seq -n`): jq 1.7.1's 4,095-byte read places `7` on line 1
    /// (where jq 1.8.2's 4,091-byte read places it on line 2), and jq 1.7.1 drops the trailing
    /// unfinished record via `#2998` (where `#7718` reads it as jq 1.8.2 does). Combining the
    /// pinned 1.7.1 prefix with `#7718`'s exact tail is recorded, not `BUG(split)`.
    #[test]
    fn recorded_seq_pin_with_7718_tail_7971() {
        let shape = Shape {
            trace: true,
            seq: true,
            ..Shape::default()
        };
        let mut stream = b"\x1e0\n".to_vec();
        stream.extend(std::iter::repeat_n(b' ', 4093));
        stream.extend_from_slice(b"7 8\n\x1e\"ab ");
        let r171 = tb(
            b"\x1e[\"V\",0,\"a.json\",1]\n\
              \x1e[\"V\",7,\"a.json\",1]\n\
              \x1e[\"V\",8,\"a.json\",2]\n",
            b"",
            0,
        );
        let r182 = tb(
            b"\x1e[\"V\",0,\"a.json\",1]\n\
              \x1e[\"V\",7,\"a.json\",2]\n\
              \x1e[\"V\",8,\"a.json\",2]\n\
              \x1e[\"E\",\"Unfinished string at EOF at line 3, column 5\",\"a.json\",2]\n",
            b"",
            0,
        );
        let s = tb(
            b"\x1e[\"V\",0,\"a.json\",1]\n\
              \x1e[\"V\",7,\"a.json\",1]\n\
              \x1e[\"V\",8,\"a.json\",2]\n\
              \x1e[\"E\",\"Unfinished string at EOF at line 3, column 5\",\"a.json\",2]\n",
            b"",
            0,
        );
        let facts = Facts {
            last_read_holds_rs: last_read_holds_rs(&stream),
            ..Facts::default()
        };
        assert!(facts.last_read_holds_rs);
        assert_eq!(
            recorded(&stream, &s, &r171, &r182, shape, &facts),
            Some("#7718 --seq reads past 1.7.1 drop")
        );
        assert_eq!(
            classify(&stream, &s, &r171, &r182, shape, &facts),
            Class::Recorded
        );

        // Without `#2998`'s ground (`last_read_holds_rs`), it is not accepted.
        let no_rs = Facts {
            last_read_holds_rs: false,
            ..facts.clone()
        };
        assert_eq!(
            classify(&stream, &s, &r171, &r182, shape, &no_rs),
            Class::BugSplit
        );

        // A wrong line number before the drop (neither 1.7.1 nor 1.8.2) is still a bug.
        let bad_line = tb(
            b"\x1e[\"V\",0,\"a.json\",1]\n\
              \x1e[\"V\",7,\"a.json\",9]\n\
              \x1e[\"V\",8,\"a.json\",2]\n\
              \x1e[\"E\",\"Unfinished string at EOF at line 3, column 5\",\"a.json\",2]\n",
            b"",
            0,
        );
        assert_eq!(
            classify(&stream, &bad_line, &r171, &r182, shape, &facts),
            Class::BugSplit
        );

        // An extra value after the drop that 1.8.2 does not print is still a bug.
        let extra = tb(
            &[&s.stdout[..], b"\x1e[\"V\",9,\"a.json\",2]\n"].concat(),
            b"",
            0,
        );
        assert_eq!(
            classify(&stream, &extra, &r171, &r182, shape, &facts),
            Class::BugSplit
        );

        // Missing trailing newline on the split case is a bug, not recorded.
        let no_nl = tb(&s.stdout[..s.stdout.len() - 1], b"", 0);
        assert_eq!(
            classify(&stream, &no_nl, &r171, &r182, shape, &facts),
            Class::BugSplit
        );

        // Missing trailing newline or extra blank line when r171 == r182 (no actual `#2998` drop)
        // must classify as `BugAgree`, never `Recorded`.
        let agree = tb(b"\x1e[\"V\",0,\"a.json\",1]\n", b"", 0);
        let agree_no_nl = tb(b"\x1e[\"V\",0,\"a.json\",1]", b"", 0);
        let agree_blank = tb(b"\x1e[\"V\",0,\"a.json\",1]\n\n", b"", 0);
        assert_eq!(
            classify(&stream, &agree_no_nl, &agree, &agree, shape, &facts),
            Class::BugAgree
        );
        assert_eq!(
            classify(&stream, &agree_blank, &agree, &agree, shape, &facts),
            Class::BugAgree
        );

        // Mismatched stderr line or exit status is still a bug.
        let bad_err = tb(&s.stdout, b"jq: ignoring parse error: unexpected\n", 0);
        assert_eq!(
            classify(&stream, &bad_err, &r171, &r182, shape, &facts),
            Class::BugSplit
        );
        let bad_status = tb(&s.stdout, b"", 5);
        assert_eq!(
            classify(&stream, &bad_status, &r171, &r182, shape, &facts),
            Class::BugSplit
        );

        // NUL inside a string in abandoned text before the first RS + 4,095-byte read + `#2998`
        // drop: `r171` truncates at the NUL (`Unfinished abandoned text at EOF`), so only the
        // `nul_twin` fallback `(t171, t182)` carries the pinned 1.7.1 prefix and `#7718` tail.
        let mut nul_stream = b" \"\x00\"\x1e0\n".to_vec();
        nul_stream.extend(std::iter::repeat_n(b' ', 4093));
        nul_stream.extend_from_slice(b"7 8\n\x1e\"ab ");
        let r171_cut = tb(
            b"\x1e[\"E\",\"Unfinished abandoned text at EOF at line 1, column 2\",\"a.json\",0]\n",
            b"",
            0,
        );
        let twin_facts = Facts {
            nul_twin: Some((r171.clone(), r182.clone())),
            last_read_holds_rs: last_read_holds_rs(&nul_stream),
            ..Facts::default()
        };
        assert!(twin_facts.last_read_holds_rs);
        assert_eq!(
            recorded(&nul_stream, &s, &r171_cut, &r182, shape, &twin_facts),
            Some("#7718 --seq reads past 1.7.1 drop")
        );
        assert_eq!(
            classify(&nul_stream, &s, &r171_cut, &r182, shape, &twin_facts),
            Class::Recorded
        );
    }
}
