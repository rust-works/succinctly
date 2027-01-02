//! The local time zone behind `localtime` and `strflocaltime` (#3054).
//!
//! Every question the date builtins ask about "the local zone" goes through
//! this module, so the zone source is one swappable backend rather than logic
//! spread through the evaluator:
//!
//! - [`offset_at`] -- the UTC offset in effect at a Unix time, for `localtime`.
//! - [`at_instant`] -- the zone in effect at a Unix time with the labels
//!   `strflocaltime` prints, for a number given to it.
//! - [`for_wall_clock`] -- the zone describing a broken-down local time given
//!   directly (an array given to `strflocaltime`), where there is no instant.
//!
//! The backends, from most to least capable:
//!
//! - `local-zone` (on in `cli`, not on Windows): [`jiff`](https://docs.rs/jiff).
//!   `TZ` as an IANA name or a POSIX string, otherwise the system zone, with
//!   the offset *and abbreviation* in effect at the instant, so daylight time
//!   follows the date and `%z`, `%Z` and `%s` are the zone's own. `TZ` is read
//!   once per process, on the first conversion; the POSIX-only backend below
//!   re-reads it on every call.
//! - bare `std` (and Windows): only a POSIX `TZ` offset string, read as a fixed
//!   offset; an IANA name or an unset `TZ` is UTC.
//! - `no_std`: UTC.
//!
//! yq's date functions read the zone through [`GoLocal`] instead, which reads `TZ`
//! as Go does (#7618): a zone file or UTC, never a POSIX string.
//!
//! The labels are the *true* ones, not jq 1.7.1's: that jq labels a
//! daylight-time instant with its zone's standard offset and abbreviation (and
//! on glibc prints `+0000` for `%z` in every zone); jq 1.8.2 prints the true
//! values this module does. See `docs/compliance/jq/limitations.md`.

use alloc::string::String;

/// The zone in effect for one conversion.
pub(crate) struct LocalZone {
    /// Seconds east of UTC at the instant: what `localtime` adds to a Unix
    /// time to reach local fields, and what `%z` prints and `%s` subtracts.
    pub(crate) offset_secs: i64,
    /// The abbreviation `%Z` prints (`EDT`, `JST`; `+0530` for a zone with no
    /// letters of its own).
    pub(crate) name: String,
}

impl LocalZone {
    /// UTC, labelled `UTC`.
    #[cfg(not(all(feature = "std", feature = "local-zone", not(windows))))]
    pub(crate) fn utc() -> Self {
        Self {
            offset_secs: 0,
            name: String::from("UTC"),
        }
    }
}

/// The UTC offset in seconds in effect at `utc_secs` seconds since the Unix
/// epoch -- all `localtime` needs. Every instant has one: where a backend's
/// calendar ends, it answers for the nearest instant it can place.
#[cfg(feature = "std")] // `no_std` `localtime` is `gmtime`: it has no zone to ask
pub(crate) fn offset_at(utc_secs: i64) -> i64 {
    backend::offset_at(utc_secs)
}

/// The zone in effect at `utc_secs`, with the labels `strflocaltime` prints
/// (`%z`, `%Z`, `%s`).
pub(crate) fn at_instant(utc_secs: i64) -> LocalZone {
    backend::at_instant(utc_secs)
}

/// [`at_instant`] without renaming `tzname`: the zone `mktime` reads a broken-down time in, which
/// is not a `localtime_r` conversion (#7606: `strflocaltime` of an array leaves `%Z`'s names to
/// `strptime` alone, in jq 1.8.2 as in jq 1.7.1).
pub(crate) fn zone_at(utc_secs: i64) -> LocalZone {
    backend::zone_at(utc_secs)
}

/// The zone describing a local wall-clock reading given as fields rather than
/// an instant (`[2024,6,3,18,46,40,3,184] | strflocaltime(...)`). `month` is
/// 1-12; the fields are as given, may be out of range, and are normalised the
/// way C's `mktime` does (month 13 is January of the next year, hour 25 is
/// 01:00 the next day). A reading the zone skipped or repeated resolves to the
/// earlier of the two instants for a repeat and the later for a skip.
pub(crate) fn for_wall_clock(
    year: i64,
    month: i64,
    day: i64,
    hour: i64,
    minute: i64,
    second: i64,
) -> LocalZone {
    backend::for_wall_clock(year, month, day, hour, minute, second)
}

/// The zone named `name` (an IANA name such as `Australia/Sydney`) in effect at `utc_secs`, as
/// yq's `tz` loads it through Go's `time.LoadLocation`; `None` for a name the zone database does
/// not have. Only the `local-zone` backend has a database: without it every name is unknown
/// (`UTC`, the empty name and `Local` never reach here).
pub(crate) fn named_at(name: &str, utc_secs: i64) -> Option<LocalZone> {
    backend::named_at(name, utc_secs)
}

/// Whether the zone database is known not to have `name`, in Go's reading of it too (#10290).
///
/// `false` where [`named_at`] has no database to ask, and for a name only Go finds in it.
pub(crate) fn is_unknown(name: &str) -> bool {
    backend::is_unknown(name)
}

/// The local zone's standard and daylight-time names as the pin's libc holds them in `tzname`,
/// the names `strptime`'s `%Z` accepts besides `GMT` (#5754). `tzset` starts them at the
/// abbreviation of the latest standard and of the latest daylight-time period the zone has had
/// (`None` for a kind it never had), and each conversion to local time ([`offset_at`],
/// [`at_instant`]) renames the slot of its instant's kind after that instant's abbreviation, as
/// `localtime_r` does. `Pacific/Honolulu` is `HST` and `HPT` (its 1945 daylight time), not `HDT`;
/// `Australia/Brisbane` keeps `AEDT` from before 1992.
pub(crate) fn tzname() -> [Option<String>; 2] {
    backend::tzname()
}

/// Go's `time.Local` for [`super::go_time`], the zone yq's date functions read: the system zone
/// when `TZ` is unset, else the zone file `TZ` names, else UTC (#7618). The backends without a
/// zone database answer UTC.
pub(crate) struct GoLocal;

