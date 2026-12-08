//! The date string parser mongod uses.
//!
//! mongod parses a date string with a vendored copy of PHP's `timelib`
//! (MongoDB's `src/third_party/timelib`): a re2c grammar whose actions
//! collect the fields of a date and collect the diagnostics mongod prints.
//! This module is that grammar, ported: the same rules in the same order,
//! the same longest match, the same tie-break and the same wording.
//!
//! The reference is `target/probe-scratch/mongo-timelib-parse_date.re` (the
//! grammar and its actions), `target/probe-scratch/mongo-date_time_support.cpp`
//! (the message mongod assembles) and
//! `target/probe-scratch/mongo-timelib-timelib.h` (the error codes).
//!
//! Two properties of the grammar decide what mongod answers, so they are
//! spelled out here:
//!
//! * re2c matches a literal in single quotes case-insensitively and a
//!   literal in double quotes case-sensitively. The month names therefore
//!   accept "JAN", while "GMT+1" is a zone correction and "gmt+1" is not.
//! * the longest match wins and, on a tie, the rule listed earlier wins.
//!   "2026.01.02" is a date and a time ("01.02"), not a date.

use chrono::NaiveDate;

use crate::zone_abbreviations::ZONE_ABBREVIATIONS;

/// The value a field holds when the string did not carry it.
const UNSET: i64 = -9_999_999;

/// The code mongod gives every date string refusal.
pub const CONVERSION_FAILURE: i32 = 241;

/// mongod's own refusal of a date string.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DateParseError {
    /// The message mongod prints.
    pub message: String,
    /// The code mongod gives it.
    pub code: i32,
}

impl std::fmt::Display for DateParseError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for DateParseError {}

/// A date string mongod accepted.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ParsedDate {
    /// Milliseconds since the epoch, UTC.
    pub millis: i64,
    /// The wall-clock fields the string carried, as milliseconds since the
    /// epoch read as UTC: what a `timezone` operand applies to.
    pub local_millis: i64,
    /// The zone the string carried, in minutes east of UTC, if it carried one.
    pub zone_minutes: Option<i32>,
}

/// Parse a date string the way mongod does: the value it answers, or the
/// refusal it words in its own way.
pub fn parse_date_string(s: &str) -> Result<i64, DateParseError> {
    parse(s).map(|d| d.millis).map_err(Failure::into_error)
}

/// Parse a date string, keeping the wall-clock fields and the zone it
/// carried: `$dateFromString` needs them for its `timezone` operand.
pub fn parse_date_string_fields(s: &str) -> Result<ParsedDate, DateParseError> {
    parse(s).map_err(Failure::into_error)
}

/// The two shapes of mongod's refusal.
enum Failure {
    /// "Error parsing date string '...'; <pos>: <message> '<char>'".
    Parse(String),
    /// "an incomplete date/time string has been found, with elements missing: ...".
    Incomplete(String),
}

impl Failure {
    fn into_error(self) -> DateParseError {
        let message = match self {
            Failure::Parse(m) | Failure::Incomplete(m) => m,
        };
        DateParseError {
            message,
            code: CONVERSION_FAILURE,
        }
    }
}

/// Parse a date string into the value mongod answers.
fn parse(input: &str) -> Result<ParsedDate, Failure> {
    let trimmed = trim(input);
    if trimmed.is_empty() {
        return Err(Failure::Parse(format!(
            "Error parsing date string '{input}'; 0: Empty string '\u{0}'"
        )));
    }
    // The grammar scans a copy of the string that ends in a NUL: the rules
    // that need the end of the input ("the meridian", "a date without a
    // year") match that NUL, and the diagnostics mongod prints after the
    // scan carry its position.
    let mut text = trimmed.as_bytes().to_vec();
    text.push(0);
    let mut scanner = Scanner {
        text: &text,
        pos: 0,
        time: Time::new(),
        errors: Vec::new(),
        warnings: Vec::new(),
    };
    scanner.scan();

    // The grammar checks the date and the time it parsed once the scan is
    // over, and reports a date or a time that is not a real one.
    if scanner.time.have_time > 0 && !valid_time(scanner.time.h, scanner.time.i, scanner.time.s) {
        scanner.add_warning(trimmed.len() + 1, '\0', "The parsed time was invalid");
    }
    if scanner.time.have_date && !valid_date(scanner.time.y, scanner.time.m, scanner.time.d) {
        scanner.add_warning(trimmed.len() + 1, '\0', "The parsed date was invalid");
    }

    if !scanner.errors.is_empty() || !scanner.warnings.is_empty() {
        return Err(Failure::Parse(scanner.diagnostics(input)));
    }
    let time = scanner.time;
    // mongod fills a wholly missing time with midnight.
    let (h, i, s) = if time.h == UNSET && time.i == UNSET && time.s == UNSET {
        (0, 0, 0)
    } else {
        (time.h, time.i, time.s)
    };
    if time.y == UNSET
        || time.m == UNSET
        || time.d == UNSET
        || h == UNSET
        || i == UNSET
        || s == UNSET
    {
        return Err(Failure::Incomplete(format!(
            "an incomplete date/time string has been found, with elements missing: \"{input}\""
        )));
    }
    Ok(compute(&time, h, i, s))
}

/// The leading and trailing whitespace mongod trims off the string.
fn trim(input: &str) -> &str {
    input.trim_matches(|c: char| c.is_ascii_whitespace())
}

/// The value the parsed fields carry.
fn compute(time: &Time, h: i64, i: i64, s: i64) -> ParsedDate {
    // The relative day offset of an ISO week date, and the weekday a
    // relative weekday asks for.
    let year = time.y + time.rel_y;
    let months = (year * 12 + (time.m - 1)) + time.rel_m;
    let year = months.div_euclid(12);
    let month = months.rem_euclid(12) + 1;
    let mut days = days_from_civil(year, month, time.d) + time.rel_d;
    if time.have_weekday_relative {
        let current = weekday_from_days(days);
        let offset = (time.weekday - current).rem_euclid(7);
        days += offset;
    }
    let seconds =
        days * 86_400 + h * 3_600 + i * 60 + s + time.rel_s + time.rel_h * 3_600 + time.rel_i * 60;
    let millis = seconds * 1_000 + (time.us + time.rel_us) / 1_000;
    let local_millis =
        (days * 86_400 + h * 3_600 + i * 60 + s) * 1_000 + (time.us + time.rel_us) / 1_000;
    let zone_minutes = if time.have_zone > 0 {
        Some((time.z / 60) as i32)
    } else {
        None
    };
    ParsedDate {
        millis: millis - time.z * 1_000,
        local_millis,
        zone_minutes,
    }
}

/// True when the time is a real time of a day.
fn valid_time(h: i64, i: i64, s: i64) -> bool {
    (0..=23).contains(&h) && (0..=59).contains(&i) && (0..=59).contains(&s)
}

/// True when the date is a real date. The year is not checked: a string
/// without one is not a real date either, but the grammar reports the
/// missing elements instead.
fn valid_date(y: i64, m: i64, d: i64) -> bool {
    if !(1..=12).contains(&m) || d < 1 {
        return false;
    }
    let mut days = [31, 28, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31][(m - 1) as usize];
    if m == 2 && is_leap_year(y) {
        days = 29;
    }
    d <= days
}

/// True when the year is a leap year.
fn is_leap_year(y: i64) -> bool {
    y.rem_euclid(4) == 0 && (y.rem_euclid(100) != 0 || y.rem_euclid(400) == 0)
}

/// The days between the epoch and a civil date.
fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    match NaiveDate::from_ymd_opt(y as i32, m as u32, d as u32) {
        Some(date) => date
            .signed_duration_since(NaiveDate::from_ymd_opt(1970, 1, 1).unwrap())
            .num_days(),
        None => 0,
    }
}

/// The weekday of a number of days after the epoch, Sunday = 0.
fn weekday_from_days(days: i64) -> i64 {
    (days + 4).rem_euclid(7)
}

// ---------------------------------------------------------------------------
// The scanner
// ---------------------------------------------------------------------------

/// A diagnostic the grammar collects: where it happened, which character it
/// was and what it says.
#[derive(Clone, Debug)]
struct Diagnostic {
    position: usize,
    character: char,
    message: &'static str,
}

/// The fields the grammar collects.
#[derive(Clone, Copy)]
struct Time {
    y: i64,
    m: i64,
    d: i64,
    h: i64,
    i: i64,
    s: i64,
    us: i64,
    /// The number of times a time was found: the grammar counts them.
    have_time: u32,
    have_date: bool,
    have_zone: u32,
    /// The relative fields of a relative date.
    rel_y: i64,
    rel_m: i64,
    rel_d: i64,
    rel_h: i64,
    rel_i: i64,
    rel_s: i64,
    rel_us: i64,
    have_relative: bool,
    have_weekday_relative: bool,
    /// The weekday a relative weekday asks for, Sunday = 0.
    weekday: i64,
    /// The zone the string carried, in seconds east of UTC.
    z: i64,
}

impl Time {
    fn new() -> Time {
        Time {
            y: UNSET,
            m: UNSET,
            d: UNSET,
            h: UNSET,
            i: UNSET,
            s: UNSET,
            us: 0,
            have_time: 0,
            have_date: false,
            have_zone: 0,
            rel_y: 0,
            rel_m: 0,
            rel_d: 0,
            rel_h: 0,
            rel_i: 0,
            rel_s: 0,
            rel_us: 0,
            have_relative: false,
            have_weekday_relative: false,
            weekday: 0,
            z: 0,
        }
    }
}

/// The scanner over the string.
struct Scanner<'a> {
    text: &'a [u8],
    pos: usize,
    time: Time,
    errors: Vec<Diagnostic>,
    warnings: Vec<Diagnostic>,
}

// ---------------------------------------------------------------------------
// The grammar
// ---------------------------------------------------------------------------

/// The rules of the grammar, in the order the grammar lists them: the longest
/// match wins and, on a tie, the rule listed earlier wins.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Rule {
    Yesterday,
    Now,
    Noon,
    MidnightOrToday,
    Tomorrow,
    Timestamp,
    TimestampMs,
    FirstDayOf,
    LastDayOf,
    BackOf,
    FrontOf,
    WeekdayOf,
    TimeTiny12,
    TimeShort12,
    TimeLong12,
    MssqlTime,
    Time24,
    GnuNoColon,
    Iso8601NoColon,
    AmericanShort,
    American,
    Iso8601Date4,
    Iso8601DateSlash,
    DateSlash,
    Iso8601Date2,
    Iso8601DateX,
    GnuDateShorter,
    GnuDateShort,
    DateFull,
    PointedDate4,
    PointedDate2,
    DateNoDay,
    DateNoDayRev,
    DateTextual,
    DateNoYear,
    DateNoYearRev,
    DateNoColon,
    XmlRpc,
    PgYDotD,
    IsoWeekDay,
    IsoWeek,
    PgTextShort,
    PgTextReverse,
    Clf,
    Year4,
    Ago,
    DayText,
    RelativeTextWeek,
    RelativeText,
    MonthText,
    Tz,
    DateShortWithTimeShort12,
    DateShortWithTimeLong12,
    DateShortWithTimeShort,
    DateShortWithTimeLong,
    DateShortWithTimeLongTz,
    Relative,
    DotOrComma,
    Space,
    Nul,
    Any,
}