impl super::go_time::Location for GoLocal {
    fn lookup(&self, unix: i64) -> (String, i64) {
        let zone = backend::go_local_at(unix);
        (zone.name, zone.offset_secs)
    }

    /// Go scans every zone the location has ever used. A backend answers only for an instant, so
    /// the zones in effect around `unix` are asked instead: half a year either side holds both
    /// standard and daylight time. As in Go, a zone in effect at the wall clock read with its own
    /// offset wins; otherwise any zone of that name does.
    fn lookup_name(&self, name: &str, unix: i64) -> Option<i64> {
        const HALF_YEAR: i64 = 182 * 86_400;
        let candidates = [unix, unix - HALF_YEAR, unix + HALF_YEAR].map(backend::go_local_at);
        let named = || candidates.iter().filter(|zone| zone.name == name);
        named()
            .find_map(|zone| {
                let in_effect = backend::go_local_at(unix - zone.offset_secs);
                (in_effect.name == name).then_some(in_effect.offset_secs)
            })
            .or_else(|| named().next().map(|zone| zone.offset_secs))
    }
}

#[cfg(all(feature = "std", feature = "local-zone", not(windows)))]
use backend_jiff as backend;

#[cfg(all(feature = "std", not(all(feature = "local-zone", not(windows)))))]
use backend_posix as backend;

#[cfg(not(feature = "std"))]
use backend_utc as backend;

#[cfg(not(feature = "std"))]
mod backend_utc {
    use super::LocalZone;

    pub(super) fn at_instant(_utc_secs: i64) -> LocalZone {
        LocalZone::utc()
    }

    pub(super) fn zone_at(_utc_secs: i64) -> LocalZone {
        LocalZone::utc()
    }

    pub(super) fn go_local_at(_utc_secs: i64) -> LocalZone {
        LocalZone::utc()
    }

    pub(super) fn named_at(_name: &str, _utc_secs: i64) -> Option<LocalZone> {
        None
    }

    pub(super) fn is_unknown(_name: &str) -> bool {
        false
    }

    pub(super) fn for_wall_clock(
        _year: i64,
        _month: i64,
        _day: i64,
        _hour: i64,
        _minute: i64,
        _second: i64,
    ) -> LocalZone {
        LocalZone::utc()
    }

    pub(super) fn tzname() -> [Option<alloc::string::String>; 2] {
        [Some(LocalZone::utc().name), None]
    }
}

/// The system's local zone through `jiff`: `TZ` read as libc reads it (a tz
/// file under the zoneinfo directory or at a path, then a POSIX string, #7486),
/// otherwise the system zone. `TZ` is read once per process, on the first
/// conversion (a later `set_var` is not seen). A `TZ` it cannot read is UTC, as
/// in jq.
///
/// One case jiff declines and this module covers: a POSIX string with a
/// daylight-time name but no rule (`EST5EDT`) whose name is not a tz file (newer
/// distributions no longer ship the legacy `EST5EDT`/`PST8PDT` files). POSIX
/// leaves the rule unspecified; libc applies the US rule, which is what these
/// names mean, so it is applied here too.
#[cfg(all(feature = "std", feature = "local-zone", not(windows)))]
mod backend_jiff {
    use super::LocalZone;
    use alloc::format;
    use alloc::string::ToString;
    use jiff::civil::DateTime;
    use jiff::tz::TimeZone;
    use jiff::{Span, Timestamp};
    use std::sync::OnceLock;

    /// The US rule, `M<month>.<week>.<weekday>`: second Sunday of March to
    /// first Sunday of November (at 02:00 local time, the default).
    const DEFAULT_RULE: &str = "M3.2.0,M11.1.0";