const RULES: &[Rule] = &[
    Rule::Yesterday,
    Rule::Now,
    Rule::Noon,
    Rule::MidnightOrToday,
    Rule::Tomorrow,
    Rule::Timestamp,
    Rule::TimestampMs,
    Rule::FirstDayOf,
    Rule::LastDayOf,
    Rule::BackOf,
    Rule::FrontOf,
    Rule::WeekdayOf,
    Rule::TimeTiny12,
    Rule::TimeShort12,
    Rule::TimeLong12,
    Rule::MssqlTime,
    Rule::Time24,
    Rule::GnuNoColon,
    Rule::Iso8601NoColon,
    Rule::AmericanShort,
    Rule::American,
    Rule::Iso8601Date4,
    Rule::Iso8601DateSlash,
    Rule::DateSlash,
    Rule::Iso8601Date2,
    Rule::Iso8601DateX,
    Rule::GnuDateShorter,
    Rule::GnuDateShort,
    Rule::DateFull,
    Rule::PointedDate4,
    Rule::PointedDate2,
    Rule::DateNoDay,
    Rule::DateNoDayRev,
    Rule::DateTextual,
    Rule::DateNoYear,
    Rule::DateNoYearRev,
    Rule::DateNoColon,
    Rule::XmlRpc,
    Rule::PgYDotD,
    Rule::IsoWeekDay,
    Rule::IsoWeek,
    Rule::PgTextShort,
    Rule::PgTextReverse,
    Rule::Clf,
    Rule::Year4,
    Rule::Ago,
    Rule::DayText,
    Rule::RelativeTextWeek,
    Rule::RelativeText,
    Rule::MonthText,
    Rule::Tz,
    Rule::DateShortWithTimeShort12,
    Rule::DateShortWithTimeLong12,
    Rule::DateShortWithTimeShort,
    Rule::DateShortWithTimeLong,
    Rule::DateShortWithTimeLongTz,
    Rule::Relative,
    Rule::DotOrComma,
    Rule::Space,
    Rule::Nul,
    Rule::Any,
];

// ---- the primitives of the grammar ----------------------------------------

/// A literal in single quotes: re2c matches those case-insensitively.
fn lit_ci(text: &[u8], pos: usize, lit: &str) -> Option<usize> {
    let bytes = lit.as_bytes();
    if pos + bytes.len() > text.len() {
        return None;
    }
    for (i, &c) in bytes.iter().enumerate() {
        if !text[pos + i].eq_ignore_ascii_case(&c) {
            return None;
        }
    }
    Some(pos + bytes.len())
}

/// A literal in double quotes: re2c matches those case-sensitively.
fn lit_cs(text: &[u8], pos: usize, lit: &str) -> Option<usize> {
    let bytes = lit.as_bytes();
    if pos + bytes.len() > text.len() {
        return None;
    }
    if &text[pos..pos + bytes.len()] != bytes {
        return None;
    }
    Some(pos + bytes.len())
}

/// One digit of the class `lo..=hi`.
fn digit_class(text: &[u8], pos: usize, lo: u8, hi: u8) -> Option<usize> {
    match text.get(pos) {
        Some(&b) if b >= lo && b <= hi => Some(pos + 1),
        _ => None,
    }
}

/// `[0-9]{min,max}`.
fn digits(text: &[u8], pos: usize, min: usize, max: usize) -> Option<usize> {
    let mut end = pos;
    while end < text.len() && text[end].is_ascii_digit() && end - pos < max {
        end += 1;
    }
    if end - pos >= min {
        Some(end)
    } else {
        None
    }
}

/// The longer of two matches.
fn longer(a: Option<usize>, b: Option<usize>) -> Option<usize> {
    match (a, b) {
        (Some(x), Some(y)) => Some(x.max(y)),
        (Some(x), None) => Some(x),
        (None, Some(y)) => Some(y),
        (None, None) => None,
    }
}

/// A repetition of the byte sequence `seq`.
fn repeat(text: &[u8], pos: usize, seq: &[u8]) -> Option<usize> {
    let mut end = pos;
    while text.len() >= end + seq.len() && &text[end..end + seq.len()] == seq {
        end += seq.len();
    }
    if end > pos {
        Some(end)
    } else {
        None
    }
}

/// One of the bytes.
fn one_of(text: &[u8], pos: usize, bytes: &[u8]) -> Option<usize> {
    match text.get(pos) {
        Some(&b) if bytes.contains(&b) => Some(pos + 1),
        _ => None,
    }
}

// ---- the sub-rules of the grammar -----------------------------------------

/// `hour24 = [01]?[0-9] | "2"[0-4]`
fn r_hour24(text: &[u8], pos: usize) -> Option<usize> {
    let mut best = None;
    if text.get(pos) == Some(&b'2') {
        best = digit_class(text, pos + 1, b'0', b'4');
    }
    if let Some(&b) = text.get(pos) {
        if b.is_ascii_digit() {
            let mut end = pos + 1;
            if (b == b'0' || b == b'1') && text.get(pos + 1).is_some_and(|&c| c.is_ascii_digit()) {
                end = pos + 2;
            }
            best = longer(best, Some(end));
        }
    }
    best
}

/// `hour24lz = [01][0-9] | "2"[0-4]`
fn r_hour24lz(text: &[u8], pos: usize) -> Option<usize> {
    match text.get(pos) {
        Some(b'0' | b'1') => digit_class(text, pos + 1, b'0', b'9'),
        Some(&b'2') => digit_class(text, pos + 1, b'0', b'4'),
        _ => None,
    }
}

/// `hour12 = "0"?[1-9] | "1"[0-2]`
fn r_hour12(text: &[u8], pos: usize) -> Option<usize> {
    let mut best = None;
    if text.get(pos) == Some(&b'1') {
        best = digit_class(text, pos + 1, b'0', b'2');
    }
    let mut end = None;
    match text.get(pos) {
        Some(&b'0') => end = digit_class(text, pos + 1, b'1', b'9'),
        Some(&b) if (b'1'..=b'9').contains(&b) => end = Some(pos + 1),
        _ => {}
    }
    longer(best, end)
}

/// `minute = [0-5]?[0-9]`
fn r_minute(text: &[u8], pos: usize) -> Option<usize> {
    let &b = text.get(pos)?;
    if !b.is_ascii_digit() {
        return None;
    }
    if (b'0'..=b'5').contains(&b) {
        if let Some(end) = digit_class(text, pos + 1, b'0', b'9') {
            return Some(end);
        }
    }
    Some(pos + 1)
}

/// `minutelz = [0-5][0-9]`
fn r_minutelz(text: &[u8], pos: usize) -> Option<usize> {
    match text.get(pos) {
        Some(&b) if (b'0'..=b'5').contains(&b) => digit_class(text, pos + 1, b'0', b'9'),
        _ => None,
    }
}

/// `second = minute | "60"`
fn r_second(text: &[u8], pos: usize) -> Option<usize> {
    longer(r_minute(text, pos), lit_cs(text, pos, "60"))
}

/// `secondlz = minutelz | "60"`
fn r_secondlz(text: &[u8], pos: usize) -> Option<usize> {
    longer(r_minutelz(text, pos), lit_cs(text, pos, "60"))
}

/// `frac = "."[0-9]+`
fn r_frac(text: &[u8], pos: usize) -> Option<usize> {
    if text.get(pos) != Some(&b'.') {
        return None;
    }
    digits(text, pos + 1, 1, usize::MAX)
}

/// `space = [ \t]+ | nbsp+ | nnbsp+`
fn r_space(text: &[u8], pos: usize) -> Option<usize> {
    let mut end = pos;
    while matches!(text.get(end), Some(b' ') | Some(b'\t')) {
        end += 1;
    }
    let mut best = if end > pos { Some(end) } else { None };
    best = longer(best, repeat(text, pos, &[0xc2, 0xa0]));
    longer(best, repeat(text, pos, &[0xe2, 0x80, 0xaf]))
}

/// `meridian = ([AaPp]"."?[Mm]"."?)[\000\t ]`
fn r_meridian(text: &[u8], pos: usize) -> Option<usize> {
    let mut p = pos;
    match text.get(p) {
        Some(b'A' | b'a' | b'P' | b'p') => p += 1,
        _ => return None,
    }
    if text.get(p) == Some(&b'.') {
        p += 1;
    }
    match text.get(p) {
        Some(b'M' | b'm') => p += 1,
        _ => return None,
    }
    if text.get(p) == Some(&b'.') {
        p += 1;
    }
    match text.get(p) {
        Some(0) | Some(b'\t') | Some(b' ') => Some(p + 1),
        _ => None,
    }
}

/// `tz = "(\"?[A-Za-z]{1,6}"\")?" | [A-Z][a-z]+([_/-][A-Za-z]+)+`
fn r_tz(text: &[u8], pos: usize) -> Option<usize> {
    let mut best = None;
    let mut p = pos;
    if text.get(p) == Some(&b'(') {
        p += 1;
    }
    let letters = p;
    while p < text.len() && text[p].is_ascii_alphabetic() && p - letters < 6 {
        p += 1;
    }
    if p > letters {
        let mut end = p;
        if text.get(p) == Some(&b')') {
            end = p + 1;
        }
        best = Some(end);
    }
    longer(best, r_tz_id(text, pos))
}

/// `[A-Z][a-z]+([_/-][A-Za-z]+)+`
fn r_tz_id(text: &[u8], pos: usize) -> Option<usize> {
    match text.get(pos) {
        Some(&b) if b.is_ascii_uppercase() => {}
        _ => return None,
    }
    let mut p = pos + 1;
    let start = p;
    while p < text.len() && text[p].is_ascii_lowercase() {
        p += 1;
    }
    if p == start {
        return None;
    }
    loop {
        let sep = match text.get(p) {
            Some(b'_' | b'/' | b'-') => p,
            _ => return Some(p),
        };
        let mut q = sep + 1;
        while q < text.len() && text[q].is_ascii_alphabetic() {
            q += 1;
        }
        if q == sep + 1 {
            return Some(p);
        }
        p = q;
    }
}

/// `tzcorrection = "GMT"?[+-]((hour24(":"?minute)?)|(hour24lz minutelz secondlz)|(hour24lz ":" minutelz ":" secondlz))`
fn r_tzcorrection(text: &[u8], pos: usize) -> Option<usize> {
    let mut p = pos;
    if let Some(end) = lit_cs(text, p, "GMT") {
        p = end;
    }
    match text.get(p) {
        Some(b'+' | b'-') => p += 1,
        _ => return None,
    }
    let mut best = None;
    // hour24 (":"? minute)?
    if let Some(end) = r_hour24(text, p) {
        best = Some(end);
        let mut minute_at = end;
        if text.get(end) == Some(&b':') {
            minute_at = end + 1;
        }
        if let Some(end) = r_minute(text, minute_at) {
            best = Some(end.max(best.unwrap_or(end)));
        }
    }
    // hour24lz minutelz secondlz
    if let Some(a) = r_hour24lz(text, p) {
        if let Some(b) = r_minutelz(text, a) {
            if let Some(c) = r_secondlz(text, b) {
                best = longer(best, Some(c));
            }
        }
    }
    // hour24lz ":" minutelz ":" secondlz
    if let Some(a) = r_hour24lz(text, p) {
        if let Some(b) = one_of(text, a, b":") {
            if let Some(c) = r_minutelz(text, b) {
                if let Some(d) = one_of(text, c, b":") {
                    if let Some(e) = r_secondlz(text, d) {
                        best = longer(best, Some(e));
                    }
                }
            }
        }
    }
    best
}

/// `daysuf = "st" | "nd" | "rd" | "th"`
fn r_daysuf(text: &[u8], pos: usize) -> Option<usize> {
    for suf in ["st", "nd", "rd", "th"] {
        if let Some(end) = lit_cs(text, pos, suf) {
            return Some(end);
        }
    }
    None
}

/// `month = "0"?[0-9] | "1"[0-2]`
fn r_month(text: &[u8], pos: usize) -> Option<usize> {
    let mut best = None;
    if text.get(pos) == Some(&b'1') {
        best = digit_class(text, pos + 1, b'0', b'2');
    }
    if let Some(&b) = text.get(pos) {
        if b.is_ascii_digit() {
            let mut end = pos + 1;
            if b == b'0' && text.get(pos + 1).is_some_and(|&c| c.is_ascii_digit()) {
                end = pos + 2;
            }
            best = longer(best, Some(end));
        }
    }
    best
}

/// `monthlz = "0"[0-9] | "1"[0-2]`
fn r_monthlz(text: &[u8], pos: usize) -> Option<usize> {
    match text.get(pos) {
        Some(&b'0') => digit_class(text, pos + 1, b'0', b'9'),
        Some(&b'1') => digit_class(text, pos + 1, b'0', b'2'),
        _ => None,
    }
}

/// `day = (([0-2]?[0-9]) | ("3"[01])) daysuf?`
fn r_day(text: &[u8], pos: usize) -> Option<usize> {
    let mut best = None;
    // ([0-2]?[0-9]): the optional digit may be left out.
    if let Some(&b) = text.get(pos) {
        if (b'0'..=b'2').contains(&b) {
            best = digit_class(text, pos + 1, b'0', b'9');
            if b.is_ascii_digit() {
                best = longer(best, Some(pos + 1));
            }
        } else if b.is_ascii_digit() {
            best = Some(pos + 1);
        }
    }
    // ("3"[01])
    if text.get(pos) == Some(&b'3') {
        best = longer(best, digit_class(text, pos + 1, b'0', b'1'));
    }
    match best {
        Some(end) => longer(Some(end), r_daysuf(text, end)),
        None => None,
    }
}

/// `daylz = "0"[0-9] | [1-2][0-9] | "3"[01]`
fn r_daylz(text: &[u8], pos: usize) -> Option<usize> {
    match text.get(pos) {
        Some(&b'0') => digit_class(text, pos + 1, b'0', b'9'),
        Some(&b) if (b'1'..=b'2').contains(&b) => digit_class(text, pos + 1, b'0', b'9'),
        Some(&b'3') => digit_class(text, pos + 1, b'0', b'1'),
        _ => None,
    }
}

/// `year = [0-9]{1,4}`
fn r_year(text: &[u8], pos: usize) -> Option<usize> {
    digits(text, pos, 1, 4)
}

/// `year2 = [0-9]{2}`
fn r_year2(text: &[u8], pos: usize) -> Option<usize> {
    digits(text, pos, 2, 2)
}

/// `year4 = [0-9]{4}`
fn r_year4(text: &[u8], pos: usize) -> Option<usize> {
    digits(text, pos, 4, 4)
}

/// `year4withsign = [+-]?[0-9]{4}`
fn r_year4withsign(text: &[u8], pos: usize) -> Option<usize> {
    let p = match text.get(pos) {
        Some(b'+') | Some(b'-') => pos + 1,
        _ => pos,
    };
    digits(text, p, 4, 4)
}

/// `yearx = [+-][0-9]{5,19}`
fn r_yearx(text: &[u8], pos: usize) -> Option<usize> {
    let p = match text.get(pos) {
        Some(b'+') | Some(b'-') => pos + 1,
        _ => return None,
    };
    digits(text, p, 5, 19)
}

/// `dayofyear = "00"[1-9] | "0"[1-9][0-9] | [1-2][0-9][0-9] | "3"[0-5][0-9] | "36"[0-6]`
fn r_dayofyear(text: &[u8], pos: usize) -> Option<usize> {
    let mut best = None;
    if text.get(pos) == Some(&b'0') {
        if text.get(pos + 1) == Some(&b'0') {
            best = longer(best, digit_class(text, pos + 2, b'1', b'9'));
        }
        if let Some(a) = digit_class(text, pos + 1, b'1', b'9') {
            best = longer(best, digit_class(text, a, b'0', b'9'));
        }
    }
    if let Some(&b) = text.get(pos) {
        if (b'1'..=b'2').contains(&b) {
            if let Some(a) = digit_class(text, pos + 1, b'0', b'9') {
                best = longer(best, digit_class(text, a, b'0', b'9'));
            }
        }
        if b == b'3' {
            if let Some(a) = digit_class(text, pos + 1, b'0', b'5') {
                best = longer(best, digit_class(text, a, b'0', b'9'));
            }
            if text.get(pos + 1) == Some(&b'6') {
                best = longer(best, digit_class(text, pos + 2, b'0', b'6'));
            }
        }
    }
    best
}

/// `weekofyear = "0"[1-9] | [1-4][0-9] | "5"[0-3]`
fn r_weekofyear(text: &[u8], pos: usize) -> Option<usize> {
    match text.get(pos) {
        Some(&b'0') => digit_class(text, pos + 1, b'1', b'9'),
        Some(&b) if (b'1'..=b'4').contains(&b) => digit_class(text, pos + 1, b'0', b'9'),
        Some(&b'5') => digit_class(text, pos + 1, b'0', b'3'),
        _ => None,
    }
}

/// The names of the months, the way the grammar writes them.
const MONTH_NAMES: &[&str] = &[
    "january",
    "february",
    "march",
    "april",
    "may",
    "june",
    "july",
    "august",
    "september",
    "october",
    "november",
    "december",
];

/// The abbreviations of the months.
const MONTH_ABBREVIATIONS: &[&str] = &[
    "jan", "feb", "mar", "apr", "may", "jun", "jul", "aug", "sep", "sept", "oct", "nov", "dec",
];

/// The roman numerals the grammar reads as months.
const MONTH_ROMAN: &[&str] = &[
    "I", "II", "III", "IV", "V", "VI", "VII", "VIII", "IX", "X", "XI", "XII",
];

/// The names of the weekdays, in the plural the grammar lists first.
const DAY_NAMES_PLURAL: &[&str] = &[
    "sundays",
    "mondays",
    "tuesdays",
    "wednesdays",
    "thursdays",
    "fridays",
    "saturdays",
];

/// The names of the weekdays.
const DAY_NAMES: &[&str] = &[
    "sunday",
    "monday",
    "tuesday",
    "wednesday",
    "thursday",
    "friday",
    "saturday",
];

/// The abbreviations of the weekdays.
const DAY_ABBREVIATIONS: &[&str] = &["sun", "mon", "tue", "wed", "thu", "fri", "sat"];

/// The names the grammar reads as a weekday.
const DAY_SPECIAL: &[&str] = &["weekday", "weekdays"];

/// The longest match of a list of names.
fn r_names(text: &[u8], pos: usize, names: &[&str]) -> Option<usize> {
    let mut best = None;
    for name in names {
        best = longer(best, lit_ci(text, pos, name));
    }
    best
}

/// `monthfull`
fn r_monthfull(text: &[u8], pos: usize) -> Option<usize> {
    r_names(text, pos, MONTH_NAMES)
}

/// `monthabbr`
fn r_monthabbr(text: &[u8], pos: usize) -> Option<usize> {
    r_names(text, pos, MONTH_ABBREVIATIONS)
}

/// `monthroman`
fn r_monthroman(text: &[u8], pos: usize) -> Option<usize> {
    let mut best = None;
    for name in MONTH_ROMAN {
        best = longer(best, lit_cs(text, pos, name));
    }
    best
}

/// `monthtext = monthfull | monthabbr | monthroman`
fn r_monthtext(text: &[u8], pos: usize) -> Option<usize> {
    longer(
        longer(r_monthfull(text, pos), r_monthabbr(text, pos)),
        r_monthroman(text, pos),
    )
}

/// `daytext = dayfulls | dayfull | dayabbr | dayspecial`
fn r_daytext(text: &[u8], pos: usize) -> Option<usize> {
    longer(
        longer(
            r_names(text, pos, DAY_NAMES_PLURAL),
            r_names(text, pos, DAY_NAMES),
        ),
        longer(
            r_names(text, pos, DAY_ABBREVIATIONS),
            r_names(text, pos, DAY_SPECIAL),
        ),
    )
}

// ---- the rules of the grammar ----------------------------------------------

/// The separators a date rule allows between its parts.
fn r_separators(text: &[u8], pos: usize) -> usize {
    let mut end = pos;
    while matches!(
        text.get(end),
        Some(b' ') | Some(b'\t') | Some(b'.') | Some(b'-')
    ) {
        end += 1;
    }
    end
}

/// The separators the textual date rules allow.
fn r_textual_separators(text: &[u8], pos: usize) -> usize {
    let mut end = pos;
    while matches!(
        text.get(end),
        Some(b' ') | Some(b'\t') | Some(b'.') | Some(b'-')
    ) {
        end += 1;
    }
    end
}

/// `timestamp = "@" "-"? [0-9]+`
fn r_timestamp(text: &[u8], pos: usize) -> Option<usize> {
    let mut p = lit_cs(text, pos, "@")?;
    if text.get(p) == Some(&b'-') {
        p += 1;
    }
    digits(text, p, 1, usize::MAX)
}

/// `timestampms = "@" "-"? [0-9]+ "." [0-9]{0,6}`
fn r_timestampms(text: &[u8], pos: usize) -> Option<usize> {
    let mut p = lit_cs(text, pos, "@")?;
    if text.get(p) == Some(&b'-') {
        p += 1;
    }
    let p = digits(text, p, 1, usize::MAX)?;
    if text.get(p) != Some(&b'.') {
        return None;
    }
    let end = digits(text, p + 1, 0, 6)?;
    Some(end)
}

/// `relnumber = ([+-]*[ \t]*[0-9]{1,13})`
fn r_relnumber(text: &[u8], pos: usize) -> Option<usize> {
    let mut p = pos;
    while matches!(text.get(p), Some(b'+') | Some(b'-')) {
        p += 1;
    }
    while matches!(text.get(p), Some(b' ') | Some(b'\t')) {
        p += 1;
    }
    digits(text, p, 1, 13)
}