    fn system() -> &'static TimeZone {
        static ZONE: OnceLock<TimeZone> = OnceLock::new();
        ZONE.get_or_init(|| match std::env::var_os("TZ") {
            None => TimeZone::system(),
            Some(tz) => from_tz(&tz, zoneinfo_dir().as_os_str()),
        })
    }

    /// Go's `platformZoneSources` on Unix, searched in this order for a `TZ` that is not a path.
    const GO_ZONE_DIRS: [&str; 4] = [
        "/usr/share/zoneinfo",
        "/usr/share/lib/zoneinfo",
        "/usr/lib/locale/TZ",
        "/etc/zoneinfo",
    ];

    /// Go's `time.Local` (#7618), read once per process as [`system`] is.
    fn go_system() -> &'static TimeZone {
        static ZONE: OnceLock<TimeZone> = OnceLock::new();
        ZONE.get_or_init(|| match std::env::var_os("TZ") {
            None => TimeZone::system(),
            Some(tz) => from_go_tz(&tz, &GO_ZONE_DIRS.map(std::ffi::OsStr::new)),
        })
    }

    /// The zone Go's `initLocal` makes of a `TZ` that is set (#7618): one leading `:` is dropped,
    /// then an empty value and `UTC` are UTC, and anything else is the first TZif file
    /// [`zone_file`] opens under `dirs`, else UTC. Unlike libc ([`from_tz`]), Go reads no POSIX string, so `JST-9` and
    /// `EST5EDT4` are UTC, and it does not read `TZDIR`.
    fn from_go_tz(tz: &std::ffi::OsStr, dirs: &[&std::ffi::OsStr]) -> TimeZone {
        use std::os::unix::ffi::OsStrExt;
        let bytes = tz.as_bytes();
        let name = std::ffi::OsStr::from_bytes(bytes.strip_prefix(b":").unwrap_or(bytes));
        if name.is_empty() || name == "UTC" {
            return TimeZone::UTC;
        }
        dirs.iter()
            .find_map(|dir| zone_file(name, dir))
            .unwrap_or(TimeZone::UTC)
    }

    pub(super) fn go_local_at(utc_secs: i64) -> LocalZone {
        zone_in(go_system(), utc_secs)
    }

    /// The directory a `TZ` that is not a path is a file of: `$TZDIR` where glibc reads it (Linux;
    /// an empty one is unset), else `/usr/share/zoneinfo`, the directory both glibc and Apple's libc
    /// are built with. Apple's libc does not read `TZDIR` (#7486, captured from jq 1.7.1 on both).
    fn zoneinfo_dir() -> std::ffi::OsString {
        #[cfg(target_os = "linux")]
        if let Some(dir) = std::env::var_os("TZDIR").filter(|dir| !dir.is_empty()) {
            return dir;
        }
        "/usr/share/zoneinfo".into()
    }

    /// The zone libc's `tzset` makes of a `TZ` that is set (#7486): one leading `:` is dropped, and
    /// what is left is a TZif file if one opens at it (`dir/<TZ>`, or the path itself when it starts
    /// with `/`: so `posix/Asia/Tokyo`, `Asia//Tokyo` and `/usr/share/zoneinfo/Asia/Tokyo` load, and
    /// a name matches a file only as the file system matches it), else a POSIX string (`JST-9`,
    /// `EST5EDT`), else UTC. jiff's own reading of `TZ` looks names up in its database instead,
    /// which matches them without regard to case, skips the `posix/` and `right/` trees and does not
    /// take `Asia//Tokyo`. Apple's libc never reads a `:`-prefixed `TZ` as a POSIX string
    /// (`TZ=:JST-9` is UTC there; glibc reads it as `JST-9`).
    fn from_tz(tz: &std::ffi::OsStr, dir: &std::ffi::OsStr) -> TimeZone {
        use std::os::unix::ffi::OsStrExt;
        let bytes = tz.as_bytes();
        let colon = bytes.first() == Some(&b':');
        let name = std::ffi::OsStr::from_bytes(if colon { &bytes[1..] } else { bytes });
        if name.is_empty() {
            return TimeZone::UTC;
        }
        if let Some(zone) = zone_file(name, dir) {
            return zone;
        }
        if colon && cfg!(target_vendor = "apple") {
            return TimeZone::UTC;
        }
        name.to_str()
            .map(|text| canonical_posix(text).unwrap_or_else(|| text.to_string()))
            .and_then(|text| with_default_rule(&text).or_else(|| TimeZone::posix(&text).ok()))
            .unwrap_or(TimeZone::UTC)
    }

    /// The zone of the TZif file `name` names (a path when it starts with `/`, else under `dir`),
    /// `None` when it does not open or is not TZif. At most 1 MiB is read: a zone file is a few KiB,
    /// and `TZ=/dev/zero` must not read forever.
    fn zone_file(name: &std::ffi::OsStr, dir: &std::ffi::OsStr) -> Option<TimeZone> {
        use std::io::Read;
        use std::os::unix::ffi::OsStrExt;
        let path = if name.as_bytes().first() == Some(&b'/') {
            name.to_os_string()
        } else {
            let mut path = dir.to_os_string();
            path.push("/");
            path.push(name);
            path
        };
        let mut data = alloc::vec::Vec::new();
        std::fs::File::open(&path)
            .ok()?
            .take(1 << 20)
            .read_to_end(&mut data)
            .ok()?;
        TimeZone::tzif(&name.to_string_lossy(), &data).ok()
    }

    pub(super) fn offset_at(utc_secs: i64) -> i64 {
        let info = system().to_offset_info(timestamp(utc_secs));
        note_conversion(info.dst().is_dst(), info.abbreviation());
        i64::from(info.offset().seconds())
    }

    pub(super) fn at_instant(utc_secs: i64) -> LocalZone {
        let info = system().to_offset_info(timestamp(utc_secs));
        note_conversion(info.dst().is_dst(), info.abbreviation());
        LocalZone {
            offset_secs: i64::from(info.offset().seconds()),
            name: info.abbreviation().to_string(),
        }
    }

    pub(super) fn zone_at(utc_secs: i64) -> LocalZone {
        zone_in(system(), utc_secs)
    }

    pub(super) fn named_at(name: &str, utc_secs: i64) -> Option<LocalZone> {
        let tz = jiff::tz::db().get(name).ok()?;
        Some(zone_in(&tz, utc_secs))
    }

    /// Go opens the name as a path under the zone directory, so it also finds `./UTC` and
    /// `Europe//London`, and the `posix` and `right` copies jiff leaves out of its list.
    pub(super) fn is_unknown(name: &str) -> bool {
        let db = jiff::tz::db();
        let plain = name
            .split('/')
            .all(|part| !part.is_empty() && !part.starts_with('.'));
        let copy = name
            .split_once('/')
            .is_some_and(|(dir, _)| matches!(dir, "posix" | "right"));
        plain && !copy && !db.is_definitively_empty() && db.get(name).is_err()
    }

    /// An empty `TZ` is UTC, but the pin's libc loads it without setting `tzname`, so `%Z`
    /// takes no name there but `GMT` (`UTC` is no match, though `strflocaltime` prints it).
    pub(super) fn tzname() -> [Option<alloc::string::String>; 2] {
        with_tzname(|names| names.clone())
    }

    /// `tzname` is process state in the pin's libc: `tzset` fills it, and every `localtime_r`
    /// renames the slot of the converted instant's kind after its abbreviation, so a `%Z` read
    /// after `localtime`, after `strflocaltime` of a number or after a `GMT` or `%s` conversion
    /// takes the names of the instants converted last (#5754). [`offset_at`] and [`at_instant`]
    /// are those conversions here.
    static TZNAME: std::sync::Mutex<Option<[Option<alloc::string::String>; 2]>> =
        std::sync::Mutex::new(None);

    fn with_tzname<R>(f: impl FnOnce(&mut [Option<alloc::string::String>; 2]) -> R) -> R {
        let mut guard = TZNAME
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let result = f(guard.get_or_insert_with(|| {
            if std::env::var_os("TZ").is_some_and(|tz| tz.is_empty()) {
                [None, None]
            } else {
                tzname_in(system())
            }
        }));
        drop(guard);
        result
    }

    fn note_conversion(is_dst: bool, abbreviation: &str) {
        with_tzname(|names| {
            let slot = &mut names[usize::from(is_dst)];
            if slot.as_deref() != Some(abbreviation) {
                *slot = Some(abbreviation.to_string());
            }
        });
    }

    /// `tzset` names each kind after the last period of it in the zone's tz file, so the
    /// transitions are walked back from 2100, past the end of any table, to the first standard
    /// and the first daylight-time one. A zone with no transitions has its one name, standard.
    fn tzname_in(tz: &TimeZone) -> [Option<alloc::string::String>; 2] {
        const YEAR_2100: i64 = 4_102_444_800;
        let start = Timestamp::from_second(YEAR_2100).unwrap_or(Timestamp::MAX);
        let mut names: [Option<alloc::string::String>; 2] = [None, None];
        for transition in tz.preceding(start) {
            let slot = &mut names[usize::from(transition.dst().is_dst())];
            if slot.is_none() {
                *slot = Some(transition.abbreviation().to_string());
            }
            if names.iter().all(Option::is_some) {
                break;
            }
        }
        if names[0].is_none() {
            names[0] = Some(tz.to_offset_info(start).abbreviation().to_string());
        }
        names
    }

    pub(super) fn for_wall_clock(
        year: i64,
        month: i64,
        day: i64,
        hour: i64,
        minute: i64,
        second: i64,
    ) -> LocalZone {
        wall_clock_in(system(), year, month, day, hour, minute, second)
    }

    /// The Gregorian calendar repeats every 400 years: 146097 days, a whole
    /// number of weeks, so the weekday, the day of the year and the leap-year
    /// pattern recur.
    const CYCLE_SECS: i64 = 146_097 * 86_400;

    /// jiff's calendar ends at +-9999. Past the end of it the zone's rule is the
    /// POSIX rule of the last year, which depends only on the date within the
    /// cycle, so the instant is folded back by whole 400-year cycles to the same
    /// position inside the calendar -- the answer libc gives for year 33658.
    /// Before its start a zone has no transitions, so the earliest instant
    /// answers, as it does in libc.
    fn timestamp(utc_secs: i64) -> Timestamp {
        if let Ok(ts) = Timestamp::from_second(utc_secs) {
            return ts;
        }
        if utc_secs < 0 {
            return Timestamp::MIN;
        }
        let over = utc_secs - Timestamp::MAX.as_second();
        let cycles = (over + CYCLE_SECS - 1) / CYCLE_SECS;
        Timestamp::from_second(utc_secs - cycles * CYCLE_SECS).unwrap_or(Timestamp::MAX)
    }

    #[cfg(test)]
    fn offset_in(tz: &TimeZone, utc_secs: i64) -> i64 {
        i64::from(tz.to_offset(timestamp(utc_secs)).seconds())
    }

    fn zone_in(tz: &TimeZone, utc_secs: i64) -> LocalZone {
        let info = tz.to_offset_info(timestamp(utc_secs));
        LocalZone {
            offset_secs: i64::from(info.offset().seconds()),
            name: info.abbreviation().to_string(),
        }
    }

    fn wall_clock_in(
        tz: &TimeZone,
        year: i64,
        month: i64,
        day: i64,
        hour: i64,
        minute: i64,
        second: i64,
    ) -> LocalZone {
        // January 1st plus the fields as a span normalises them as `mktime`
        // would; jiff rejects a span or a date beyond its calendar, and a
        // reading that cannot be placed is labelled by the zone at the epoch.
        let civil = (|| {
            let span = Span::new()
                .try_months(month.checked_sub(1)?)
                .ok()?
                .try_days(day.checked_sub(1)?)
                .ok()?
                .try_hours(hour)
                .ok()?
                .try_minutes(minute)
                .ok()?
                .try_seconds(second)
                .ok()?;
            DateTime::new(i16::try_from(year).ok()?, 1, 1, 0, 0, 0, 0)
                .ok()?
                .checked_add(span)
                .ok()
        })();
        let ts = civil
            .and_then(|dt| tz.to_ambiguous_timestamp(dt).compatible().ok())
            .map_or(0, Timestamp::as_second);
        zone_in(tz, ts)
    }

    /// The zone `tz` names when it is a rule-less POSIX string: the string plus
    /// [`DEFAULT_RULE`]. `None` otherwise, which leaves `tz` to jiff. Asked only
    /// once no tz file of that name opened ([`from_tz`]).
    fn with_default_rule(tz: &str) -> Option<TimeZone> {
        if !is_rule_less_posix(tz) {
            return None;
        }
        TimeZone::posix(&format!("{tz},{DEFAULT_RULE}")).ok()
    }

    /// `tz` respelled with the digit counts jiff's POSIX parser takes, when it is a POSIX string
    /// that both C libraries read the same way (#7783). POSIX gives no digit count for the hours,
    /// minutes and seconds of an offset or a rule time, and tzcode's `getnum` and glibc's `sscanf`
    /// read any number of digits whose value is in range: `XYZ5:30:5`, `XYZ005`, `XYZ+005:00`,
    /// `XYZ5:030`, `EST5EDT4:5` and `M3.2.0/2:3` all apply in both, where jiff takes exactly two
    /// digits for minutes and seconds and at most two for an offset's hours. So an offset's hours
    /// (0 to 24), minutes and seconds (0 to 59), and a rule time's hours (0 to 167), are written
    /// with two digits each, and a rule's numbers without leading zeros.
    ///
    /// `None` for anything else, which is left to jiff as written: a name of fewer than three
    /// letters, a minute or second past 59, an empty field after a `:`, a signed rule time, or a
    /// rule time of 168 hours or more. The two C libraries disagree on those (macOS applies a short
    /// name and refuses the rest; glibc refuses a short name and reads the rest), and POSIX
    /// requires a name of three or more characters.
    pub(super) fn canonical_posix(tz: &str) -> Option<alloc::string::String> {
        use alloc::string::String;
        fn digits(s: &str) -> Option<(u64, &str)> {
            let end = s.find(|c: char| !c.is_ascii_digit()).unwrap_or(s.len());
            if end == 0 {
                return None;
            }
            let value = s[..end].bytes().fold(0u64, |n, d| {
                n.saturating_mul(10).saturating_add(u64::from(d - b'0'))
            });
            Some((value, &s[end..]))
        }
        fn name<'a>(s: &'a str, out: &mut String) -> Option<&'a str> {
            if let Some(quoted) = s.strip_prefix('<') {
                let end = quoted.find('>')?;
                if end < 3 {
                    return None;
                }
                out.push_str(&s[..end + 2]);
                return Some(&quoted[end + 1..]);
            }
            let letters = s
                .find(|c: char| !c.is_ascii_alphabetic())
                .unwrap_or(s.len());
            if letters < 3 {
                return None;
            }
            out.push_str(&s[..letters]);
            Some(&s[letters..])
        }
        // `[+-]h[:m[:s]]`, hours at most `max_hours`; a rule time takes no sign.
        fn clock<'a>(
            s: &'a str,
            out: &mut String,
            max_hours: u64,
            signed: bool,
        ) -> Option<&'a str> {
            let mut rest = s;
            if let Some(sign) = rest.chars().next().filter(|c| matches!(c, '+' | '-')) {
                if !signed {
                    return None;
                }
                out.push(sign);
                rest = &rest[1..];
            }
            let (hours, after) = digits(rest)?;
            if hours > max_hours {
                return None;
            }
            out.push_str(&alloc::format!("{hours:02}"));
            rest = after;
            for _ in 0..2 {
                let Some(after_colon) = rest.strip_prefix(':') else {
                    break;
                };
                let (value, after) = digits(after_colon)?;
                if value > 59 {
                    return None;
                }
                out.push_str(&alloc::format!(":{value:02}"));
                rest = after;
            }
            Some(rest)
        }
        // `Jn`, `n` or `Mm.w.d`, then an optional `/time`.
        fn transition<'a>(s: &'a str, out: &mut String) -> Option<&'a str> {
            let mut rest = s;
            if let Some(after) = rest.strip_prefix('J') {
                let (day, after) = digits(after)?;
                if !(1..=365).contains(&day) {
                    return None;
                }
                out.push_str(&alloc::format!("J{day}"));
                rest = after;
            } else if let Some(after) = rest.strip_prefix('M') {
                let (month, after) = digits(after)?;
                let (week, after) = digits(after.strip_prefix('.')?)?;
                let (weekday, after) = digits(after.strip_prefix('.')?)?;
                if !(1..=12).contains(&month) || !(1..=5).contains(&week) || weekday > 6 {
                    return None;
                }
                out.push_str(&alloc::format!("M{month}.{week}.{weekday}"));
                rest = after;
            } else {
                let (day, after) = digits(rest)?;
                if day > 365 {
                    return None;
                }
                out.push_str(&alloc::format!("{day}"));
                rest = after;
            }
            if let Some(after) = rest.strip_prefix('/') {
                out.push('/');
                rest = clock(after, out, 167, false)?;
            }
            Some(rest)
        }
        let mut out = String::new();
        let mut rest = clock(name(tz, &mut out)?, &mut out, 24, true)?;
        if rest.is_empty() {
            return Some(out);
        }
        rest = name(rest, &mut out)?;
        if !rest.is_empty() && !rest.starts_with(',') {
            rest = clock(rest, &mut out, 24, true)?;
        }
        if rest.is_empty() {
            return Some(out);
        }
        out.push(',');
        rest = transition(rest.strip_prefix(',')?, &mut out)?;
        out.push(',');
        rest = transition(rest.strip_prefix(',')?, &mut out)?;
        rest.is_empty().then_some(out)
    }

    /// Whether `tz` is `std offset dst [offset]` with no `,rule` after it
    /// (`EST5EDT`, `CET-1CEST`, `<-03>3<-02>`), the form POSIX leaves without a
    /// rule. A name is three or more letters or a `<...>` quoted name; an
    /// offset is `[+-]hh[:mm[:ss]]`.
    pub(super) fn is_rule_less_posix(tz: &str) -> bool {
        fn name(s: &str) -> Option<&str> {
            if let Some(quoted) = s.strip_prefix('<') {
                let end = quoted.find('>')?;
                return Some(&quoted[end + 1..]);
            }
            let letters = s
                .find(|c: char| !c.is_ascii_alphabetic())
                .unwrap_or(s.len());
            (letters >= 3).then(|| &s[letters..])
        }
        fn number(s: &str) -> Option<&str> {
            let digits = s.find(|c: char| !c.is_ascii_digit()).unwrap_or(s.len());
            (1..=2).contains(&digits).then(|| &s[digits..])
        }
        fn offset(s: &str) -> Option<&str> {
            let mut rest = number(s.strip_prefix(['+', '-']).unwrap_or(s))?;
            for _ in 0..2 {
                match rest.strip_prefix(':') {
                    Some(after) => rest = number(after)?,
                    None => break,
                }
            }
            Some(rest)
        }
        let Some(after_dst_name) = name(tz).and_then(offset).and_then(name) else {
            return false;
        };
        after_dst_name.is_empty() || offset(after_dst_name).is_some_and(str::is_empty)
    }

    #[cfg(test)]
    mod tests {
        use super::{
            canonical_posix, from_go_tz, from_tz, is_rule_less_posix, is_unknown, offset_in,
            tzname_in, wall_clock_in, with_default_rule, zone_in, TimeZone,
        };

        /// New York's rule as a POSIX string: needs no tz database on the
        /// machine running the test.
        fn new_york() -> TimeZone {
            TimeZone::posix("EST5EDT,M3.2.0,M11.1.0").unwrap()
        }

        /// #10290: a name Go may still find is not unknown, whatever jiff's list says.
        #[test]
        fn a_zone_is_unknown_only_where_go_cannot_find_it_either_10290() {
            for name in [
                "",
                "UTC",
                "./UTC",
                "UTC/",
                "Etc//UTC",
                "Etc/./UTC",
                "posix/UTC",
                "right/Nope",
            ] {
                assert!(!is_unknown(name), "{name}");
            }
            let has_database = !jiff::tz::db().is_definitively_empty();
            for name in ["Nope/X", "EST5", " UTC", "Z"] {
                assert_eq!(is_unknown(name), has_database, "{name}");
            }
        }

        /// #5754: `tzname` holds a zone's latest standard and daylight-time names, and a zone
        /// with no daylight time has none of the second kind.
        #[test]
        fn tzname_is_the_latest_standard_and_daylight_name() {
            let names = |tz: &TimeZone| tzname_in(tz).map(Option::unwrap_or_default);
            assert_eq!(names(&new_york()), ["EST", "EDT"]);
            assert_eq!(names(&TimeZone::posix("XYZ3").unwrap()), ["XYZ", ""]);
            assert_eq!(names(&TimeZone::UTC), ["UTC", ""]);
        }

        #[test]
        fn offset_and_abbreviation_are_those_in_effect_at_the_instant() {
            let ny = new_york();
            // 2024-01-11 19:06:40Z and 2024-07-03 09:46:40Z.
            assert_eq!(offset_in(&ny, 1_705_000_000), -5 * 3600);
            assert_eq!(offset_in(&ny, 1_720_000_000), -4 * 3600);
            let winter = zone_in(&ny, 1_705_000_000);
            assert_eq!((winter.offset_secs, winter.name.as_str()), (-18_000, "EST"));
            let summer = zone_in(&ny, 1_720_000_000);
            assert_eq!((summer.offset_secs, summer.name.as_str()), (-14_400, "EDT"));
            // Either side of the 2024 spring-forward (07:00Z) and fall-back (06:00Z).
            assert_eq!(offset_in(&ny, 1_710_053_999), -5 * 3600);
            assert_eq!(offset_in(&ny, 1_710_054_000), -4 * 3600);
            assert_eq!(offset_in(&ny, 1_730_613_599), -4 * 3600);
            assert_eq!(offset_in(&ny, 1_730_613_600), -5 * 3600);
        }

        #[test]
        fn an_instant_past_the_calendar_keeps_the_zones_rule() {
            let ny = new_york();
            // 1e12 s is 33658-09-27 and 100 days on is January 33659: the US rule
            // still puts New York on daylight time in the first and standard
            // time in the second, as libc does.
            assert_eq!(offset_in(&ny, 1_000_000_000_000), -4 * 3600);
            assert_eq!(offset_in(&ny, 1_000_000_000_000 + 100 * 86_400), -5 * 3600);
            // Folding by whole 400-year cycles lands on the same position in the
            // calendar, so it is the same answer as the folded instant gives.
            let cycle = 146_097 * 86_400;
            assert_eq!(
                offset_in(&ny, 1_000_000_000_000),
                offset_in(&ny, 1_000_000_000_000 - 60 * cycle)
            );
            // Before the calendar: the earliest instant's offset.
            assert_eq!(
                offset_in(&ny, -1_000_000_000_000_000),
                offset_in(&ny, jiff::Timestamp::MIN.as_second())
            );
        }

        #[test]
        fn an_instant_past_either_end_of_the_calendar_does_not_panic() {
            let ny = new_york();
            for secs in [
                i64::MIN,
                i64::MAX,
                -1_000_000_000_000_000,
                1_000_000_000_000_000,
            ] {
                let _ = offset_in(&ny, secs);
                let _ = zone_in(&ny, secs);
            }
        }

        #[test]
        fn a_wall_clock_reading_is_resolved_the_way_mktime_would() {
            let ny = new_york();
            let at = |y, mo, d, h, mi, s| {
                let zone = wall_clock_in(&ny, y, mo, d, h, mi, s);
                (zone.offset_secs, zone.name)
            };
            assert_eq!(at(2024, 1, 11, 14, 6, 40), (-18_000, "EST".into()));
            assert_eq!(at(2024, 7, 3, 5, 46, 40), (-14_400, "EDT".into()));
            // 02:30 on 2024-03-10 never happened: the later reading, daylight time.
            assert_eq!(at(2024, 3, 10, 2, 30, 0), (-14_400, "EDT".into()));
            // 01:30 on 2024-11-03 happened twice: the earlier reading, daylight time.
            assert_eq!(at(2024, 11, 3, 1, 30, 0), (-14_400, "EDT".into()));
            // Fields are normalised: month 13 is January 2025, hour 25 is 01:00 next
            // day, day 0 is the last day of the previous month.
            assert_eq!(at(2024, 13, 1, 0, 0, 0), (-18_000, "EST".into()));
            assert_eq!(at(2024, 7, 3, 25, 0, 0), (-14_400, "EDT".into()));
            assert_eq!(at(2024, 8, 0, 12, 0, 0), (-14_400, "EDT".into()));
        }

        #[test]
        fn a_wall_clock_reading_that_cannot_be_placed_uses_the_zone_at_the_epoch() {
            let ny = new_york();
            for (year, month) in [
                (i64::MAX, 1),
                (2024, i64::MAX),
                (2024, i64::MIN),
                (1_000_000, 1),
            ] {
                let zone = wall_clock_in(&ny, year, month, 1, 0, 0, 0);
                assert_eq!((zone.offset_secs, zone.name.as_str()), (-18_000, "EST"));
            }
            // A day or an hour too large for a span, not just a month.
            let zone = wall_clock_in(&ny, 2024, 7, i64::MAX, 0, 0, 0);
            assert_eq!(zone.offset_secs, -18_000);
        }

        #[test]
        fn a_posix_string_is_respelled_with_two_digit_fields_7783() {
            for (tz, want) in [
                ("XYZ5:30:5", Some("XYZ05:30:05")),
                ("XYZ005", Some("XYZ05")),
                ("XYZ+005:00", Some("XYZ+05:00")),
                ("XYZ5:030", Some("XYZ05:30")),
                ("<+05>-5", Some("<+05>-05")),
                (
                    "EST5EDT4:5,M3.2.0,M11.1.0",
                    Some("EST05EDT04:05,M3.2.0,M11.1.0"),
                ),
                (
                    "EST5EDT,M03.02.00/2:3,J060/167",
                    Some("EST05EDT,M3.2.0/02:03,J60/167"),
                ),
                ("EST5EDT,60/1:5,300", Some("EST05EDT,60/01:05,300")),
                ("CET-1CEST", Some("CET-01CEST")),
                // Left to jiff as written: the C libraries disagree, or the string is no POSIX one.
                ("XY5", None),
                ("<AB>-5", None),
                ("XYZ5D", None),
                ("XYZ5:60", None),
                ("XYZ5:", None),
                ("XYZ:5", None),
                ("XYZ025", None),
                ("EST5EDT,M3.2.0/-1,M11.1.0", None),
                ("EST5EDT,M3.2.0/168,M11.1.0", None),
                ("EST5EDT,M13.2.0,M11.1.0", None),
                ("EST5EDT,J0,J300", None),
                ("EST5EDT,M3.2.0", None),
                ("Asia/Tokyo", None),
                ("", None),
            ] {
                assert_eq!(canonical_posix(tz).as_deref(), want, "{tz}");
            }
        }

        #[test]
        fn a_rule_less_posix_string_is_recognised() {
            for tz in [
                "EST5EDT",
                "PST8PDT",
                "CET-1CEST",
                "XYZ5XYD",
                "AAA-3:30BBB",
                "<-03>3<-02>",
                "EST5EDT4",
                "EST5:30EDT",
            ] {
                assert!(is_rule_less_posix(tz), "{tz}");
            }
            for tz in [
                "",
                "UTC",
                "EST5",
                "UTC-9",
                "Asia/Tokyo",
                "America/New_York",
                "Etc/GMT+5",
                "EST5EDT,M3.2.0,M11.1.0",
                "EST5EDT,J60,J300",
                "AB5CD",
                "EST5EDT4x",
                "EST123EDT",
                "5",
            ] {
                assert!(!is_rule_less_posix(tz), "{tz}");
            }
        }

        /// #7618: Go reads `TZ` as a zone file or else UTC: no POSIX string, whether it comes
        /// with a rule or not, and a file of such a name is still the file.
        #[test]
        fn go_reads_a_tz_as_a_zone_file_or_utc_7618() {
            use std::ffi::OsStr;
            let system = std::path::Path::new("/usr/share/zoneinfo");
            let Ok(tokyo) = std::fs::read(system.join("Asia/Tokyo")) else {
                return;
            };
            let dir = tempfile::tempdir().expect("tempdir");
            std::fs::create_dir(dir.path().join("Asia")).expect("created");
            std::fs::write(dir.path().join("Asia/Tokyo"), &tokyo).expect("written");
            std::fs::write(dir.path().join("XYZ+3"), &tokyo).expect("written");
            // `UTC` is UTC before any file of that name is looked for.
            std::fs::write(dir.path().join("UTC"), &tokyo).expect("written");
            // The zones are found in the second directory, past one that has none.
            let empty = tempfile::tempdir().expect("tempdir");
            let dirs = [empty.path().as_os_str(), dir.path().as_os_str()];
            let at = |tz: &str| {
                let zone = zone_in(&from_go_tz(OsStr::new(tz), &dirs), 1_700_000_000);
                (zone.offset_secs, zone.name)
            };
            let jst = (9 * 3600, "JST".to_string());
            for tz in ["Asia/Tokyo", ":Asia/Tokyo", "Asia//Tokyo", "XYZ+3"] {
                assert_eq!(at(tz), jst, "{tz}");
            }
            let path = dir.path().join("Asia/Tokyo");
            assert_eq!(at(path.to_str().expect("a UTF-8 path")), jst);
            for tz in [
                "",
                ":",
                "UTC",
                ":UTC",
                "JST-9",
                ":JST-9",
                "<+09>-9",
                "EST5EDT4",
                "Asia",
                "Nowhere/City",
                "::Asia/Tokyo",
            ] {
                assert_eq!(at(tz), (0, "UTC".to_string()), "{tz}");
            }
        }

        /// #7486: `TZ` is a tz file under the zoneinfo directory (or at a path) before it is a POSIX
        /// string, as libc's `tzset` reads it, with the path the file system resolves: a doubled
        /// slash or a `.` step opens the same file, one leading `:` is dropped, and a name no file
        /// has, or a file that is not TZif, is read as a POSIX string or else is UTC. The zones are
        /// copies of the machine's own, so the case is skipped where it has none.
        #[test]
        fn a_tz_is_a_tz_file_before_it_is_a_posix_string_7486() {
            use std::ffi::OsStr;
            let system = std::path::Path::new("/usr/share/zoneinfo");
            let (Ok(tokyo), Ok(new_york)) = (
                std::fs::read(system.join("Asia/Tokyo")),
                std::fs::read(system.join("America/New_York")),
            ) else {
                return;
            };
            let dir = tempfile::tempdir().expect("tempdir");
            std::fs::create_dir(dir.path().join("Asia")).expect("created");
            std::fs::write(dir.path().join("Asia/Tokyo"), &tokyo).expect("written");
            // A file of a POSIX string's name is the file, not the string.
            std::fs::write(dir.path().join("JST-9"), &new_york).expect("written");
            std::fs::write(
                dir.path().join("zone.tab"),
                "JP\t+353916+1394441\tAsia/Tokyo\n",
            )
            .expect("written");
            let root = dir.path().as_os_str();
            let at = |tz: &str| {
                let zone = zone_in(&from_tz(OsStr::new(tz), root), 1_700_000_000);
                (zone.offset_secs, zone.name)
            };
            let jst = (9 * 3600, "JST".to_string());
            for tz in [
                "Asia/Tokyo",
                ":Asia/Tokyo",
                "Asia//Tokyo",
                "Asia/./Tokyo",
                "./Asia/Tokyo",
            ] {
                assert_eq!(at(tz), jst, "{tz}");
            }
            let path = dir.path().join("Asia/Tokyo");
            let elsewhere = tempfile::tempdir().expect("tempdir");
            let tz = path.to_str().expect("a UTF-8 path");
            assert_eq!(
                zone_in(
                    &from_tz(OsStr::new(tz), elsewhere.path().as_os_str()),
                    1_700_000_000
                )
                .offset_secs,
                jst.0
            );
            assert_eq!(at("JST-9"), (-5 * 3600, "EST".to_string()));
            // No file: the POSIX string, with the US rule when it has none.
            assert_eq!(at("KST-9"), (9 * 3600, "KST".to_string()));
            assert_eq!(
                zone_in(&from_tz(OsStr::new("XYZ5XYD"), root), 1_720_000_000).name,
                "XYD"
            );
            // Neither: UTC.
            for tz in ["", ":", "Asia/Osaka", "zone.tab", "Asia", "::Asia/Tokyo"] {
                assert_eq!(at(tz).0, 0, "{tz}");
            }
            // Apple's libc never reads a `:`-prefixed `TZ` as a POSIX string; glibc does.
            let colon = at(":KST-9").0;
            assert_eq!(
                colon,
                if cfg!(target_vendor = "apple") {
                    0
                } else {
                    9 * 3600
                }
            );
        }

        #[test]
        fn the_default_rule_applies_only_to_a_rule_less_string_with_no_tz_file() {
            // No such tz file: the US rule.
            let zone = with_default_rule("XYZ5XYD").expect("rule-less, no tz file");
            assert_eq!(offset_in(&zone, 1_705_000_000), -5 * 3600);
            assert_eq!(offset_in(&zone, 1_720_000_000), -4 * 3600);
            assert_eq!(zone_in(&zone, 1_720_000_000).name, "XYD");
            // Left to jiff: no daylight time, an explicit rule, an IANA name.
            for tz in ["UTC-9", "EST5", "EST5EDT,M3.2.0,M11.1.0", "Asia/Tokyo"] {
                assert!(with_default_rule(tz).is_none(), "{tz}");
            }
        }
    }
}

/// A POSIX `TZ` offset string (`EST5EDT`, `UTC-9`) read at the instant of the
/// call: a fixed offset and the standard-time abbreviation, whatever the
/// timestamp. An IANA zone name or an unset `TZ` is not understood and is UTC.
/// Also what Windows keeps when `local-zone` is on.
#[cfg(all(feature = "std", not(all(feature = "local-zone", not(windows)))))]
mod backend_posix {
    use super::LocalZone;
    use alloc::string::String;
    use alloc::vec::Vec;

    pub(super) fn offset_at(_utc_secs: i64) -> i64 {
        current().offset_secs
    }

    pub(super) fn at_instant(_utc_secs: i64) -> LocalZone {
        current()
    }

    pub(super) fn zone_at(_utc_secs: i64) -> LocalZone {
        current()
    }

    /// Go reads no POSIX string, the one thing this backend reads (#7618).
    pub(super) fn go_local_at(_utc_secs: i64) -> LocalZone {
        LocalZone::utc()
    }

    pub(super) fn named_at(_name: &str, _utc_secs: i64) -> Option<LocalZone> {
        None
    }

    pub(super) fn is_unknown(_name: &str) -> bool {
        false
    }

    pub(super) fn for_wall_clock(
        _year: i64,
        _month: i64,
        _day: i64,
        _hour: i64,
        _minute: i64,
        _second: i64,
    ) -> LocalZone {
        current()
    }