/// The relative texts the grammar reads.
const RELATIVE_TEXTS: &[&str] = &[
    "first", "second", "third", "fourth", "fifth", "sixth", "seventh", "eighth", "eighth", "ninth",
    "tenth", "eleventh", "twelfth", "last", "previous", "this", "next",
];

/// The relative units the grammar reads, with the unit they name.
const RELATIVE_UNITS: &[&str] = &[
    "ms",
    "msec",
    "msecs",
    "millisecond",
    "milliseconds",
    "usec",
    "usecs",
    "microsecond",
    "microseconds",
    "sec",
    "secs",
    "second",
    "seconds",
    "min",
    "mins",
    "minute",
    "minutes",
    "hour",
    "hours",
    "day",
    "days",
    "week",
    "weeks",
    "fortnight",
    "fortnights",
    "month",
    "months",
    "year",
    "years",
];

/// `reltextunit`
fn r_reltextunit(text: &[u8], pos: usize) -> Option<usize> {
    let mut best = None;
    for unit in RELATIVE_UNITS {
        if let Some(end) = lit_ci(text, pos, unit) {
            best = longer(best, Some(end));
            if text.get(end) == Some(&b's') {
                best = longer(best, Some(end + 1));
            }
        }
    }
    best = longer(best, lit_ci(text, pos, "weeks"));
    longer(best, r_daytext(text, pos))
}

/// The longest match of the relative texts.
fn r_reltext(text: &[u8], pos: usize) -> Option<usize> {
    r_names(text, pos, RELATIVE_TEXTS)
}

/// The length of the longest match of the weekday names.
fn r_weekday_name(text: &[u8], pos: usize) -> Option<usize> {
    longer(
        longer(
            r_names(text, pos, DAY_NAMES_PLURAL),
            r_names(text, pos, DAY_NAMES),
        ),
        r_names(text, pos, DAY_ABBREVIATIONS),
    )
}

/// `xmlrpc = year4 monthlz daylz "T" hour24 ":" minutelz ":" secondlz`
fn r_xmlrpc(text: &[u8], pos: usize) -> Option<usize> {
    let a = r_year4(text, pos)?;
    let b = r_monthlz(text, a)?;
    let c = r_daylz(text, b)?;
    let d = lit_cs(text, c, "T")?;
    let e = r_hour24(text, d)?;
    let f = one_of(text, e, b":")?;
    let g = r_minutelz(text, f)?;
    let h = one_of(text, g, b":")?;
    r_secondlz(text, h)
}

/// `xmlrpcnocolon = year4 monthlz daylz 't' hour24 minutelz secondlz`
fn r_xmlrpcnocolon(text: &[u8], pos: usize) -> Option<usize> {
    let a = r_year4(text, pos)?;
    let b = r_monthlz(text, a)?;
    let c = r_daylz(text, b)?;
    let d = lit_ci(text, c, "t")?;
    let e = r_hour24(text, d)?;
    let f = r_minutelz(text, e)?;
    r_secondlz(text, f)
}

/// `soap = year4 "-" monthlz "-" daylz "T" hour24lz ":" minutelz ":" secondlz frac tzcorrection?`
fn r_soap(text: &[u8], pos: usize) -> Option<usize> {
    let a = r_year4(text, pos)?;
    let b = one_of(text, a, b"-")?;
    let c = r_monthlz(text, b)?;
    let d = one_of(text, c, b"-")?;
    let e = r_daylz(text, d)?;
    let f = lit_cs(text, e, "T")?;
    let g = r_hour24lz(text, f)?;
    let h = one_of(text, g, b":")?;
    let i = r_minutelz(text, h)?;
    let j = one_of(text, i, b":")?;
    let k = r_secondlz(text, j)?;
    let l = r_frac(text, k)?;
    match r_tzcorrection(text, l) {
        Some(end) => Some(end),
        None => Some(l),
    }
}

/// `wddx = year4 "-" month "-" day "T" hour24 ":" minute ":" second`
fn r_wddx(text: &[u8], pos: usize) -> Option<usize> {
    let a = r_year4(text, pos)?;
    let b = one_of(text, a, b"-")?;
    let c = r_month(text, b)?;
    let d = one_of(text, c, b"-")?;
    let e = r_day(text, d)?;
    let f = lit_cs(text, e, "T")?;
    let g = r_hour24(text, f)?;
    let h = one_of(text, g, b":")?;
    let i = r_minute(text, h)?;
    let j = one_of(text, i, b":")?;
    r_second(text, j)
}

/// `exif = year4 ":" monthlz ":" daylz " " hour24lz ":" minutelz ":" secondlz`
fn r_exif(text: &[u8], pos: usize) -> Option<usize> {
    let a = r_year4(text, pos)?;
    let b = one_of(text, a, b":")?;
    let c = r_monthlz(text, b)?;
    let d = one_of(text, c, b":")?;
    let e = r_daylz(text, d)?;
    let f = one_of(text, e, b" ")?;
    let g = r_hour24lz(text, f)?;
    let h = one_of(text, g, b":")?;
    let i = r_minutelz(text, h)?;
    let j = one_of(text, i, b":")?;
    r_secondlz(text, j)
}

/// `timetiny24 = 't' hour24`
fn r_timetiny24(text: &[u8], pos: usize) -> Option<usize> {
    let p = lit_ci(text, pos, "t")?;
    r_hour24(text, p)
}

/// `timeshort24 = 't'? hour24[:.]minute`
fn r_timeshort24(text: &[u8], pos: usize) -> Option<usize> {
    let mut p = pos;
    if let Some(end) = lit_ci(text, p, "t") {
        p = end;
    }
    let a = r_hour24(text, p)?;
    let b = one_of(text, a, b":.")?;
    r_minute(text, b)
}

/// `timelong24 = 't'? hour24[:.]minute[:.]second`
fn r_timelong24(text: &[u8], pos: usize) -> Option<usize> {
    let mut p = pos;
    if let Some(end) = lit_ci(text, p, "t") {
        p = end;
    }
    let a = r_hour24(text, p)?;
    let b = one_of(text, a, b":.")?;
    let c = r_minute(text, b)?;
    let d = one_of(text, c, b":.")?;
    r_second(text, d)
}

/// `iso8601long = 't'? hour24[:.]minute[:.]second frac`
fn r_iso8601long(text: &[u8], pos: usize) -> Option<usize> {
    let mut p = pos;
    if let Some(end) = lit_ci(text, p, "t") {
        p = end;
    }
    let a = r_hour24(text, p)?;
    let b = one_of(text, a, b":.")?;
    let c = r_minute(text, b)?;
    let d = one_of(text, c, b":.")?;
    let e = r_second(text, d)?;
    r_frac(text, e)
}

/// `timetiny12 = hour12 space? meridian`
fn r_timetiny12(text: &[u8], pos: usize) -> Option<usize> {
    let a = r_hour12(text, pos)?;
    let b = match r_space(text, a) {
        Some(end) => end,
        None => a,
    };
    r_meridian(text, b)
}

/// `timeshort12 = hour12[:.]minutelz space? meridian`
fn r_timeshort12(text: &[u8], pos: usize) -> Option<usize> {
    let a = r_hour12(text, pos)?;
    let b = one_of(text, a, b":.")?;
    let c = r_minutelz(text, b)?;
    let d = match r_space(text, c) {
        Some(end) => end,
        None => c,
    };
    r_meridian(text, d)
}

/// `timelong12 = hour12[:.]minute[:.]secondlz space? meridian`
fn r_timelong12(text: &[u8], pos: usize) -> Option<usize> {
    let a = r_hour12(text, pos)?;
    let b = one_of(text, a, b":.")?;
    let c = r_minute(text, b)?;
    let d = one_of(text, c, b":.")?;
    let e = r_secondlz(text, d)?;
    let f = match r_space(text, e) {
        Some(end) => end,
        None => e,
    };
    r_meridian(text, f)
}