    /// A fixed offset has one name, its standard one.
    pub(super) fn tzname() -> [Option<String>; 2] {
        [Some(current().name), None]
    }

    fn current() -> LocalZone {
        if let Ok(tz) = std::env::var("TZ") {
            if let Some(offset_secs) = parse_simple_tz_offset(&tz) {
                let name: String = tz.chars().take_while(char::is_ascii_alphabetic).collect();
                return LocalZone {
                    offset_secs,
                    name: if name.is_empty() {
                        String::from("UTC")
                    } else {
                        name
                    },
                };
            }
        }
        LocalZone::utc()
    }

    /// Parse a simple TZ offset like "EST5" or "PST8" and return offset in seconds
    pub(super) fn parse_simple_tz_offset(tz: &str) -> Option<i64> {
        // Skip the timezone name (letters)
        let offset_start = tz.find(|c: char| c.is_ascii_digit() || c == '-' || c == '+')?;
        let offset_part = &tz[offset_start..];

        // Find where the offset ends (at DST name or end of string)
        let offset_end = offset_part
            .find(|c: char| c.is_ascii_alphabetic())
            .unwrap_or(offset_part.len());
        let offset_str = &offset_part[..offset_end];

        // Parse the offset (hours, optionally minutes)
        let negative = offset_str.starts_with('-');
        let offset_str = offset_str.trim_start_matches(['+', '-']);

        let parts: Vec<&str> = offset_str.split(':').collect();
        let hours: i64 = parts.first()?.parse().ok()?;
        let minutes: i64 = parts.get(1).and_then(|s| s.parse().ok()).unwrap_or(0);

        // TZ offset is positive for west of UTC, but we want seconds to add.
        // `hours`/`minutes` are parsed straight out of the `TZ` env var with no
        // bound (#894) — checked throughout so a malformed/adversarial `TZ`
        // falls back to the existing `None` -> UTC path instead of panicking.
        let hour_secs = hours.checked_mul(3600)?;
        let minute_secs = minutes.checked_mul(60)?;
        let offset_secs = hour_secs
            .checked_add(minute_secs)?
            .checked_mul(if negative { 1 } else { -1 })?;
        Some(offset_secs)
    }

    #[cfg(test)]
    mod tests {
        use super::parse_simple_tz_offset;

        #[test]
        fn test_parse_simple_tz_offset_errors_gracefully_on_overflow_894() {
            // #894: `hours * 3600`/`minutes * 60`/the final sign multiply were
            // unchecked, panicking on a malformed/adversarial `TZ` env var
            // (reachable independently of the timestamp being converted, since
            // `TZ` parsing happens before any timestamp arithmetic runs). Tested
            // directly against the private helper rather than through the `TZ`
            // env var + `localtime` builtin, since mutating process-global env
            // vars in a parallel test binary is inherently racy.
            assert_eq!(parse_simple_tz_offset("EST9999999999999999"), None); // hours overflow
            assert_eq!(parse_simple_tz_offset("EST-9999999999999999"), None); // hours overflow, negative
            assert_eq!(
                parse_simple_tz_offset("EST1:999999999999999999"),
                None // minutes overflow (hours alone is in range)
            );

            // Normal input still resolves correctly (positive TZ = west of UTC
            // = negative offset applied, per this function's own doc comment).
            assert_eq!(parse_simple_tz_offset("EST5EDT"), Some(-5 * 3600));
            assert_eq!(parse_simple_tz_offset("EST-5EDT"), Some(5 * 3600));
        }
    }
}