/// The length of the token that matches a rule.
fn match_rule(rule: Rule, text: &[u8], pos: usize) -> Option<usize> {
    match rule {
        Rule::Yesterday => lit_ci(text, pos, "yesterday"),
        Rule::Now => lit_ci(text, pos, "now"),
        Rule::Noon => lit_ci(text, pos, "noon"),
        Rule::MidnightOrToday => longer(lit_ci(text, pos, "midnight"), lit_ci(text, pos, "today")),
        Rule::Tomorrow => lit_ci(text, pos, "tomorrow"),
        Rule::Timestamp => r_timestamp(text, pos),
        Rule::TimestampMs => r_timestampms(text, pos),
        Rule::FirstDayOf => lit_ci(text, pos, "first day of"),
        Rule::LastDayOf => lit_ci(text, pos, "last day of"),
        Rule::BackOf => {
            let mut p = lit_ci(text, pos, "back of ")?;
            let hour = r_hour24(text, p)?;
            p = hour;
            if let Some(space) = r_space(text, p) {
                p = space;
            }
            longer(Some(p), r_meridian(text, p))
        }
        Rule::FrontOf => {
            let mut p = lit_ci(text, pos, "front of ")?;
            let hour = r_hour24(text, p)?;
            p = hour;
            if let Some(space) = r_space(text, p) {
                p = space;
            }
            longer(Some(p), r_meridian(text, p))
        }
        Rule::WeekdayOf => {
            let mut p = r_reltext(text, pos)?;
            p = one_of(text, p, b" ")?;
            p = r_weekday_name(text, p)?;
            p = one_of(text, p, b" ")?;
            lit_ci(text, p, "of")
        }
        Rule::TimeTiny12 | Rule::TimeShort12 | Rule::TimeLong12 => {
            // timetiny12 | timeshort12 | timelong12
            let mut best = None;
            for shape in [
                r_timetiny12(text, pos),
                r_timeshort12(text, pos),
                r_timelong12(text, pos),
            ] {
                best = longer(best, shape);
            }
            best
        }
        Rule::MssqlTime => {
            let mut p = r_hour12(text, pos)?;
            p = one_of(text, p, b":")?;
            p = r_minutelz(text, p)?;
            p = one_of(text, p, b":")?;
            p = r_secondlz(text, p)?;
            if let Some(end) = one_of(text, p, b":.") {
                p = end;
                p = digits(text, p, 1, usize::MAX)?;
            }
            if let Some(space) = r_space(text, p) {
                p = space;
            }
            r_meridian(text, p)
        }
        Rule::Time24 => {
            // timetiny24 | timeshort24 | timelong24 | iso8601long
            let mut best = None;
            for shape in [
                r_timetiny24(text, pos),
                r_timeshort24(text, pos),
                r_timelong24(text, pos),
                r_iso8601long(text, pos),
            ] {
                best = longer(best, shape);
            }
            best
        }
        Rule::GnuNoColon => {
            let mut p = pos;
            if let Some(end) = lit_ci(text, p, "t") {
                p = end;
            }
            let a = r_hour24lz(text, p)?;
            r_minutelz(text, a)
        }
        Rule::Iso8601NoColon => {
            let mut p = pos;
            if let Some(end) = lit_ci(text, p, "t") {
                p = end;
            }
            let a = r_hour24lz(text, p)?;
            let b = r_minutelz(text, a)?;
            r_secondlz(text, b)
        }
        Rule::AmericanShort => {
            let a = r_month(text, pos)?;
            let b = one_of(text, a, b"/")?;
            r_day(text, b)
        }
        Rule::American => {
            let a = r_month(text, pos)?;
            let b = one_of(text, a, b"/")?;
            let c = r_day(text, b)?;
            let d = one_of(text, c, b"/")?;
            r_year(text, d)
        }
        Rule::Iso8601Date4 => {
            let a = r_year4withsign(text, pos)?;
            let b = one_of(text, a, b"-")?;
            let c = r_monthlz(text, b)?;
            let d = one_of(text, c, b"-")?;
            r_daylz(text, d)
        }
        Rule::Iso8601DateSlash => {
            let a = r_year4(text, pos)?;
            let b = one_of(text, a, b"/")?;
            let c = r_monthlz(text, b)?;
            let d = one_of(text, c, b"/")?;
            let e = r_daylz(text, d)?;
            if text.get(e) == Some(&b'/') {
                Some(e + 1)
            } else {
                Some(e)
            }
        }
        Rule::DateSlash => {
            let a = r_year4(text, pos)?;
            let b = one_of(text, a, b"/")?;
            let c = r_month(text, b)?;
            let d = one_of(text, c, b"/")?;
            r_day(text, d)
        }
        Rule::Iso8601Date2 => {
            let a = r_year2(text, pos)?;
            let b = one_of(text, a, b"-")?;
            let c = r_monthlz(text, b)?;
            let d = one_of(text, c, b"-")?;
            r_daylz(text, d)
        }
        Rule::Iso8601DateX => {
            let a = r_yearx(text, pos)?;
            let b = one_of(text, a, b"-")?;
            let c = r_monthlz(text, b)?;
            let d = one_of(text, c, b"-")?;
            r_daylz(text, d)
        }
        Rule::GnuDateShorter => {
            let a = r_year4(text, pos)?;
            let b = one_of(text, a, b"-")?;
            r_month(text, b)
        }
        Rule::GnuDateShort => {
            let a = r_year(text, pos)?;
            let b = one_of(text, a, b"-")?;
            let c = r_month(text, b)?;
            let d = one_of(text, c, b"-")?;
            r_day(text, d)
        }
        Rule::DateFull => {
            let a = r_day(text, pos)?;
            let b = r_separators(text, a);
            let c = r_monthtext(text, b)?;
            let d = r_separators(text, c);
            r_year(text, d)
        }
        Rule::PointedDate4 => {
            let a = r_day(text, pos)?;
            let b = one_of(text, a, b".\t-")?;
            let c = r_month(text, b)?;
            let d = one_of(text, c, b".-")?;
            r_year4(text, d)
        }
        Rule::PointedDate2 => {
            let a = r_day(text, pos)?;
            let b = one_of(text, a, b".\t")?;
            let c = r_month(text, b)?;
            let d = one_of(text, c, b".")?;
            r_year2(text, d)
        }
        Rule::DateNoDay => {
            let a = r_monthtext(text, pos)?;
            let b = r_textual_separators(text, a);
            let c = r_year4(text, b)?;
            Some(c)
        }
        Rule::DateNoDayRev => {
            let a = r_year4(text, pos)?;
            let b = r_textual_separators(text, a);
            r_monthtext(text, b)
        }
        Rule::DateTextual => {
            let a = r_monthtext(text, pos)?;
            let b = r_textual_separators(text, a);
            let c = r_day(text, b)?;
            let d = r_day_separator(text, c)?;
            r_year(text, d)
        }
        Rule::DateNoYear => {
            let a = r_monthtext(text, pos)?;
            let b = r_textual_separators(text, a);
            let c = r_day(text, b)?;
            r_day_separator(text, c)
        }
        Rule::DateNoYearRev => {
            let a = r_day(text, pos)?;
            let b = r_textual_separators(text, a);
            r_monthtext(text, b)
        }
        Rule::DateNoColon => {
            let a = r_year4(text, pos)?;
            let b = r_monthlz(text, a)?;
            r_daylz(text, b)
        }
        Rule::XmlRpc => {
            // The shapes of the XML-RPC, SOAP, WDDX and EXIF dates all start
            // with a date and a time; they differ in their separators.
            let mut best = None;
            for shape in [
                r_xmlrpc(text, pos),
                r_xmlrpcnocolon(text, pos),
                r_soap(text, pos),
                r_wddx(text, pos),
                r_exif(text, pos),
            ] {
                best = longer(best, shape);
            }
            best
        }
        Rule::PgYDotD => {
            let a = r_year4(text, pos)?;
            let b = match one_of(text, a, b".-") {
                Some(end) => end,
                None => a,
            };
            r_dayofyear(text, b)
        }
        Rule::IsoWeekDay => {
            let a = r_year4(text, pos)?;
            let b = match one_of(text, a, b"-") {
                Some(end) => end,
                None => a,
            };
            let c = lit_cs(text, b, "W")?;
            let d = r_weekofyear(text, c)?;
            let e = match one_of(text, d, b"-") {
                Some(end) => end,
                None => d,
            };
            digit_class(text, e, b'0', b'7')
        }
        Rule::IsoWeek => {
            let a = r_year4(text, pos)?;
            let b = match one_of(text, a, b"-") {
                Some(end) => end,
                None => a,
            };
            let c = lit_cs(text, b, "W")?;
            r_weekofyear(text, c)
        }
        Rule::PgTextShort => {
            let a = r_monthabbr(text, pos)?;
            let b = one_of(text, a, b"-")?;
            let c = r_daylz(text, b)?;
            let d = one_of(text, c, b"-")?;
            r_year(text, d)
        }
        Rule::PgTextReverse => {
            let a = r_year(text, pos)?;
            let b = one_of(text, a, b"-")?;
            let c = r_monthabbr(text, b)?;
            let d = one_of(text, c, b"-")?;
            r_daylz(text, d)
        }
        Rule::Clf => {
            let a = r_day(text, pos)?;
            let b = one_of(text, a, b"/")?;
            let c = r_monthabbr(text, b)?;
            let d = one_of(text, c, b"/")?;
            let e = r_year4(text, d)?;
            let f = one_of(text, e, b":")?;
            let g = r_hour24lz(text, f)?;
            let h = one_of(text, g, b":")?;
            let i = r_minutelz(text, h)?;
            let j = one_of(text, i, b":")?;
            let k = r_secondlz(text, j)?;
            let l = r_space(text, k)?;
            r_tzcorrection(text, l)
        }
        Rule::Year4 => r_year4(text, pos),
        Rule::Ago => lit_ci(text, pos, "ago"),
        Rule::DayText => r_daytext(text, pos),
        Rule::RelativeTextWeek => {
            let a = r_reltext(text, pos)?;
            let b = one_of(text, a, b" ")?;
            lit_ci(text, b, "week")
        }
        Rule::RelativeText => {
            let a = r_reltext(text, pos)?;
            let b = one_of(text, a, b" ")?;
            r_reltextunit(text, b)
        }
        Rule::MonthText => longer(r_monthfull(text, pos), r_monthabbr(text, pos)),
        Rule::Tz => longer(r_tzcorrection(text, pos), r_tz(text, pos)),
        Rule::DateShortWithTimeShort12 | Rule::DateShortWithTimeLong12 => {
            let a = r_datenoyear(text, pos)?;
            let mut p = a;
            p = r_hour12(text, p)?;
            if rule == Rule::DateShortWithTimeShort12 {
                p = one_of(text, p, b":.")?;
                p = r_minutelz(text, p)?;
            } else {
                p = one_of(text, p, b":.")?;
                p = r_minute(text, p)?;
                p = one_of(text, p, b":.")?;
                p = r_secondlz(text, p)?;
            }
            if let Some(space) = r_space(text, p) {
                p = space;
            }
            r_meridian(text, p)
        }
        Rule::DateShortWithTimeShort
        | Rule::DateShortWithTimeLong
        | Rule::DateShortWithTimeLongTz => {
            let a = r_datenoyear(text, pos)?;
            let mut p = a;
            p = r_hour24(text, p)?;
            p = one_of(text, p, b":.")?;
            p = r_minute(text, p)?;
            if rule != Rule::DateShortWithTimeShort {
                p = one_of(text, p, b":")?;
                p = r_second(text, p)?;
            }
            if rule == Rule::DateShortWithTimeLongTz {
                // the zone of the shape
                if let Some(space) = r_space(text, p) {
                    p = space;
                }
                return longer(r_tzcorrection(text, p), r_tz(text, p));
            }
            Some(p)
        }
        Rule::Relative => {
            let a = r_relnumber(text, pos)?;
            let b = match r_space(text, a) {
                Some(end) => end,
                None => a,
            };
            longer(r_reltextunit(text, b), lit_ci(text, b, "week"))
        }
        Rule::DotOrComma => one_of(text, pos, b".,"),
        Rule::Space => r_space(text, pos),
        Rule::Nul => match text.get(pos) {
            Some(0) => Some(pos + 1),
            Some(b'\n') => Some(pos + 1),
            _ => None,
        },
        Rule::Any => text.get(pos).map(|_| pos + 1),
    }
}

/// The separator a textual date rule requires after its day.
fn r_day_separator(text: &[u8], pos: usize) -> Option<usize> {
    let mut end = pos;
    while matches!(
        text.get(end),
        Some(b',')
            | Some(b'.')
            | Some(b's')
            | Some(b't')
            | Some(b'n')
            | Some(b'd')
            | Some(b'r')
            | Some(b'h')
            | Some(b'\t')
            | Some(b' ')
            | Some(0)
    ) {
        end += 1;
    }
    if end > pos {
        Some(end)
    } else {
        None
    }
}

/// The shape a date without a year takes: a month, a day and a separator.
fn r_datenoyear(text: &[u8], pos: usize) -> Option<usize> {
    let a = r_monthtext(text, pos)?;
    let b = r_textual_separators(text, a);
    let c = r_day(text, b)?;
    r_day_separator(text, c)
}

// ---- the actions of the grammar --------------------------------------------

/// The month a name carries.
fn month_value(name: &str) -> i64 {
    const MONTHS: &[(&str, i64)] = &[
        ("jan", 1),
        ("feb", 2),
        ("mar", 3),
        ("apr", 4),
        ("may", 5),
        ("jun", 6),
        ("jul", 7),
        ("aug", 8),
        ("sep", 9),
        ("sept", 9),
        ("oct", 10),
        ("nov", 11),
        ("dec", 12),
        ("i", 1),
        ("ii", 2),
        ("iii", 3),
        ("iv", 4),
        ("v", 5),
        ("vi", 6),
        ("vii", 7),
        ("viii", 8),
        ("ix", 9),
        ("x", 10),
        ("xi", 11),
        ("xii", 12),
        ("january", 1),
        ("february", 2),
        ("march", 3),
        ("april", 4),
        ("may", 5),
        ("june", 6),
        ("july", 7),
        ("august", 8),
        ("september", 9),
        ("october", 10),
        ("november", 11),
        ("december", 12),
    ];
    for (name_of, value) in MONTHS {
        if name.eq_ignore_ascii_case(name_of) {
            return *value;
        }
    }
    0
}

/// The weekday a name carries, Sunday = 0.
fn weekday_value(name: &str) -> Option<i64> {
    const WEEKDAYS: &[(&str, i64)] = &[
        ("mondays", 1),
        ("monday", 1),
        ("mon", 1),
        ("tuesdays", 2),
        ("tuesday", 2),
        ("tue", 2),
        ("wednesdays", 3),
        ("wednesday", 3),
        ("wed", 3),
        ("thursdays", 4),
        ("thursday", 4),
        ("thu", 4),
        ("fridays", 5),
        ("friday", 5),
        ("fri", 5),
        ("saturdays", 6),
        ("saturday", 6),
        ("sat", 6),
        ("sundays", 0),
        ("sunday", 0),
        ("sun", 0),
    ];
    for (name_of, value) in WEEKDAYS {
        if name.eq_ignore_ascii_case(name_of) {
            return Some(*value);
        }
    }
    None
}

/// The bytes a relative unit ends at.
fn is_unit_end(byte: u8) -> bool {
    matches!(
        byte,
        b' ' | b',' | b'\t' | b';' | b':' | b'/' | b'.' | b'-' | b'(' | b')' | 0
    )
}

/// The amount a relative text carries.
fn relative_text_amount(word: &str) -> i64 {
    match word.to_ascii_lowercase().as_str() {
        "first" | "next" | "this" => 1,
        "second" => 2,
        "third" => 3,
        "fourth" => 4,
        "fifth" => 5,
        "sixth" => 6,
        "seventh" => 7,
        "eight" | "eighth" => 8,
        "ninth" => 9,
        "tenth" => 10,
        "eleventh" => 11,
        "twelfth" => 12,
        "last" | "previous" => -1,
        _ => 0,
    }
}

/// The offset of a zone abbreviation, in minutes east of UTC.
///
/// The table is the measured one: mongod resolves an abbreviation to a fixed
/// offset, and it does not resolve an abbreviation of six characters or more.
fn zone_offset(name: &str) -> Option<i32> {
    if name.len() >= 6 {
        return None;
    }
    ZONE_ABBREVIATIONS
        .iter()
        .find(|(abbreviation, _)| abbreviation.eq_ignore_ascii_case(name))
        .map(|(_, offset)| *offset)
}

/// The bytes a zone abbreviation or identifier is made of.
fn is_abbr_char(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'/' || byte == b'_' || byte == b'-' || byte == b'+'
}

/// The offset a zone correction carries, in seconds east of UTC.
fn parse_tz_cor(text: &[u8], pos: &mut usize) -> (i64, bool) {
    let begin = *pos;
    while matches!(text.get(*pos), Some(&c) if c.is_ascii_digit() || c == b':') {
        *pos += 1;
    }
    let spec = &text[begin..*pos];
    let number = |from: usize| -> i64 {
        let mut value = 0i64;
        let mut at = from;
        while at < spec.len() && spec[at].is_ascii_digit() {
            value = value * 10 + (spec[at] - b'0') as i64;
            at += 1;
        }
        value
    };
    match spec.len() {
        1 | 2 => (number(0) * 3_600, true),
        3 | 4 => {
            if spec[1] == b':' {
                (number(0) * 3_600 + number(2) * 60, true)
            } else if spec[2] == b':' {
                (number(0) * 3_600 + number(3) * 60, true)
            } else {
                let value = number(0);
                (value / 100 * 3_600 + value % 100 * 60, true)
            }
        }
        5 => {
            if spec[2] != b':' {
                (0, false)
            } else {
                (number(0) * 3_600 + number(3) * 60, true)
            }
        }
        6 => {
            let value = number(0);
            (
                value / 10_000 * 3_600 + (value / 100) % 100 * 60 + value % 100,
                true,
            )
        }
        8 => {
            if spec[2] != b':' || spec[5] != b':' {
                (0, false)
            } else {
                (number(0) * 3_600 + number(3) * 60 + number(6), true)
            }
        }
        _ => (0, false),
    }
}

/// The number a scan reads, with the number of digits it read.
fn get_nr_ex(text: &[u8], pos: &mut usize, max: usize) -> (i64, usize) {
    while *pos < text.len() && !text[*pos].is_ascii_digit() {
        if text[*pos] == 0 {
            return (UNSET, 0);
        }
        *pos += 1;
    }
    let digits_at = *pos;
    let mut count = 0;
    while *pos < text.len() && text[*pos].is_ascii_digit() && count < max {
        *pos += 1;
        count += 1;
    }
    if count == 0 {
        return (UNSET, 0);
    }
    let mut value = 0i64;
    for &byte in &text[digits_at..*pos] {
        value = value * 10 + (byte - b'0') as i64;
    }
    (value, count)
}

/// The number a scan reads, skipping to the first digit.
fn get_nr(text: &[u8], pos: &mut usize, max: usize) -> i64 {
    get_nr_ex(text, pos, max).0
}

/// The number a scan reads, with its sign.
fn get_signed_nr(text: &[u8], pos: &mut usize, max: usize) -> i64 {
    while *pos < text.len()
        && !text[*pos].is_ascii_digit()
        && text[*pos] != b'+'
        && text[*pos] != b'-'
    {
        if text[*pos] == 0 {
            return 0;
        }
        *pos += 1;
    }
    let mut negative = false;
    while matches!(text.get(*pos), Some(b'+') | Some(b'-')) {
        if text[*pos] == b'-' {
            negative = !negative;
        }
        *pos += 1;
    }
    let value = get_nr(text, pos, max);
    if negative {
        -value
    } else {
        value
    }
}

/// The fraction a scan reads, in microseconds.
fn get_frac_nr(text: &[u8], pos: &mut usize) -> i64 {
    while *pos < text.len()
        && text[*pos] != b'.'
        && text[*pos] != b':'
        && !text[*pos].is_ascii_digit()
    {
        if text[*pos] == 0 {
            return UNSET;
        }
        *pos += 1;
    }
    let begin = *pos;
    while *pos < text.len()
        && (text[*pos] == b'.' || text[*pos] == b':' || text[*pos].is_ascii_digit())
    {
        *pos += 1;
    }
    let run = *pos - begin;
    let mut value = 0f64;
    for &byte in &text[begin + 1..*pos] {
        if byte.is_ascii_digit() {
            value = value * 10.0 + (byte - b'0') as f64;
        }
    }
    let scaled = value * 10f64.powi(7 - run as i32);
    scaled as i64
}

/// The month a scan reads.
fn get_month(text: &[u8], pos: &mut usize) -> i64 {
    while matches!(
        text.get(*pos),
        Some(b' ') | Some(b'\t') | Some(b'-') | Some(b'.') | Some(b'/')
    ) {
        *pos += 1;
    }
    let begin = *pos;
    while matches!(text.get(*pos), Some(&c) if c.is_ascii_alphabetic()) {
        *pos += 1;
    }
    let name = String::from_utf8_lossy(&text[begin..*pos]);
    month_value(&name)
}

/// The day suffix a scan skips.
fn skip_day_suffix(text: &[u8], pos: &mut usize) {
    if matches!(text.get(*pos), Some(b' ') | Some(b'\t')) {
        return;
    }
    for suffix in ["nd", "rd", "st", "th"] {
        if lit_ci(text, *pos, suffix).is_some() {
            *pos += 2;
            return;
        }
    }
}

/// The spaces a scan eats.
fn eat_spaces(text: &[u8], pos: &mut usize) {
    while matches!(text.get(*pos), Some(b' ') | Some(b'\t')) {
        *pos += 1;
    }
}

/// The meridian a scan reads: the hours it adds and where it ends.
fn meridian(text: &[u8], pos: &mut usize, hour: i64) -> i64 {
    while *pos < text.len() && !matches!(text[*pos], b'a' | b'A' | b'p' | b'P') {
        *pos += 1;
    }
    let mut added = 0;
    if *pos < text.len() {
        if matches!(text[*pos], b'a' | b'A') {
            if hour == 12 {
                added = -12;
            }
        } else if hour != 12 {
            added = 12;
        }
        *pos += 1;
        if text.get(*pos) == Some(&b'.') {
            *pos += 1;
        }
        if matches!(text.get(*pos), Some(b'M') | Some(b'm')) {
            *pos += 1;
        }
        if text.get(*pos) == Some(&b'.') {
            *pos += 1;
        }
    }
    added
}

/// The year a scan reads, with the century a two-digit year belongs to.
fn process_year(year: i64, length: usize) -> i64 {
    if year == UNSET || length >= 4 {
        return year;
    }
    if year < 100 {
        if year < 70 {
            return year + 2000;
        }
        return year + 1900;
    }
    year
}

/// The day of the year an ISO week and a weekday of that week fall on.
fn daynr_from_weeknr(y: i64, w: i64, d: i64) -> i64 {
    let jan1 = days_from_civil(y, 1, 1);
    let jan4 = days_from_civil(y, 1, 4);
    // The Monday of the first ISO week of the year.
    let monday = jan4 - (weekday_from_days(jan4) + 6).rem_euclid(7);
    monday + (w - 1) * 7 + (d - 1) - jan1
}

impl<'a> Scanner<'a> {
    /// The character a diagnostic prints.
    fn character_at(&self, position: usize) -> char {
        match self.text.get(position) {
            Some(&byte) => byte as char,
            None => '\0',
        }
    }

    /// The time of a token: the second one is refused.
    fn have_time(&mut self, start: usize) -> bool {
        if self.time.have_time > 0 {
            let character = self.character_at(start);
            self.add_error(start, character, "Double time specification");
            return false;
        }
        self.time.have_time = 1;
        self.time.h = 0;
        self.time.i = 0;
        self.time.s = 0;
        self.time.us = 0;
        true
    }

    /// The date of a token: the second one is refused.
    fn have_date(&mut self, start: usize) -> bool {
        if self.time.have_date {
            let character = self.character_at(start);
            self.add_error(start, character, "Double date specification");
            return false;
        }
        self.time.have_date = true;
        true
    }

    /// The zone of a token: the second one is a warning, the third an error.
    fn have_tz(&mut self, start: usize) -> bool {
        if self.time.have_zone > 0 {
            let character = self.character_at(start);
            if self.time.have_zone > 1 {
                self.add_error(start, character, "Double timezone specification");
            } else {
                self.add_warning(start, character, "Double timezone specification");
            }
            self.time.have_zone += 1;
            return false;
        }
        self.time.have_zone += 1;
        true
    }

    fn unhave_time(&mut self) {
        self.time.have_time = 0;
        self.time.h = 0;
        self.time.i = 0;
        self.time.s = 0;
        self.time.us = 0;
    }

    fn unhave_date(&mut self) {
        self.time.have_date = false;
        self.time.d = 0;
        self.time.m = 0;
        self.time.y = 0;
    }

    /// The zone a token carries: the offset in seconds east of UTC and
    /// whether the zone could not be found.
    fn parse_zone(&mut self, text: &[u8], pos: &mut usize) -> (i64, bool) {
        let mut parens = 0usize;
        while matches!(text.get(*pos), Some(b' ') | Some(b'\t') | Some(b'(')) {
            if text[*pos] == b'(' {
                parens += 1;
            }
            *pos += 1;
        }
        if text.get(*pos) == Some(&b'G')
            && text.get(*pos + 1) == Some(&b'M')
            && text.get(*pos + 2) == Some(&b'T')
            && matches!(text.get(*pos + 3), Some(b'+') | Some(b'-'))
        {
            *pos += 3;
        }
        let mut not_found = false;
        let offset = match text.get(*pos) {
            Some(&sign_byte) if sign_byte == b'+' || sign_byte == b'-' => {
                let sign = if sign_byte == b'-' { -1 } else { 1 };
                *pos += 1;
                let (offset, found) = parse_tz_cor(text, pos);
                not_found = !found;
                sign * offset
            }
            _ => {
                let begin = *pos;
                while matches!(text.get(*pos), Some(&c) if is_abbr_char(c)) {
                    *pos += 1;
                }
                let name = String::from_utf8_lossy(&text[begin..*pos]);
                match zone_offset(&name) {
                    Some(minutes) => i64::from(minutes) * 60,
                    None => {
                        not_found = true;
                        0
                    }
                }
            }
        };
        while parens > 0 && text.get(*pos) == Some(&b')') {
            *pos += 1;
            parens -= 1;
        }
        self.time.z = offset;
        (offset, not_found)
    }

    /// The action of a rule.
    fn apply(&mut self, rule: Rule, start: usize, end: usize) {
        let text = self.token(start, end);
        let mut pos = 0usize;
        match rule {
            Rule::Yesterday => {
                self.time.have_relative = true;
                self.time.rel_d = -1;
                self.unhave_time();
            }
            Rule::Now => {}
            Rule::Noon => {
                self.unhave_time();
                if self.have_time(start) {
                    self.time.h = 12;
                }
            }
            Rule::MidnightOrToday => self.unhave_time(),
            Rule::Tomorrow => {
                self.time.have_relative = true;
                self.time.rel_d = 1;
                self.unhave_time();
            }
            Rule::Timestamp => {
                self.time.have_relative = true;
                self.unhave_date();
                self.unhave_time();
                if !self.have_tz(start) {
                    return;
                }
                let value = get_signed_nr(text, &mut pos, 24);
                self.time.y = 1970;
                self.time.m = 1;
                self.time.d = 1;
                self.time.h = 0;
                self.time.i = 0;
                self.time.s = 0;
                self.time.us = 0;
                self.time.rel_s += value;
                self.time.z = 0;
            }
            Rule::TimestampMs => {
                self.time.have_relative = true;
                self.unhave_date();
                self.unhave_time();
                if !self.have_tz(start) {
                    return;
                }
                let value = get_signed_nr(text, &mut pos, 24);
                let before = pos;
                let fraction = get_signed_nr(text, &mut pos, 6);
                let scale = 10f64.powi(7 - (pos - before) as i32);
                self.time.y = 1970;
                self.time.m = 1;
                self.time.d = 1;
                self.time.h = 0;
                self.time.i = 0;
                self.time.s = 0;
                self.time.us = 0;
                self.time.rel_s += value;
                self.time.rel_us += (fraction as f64 * scale) as i64;
                self.time.z = 0;
            }
            Rule::FirstDayOf | Rule::LastDayOf | Rule::WeekdayOf => {
                self.time.have_relative = true;
                self.unhave_time();
            }
            Rule::BackOf | Rule::FrontOf => {
                self.unhave_time();
                if !self.have_time(start) {
                    return;
                }
                let mut hour = get_nr(text, &mut pos, 2);
                if rule == Rule::BackOf {
                    self.time.i = 15;
                } else {
                    self.time.i = 45;
                    hour -= 1;
                }
                if text.get(pos).is_some_and(|&byte| byte != 0) {
                    eat_spaces(text, &mut pos);
                    hour += meridian(text, &mut pos, hour);
                }
                self.time.h = hour;
            }
            Rule::TimeTiny12 | Rule::TimeShort12 | Rule::TimeLong12 => {
                if !self.have_time(start) {
                    return;
                }
                let mut hour = get_nr(text, &mut pos, 2);
                if matches!(text.get(pos), Some(b':') | Some(b'.')) {
                    self.time.i = get_nr(text, &mut pos, 2);
                    if matches!(text.get(pos), Some(b':') | Some(b'.')) {
                        self.time.s = get_nr(text, &mut pos, 2);
                    }
                }
                eat_spaces(text, &mut pos);
                hour += meridian(text, &mut pos, hour);
                self.time.h = hour;
            }
            Rule::MssqlTime => {
                if !self.have_time(start) {
                    return;
                }
                let mut hour = get_nr(text, &mut pos, 2);
                self.time.i = get_nr(text, &mut pos, 2);
                if matches!(text.get(pos), Some(b':') | Some(b'.')) {
                    self.time.s = get_nr(text, &mut pos, 2);
                    if matches!(text.get(pos), Some(b':') | Some(b'.')) {
                        self.time.us = get_frac_nr(text, &mut pos);
                    }
                }
                eat_spaces(text, &mut pos);
                hour += meridian(text, &mut pos, hour);
                self.time.h = hour;
            }
            Rule::Time24 => {
                if !self.have_time(start) {
                    return;
                }
                self.time.h = get_nr(text, &mut pos, 2);
                if matches!(text.get(pos), Some(b':') | Some(b'.')) {
                    self.time.i = get_nr(text, &mut pos, 2);
                    if matches!(text.get(pos), Some(b':') | Some(b'.')) {
                        self.time.s = get_nr(text, &mut pos, 2);
                        if text.get(pos) == Some(&b'.') {
                            self.time.us = get_frac_nr(text, &mut pos);
                        }
                    }
                }
                if text.get(pos).is_some_and(|&byte| byte != 0) {
                    let (_, not_found) = self.parse_zone(text, &mut pos);
                    if not_found {
                        let character = self.character_at(start);
                        self.add_error(
                            start,
                            character,
                            "passing a time zone identifier as part of the string is not allowed",
                        );
                    }
                }
            }
            Rule::GnuNoColon => {
                match self.time.have_time {
                    0 => {
                        self.time.h = get_nr(text, &mut pos, 2);
                        self.time.i = get_nr(text, &mut pos, 2);
                        self.time.s = 0;
                    }
                    1 => {
                        self.time.y = get_nr(text, &mut pos, 4);
                    }
                    _ => {
                        let character = self.character_at(start);
                        self.add_error(start, character, "Double time specification");
                        return;
                    }
                }
                self.time.have_time += 1;
            }
            Rule::Iso8601NoColon => {
                if !self.have_time(start) {
                    return;
                }
                self.time.h = get_nr(text, &mut pos, 2);
                self.time.i = get_nr(text, &mut pos, 2);
                self.time.s = get_nr(text, &mut pos, 2);
                if text.get(pos).is_some_and(|&byte| byte != 0) {
                    let (_, not_found) = self.parse_zone(text, &mut pos);
                    if not_found {
                        let character = self.character_at(start);
                        self.add_error(
                            start,
                            character,
                            "passing a time zone identifier as part of the string is not allowed",
                        );
                    }
                }
            }
            Rule::AmericanShort | Rule::American => {
                if !self.have_date(start) {
                    return;
                }
                self.time.m = get_nr(text, &mut pos, 2);
                self.time.d = get_nr(text, &mut pos, 2);
                if text.get(pos) == Some(&b'/') {
                    let (year, length) = get_nr_ex(text, &mut pos, 4);
                    self.time.y = process_year(year, length);
                }
            }
            Rule::Iso8601Date4 | Rule::Iso8601DateSlash | Rule::DateSlash => {
                if !self.have_date(start) {
                    return;
                }
                self.time.y = get_signed_nr(text, &mut pos, 4);
                self.time.m = get_nr(text, &mut pos, 2);
                self.time.d = get_nr(text, &mut pos, 2);
            }
            Rule::Iso8601Date2 => {
                if !self.have_date(start) {
                    return;
                }
                let (year, length) = get_nr_ex(text, &mut pos, 4);
                self.time.m = get_nr(text, &mut pos, 2);
                self.time.d = get_nr(text, &mut pos, 2);
                self.time.y = process_year(year, length);
            }
            Rule::Iso8601DateX => {
                if !self.have_date(start) {
                    return;
                }
                self.time.y = get_signed_nr(text, &mut pos, 19);
                self.time.m = get_nr(text, &mut pos, 2);
                self.time.d = get_nr(text, &mut pos, 2);
            }
            Rule::GnuDateShorter => {
                if !self.have_date(start) {
                    return;
                }
                let (year, length) = get_nr_ex(text, &mut pos, 4);
                self.time.m = get_nr(text, &mut pos, 2);
                self.time.d = 1;
                self.time.y = process_year(year, length);
            }
            Rule::GnuDateShort => {
                if !self.have_date(start) {
                    return;
                }
                let (year, length) = get_nr_ex(text, &mut pos, 4);
                self.time.m = get_nr(text, &mut pos, 2);
                self.time.d = get_nr(text, &mut pos, 2);
                self.time.y = process_year(year, length);
            }
            Rule::DateFull => {
                if !self.have_date(start) {
                    return;
                }
                self.time.d = get_nr(text, &mut pos, 2);
                skip_day_suffix(text, &mut pos);
                self.time.m = get_month(text, &mut pos);
                let (year, length) = get_nr_ex(text, &mut pos, 4);
                self.time.y = process_year(year, length);
            }
            Rule::PointedDate4 => {
                if !self.have_date(start) {
                    return;
                }
                self.time.d = get_nr(text, &mut pos, 2);
                self.time.m = get_nr(text, &mut pos, 2);
                self.time.y = get_nr(text, &mut pos, 4);
            }
            Rule::PointedDate2 => {
                if !self.have_date(start) {
                    return;
                }
                self.time.d = get_nr(text, &mut pos, 2);
                self.time.m = get_nr(text, &mut pos, 2);
                let (year, length) = get_nr_ex(text, &mut pos, 2);
                self.time.y = process_year(year, length);
            }
            Rule::DateNoDay => {
                if !self.have_date(start) {
                    return;
                }
                self.time.m = get_month(text, &mut pos);
                let (year, length) = get_nr_ex(text, &mut pos, 4);
                self.time.d = 1;
                self.time.y = process_year(year, length);
            }
            Rule::DateNoDayRev => {
                if !self.have_date(start) {
                    return;
                }
                let (year, length) = get_nr_ex(text, &mut pos, 4);
                self.time.m = get_month(text, &mut pos);
                self.time.d = 1;
                self.time.y = process_year(year, length);
            }
            Rule::DateTextual | Rule::DateNoYear => {
                if !self.have_date(start) {
                    return;
                }
                self.time.m = get_month(text, &mut pos);
                self.time.d = get_nr(text, &mut pos, 2);
                let (year, length) = get_nr_ex(text, &mut pos, 4);
                self.time.y = process_year(year, length);
            }
            Rule::DateNoYearRev => {
                if !self.have_date(start) {
                    return;
                }
                self.time.d = get_nr(text, &mut pos, 2);
                skip_day_suffix(text, &mut pos);
                self.time.m = get_month(text, &mut pos);
            }
            Rule::DateNoColon => {
                if !self.have_date(start) {
                    return;
                }
                self.time.y = get_nr(text, &mut pos, 4);
                self.time.m = get_nr(text, &mut pos, 2);
                self.time.d = get_nr(text, &mut pos, 2);
            }
            Rule::XmlRpc => {
                if !self.have_time(start) {
                    return;
                }
                if !self.have_date(start) {
                    return;
                }
                self.time.y = get_nr(text, &mut pos, 4);
                self.time.m = get_nr(text, &mut pos, 2);
                self.time.d = get_nr(text, &mut pos, 2);
                self.time.h = get_nr(text, &mut pos, 2);
                self.time.i = get_nr(text, &mut pos, 2);
                self.time.s = get_nr(text, &mut pos, 2);
                if text.get(pos) == Some(&b'.') {
                    self.time.us = get_frac_nr(text, &mut pos);
                    if text.get(pos).is_some_and(|&byte| byte != 0) {
                        let (_, not_found) = self.parse_zone(text, &mut pos);
                        if not_found {
                            let character = self.character_at(start);
                            self.add_error(
                                start,
                                character,
                                "passing a time zone identifier as part of the string is not allowed",
                            );
                        }
                    }
                }
            }
            Rule::PgYDotD => {
                if !self.have_date(start) {
                    return;
                }
                let (year, length) = get_nr_ex(text, &mut pos, 4);
                self.time.d = get_nr(text, &mut pos, 3);
                self.time.m = 1;
                self.time.y = process_year(year, length);
            }
            Rule::IsoWeekDay | Rule::IsoWeek => {
                if !self.have_date(start) {
                    return;
                }
                self.time.have_relative = true;
                self.time.y = get_nr(text, &mut pos, 4);
                let week = get_nr(text, &mut pos, 2);
                let day = if rule == Rule::IsoWeekDay {
                    get_nr(text, &mut pos, 1)
                } else {
                    1
                };
                self.time.m = 1;
                self.time.d = 1;
                self.time.rel_d = daynr_from_weeknr(self.time.y, week, day);
            }
            Rule::PgTextShort => {
                if !self.have_date(start) {
                    return;
                }
                self.time.m = get_month(text, &mut pos);
                self.time.d = get_nr(text, &mut pos, 2);
                let (year, length) = get_nr_ex(text, &mut pos, 4);
                self.time.y = process_year(year, length);
            }
            Rule::PgTextReverse => {
                if !self.have_date(start) {
                    return;
                }
                let (year, length) = get_nr_ex(text, &mut pos, 4);
                self.time.m = get_month(text, &mut pos);
                self.time.d = get_nr(text, &mut pos, 2);
                self.time.y = process_year(year, length);
            }
            Rule::Clf => {
                if !self.have_time(start) {
                    return;
                }
                if !self.have_date(start) {
                    return;
                }
                self.time.d = get_nr(text, &mut pos, 2);
                self.time.m = get_month(text, &mut pos);
                self.time.y = get_nr(text, &mut pos, 4);
                self.time.h = get_nr(text, &mut pos, 2);
                self.time.i = get_nr(text, &mut pos, 2);
                self.time.s = get_nr(text, &mut pos, 2);
                eat_spaces(text, &mut pos);
                let (_, not_found) = self.parse_zone(text, &mut pos);
                if not_found {
                    let character = self.character_at(start);
                    self.add_error(
                        start,
                        character,
                        "passing a time zone identifier as part of the string is not allowed",
                    );
                }
            }
            Rule::Year4 => {
                self.time.y = get_nr(text, &mut pos, 4);
            }
            Rule::Ago => {
                self.time.rel_y = -self.time.rel_y;
                self.time.rel_m = -self.time.rel_m;
                self.time.rel_d = -self.time.rel_d;
                self.time.rel_h = -self.time.rel_h;
                self.time.rel_i = -self.time.rel_i;
                self.time.rel_s = -self.time.rel_s;
                self.time.weekday = -self.time.weekday;
                if self.time.weekday == 0 {
                    self.time.weekday = -7;
                }
            }
            Rule::DayText => {
                self.time.have_relative = true;
                self.time.have_weekday_relative = true;
                self.unhave_time();
                let name = String::from_utf8_lossy(text);
                if let Some(weekday) = weekday_value(&name) {
                    self.time.weekday = weekday;
                }
            }
            Rule::RelativeTextWeek | Rule::RelativeText => {
                self.time.have_relative = true;
                let mut at = 0usize;
                while at < text.len() && text[at] != 0 {
                    // The relative text: "next", "last", "second", ...
                    while at < text.len() && matches!(text[at], b' ' | b'\t' | b'-' | b'/') {
                        at += 1;
                    }
                    let begin = at;
                    while at < text.len() && text[at].is_ascii_alphabetic() {
                        at += 1;
                    }
                    if at == begin {
                        break;
                    }
                    let word = String::from_utf8_lossy(&text[begin..at]);
                    let amount = relative_text_amount(&word);
                    // The unit the relative text names.
                    while at < text.len() && matches!(text[at], b' ' | b'\t') {
                        at += 1;
                    }
                    let unit_begin = at;
                    while at < text.len() && !is_unit_end(text[at]) {
                        at += 1;
                    }
                    let unit = String::from_utf8_lossy(&text[unit_begin..at]);
                    self.add_relative(&unit, amount);
                }
            }
            Rule::MonthText => {
                if !self.have_date(start) {
                    return;
                }
                self.time.m = get_month(text, &mut pos);
            }
            Rule::Tz => {
                if !self.have_tz(start) {
                    return;
                }
                eat_spaces(text, &mut pos);
                let (_, not_found) = self.parse_zone(text, &mut pos);
                if not_found {
                    let character = self.character_at(start);
                    self.add_error(
                        start,
                        character,
                        "passing a time zone identifier as part of the string is not allowed",
                    );
                }
            }
            Rule::DateShortWithTimeShort12
            | Rule::DateShortWithTimeLong12
            | Rule::DateShortWithTimeShort
            | Rule::DateShortWithTimeLong
            | Rule::DateShortWithTimeLongTz => {
                if !self.have_date(start) {
                    return;
                }
                self.time.m = get_month(text, &mut pos);
                self.time.d = get_nr(text, &mut pos, 2);
                if !self.have_time(start) {
                    return;
                }
                self.time.h = get_nr(text, &mut pos, 2);
                self.time.i = get_nr(text, &mut pos, 2);
                if matches!(text.get(pos), Some(b':') | Some(b'.')) {
                    self.time.s = get_nr(text, &mut pos, 2);
                    if text.get(pos) == Some(&b'.') {
                        self.time.us = get_frac_nr(text, &mut pos);
                    }
                }
                if rule == Rule::DateShortWithTimeLongTz && text.get(pos).is_some_and(|&b| b != 0) {
                    let (_, not_found) = self.parse_zone(text, &mut pos);
                    if not_found {
                        let character = self.character_at(start);
                        self.add_error(
                            start,
                            character,
                            "passing a time zone identifier as part of the string is not allowed",
                        );
                    }
                }
            }
            Rule::Relative => {
                self.time.have_relative = true;
                let mut at = 0usize;
                while at < text.len() && text[at] != 0 {
                    let amount = get_signed_nr(text, &mut at, 24);
                    eat_spaces(text, &mut at);
                    let unit_begin = at;
                    while at < text.len() && !is_unit_end(text[at]) {
                        at += 1;
                    }
                    if at == unit_begin {
                        break;
                    }
                    let unit = String::from_utf8_lossy(&text[unit_begin..at]);
                    self.add_relative(&unit, amount);
                }
            }
            Rule::DotOrComma | Rule::Space | Rule::Nul => {}
            Rule::Any => {
                let character = self.character_at(start);
                self.add_error(start, character, "Unexpected character");
            }
        }
    }

    /// The relative field a unit feeds.
    fn add_relative(&mut self, unit: &str, amount: i64) {
        let lowered = unit.to_ascii_lowercase();
        match lowered.as_str() {
            "ms" | "msec" | "msecs" | "millisecond" | "milliseconds" | "usec" | "usecs"
            | "microsecond" | "microseconds" => {
                self.time.rel_us += amount * 1_000;
            }
            "sec" | "secs" | "second" | "seconds" => self.time.rel_s += amount,
            "min" | "mins" | "minute" | "minutes" => self.time.rel_i += amount,
            "hour" | "hours" => self.time.rel_h += amount,
            "day" | "days" => self.time.rel_d += amount,
            "week" | "weeks" => self.time.rel_d += amount * 7,
            "fortnight" | "fortnights" | "forthnight" | "forthnights" => {
                self.time.rel_d += amount * 14
            }
            "month" | "months" => self.time.rel_m += amount,
            "year" | "years" => self.time.rel_y += amount,
            _ => {
                if let Some(weekday) = weekday_value(&lowered) {
                    self.time.have_weekday_relative = true;
                    self.time.rel_d += if amount > 0 { amount - 1 } else { amount } * 7;
                    self.time.weekday = weekday;
                }
            }
        }
    }

    /// The message mongod assembles from the collected diagnostics: the
    /// errors first, then the warnings.
    fn diagnostics(&self, input: &str) -> String {
        let mut out = format!("Error parsing date string '{input}'");
        for d in self.errors.iter().chain(self.warnings.iter()) {
            out.push_str(&format!(
                "; {}: {} '{}'",
                d.position, d.message, d.character
            ));
        }
        out
    }

    fn add_error(&mut self, position: usize, character: char, message: &'static str) {
        self.errors.push(Diagnostic {
            position,
            character,
            message,
        });
    }

    fn add_warning(&mut self, position: usize, character: char, message: &'static str) {
        self.warnings.push(Diagnostic {
            position,
            character,
            message,
        });
    }

    /// The token that is being handled.
    fn token(&self, start: usize, end: usize) -> &'a [u8] {
        &self.text[start..end]
    }

    /// Scan the string, token by token.
    fn scan(&mut self) {
        while self.pos < self.text.len() {
            let start = self.pos;
            let mut best: Option<(usize, Rule)> = None;
            for &rule in RULES {
                if let Some(end) = match_rule(rule, self.text, start) {
                    let len = end - start;
                    if len > 0 && best.map_or(true, |(best_len, _)| len > best_len) {
                        best = Some((len, rule));
                    }
                }
            }
            let Some((len, rule)) = best else {
                // The "any" rule matches every byte, so this cannot happen.
                self.pos = start + 1;
                continue;
            };
            let end = start + len;
            self.apply(rule, start, end);
            self.pos = end;
        }
    }
}
