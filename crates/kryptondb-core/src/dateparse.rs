//! Parsing of the date strings mongod accepts, and of the refusals it words.
//!
//! # Provenance
//!
//! Every rule in this module was derived by *measuring* a live mongod
//! 8.3.9 (at \`mongodb://127.0.0.1:27017\`): the strings of the corpus in
//! \`scripts/provenance/dateparse/\` were handed to \`$toDate\` and the
//! answers mongod gave - the value it computed and the exact wording of
//! every refusal - were recorded and are the specification this module
//! implements. The relative units were measured the same way, in
//! \`scripts/provenance/dateparse-units/\`: mongod reads a relative
//! expression only when the string carries a date of its own, so every
//! word was handed over in a string like "2026-01-02 1 <word> ago" and the
//! distance the answer moved from the bare date was recorded. Writing
//! this module used no MongoDB source, and the grammar mongod uses
//! internally is deliberately *not* reproduced here: only the behaviour that
//! was observed is. This describes the current file only: the parser it
//! replaces was a port of the date grammar MongoDB vendors, and the
//! `NOTICE` file at the repository root records that and the commit that
//! replaced it.
//!
//! The acceptance test \`crates/kryptondb-core/tests/date_formats.rs\` is
//! the second half of the specification. Where it and mongod disagree the
//! test wins; the one such case is called out in \`parse\`.
//!
//! # The epoch form
//!
//! A string that names a number of seconds since the epoch - \`@1234567890\`
//! - is read by mongod as such. A fraction of one to six digits is the
//!   fraction of a second the string carries, and mongod reads it as
//!   milliseconds. A longer fraction is read in two parts: its first six
//!   digits are the microseconds of a second, and the digits after them name
//!   a date or a time of the day. In those digits mongod reads at every place
//!   the longest shape it can - a date of eight digits, a year and a day of
//!   January of seven, a time of the day of six, and a time of the day or a
//!   year of four - and the digits it does not read it refuses as
//!   unexpected characters.
//!
//! The value the whole string carries is counted in microseconds: the
//! seconds of the epoch, the date or the time of the fraction and the
//! microseconds of the fraction, the last of them with the sign of the
//! epoch. mongod turns that count into milliseconds by a division that
//! cuts the fraction off.
//!
//! # Shape
//!
//! The string is read token by token. Every token is one of the shapes in
//! \`MATCHERS\`; at each position the shape that reads the most of the
//! string wins, and a shape that reads as much as an earlier one does not
//! take its place. The tokens fill the fields of \`Parts\`, which
//! \`finish\` turns into the value mongod answers, or into the refusal it
//! words: the errors mongod found first, then the warnings it found after
//! them.
//!
//! # What could not be measured
//!
//! One string of the corpus is answered by mongod in a way this module
//! does not reproduce, because what mongod does with it could not be
//! derived from the answers it gives:
//!
//! * \`10000-01-01\`: mongod answers 946720790000, which is the
//!   first of January 2000 at 09:59:50 - the year of the last two digits
//!   of the string and a time of four digits read as ten seconds short of
//!   the minute it names. This module reads the year as a four digit year
//!   and refuses the string.
//!
//! A string that holds nothing but whitespace is refused differently on
//! purpose: the acceptance test pins mongod's own wording of the empty
//! string, and this module gives that wording.

use crate::zone_abbreviations::ZONE_ABBREVIATIONS;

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
    /// epoch read as UTC: what a \`timezone\` operand applies to.
    pub local_millis: i64,
    /// The zone the string carried, in minutes east of UTC, if it carried one.
    pub zone_minutes: Option<i32>,
}

/// Parse a date string the way mongod does: the value it answers, or the
/// refusal it words in its own way.
pub fn parse_date_string(s: &str) -> Result<i64, DateParseError> {
    parse(s)
        .map(|parsed| parsed.millis)
        .map_err(Failure::into_error)
}

/// Parse a date string, keeping the wall-clock fields and the zone it
/// carried: \`$dateFromString\` needs them for its \`timezone\` operand.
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
    let trimmed = input.trim_matches(|c: char| c.is_ascii_whitespace());
    if trimmed.is_empty() {
        // A string that holds nothing but whitespace is refused as an empty
        // string. mongod itself words that case as an incomplete date; the
        // acceptance test pins this wording, and the test is the
        // specification, so the wording here follows the test.
        return Err(Failure::Parse(format!(
            "Error parsing date string '{input}'; 0: Empty string '\u{0}'"
        )));
    }
    let mut scanner = Scanner::new(trimmed.as_bytes());
    scanner.scan();
    scanner.finish(input)
}

// ---------------------------------------------------------------------------
// The scanner
// ---------------------------------------------------------------------------

/// A diagnostic mongod prints with a refusal: where it happened, which
/// character it was and what it says.
#[derive(Clone, Debug)]
struct Diagnostic {
    position: usize,
    message: &'static str,
    character: char,
}

/// The fields a date string carries.
#[derive(Clone, Copy, Default)]
struct Parts {
    year: Option<i64>,
    month: Option<i64>,
    day: Option<i64>,
    /// The day was written as a day of the year ("2026-030"). mongod reads
    /// such a day as a day of January and refuses a day past the 31st.
    ordinal: bool,
    /// The date was written as an ISO week ("2026-W09-5"): the week number
    /// and the weekday within it (1 = Monday, 0 = the Sunday before).
    iso_week: Option<(i64, i64)>,
    have_date: bool,

    hour: Option<i64>,
    minute: Option<i64>,
    second: Option<i64>,
    micro: Option<i64>,
    have_time: bool,

    /// The zone offset, in seconds east of UTC.
    zone: Option<i64>,
    /// How many zone-like tokens were seen.
    zone_count: u32,
    /// How many zones mongod was told twice: the first conflict mongod
    /// reports as a warning, the later ones as errors.
    double_zone_count: u32,

    /// The number of seconds since the epoch the string carried.
    epoch: Option<i64>,
    /// The relative offsets a relative expression asked for.
    rel_year: i64,
    rel_month: i64,
    rel_day: i64,
    rel_hour: i64,
    rel_minute: i64,
    rel_second: i64,
    rel_micro: i64,
    /// The weekday a relative expression asked for, Sunday = 0.
    weekday: Option<i64>,
    /// The weekday asked for is the one before ("last monday").
    weekday_back: bool,
    /// The day of the month a relative expression asked for ("first day of").
    day_of_month: Option<i64>,
}

/// What one token of the string contributes.
#[derive(Clone, Copy)]
enum Token {
    /// A date on its own.
    Date(DateToken),
    /// A date and the time that follows it over a \`T\`.
    DateTime { date: DateToken, time: TimeToken },
    /// A date, the time that follows it and the zone it carries: the shape
    /// a log file writes.
    DateTimeZone {
        date: DateToken,
        time: TimeToken,
        zone: i64,
    },
    /// A time of day.
    Time(TimeToken),
    /// A zone.
    Zone(i64),
    /// A relative expression.
    Relative(RelativeToken),
    /// A separator that carries no meaning.
    Separator,
    /// A word mongod refuses as a zone identifier.
    UnknownWord,
    /// A number of seconds since the epoch: @1234567890.
    Epoch(EpochToken),
}

/// What an epoch form carries.
#[derive(Clone, Copy)]
struct EpochToken {
    /// The value the epoch form carries, in milliseconds since the epoch.
    millis: i64,
    /// The ways mongod refuses the epoch form.
    refusal: EpochRefusal,
}

/// The ways mongod refuses an epoch form.
#[derive(Clone, Copy, Default)]
struct EpochRefusal {
    /// The time the fraction named was not a real time of day: mongod
    /// refuses it at the end of the string.
    invalid_time: bool,
    /// The date the fraction named was not a real date: mongod refuses it
    /// at the end of the string.
    invalid_date: bool,
    /// The digits of the fraction mongod did not read: the first of them
    /// is at this position.
    unread_first: Option<usize>,
    /// How many digits mongod did not read.
    unread_count: usize,
    /// The epoch form was not one mongod reads: the @ is refused as
    /// unexpected data.
    unexpected_data: bool,
}

/// The date a date token carries.
#[derive(Clone, Copy, Default)]
struct DateToken {
    year: Option<i64>,
    month: Option<i64>,
    day: Option<i64>,
    ordinal: bool,
    /// The ISO week number and the weekday within it.
    week: Option<(i64, i64)>,
    /// The weekday the string named before the date.
    weekday: Option<i64>,
}

/// The time a time token carries.
#[derive(Clone, Copy, Default)]
struct TimeToken {
    hour: Option<i64>,
    minute: Option<i64>,
    second: Option<i64>,
    micro: Option<i64>,
    /// The seconds the time is short of: a time of four digits is ten
    /// seconds short of the minute it names.
    missing_seconds: i64,
}

/// The offsets a relative token carries.
#[derive(Clone, Copy, Default)]
struct RelativeToken {
    year: i64,
    month: i64,
    day: i64,
    hour: i64,
    minute: i64,
    second: i64,
    micro: i64,
    /// The weekday asked for, Sunday = 0.
    weekday: Option<i64>,
    /// The weekday asked for is the one before.
    backwards: bool,
    /// The expression ended with "ago": everything counted so far is
    /// turned back, except the sub-second part.
    ago: bool,
    /// The time of day asked for ("noon", "back of 5").
    time: Option<(i64, i64)>,
    /// The day of the month asked for ("first day of").
    day_of_month: Option<i64>,
}

/// The scanner over the string.
struct Scanner<'a> {
    text: &'a [u8],
    pos: usize,
    parts: Parts,
    errors: Vec<Diagnostic>,
    warnings: Vec<Diagnostic>,
    /// A \`T\` was read: a time may follow that is only an hour.
    bare_hour: bool,
}

impl<'a> Scanner<'a> {
    fn new(text: &'a [u8]) -> Scanner<'a> {
        Scanner {
            text,
            pos: 0,
            parts: Parts::default(),
            errors: Vec::new(),
            warnings: Vec::new(),
            bare_hour: false,
        }
    }

    /// Read the string, token by token.
    fn scan(&mut self) {
        while self.pos < self.text.len() {
            let start = self.pos;
            let mut best: Option<(usize, Token)> = None;
            for matcher in MATCHERS {
                let Some((end, token)) = matcher(self.text, start, self.bare_hour) else {
                    continue;
                };
                if end > start && best.map_or(true, |(best_end, _)| end > best_end) {
                    best = Some((end, token));
                }
            }
            let Some((end, token)) = best else {
                // The word rule matches every letter, so this cannot happen
                // for a letter; a byte that is no letter at all is refused.
                let character = self.character_at(start);
                self.errors.push(Diagnostic {
                    position: start,
                    message: "Unexpected character",
                    character,
                });
                self.pos = start + 1;
                continue;
            };
            self.bare_hour = false;
            self.apply(token, start);
            self.pos = end;
        }
    }

    /// The character at a position, as mongod prints it.
    fn character_at(&self, position: usize) -> char {
        match self.text.get(position) {
            Some(&_) => {
                let rest = &self.text[position..];
                String::from_utf8_lossy(rest)
                    .chars()
                    .next()
                    .unwrap_or('\u{0}')
            }
            None => '\u{0}',
        }
    }

    /// Take a token into the parts, and note the conflicts it causes.
    fn apply(&mut self, token: Token, start: usize) {
        match token {
            Token::Date(date) => self.apply_date(date, start),
            Token::DateTime { date, time } => {
                // A date and a time read together conflict with a time that
                // was read before them first: mongod names that conflict the
                // time, not the date.
                if self.parts.have_time {
                    self.double("Double time specification", start);
                    return;
                }
                if self.parts.have_date {
                    self.double("Double date specification", start);
                    return;
                }
                self.apply_date(date, start);
                self.apply_time(time, start);
            }
            Token::DateTimeZone { date, time, zone } => {
                if self.parts.have_time {
                    self.double("Double time specification", start);
                    return;
                }
                if self.parts.have_date {
                    self.double("Double date specification", start);
                    return;
                }
                self.apply_date(date, start);
                self.apply_time(time, start);
                self.apply_zone(zone, start);
            }
            Token::Time(time) => self.apply_time(time, start),
            Token::Zone(offset) => self.apply_zone(offset, start),
            Token::Relative(relative) => self.apply_relative(relative),
            Token::Separator => {
                if matches!(self.text.get(start), Some(&b'T') | Some(&b't')) {
                    self.bare_hour = true;
                }
            }
            Token::Epoch(epoch) => {
                self.parts.epoch = Some(epoch.millis);
                let refusal = epoch.refusal;
                if refusal.unexpected_data {
                    // The epoch form was not one mongod reads: the @ is
                    // refused as unexpected data.
                    let character = self.character_at(start);
                    self.errors.push(Diagnostic {
                        position: start,
                        message: "Found unexpected data",
                        character,
                    });
                }
                if let Some(first) = refusal.unread_first {
                    // The digits mongod did not read are refused one by one,
                    // each as an unexpected character.
                    for offset in 0..refusal.unread_count {
                        let position = first + offset;
                        let character = self.character_at(position);
                        self.errors.push(Diagnostic {
                            position,
                            message: "Unexpected character",
                            character,
                        });
                    }
                }
                if refusal.invalid_time || refusal.invalid_date {
                    // The date or the time the fraction named was not a real
                    // one: mongod says so at the end of the string.
                    let end = self.text.len() + 1;
                    if refusal.invalid_time {
                        self.warnings.push(Diagnostic {
                            position: end,
                            message: "The parsed time was invalid",
                            character: '\u{0}',
                        });
                    }
                    if refusal.invalid_date {
                        self.warnings.push(Diagnostic {
                            position: end,
                            message: "The parsed date was invalid",
                            character: '\u{0}',
                        });
                    }
                }
            }
            Token::UnknownWord => {
                // A word mongod does not know is refused as a zone
                // identifier. The first one is refused that way; a later
                // one is a second zone.
                self.parts.zone_count += 1;
                if self.parts.zone_count == 1 {
                    let character = self.character_at(start);
                    self.errors.push(Diagnostic {
                        position: start,
                        message:
                            "passing a time zone identifier as part of the string is not allowed",
                        character,
                    });
                } else {
                    self.double_zone(start);
                }
            }
        }
    }

    fn apply_date(&mut self, date: DateToken, start: usize) {
        if self.parts.have_date {
            self.double("Double date specification", start);
            return;
        }
        self.parts.have_date = true;
        self.parts.year = date.year;
        self.parts.month = date.month;
        self.parts.day = date.day;
        self.parts.ordinal = date.ordinal;
        self.parts.iso_week = date.week;
        if let Some(weekday) = date.weekday {
            self.parts.weekday = Some(weekday);
        }
    }

    fn apply_time(&mut self, time: TimeToken, start: usize) {
        if self.parts.have_time {
            self.double("Double time specification", start);
            return;
        }
        self.parts.have_time = true;
        self.parts.hour = time.hour;
        self.parts.minute = time.minute;
        self.parts.second = time.second;
        self.parts.micro = time.micro;
        if time.missing_seconds != 0 {
            // A time of four digits is ten seconds short of the minute it
            // names: mongod counts those ten seconds.
            let total = time.hour.unwrap_or(0) * 3_600
                + time.minute.unwrap_or(0) * 60
                + time.second.unwrap_or(0)
                + time.missing_seconds;
            self.parts.hour = Some(total.div_euclid(3_600));
            self.parts.minute = Some(total.rem_euclid(3_600) / 60);
            self.parts.second = Some(total.rem_euclid(60));
        }
    }

    fn apply_zone(&mut self, offset: i64, start: usize) {
        self.parts.zone_count += 1;
        if self.parts.zone_count == 1 {
            self.parts.zone = Some(offset);
            return;
        }
        self.double_zone(start);
    }

    /// Note that mongod was told the zone twice.
    fn double_zone(&mut self, position: usize) {
        // The first conflict mongod reports as a warning, the later ones as
        // errors.
        self.parts.double_zone_count += 1;
        let character = self.character_at(position);
        let diagnostic = Diagnostic {
            position,
            message: "Double timezone specification",
            character,
        };
        if self.parts.double_zone_count == 1 {
            self.warnings.push(diagnostic);
        } else {
            self.errors.push(diagnostic);
        }
    }

    fn apply_relative(&mut self, relative: RelativeToken) {
        self.parts.rel_year += relative.year;
        self.parts.rel_month += relative.month;
        self.parts.rel_day += relative.day;
        self.parts.rel_hour += relative.hour;
        self.parts.rel_minute += relative.minute;
        self.parts.rel_second += relative.second;
        self.parts.rel_micro += relative.micro;
        if relative.ago {
            // mongod turns the count back when it reads "ago", and what it
            // turns back is everything it has counted so far - including the
            // count of the unit the "ago" follows. The sub-second part is
            // the one part it never turns back: "1 ms ago" moves the value
            // one millisecond forward.
            self.parts.rel_year = -self.parts.rel_year;
            self.parts.rel_month = -self.parts.rel_month;
            self.parts.rel_day = -self.parts.rel_day;
            self.parts.rel_hour = -self.parts.rel_hour;
            self.parts.rel_minute = -self.parts.rel_minute;
            self.parts.rel_second = -self.parts.rel_second;
        }
        if let Some(weekday) = relative.weekday {
            self.parts.weekday = Some(weekday);
            self.parts.weekday_back = relative.backwards;
        }
        if let Some((hour, minute)) = relative.time {
            if !self.parts.have_time {
                self.parts.have_time = true;
                self.parts.hour = Some(hour);
                self.parts.minute = Some(minute);
                self.parts.second = Some(0);
            }
        }
        if let Some(day) = relative.day_of_month {
            self.parts.day_of_month = Some(day);
        }
    }

    /// Note a double specification.
    fn double(&mut self, message: &'static str, position: usize) {
        let character = self.character_at(position);
        self.errors.push(Diagnostic {
            position,
            message,
            character,
        });
    }

    /// The message mongod assembles from the collected diagnostics: the
    /// errors first, then the warnings.
    fn diagnostics(&self, input: &str) -> String {
        let mut out = format!("Error parsing date string '{input}'");
        for diagnostic in self.errors.iter().chain(self.warnings.iter()) {
            out.push_str(&format!(
                "; {}: {} '{}'",
                diagnostic.position, diagnostic.message, diagnostic.character
            ));
        }
        out
    }

    /// The value the parsed fields carry, or the refusal mongod words.
    fn finish(&mut self, input: &str) -> Result<ParsedDate, Failure> {
        let mut parts = self.parts;

        // The date an ISO week names.
        if let Some((week, weekday)) = parts.iso_week {
            let (year, month, day) = iso_week_date(parts.year.unwrap_or(0), week, weekday);
            parts.year = Some(year);
            parts.month = Some(month);
            parts.day = Some(day);
            parts.iso_week = None;
            parts.ordinal = false;
        }

        // The day of the month a relative expression asked for.
        if let Some(day) = parts.day_of_month {
            parts.day = Some(day);
        }

        let hour = parts.hour;
        let minute = parts.minute;
        let second = parts.second;
        let have_time = parts.have_time;

        // mongod reports a time or a date that is not a real one.
        let end = self.text.len() + 1;
        if have_time {
            let (h, m, s) = fill_time(hour, minute, second);
            if !(0..=23).contains(&h) || !(0..=59).contains(&m) || !(0..=59).contains(&s) {
                self.warnings.push(Diagnostic {
                    position: end,
                    message: "The parsed time was invalid",
                    character: '\u{0}',
                });
            }
        }
        if parts.have_date {
            let (year, month, day) = (
                parts.year.unwrap_or(0),
                parts.month.unwrap_or(0),
                parts.day.unwrap_or(0),
            );
            if !valid_date(year, month, day, parts.ordinal) {
                self.warnings.push(Diagnostic {
                    position: end,
                    message: "The parsed date was invalid",
                    character: '\u{0}',
                });
            }
        }

        if !self.errors.is_empty() || !self.warnings.is_empty() {
            return Err(Failure::Parse(self.diagnostics(input)));
        }

        // A string that names a number of seconds since the epoch carries a
        // date of its own.
        if let Some(millis) = parts.epoch {
            return Ok(ParsedDate {
                millis,
                local_millis: millis,
                zone_minutes: None,
            });
        }

        // A string that carries no date of its own is refused as incomplete.
        if parts.year.is_none() || parts.month.is_none() || parts.day.is_none() {
            return Err(Failure::Incomplete(format!(
                "an incomplete date/time string has been found, with elements missing: \"{input}\""
            )));
        }

        // The time: a string that carries none is read as midnight, unless a
        // 'T' asked for one that never came.
        let (hour, minute, second) = if !have_time {
            (0, 0, 0)
        } else {
            fill_time(hour, minute, second)
        };

        let millis = compute(&parts, hour, minute, second)?;
        let zone_minutes = parts.zone.map(|offset| (offset / 60) as i32);
        Ok(ParsedDate {
            millis: millis - parts.zone.unwrap_or(0) * 1_000,
            local_millis: millis,
            zone_minutes,
        })
    }
}

/// The time a string carries, with the parts it left out filled in.
fn fill_time(hour: Option<i64>, minute: Option<i64>, second: Option<i64>) -> (i64, i64, i64) {
    let hour = hour.unwrap_or(0);
    let minute = minute.unwrap_or(0);
    let second = second.unwrap_or(0);
    (hour, minute, second)
}

/// The value the parsed fields carry, in milliseconds since the epoch read
/// as UTC.
fn compute(parts: &Parts, hour: i64, minute: i64, second: i64) -> Result<i64, Failure> {
    let year = parts.year.unwrap_or(0);
    let month = parts.month.unwrap_or(1);
    let day = parts.day.unwrap_or(1);

    let months = year * 12 + (month - 1) + parts.rel_month + parts.rel_year * 12;
    let year = months.div_euclid(12);
    let month = months.rem_euclid(12) + 1;

    let mut days = days_from_civil(year, month, day) + parts.rel_day;
    if let Some(target) = parts.weekday {
        let current = weekday_from_days(days);
        let mut offset = (target - current).rem_euclid(7);
        if parts.weekday_back {
            offset -= 7;
        }
        days += offset;
    }

    let seconds = days * 86_400
        + hour * 3_600
        + minute * 60
        + second
        + parts.rel_second
        + parts.rel_hour * 3_600
        + parts.rel_minute * 60;
    // The sub-second part is counted in microseconds and is turned into
    // milliseconds by a division that rounds down, the way mongod rounds
    // a value that sits below the millisecond it started at.
    Ok(seconds * 1_000 + (parts.micro.unwrap_or(0) + parts.rel_micro).div_euclid(1_000))
}

/// True when the date is a real date.
fn valid_date(year: i64, month: i64, day: i64, ordinal: bool) -> bool {
    if day < 1 {
        return false;
    }
    if ordinal {
        // mongod reads a day of the year as a day of January: a larger
        // number is refused.
        return day <= days_in_month(year, 1);
    }
    if !(1..=12).contains(&month) {
        return false;
    }
    day <= days_in_month(year, month)
}

/// The days a month has.
fn days_in_month(year: i64, month: i64) -> i64 {
    let length = match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        _ => 29,
    };
    if length == 29 && !is_leap_year(year) {
        28
    } else {
        length
    }
}

/// True when the year is a leap year.
fn is_leap_year(year: i64) -> bool {
    year.rem_euclid(4) == 0 && (year.rem_euclid(100) != 0 || year.rem_euclid(400) == 0)
}

/// The days between the epoch and a civil date.
fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let year = if month <= 2 { year - 1 } else { year };
    let era = if year >= 0 { year } else { year - 399 } / 400;
    let year_of_era = year - era * 400;
    let month_position = (month + 9) % 12;
    let day_of_year = (153 * month_position + 2) / 5 + day - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    era * 146_097 + day_of_era - 719_468
}

/// The weekday of a number of days after the epoch, Sunday = 0.
fn weekday_from_days(days: i64) -> i64 {
    (days + 4).rem_euclid(7)
}

/// The date an ISO week names: the Monday of the week, moved by the weekday.
fn iso_week_date(year: i64, week: i64, weekday: i64) -> (i64, i64, i64) {
    // The Monday of the first week of the year is the Monday on or before
    // the fourth of January.
    let january_fourth = days_from_civil(year, 1, 4);
    let day_of_week = weekday_from_days(january_fourth);
    let monday_of_week_one = january_fourth - (day_of_week + 6).rem_euclid(7);
    let days = monday_of_week_one + (week - 1) * 7 + (weekday - 1);
    let (year, month, day) = civil_from_days(days);
    (year, month, day)
}

/// The civil date of a number of days after the epoch.
fn civil_from_days(days: i64) -> (i64, i64, i64) {
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let day_of_era = z - era * 146_097;
    let year_of_era =
        (day_of_era - day_of_era / 1_460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let year = year_of_era + era * 400;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_position = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * month_position + 2) / 5 + 1;
    let month = if month_position < 10 {
        month_position + 3
    } else {
        month_position - 9
    };
    let year = if month <= 2 { year + 1 } else { year };
    (year, month, day)
}
// ---------------------------------------------------------------------------
// The shapes the string is read in
// ---------------------------------------------------------------------------

/// A matcher reads one shape of the string at a position.
type Matcher = fn(&[u8], usize, bool) -> Option<(usize, Token)>;

/// The shapes, in the order they are tried. The longest match wins; on a
/// tie the shape listed earlier wins.
const MATCHERS: &[Matcher] = &[
    match_datetime,
    match_log_date,
    match_iso_week,
    match_iso_week_compact,
    match_iso_date,
    match_iso_month,
    match_short_iso_date,
    match_compact_date,
    match_ordinal_date,
    match_compact_ordinal,
    match_american_date,
    match_day_first_date,
    match_textual_date,
    match_time_12h,
    match_time_colon,
    match_time_dotted,
    match_time_compact,
    match_time_bare,
    match_european_date,
    match_zone_gmt_offset,
    match_zone_offset,
    match_zone_parenthesised,
    match_zone_abbreviation,
    match_relative_offset,
    match_relative_keyword,
    match_keyword,
    match_unit_word,
    match_weekday,
    match_separator,
    match_zone_identifier,
    match_word,
    match_epoch,
];

// The date matchers read a date and hand it back as a date; the table of
// the shapes the scanner tries wants every shape in the same shape.
fn match_iso_week(text: &[u8], pos: usize, _bare: bool) -> Option<(usize, Token)> {
    match_iso_week_inner(text, pos).map(|(end, date)| (end, Token::Date(date)))
}

fn match_iso_week_compact(text: &[u8], pos: usize, _bare: bool) -> Option<(usize, Token)> {
    match_iso_week_compact_inner(text, pos).map(|(end, date)| (end, Token::Date(date)))
}

fn match_iso_date(text: &[u8], pos: usize, _bare: bool) -> Option<(usize, Token)> {
    match_iso_date_inner(text, pos).map(|(end, date)| (end, Token::Date(date)))
}

fn match_iso_month(text: &[u8], pos: usize, _bare: bool) -> Option<(usize, Token)> {
    match_iso_month_inner(text, pos).map(|(end, date)| (end, Token::Date(date)))
}

fn match_short_iso_date(text: &[u8], pos: usize, _bare: bool) -> Option<(usize, Token)> {
    match_short_iso_date_inner(text, pos).map(|(end, date)| (end, Token::Date(date)))
}

fn match_compact_date(text: &[u8], pos: usize, _bare: bool) -> Option<(usize, Token)> {
    match_compact_date_inner(text, pos).map(|(end, date)| (end, Token::Date(date)))
}

fn match_ordinal_date(text: &[u8], pos: usize, _bare: bool) -> Option<(usize, Token)> {
    match_ordinal_date_inner(text, pos).map(|(end, date)| (end, Token::Date(date)))
}

fn match_compact_ordinal(text: &[u8], pos: usize, _bare: bool) -> Option<(usize, Token)> {
    match_compact_ordinal_inner(text, pos).map(|(end, date)| (end, Token::Date(date)))
}

fn match_american_date(text: &[u8], pos: usize, _bare: bool) -> Option<(usize, Token)> {
    match_american_date_inner(text, pos).map(|(end, date)| (end, Token::Date(date)))
}

fn match_european_date(text: &[u8], pos: usize, _bare: bool) -> Option<(usize, Token)> {
    match_european_date_inner(text, pos).map(|(end, date)| (end, Token::Date(date)))
}

fn match_day_first_date(text: &[u8], pos: usize, _bare: bool) -> Option<(usize, Token)> {
    match_day_first_date_inner(text, pos).map(|(end, date)| (end, Token::Date(date)))
}

fn match_textual_date(text: &[u8], pos: usize, _bare: bool) -> Option<(usize, Token)> {
    match_textual_date_inner(text, pos).map(|(end, date)| (end, Token::Date(date)))
}

// ---- the helpers ----------------------------------------------------------

/// Read up to max digits: where they end and what they are worth.
fn read_digits(text: &[u8], pos: usize, max: usize) -> Option<(usize, i64)> {
    let mut end = pos;
    let mut value: i64 = 0;
    while end < text.len() && end - pos < max && text[end].is_ascii_digit() {
        value = value * 10 + i64::from(text[end] - b'0');
        end += 1;
    }
    if end == pos {
        None
    } else {
        Some((end, value))
    }
}

/// Read a fixed number of digits as a number.
fn read_fixed(text: &[u8], at: usize, len: usize) -> Option<i64> {
    let mut value: i64 = 0;
    for offset in 0..len {
        let digit = *text.get(at + offset)?;
        if !digit.is_ascii_digit() {
            return None;
        }
        value = value * 10 + i64::from(digit - b'0');
    }
    Some(value)
}
/// The number of digits that follow a position.
fn count_digits(text: &[u8], pos: usize) -> usize {
    let mut end = pos;
    while end < text.len() && text[end].is_ascii_digit() {
        end += 1;
    }
    end - pos
}

/// Read digits, keeping the longest read that is not worth more than limit.
fn read_bounded(text: &[u8], pos: usize, max: usize, limit: i64) -> Option<(usize, i64)> {
    let mut end = pos;
    let mut value: i64 = 0;
    let mut best: Option<(usize, i64)> = None;
    while end < text.len() && end - pos < max && text[end].is_ascii_digit() {
        value = value * 10 + i64::from(text[end] - b'0');
        end += 1;
        if value <= limit {
            best = Some((end, value));
        }
    }
    best
}

/// Read exactly count digits.
fn read_exact(text: &[u8], pos: usize, count: usize) -> Option<(usize, i64)> {
    let (end, value) = read_digits(text, pos, count)?;
    if end - pos == count {
        Some((end, value))
    } else {
        None
    }
}

/// Read a word, ignoring its case.
fn read_word(text: &[u8], pos: usize, word: &str) -> Option<usize> {
    let bytes = word.as_bytes();
    if pos + bytes.len() > text.len() {
        return None;
    }
    for (index, &letter) in bytes.iter().enumerate() {
        if !text[pos + index].eq_ignore_ascii_case(&letter) {
            return None;
        }
    }
    Some(pos + bytes.len())
}

/// The year a year of one or two digits means.
fn two_digit_year(year: i64) -> i64 {
    if year < 70 {
        2000 + year
    } else {
        1900 + year
    }
}

/// The year a year of one to four digits means.
fn read_year(text: &[u8], pos: usize) -> Option<(usize, i64)> {
    let (end, value) = read_digits(text, pos, 4)?;
    if end - pos <= 2 {
        Some((end, two_digit_year(value)))
    } else {
        Some((end, value))
    }
}

/// Read a fraction of a second: the first three digits of it, to the
/// thousandth.
fn read_fraction(text: &[u8], pos: usize) -> Option<(usize, i64)> {
    let mut end = pos;
    let mut value: i64 = 0;
    let mut digits = 0;
    while end < text.len() && text[end].is_ascii_digit() {
        if digits < 3 {
            value = value * 10 + i64::from(text[end] - b'0');
        }
        digits += 1;
        end += 1;
    }
    if digits == 0 {
        return Some((pos, 0));
    }
    let mut millis = value;
    for _ in digits..3 {
        millis *= 10;
    }
    Some((end, millis * 1_000))
}

/// Skip the spaces, commas and dots that separate the parts of a date.
fn skip_separators(text: &[u8], pos: usize) -> usize {
    let mut end = pos;
    while end < text.len() && matches!(text[end], b' ' | b'\t' | b',' | b'.') {
        end += 1;
    }
    end
}

/// Skip the spaces that separate the parts of a date.
fn skip_spaces(text: &[u8], pos: usize) -> usize {
    let mut end = pos;
    while end < text.len() && text[end].is_ascii_whitespace() {
        end += 1;
    }
    end
}

/// Skip the suffix of an ordinal day, as in the second of a month.
fn skip_ordinal_suffix(text: &[u8], pos: usize) -> usize {
    for suffix in ["st", "nd", "rd", "th"] {
        if let Some(end) = read_word(text, pos, suffix) {
            return end;
        }
    }
    pos
}

// ---- the names -------------------------------------------------------------

/// The months and the numbers they stand for.
const MONTHS: &[(&str, i64)] = &[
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
    ("sept", 9),
    ("jan", 1),
    ("feb", 2),
    ("mar", 3),
    ("apr", 4),
    ("jun", 6),
    ("jul", 7),
    ("aug", 8),
    ("sep", 9),
    ("oct", 10),
    ("nov", 11),
    ("dec", 12),
];

/// The three letter names of the months, the shape a log file writes.
const MONTH_ABBREVIATIONS: &[(&str, i64)] = &[
    ("jan", 1),
    ("feb", 2),
    ("mar", 3),
    ("apr", 4),
    ("may", 5),
    ("jun", 6),
    ("jul", 7),
    ("aug", 8),
    ("sep", 9),
    ("oct", 10),
    ("nov", 11),
    ("dec", 12),
];

/// The weekdays, Sunday = 0.
const WEEKDAYS: &[(&str, i64)] = &[
    ("sunday", 0),
    ("monday", 1),
    ("tuesday", 2),
    ("wednesday", 3),
    ("thursday", 4),
    ("friday", 5),
    ("saturday", 6),
    ("tues", 2),
    ("thurs", 4),
    ("weds", 3),
    ("thur", 4),
    ("sun", 0),
    ("mon", 1),
    ("tue", 2),
    ("wed", 3),
    ("thu", 4),
    ("fri", 5),
    ("sat", 6),
];

/// What a unit of a relative expression is worth.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Unit {
    /// One microsecond.
    Micro,
    /// One millisecond.
    Milli,
    Second,
    Minute,
    Hour,
    Day,
    Week,
    Fortnight,
    Month,
    Year,
}

/// The units a relative expression counts in, and what they are worth.
///
/// The words and their worth were measured on a live mongod 8.3.9
/// (`mongodb://127.0.0.1:27017`): each word was handed to mongod in a
/// string that carried a date of its own - "2026-01-02 1 <word> ago" -
/// and the distance the answer moved from the bare date was recorded
/// (`scripts/provenance/dateparse-units/`). The measurements say:
///
/// * `millisecond`, `milliseconds`, `msec`, `msecs` and `ms` are
///   worth one millisecond,
/// * `microsecond`, `microseconds`, `usec` and `usecs` are worth one
///   microsecond - a thousandth of a millisecond - and not one millisecond,
/// * `second`, `seconds`, `sec` and `secs` are worth one second,
/// * `minute`, `minutes`, `min` and `mins` are worth one minute,
/// * `hour` and `hours` are worth one hour,
/// * `day` and `days` are worth one day,
/// * `week` and `weeks` are worth seven days,
/// * `fortnight`, `fortnights`, `forthnight` and `forthnights` are
///   worth fourteen days - mongod reads the two spellings alike,
/// * `month` and `months` are worth one calendar month,
/// * `year` and `years` are worth one calendar year.
///
/// A word mongod does not read as a unit - `hr`, `yr`, `quarter`,
/// `ns`, `m`, `s` among them - is refused by mongod, and this table
/// does not carry it either.
const UNITS: &[(&str, Unit)] = &[
    ("milliseconds", Unit::Milli),
    ("millisecond", Unit::Milli),
    ("msecs", Unit::Milli),
    ("msec", Unit::Milli),
    ("ms", Unit::Milli),
    ("microseconds", Unit::Micro),
    ("microsecond", Unit::Micro),
    ("usecs", Unit::Micro),
    ("usec", Unit::Micro),
    ("seconds", Unit::Second),
    ("second", Unit::Second),
    ("secs", Unit::Second),
    ("sec", Unit::Second),
    ("minutes", Unit::Minute),
    ("minute", Unit::Minute),
    ("mins", Unit::Minute),
    ("min", Unit::Minute),
    ("hours", Unit::Hour),
    ("hour", Unit::Hour),
    ("days", Unit::Day),
    ("day", Unit::Day),
    ("weeks", Unit::Week),
    ("week", Unit::Week),
    ("fortnights", Unit::Fortnight),
    ("fortnight", Unit::Fortnight),
    ("forthnights", Unit::Fortnight),
    ("forthnight", Unit::Fortnight),
    ("months", Unit::Month),
    ("month", Unit::Month),
    ("years", Unit::Year),
    ("year", Unit::Year),
];

/// The longest name of a list that the string carries at a position.
fn read_name(text: &[u8], pos: usize, names: &[(&str, i64)]) -> Option<(usize, i64)> {
    let mut best: Option<(usize, i64)> = None;
    for (name, value) in names {
        let Some(end) = read_word(text, pos, name) else {
            continue;
        };
        if best.map_or(true, |(best_end, _)| end > best_end) {
            best = Some((end, *value));
        }
    }
    best
}

/// Read a unit of a relative expression.
fn read_unit(text: &[u8], pos: usize) -> Option<(usize, Unit)> {
    let mut best: Option<(usize, Unit)> = None;
    for (name, unit) in UNITS {
        let Some(end) = read_word(text, pos, name) else {
            continue;
        };
        if best.map_or(true, |(best_end, _)| end > best_end) {
            best = Some((end, *unit));
        }
    }
    best
}

// ---- the dates -------------------------------------------------------------

/// The longest date the string carries at a position.
fn match_date_shape(text: &[u8], pos: usize) -> Option<(usize, DateToken)> {
    let mut best: Option<(usize, DateToken)> = None;
    for matcher in [
        match_iso_week_inner as fn(&[u8], usize) -> Option<(usize, DateToken)>,
        match_iso_week_compact_inner,
        match_iso_date_inner,
        match_iso_month_inner,
        match_short_iso_date_inner,
        match_compact_date_inner,
        match_ordinal_date_inner,
        match_compact_ordinal_inner,
        match_american_date_inner,
        match_european_date_inner,
        match_day_first_date_inner,
        match_textual_date_inner,
    ] {
        let Some((end, token)) = matcher(text, pos) else {
            continue;
        };
        if end > pos && best.map_or(true, |(best_end, _)| end > best_end) {
            best = Some((end, token));
        }
    }
    best
}

/// An ISO week date: 2026-W09, 2026-W09-5.
///
/// A weekday the ISO week does not have (8 and 9) is not a weekday: mongod
/// reads it as the hour of a time that follows.
fn match_iso_week_inner(text: &[u8], pos: usize) -> Option<(usize, DateToken)> {
    let (end, year) = read_exact(text, pos, 4)?;
    if text.get(end) != Some(&b'-') {
        return None;
    }
    if !matches!(text.get(end + 1), Some(&b'W') | Some(&b'w')) {
        return None;
    }
    let (end, week) = read_bounded(text, end + 2, 2, 53)?;
    if week < 1 {
        return None;
    }
    let mut token = DateToken {
        year: Some(year),
        week: Some((week, 1)),
        ..DateToken::default()
    };
    if text.get(end) == Some(&b'-') {
        if let Some((after, digit)) = read_exact(text, end + 1, 1) {
            if digit <= 7 {
                token.week = Some((week, digit));
                return Some((after, token));
            }
        }
    }
    Some((end, token))
}

/// An ISO week date without the dashes: 2026W09, 2026W095.
fn match_iso_week_compact_inner(text: &[u8], pos: usize) -> Option<(usize, DateToken)> {
    let (end, year) = read_exact(text, pos, 4)?;
    if !matches!(text.get(end), Some(&b'W') | Some(&b'w')) {
        return None;
    }
    let (end, week) = read_bounded(text, end + 1, 2, 53)?;
    if week < 1 {
        return None;
    }
    let mut token = DateToken {
        year: Some(year),
        week: Some((week, 1)),
        ..DateToken::default()
    };
    if let Some((after, digit)) = read_exact(text, end, 1) {
        if digit <= 7 {
            token.week = Some((week, digit));
            return Some((after, token));
        }
    }
    Some((end, token))
}

/// An ISO date: 2026-01-02, 2026/1/2.
fn match_iso_date_inner(text: &[u8], pos: usize) -> Option<(usize, DateToken)> {
    // A sign before the year is the sign of the year.
    let (at, sign) = match text.get(pos) {
        Some(&b'-') => (pos + 1, -1),
        Some(&b'+') => (pos + 1, 1),
        _ => (pos, 1),
    };
    let (end, year) = read_exact(text, at, 4)?;
    let separator = *text.get(end)?;
    if separator != b'-' && separator != b'/' {
        return None;
    }
    let (end, month) = read_bounded(text, end + 1, 2, 12)?;
    if text.get(end) != Some(&separator) {
        return None;
    }
    let (end, day) = read_bounded(text, end + 1, 2, 31)?;
    Some((
        end,
        DateToken {
            year: Some(sign * year),
            month: Some(month),
            day: Some(day),
            ..DateToken::default()
        },
    ))
}

/// An ISO date without a day: 2026-01, 2026/1.
fn match_iso_month_inner(text: &[u8], pos: usize) -> Option<(usize, DateToken)> {
    let (end, year) = read_exact(text, pos, 4)?;
    let separator = *text.get(end)?;
    if separator != b'-' && separator != b'/' {
        return None;
    }
    let (end, month) = read_bounded(text, end + 1, 2, 12)?;
    Some((
        end,
        DateToken {
            year: Some(year),
            month: Some(month),
            day: Some(1),
            ..DateToken::default()
        },
    ))
}

/// An ISO date with a year of two digits: 26-01-02.
fn match_short_iso_date_inner(text: &[u8], pos: usize) -> Option<(usize, DateToken)> {
    let (end, year) = read_exact(text, pos, 2)?;
    if text.get(end) != Some(&b'-') {
        return None;
    }
    let (end, month) = read_bounded(text, end + 1, 2, 12)?;
    if text.get(end) != Some(&b'-') {
        return None;
    }
    let (end, day) = read_bounded(text, end + 1, 2, 31)?;
    Some((
        end,
        DateToken {
            year: Some(two_digit_year(year)),
            month: Some(month),
            day: Some(day),
            ..DateToken::default()
        },
    ))
}

/// A date written without any separator: 20260301.
fn match_compact_date_inner(text: &[u8], pos: usize) -> Option<(usize, DateToken)> {
    let (end, value) = read_exact(text, pos, 8)?;
    let year = value / 10_000;
    let month = (value / 100) % 100;
    let day = value % 100;
    if month > 12 || day > 31 {
        return None;
    }
    Some((
        end,
        DateToken {
            year: Some(year),
            month: Some(month),
            day: Some(day),
            ..DateToken::default()
        },
    ))
}

/// A date written as a day of the year: 2026-100, 2026.100.
fn match_ordinal_date_inner(text: &[u8], pos: usize) -> Option<(usize, DateToken)> {
    let (end, year) = read_exact(text, pos, 4)?;
    let separator = *text.get(end)?;
    if separator != b'-' && separator != b'.' {
        return None;
    }
    let (end, day) = read_exact(text, end + 1, 3)?;
    if !(1..=366).contains(&day) {
        return None;
    }
    Some((
        end,
        DateToken {
            year: Some(year),
            month: Some(1),
            day: Some(day),
            ordinal: true,
            ..DateToken::default()
        },
    ))
}

/// A day of the year without a separator: 2026100.
fn match_compact_ordinal_inner(text: &[u8], pos: usize) -> Option<(usize, DateToken)> {
    let (end, value) = read_exact(text, pos, 7)?;
    let year = value / 1000;
    let day = value % 1000;
    if !(1..=366).contains(&day) {
        return None;
    }
    Some((
        end,
        DateToken {
            year: Some(year),
            month: Some(1),
            day: Some(day),
            ordinal: true,
            ..DateToken::default()
        },
    ))
}

/// An American date: 03/01/2026, 03/01/26.
fn match_american_date_inner(text: &[u8], pos: usize) -> Option<(usize, DateToken)> {
    let (end, month) = read_bounded(text, pos, 2, 12)?;
    if text.get(end) != Some(&b'/') {
        return None;
    }
    let (end, day) = read_bounded(text, end + 1, 2, 31)?;
    if text.get(end) == Some(&b'/') {
        if let Some((after, year)) = read_year(text, end + 1) {
            return Some((
                after,
                DateToken {
                    year: Some(year),
                    month: Some(month),
                    day: Some(day),
                    ..DateToken::default()
                },
            ));
        }
    }
    // A month and a day without a year: the date is incomplete.
    Some((
        end,
        DateToken {
            year: None,
            month: Some(month),
            day: Some(day),
            ..DateToken::default()
        },
    ))
}

/// A European date: 02.01.2026, 02.01.26.
fn match_european_date_inner(text: &[u8], pos: usize) -> Option<(usize, DateToken)> {
    let (end, day) = read_bounded(text, pos, 2, 31)?;
    if text.get(end) != Some(&b'.') {
        return None;
    }
    let (end, month) = read_bounded(text, end + 1, 2, 12)?;
    if text.get(end) != Some(&b'.') {
        return None;
    }
    let (end, year) = read_year(text, end + 1)?;
    Some((
        end,
        DateToken {
            year: Some(year),
            month: Some(month),
            day: Some(day),
            ..DateToken::default()
        },
    ))
}

/// A date that writes the day first: 01-02-2026.
fn match_day_first_date_inner(text: &[u8], pos: usize) -> Option<(usize, DateToken)> {
    let (end, day) = read_bounded(text, pos, 2, 31)?;
    if text.get(end) != Some(&b'-') {
        return None;
    }
    let (end, month) = read_bounded(text, end + 1, 2, 12)?;
    if text.get(end) != Some(&b'-') {
        return None;
    }
    let (end, year) = read_year(text, end + 1)?;
    Some((
        end,
        DateToken {
            year: Some(year),
            month: Some(month),
            day: Some(day),
            ..DateToken::default()
        },
    ))
}

/// A date that names the month: Jan 2, 2026; 2 Jan 2026; Jan. 2, 2026.
///
/// mongod reads the parts of such a date in a fixed order. A month name
/// comes first or second. A number of one or two digits is a day, a number
/// of more digits is a year. The year comes last, unless the month name is
/// preceded by nothing but a year: nothing may follow such a date.
fn match_textual_date_inner(text: &[u8], pos: usize) -> Option<(usize, DateToken)> {
    let mut at = pos;
    let mut token = DateToken::default();

    // A weekday may name the day the date falls on.
    if let Some((end, weekday)) = read_name(text, at, WEEKDAYS) {
        let after = skip_spaces(text, end);
        if after != end {
            token.weekday = Some(weekday);
            at = skip_separators(text, after);
        }
    }

    // A number that comes before the month name.
    let mut day: Option<i64> = None;
    let mut year: Option<i64> = None;
    let mut year_first = false;
    if let Some((end, value)) = read_digits(text, at, 4) {
        let length = end - at;
        let after = skip_separators(text, skip_ordinal_suffix(text, end));
        if read_name(text, after, MONTHS).is_some() {
            if length <= 2 {
                day = Some(value);
            } else {
                year = Some(value);
                year_first = true;
            }
            at = after;
        }
    }

    // The month name.
    let (after, month) = read_name(text, at, MONTHS)?;
    token.month = Some(month);
    at = after;
    // A month may carry a dot of its own: Jan. 2, 2026.
    if text.get(at) == Some(&b'.') {
        at += 1;
    }

    // A number that comes after the month name.
    if !year_first {
        let after = skip_separators(text, at);
        if let Some((end, value)) = read_digits(text, after, 4) {
            let length = end - after;
            let end = skip_ordinal_suffix(text, end);
            if length <= 2 {
                if day.is_none() {
                    day = Some(value);
                    at = end;
                    // The year may follow the day.
                    let after = skip_separators(text, at);
                    if let Some((end, value)) = read_digits(text, after, 4) {
                        let end = skip_ordinal_suffix(text, end);
                        year = Some(value);
                        at = end;
                    }
                }
            } else {
                year = Some(value);
                at = end;
            }
        }
    }

    // A year without a day names the first day of the month.
    if day.is_none() && year.is_some() {
        day = Some(1);
    }
    token.day = day;
    token.year = year.map(|value| {
        if value < 100 {
            two_digit_year(value)
        } else {
            value
        }
    });
    Some((at, token))
}

// ---- the times -------------------------------------------------------------

/// The longest time the string carries at a position.
fn match_time_shape(
    text: &[u8],
    pos: usize,
    bare_hour: bool,
    meridian: bool,
) -> Option<(usize, TimeToken)> {
    let mut best: Option<(usize, TimeToken)> = None;
    for matcher in [
        match_time_12h_inner as fn(&[u8], usize) -> Option<(usize, TimeToken)>,
        match_time_colon_inner,
        match_time_dotted_inner,
        match_time_compact_inner,
    ] {
        if !meridian && std::ptr::eq(matcher as *const (), match_time_12h_inner as *const ()) {
            continue;
        }
        let Some((end, token)) = matcher(text, pos) else {
            continue;
        };
        if end > pos && best.map_or(true, |(best_end, _)| end > best_end) {
            best = Some((end, token));
        }
    }
    if bare_hour {
        if let Some((end, token)) = match_time_bare_inner(text, pos) {
            if best.map_or(true, |(best_end, _)| end > best_end) {
                best = Some((end, token));
            }
        }
    }
    best
}

/// A time with a meridian: 3:04 PM, 3AM.
fn match_time_12h_inner(text: &[u8], pos: usize) -> Option<(usize, TimeToken)> {
    let (end, hour) = read_bounded(text, pos, 2, 12)?;
    if hour < 1 {
        return None;
    }
    let mut at = end;
    let mut minute = None;
    let mut second = None;
    if text.get(at) == Some(&b':') {
        let (after, value) = read_bounded(text, at + 1, 2, 59)?;
        minute = Some(value);
        at = after;
        if text.get(at) == Some(&b':') {
            let (after, value) = read_bounded(text, at + 1, 2, 60)?;
            second = Some(value);
            at = after;
        }
    }
    let after = skip_spaces(text, at);
    let mut meridian = None;
    for (word, is_pm) in [("am", false), ("pm", true)] {
        let Some(end) = read_word(text, after, word) else {
            continue;
        };
        // The meridian is a word of its own: a word that follows it is a
        // zone identifier, not the end of the meridian.
        if matches!(text.get(end), Some(letter) if letter.is_ascii_alphabetic())
            || text.get(end) == Some(&b'/')
        {
            continue;
        }
        meridian = Some(is_pm);
        at = end;
        break;
    }
    let pm = meridian?;
    let hour = if pm && hour != 12 {
        hour + 12
    } else if !pm && hour == 12 {
        0
    } else {
        hour
    };
    Some((
        at,
        TimeToken {
            hour: Some(hour),
            minute,
            second,
            micro: None,
            ..TimeToken::default()
        },
    ))
}

/// A time written with colons: 03:04:05.123.
fn match_time_colon_inner(text: &[u8], pos: usize) -> Option<(usize, TimeToken)> {
    let (end, hour) = read_bounded(text, pos, 2, 24)?;
    if text.get(end) != Some(&b':') {
        return None;
    }
    let (end, minute) = read_bounded(text, end + 1, 2, 59)?;
    let mut at = end;
    let mut second = None;
    if text.get(at) == Some(&b':') {
        // A colon that no seconds follow is left for the scanner to refuse.
        if let Some((after, value)) = read_bounded(text, at + 1, 2, 60) {
            second = Some(value);
            at = after;
        }
    }
    let mut micro = None;
    if text.get(at) == Some(&b'.') {
        let (after, value) = read_fraction(text, at + 1)?;
        micro = Some(value);
        at = after;
    }
    Some((
        at,
        TimeToken {
            hour: Some(hour),
            minute: Some(minute),
            second,
            micro,
            ..TimeToken::default()
        },
    ))
}

/// A time written with dots: 03.04.05.123.
fn match_time_dotted_inner(text: &[u8], pos: usize) -> Option<(usize, TimeToken)> {
    let (end, hour) = read_bounded(text, pos, 2, 24)?;
    if text.get(end) != Some(&b'.') {
        return None;
    }
    let (end, minute) = read_bounded(text, end + 1, 2, 59)?;
    let mut at = end;
    let mut second = None;
    if text.get(at) == Some(&b'.') {
        if let Some((after, value)) = read_bounded(text, at + 1, 2, 60) {
            second = Some(value);
            at = after;
        }
    }
    let mut micro = None;
    if text.get(at) == Some(&b'.') {
        let (after, value) = read_fraction(text, at + 1)?;
        micro = Some(value);
        at = after;
    }
    Some((
        at,
        TimeToken {
            hour: Some(hour),
            minute: Some(minute),
            second,
            micro,
            ..TimeToken::default()
        },
    ))
}

/// A time written without any separator: 0304, 030405.
///
/// A time of four digits is read as an hour and a minute, and mongod counts
/// the ten seconds that are missing from it.
fn match_time_compact_inner(text: &[u8], pos: usize) -> Option<(usize, TimeToken)> {
    let (end, hour) = read_exact(text, pos, 2)?;
    if hour > 24 {
        return None;
    }
    let (end, minute) = read_exact(text, end, 2)?;
    if minute > 59 {
        return None;
    }
    if let Some((end, second)) = read_exact(text, end, 2) {
        if second <= 60 {
            return Some((
                end,
                TimeToken {
                    hour: Some(hour),
                    minute: Some(minute),
                    second: Some(second),
                    micro: None,
                    ..TimeToken::default()
                },
            ));
        }
    }
    Some((
        end,
        TimeToken {
            hour: Some(hour),
            minute: Some(minute),
            second: None,
            micro: None,
            missing_seconds: -10,
        },
    ))
}

/// A time that is only an hour: 3, 03.
fn match_time_bare_inner(text: &[u8], pos: usize) -> Option<(usize, TimeToken)> {
    let (end, hour) = read_bounded(text, pos, 2, 24)?;
    Some((
        end,
        TimeToken {
            hour: Some(hour),
            minute: None,
            second: None,
            micro: None,
            ..TimeToken::default()
        },
    ))
}

// The time matchers read a time and hand it back as a time; the table of
// the shapes the scanner tries wants every shape in the same shape.
fn match_time_12h(text: &[u8], pos: usize, _bare: bool) -> Option<(usize, Token)> {
    match_time_12h_inner(text, pos).map(|(end, time)| (end, Token::Time(time)))
}

fn match_time_colon(text: &[u8], pos: usize, _bare: bool) -> Option<(usize, Token)> {
    match_time_colon_inner(text, pos).map(|(end, time)| (end, Token::Time(time)))
}

fn match_time_dotted(text: &[u8], pos: usize, _bare: bool) -> Option<(usize, Token)> {
    match_time_dotted_inner(text, pos).map(|(end, time)| (end, Token::Time(time)))
}

fn match_time_compact(text: &[u8], pos: usize, _bare: bool) -> Option<(usize, Token)> {
    match_time_compact_inner(text, pos).map(|(end, time)| (end, Token::Time(time)))
}

fn match_time_bare(text: &[u8], pos: usize, bare: bool) -> Option<(usize, Token)> {
    if !bare {
        return None;
    }
    match_time_bare_inner(text, pos).map(|(end, time)| (end, Token::Time(time)))
}

// ---- the zones -------------------------------------------------------------

/// A zone written as an offset from UTC: +05:30, -0500, +05.
fn match_zone_offset(text: &[u8], pos: usize, _bare: bool) -> Option<(usize, Token)> {
    let (end, offset) = read_zone_offset(text, pos)?;
    Some((end, Token::Zone(offset)))
}

/// The offset a signed number of hours, minutes and seconds is worth.
fn read_zone_offset(text: &[u8], pos: usize) -> Option<(usize, i64)> {
    let sign = match text.get(pos) {
        Some(&b'+') => 1,
        Some(&b'-') => -1,
        _ => return None,
    };
    let (at, hour) = read_digits(text, pos + 1, 2)?;
    let (at, minute, second) = if text.get(at) == Some(&b':') {
        // A colon that no minutes follow is left for the scanner to refuse.
        match read_digits(text, at + 1, 2) {
            Some((after, minute)) => {
                let mut second = 0;
                let mut after = after;
                if text.get(after) == Some(&b':') {
                    let (next, value) = read_digits(text, after + 1, 2)?;
                    second = value;
                    after = next;
                }
                (after, minute, second)
            }
            None => (at, 0, 0),
        }
    } else {
        match read_digits(text, at, 4) {
            Some((after, value)) => {
                let length = after - at;
                if length == 3 || length == 4 {
                    let divisor = if length == 4 { 100 } else { 10 };
                    (after, value / divisor, value % divisor)
                } else {
                    (after, value, 0)
                }
            }
            None => (at, 0, 0),
        }
    };
    Some((at, sign * (hour * 3_600 + minute * 60 + second)))
}

/// A zone correction written on a GMT: GMT+1, GMT-05:00.
fn match_zone_gmt_offset(text: &[u8], pos: usize, _bare: bool) -> Option<(usize, Token)> {
    if !text[pos..].starts_with(b"GMT") {
        return None;
    }
    let (end, offset) = read_zone_offset(text, pos + 3)?;
    Some((end, Token::Zone(offset)))
}

/// A number of seconds since the epoch: @1234567890.
///
/// mongod reads the number as seconds and the fraction of it as
/// milliseconds. A fraction of one to six digits is read that way. A
/// longer fraction is read in two parts: its first six digits are the
/// microseconds of a second, and the digits after them name a date or a
/// time of the day.
fn match_epoch(text: &[u8], pos: usize, _bare: bool) -> Option<(usize, Token)> {
    if text.get(pos) != Some(&b'@') {
        return None;
    }
    let mut at = pos + 1;
    let mut sign = 1;
    match text.get(at) {
        Some(&b'-') => {
            sign = -1;
            at += 1;
        }
        Some(&b'+') => {
            at += 1;
        }
        _ => {}
    }
    let (after, seconds) = read_digits(text, at, 20)?;
    at = after;
    let mut token = EpochToken {
        millis: sign * (seconds * 1000),
        refusal: EpochRefusal::default(),
    };
    if text.get(at) == Some(&b'.') {
        let digits_at = at + 1;
        let count = count_digits(text, digits_at);
        match count {
            0 => {
                // mongod does not read an epoch that carries a dot and no
                // fraction: it refuses the @ as unexpected data.
                token.refusal.unexpected_data = true;
                at = digits_at;
            }
            1..=6 => {
                let (after, fraction) = read_fraction(text, digits_at)?;
                token.millis += sign * (fraction / 1000);
                at = after;
            }
            _ => {
                // The six digits that follow are the microseconds of a
                // second; the digits after them name a date or a time.
                let micros = match read_digits(text, digits_at, 6) {
                    Some((_, value)) => value,
                    None => 0,
                };
                let field = read_field(text, digits_at + 6, count - 6);
                let total = field.base_micros()
                    + sign as i128 * (seconds as i128 * 1_000_000 + micros as i128);
                token.millis = (total / 1000) as i64;
                token.refusal.invalid_time = field.invalid_time;
                token.refusal.invalid_date = field.invalid_date;
                if field.unread > 0 {
                    token.refusal.unread_first = Some(digits_at + count - field.unread);
                    token.refusal.unread_count = field.unread;
                }
                at = digits_at + count;
            }
        }
    }
    Some((at, Token::Epoch(token)))
}

/// The date or the time the digits after the six of a fraction name, and
/// the digits mongod does not read.
struct Field {
    /// The year the digits name, if they name one.
    year: Option<i64>,
    /// The month the digits name, if they name one.
    month: Option<i64>,
    /// The day the digits name, if they name one.
    day: Option<i64>,
    /// The hour the digits name, if they name one.
    hour: Option<i64>,
    /// The minute the digits name, if they name one.
    minute: Option<i64>,
    /// The second the digits name, if they name one.
    second: Option<i64>,
    /// The time the digits name was not a real time of day.
    invalid_time: bool,
    /// The date the digits name was not a real date.
    invalid_date: bool,
    /// How many of the digits mongod did not read.
    unread: usize,
}

impl Field {
    /// The value the date and the time carry, in microseconds.
    fn base_micros(&self) -> i128 {
        let days = match self.year {
            Some(year) => days_from_civil(year, self.month.unwrap_or(1), self.day.unwrap_or(1)),
            None => 0,
        };
        let seconds = days as i128 * 86_400
            + self.hour.unwrap_or(0) as i128 * 3_600
            + self.minute.unwrap_or(0) as i128 * 60
            + self.second.unwrap_or(0) as i128;
        seconds * 1_000_000
    }
}

/// What one chunk of the field names.
#[derive(Clone, Copy)]
enum Chunk {
    /// A date: a year, a month and a day.
    Date {
        year: i64,
        month: i64,
        day: i64,
        /// The date is not a real one.
        invalid: bool,
    },
    /// A time of the day: an hour, a minute and a second.
    Time {
        hour: i64,
        minute: i64,
        second: i64,
        /// The time is not a real time of day.
        invalid: bool,
    },
    /// A year.
    Year(i64),
}

/// Read the digits that follow the six of a fraction.
///
/// mongod reads at every place the longest shape it can: a date of eight
/// digits, a year and a day of that year of seven, a time of the day of
/// six, and a time of the day or a year of four. The digits that are left
/// over, mongod does not read.
fn read_field(text: &[u8], at: usize, count: usize) -> Field {
    let mut field = Field {
        year: None,
        month: None,
        day: None,
        hour: None,
        minute: None,
        second: None,
        invalid_time: false,
        invalid_date: false,
        unread: 0,
    };
    let end = at + count;
    let mut pos = at;
    while pos < end {
        let remaining = end - pos;
        let mut chunk = None;
        if remaining >= 8 {
            chunk = read_field_date(text, pos);
        }
        if chunk.is_none() && remaining >= 7 {
            chunk = read_field_ordinal(text, pos);
        }
        if chunk.is_none() && remaining >= 6 {
            chunk = read_field_time(text, pos);
        }
        if chunk.is_none() && remaining >= 4 {
            chunk = read_field_short(text, pos);
        }
        let Some((width, chunk)) = chunk else {
            break;
        };
        match chunk {
            Chunk::Date {
                year,
                month,
                day,
                invalid,
            } => {
                field.year = Some(year);
                field.month = Some(month);
                field.day = Some(day);
                field.invalid_date = field.invalid_date || invalid;
            }
            Chunk::Time {
                hour,
                minute,
                second,
                invalid,
            } => {
                field.hour = Some(hour);
                field.minute = Some(minute);
                field.second = Some(second);
                field.invalid_time = field.invalid_time || invalid;
            }
            Chunk::Year(year) => {
                field.year = Some(year);
            }
        }
        pos += width;
    }
    field.unread = end - pos;
    field
}

/// Read the date eight digits name: a year, a month and a day.
fn read_field_date(text: &[u8], at: usize) -> Option<(usize, Chunk)> {
    let year = read_fixed(text, at, 4)?;
    let month = read_fixed(text, at + 4, 2)?;
    let day = read_fixed(text, at + 6, 2)?;
    if valid_date(year, month, day, false) {
        return Some((
            8,
            Chunk::Date {
                year,
                month,
                day,
                invalid: false,
            },
        ));
    }
    None
}

/// Read the date seven digits name: a year and a day of January.
///
/// mongod reads the day as a day of January, the way it reads the day of
/// an ordinal date: a day past the 31st is not a real one.
fn read_field_ordinal(text: &[u8], at: usize) -> Option<(usize, Chunk)> {
    let year = read_fixed(text, at, 4)?;
    let day = read_fixed(text, at + 4, 3)?;
    if !(1..=366).contains(&day) {
        return None;
    }
    Some((
        7,
        Chunk::Date {
            year,
            month: 1,
            day,
            invalid: day > 31,
        },
    ))
}

/// Read the time six digits name: an hour, a minute and a second.
fn read_field_time(text: &[u8], at: usize) -> Option<(usize, Chunk)> {
    let hour = read_fixed(text, at, 2)?;
    let minute = read_fixed(text, at + 2, 2)?;
    let second = read_fixed(text, at + 4, 2)?;
    if hour > 24 || minute > 59 || second > 60 {
        return None;
    }
    Some((
        6,
        Chunk::Time {
            hour,
            minute,
            second,
            invalid: hour == 24 || second == 60,
        },
    ))
}

/// Read what four digits name: a time of the day, or a year.
fn read_field_short(text: &[u8], at: usize) -> Option<(usize, Chunk)> {
    let hour = read_fixed(text, at, 2)?;
    let minute = read_fixed(text, at + 2, 2)?;
    if hour <= 24 && minute <= 59 {
        return Some((
            4,
            Chunk::Time {
                hour,
                minute,
                second: 0,
                invalid: hour == 24,
            },
        ));
    }
    Some((4, Chunk::Year(read_fixed(text, at, 4)?)))
}

/// A zone in brackets: (EST).
fn match_zone_parenthesised(text: &[u8], pos: usize, _bare: bool) -> Option<(usize, Token)> {
    if text.get(pos) != Some(&b'(') {
        return None;
    }
    let (end, offset) = read_zone_abbreviation(text, pos + 1)?;
    if text.get(end) != Some(&b')') {
        return None;
    }
    Some((end + 1, Token::Zone(offset)))
}

/// A zone mongod resolves: EST, UTC, A.
fn match_zone_abbreviation(text: &[u8], pos: usize, _bare: bool) -> Option<(usize, Token)> {
    let (end, offset) = read_zone_abbreviation(text, pos)?;
    Some((end, Token::Zone(offset)))
}

/// The offset the abbreviation mongod resolves carries.
fn read_zone_abbreviation(text: &[u8], pos: usize) -> Option<(usize, i64)> {
    let mut best: Option<(usize, i64)> = None;
    for (name, seconds) in ZONE_ABBREVIATIONS {
        let Some(end) = read_word(text, pos, name) else {
            continue;
        };
        if best.map_or(true, |(best_end, _)| end > best_end) {
            best = Some((end, i64::from(*seconds)));
        }
    }
    // A T that a time follows is the separator of a date and a time, not
    // the military zone T.
    if let Some((end, _)) = best {
        if end - pos == 1
            && text[pos].eq_ignore_ascii_case(&b't')
            && matches!(text.get(end), Some(digit) if digit.is_ascii_digit())
        {
            return None;
        }
    }
    best
}

// ---- the relative expressions ---------------------------------------------

/// A count of units: +1 day, 3 days ago, -3 hours.
fn match_relative_offset(text: &[u8], pos: usize, _bare: bool) -> Option<(usize, Token)> {
    let mut at = pos;
    let mut sign = 1;
    match text.get(at) {
        Some(&b'+') => {
            at += 1;
        }
        Some(&b'-') => {
            sign = -1;
            at += 1;
        }
        _ => {}
    }
    let (after, amount) = read_digits(text, at, 24)?;
    at = after;
    let (after, unit) = read_unit(text, skip_spaces(text, at))?;
    at = after;
    let mut ago = false;
    if let Some(end) = read_word(text, skip_spaces(text, at), "ago") {
        at = end;
        ago = true;
    }
    // The count keeps the sign it was written with. An "ago" behind it
    // turns the count back, but it turns back everything that was counted
    // so far and not the sub-second part, so the turn back is not folded
    // into the count here.
    let amount = sign * amount;
    let mut token = relative_of(unit, amount);
    token.ago = ago;
    Some((at, Token::Relative(token)))
}

/// The relative expression a unit and an amount stand for.
fn relative_of(unit: Unit, amount: i64) -> RelativeToken {
    let mut token = RelativeToken::default();
    match unit {
        Unit::Micro => token.micro = amount,
        Unit::Milli => token.micro = amount * 1_000,
        Unit::Second => token.second = amount,
        Unit::Minute => token.minute = amount,
        Unit::Hour => token.hour = amount,
        Unit::Day => token.day = amount,
        Unit::Week => token.day = amount * 7,
        Unit::Fortnight => token.day = amount * 14,
        Unit::Month => token.month = amount,
        Unit::Year => token.year = amount,
    }
    token
}

/// A relative expression that names a day: next monday, last day of.
fn match_relative_keyword(text: &[u8], pos: usize, _bare: bool) -> Option<(usize, Token)> {
    // mongod reads the longest of the relative expressions that the string
    // carries: next month is a month, not the Monday of it.
    let mut best: Option<(usize, Token)> = None;
    let mut take = |candidate: Option<(usize, Token)>| {
        let Some((end, token)) = candidate else {
            return;
        };
        if end > pos && best.map_or(true, |(best_end, _)| end > best_end) {
            best = Some((end, token));
        }
    };

    for (word, backwards) in [
        ("next", false),
        ("this", false),
        ("last", true),
        ("first", false),
    ] {
        let Some(end) = read_word(text, pos, word) else {
            continue;
        };
        let after = skip_spaces(text, end);
        if after == end {
            continue;
        }

        // A weekday: next monday, first monday of.
        if let Some((end, weekday)) = read_name(text, after, WEEKDAYS) {
            let end = skip_spaces(text, end);
            let end = if text[end..].starts_with(b"of") {
                end + 2
            } else {
                end
            };
            take(Some((
                end,
                Token::Relative(RelativeToken {
                    weekday: Some(weekday),
                    backwards,
                    ..RelativeToken::default()
                }),
            )));
        }

        // A unit: next month, last year.
        if let Some((end, unit)) = read_unit(text, after) {
            let amount = if backwards { -1 } else { 1 };
            take(Some((end, Token::Relative(relative_of(unit, amount)))));
        }

        // The day of the month: first day of, last day of.
        if let Some(end) = read_word(text, after, "day") {
            let end = skip_spaces(text, end);
            if text[end..].starts_with(b"of") {
                let day = if backwards { -1 } else { 1 };
                take(Some((
                    end + 2,
                    Token::Relative(RelativeToken {
                        day_of_month: Some(day),
                        ..RelativeToken::default()
                    }),
                )));
            }
        }
    }

    // Back of 5 and front of 5 name a half hour.
    for (word, before) in [("back", false), ("front", true)] {
        let Some(end) = read_word(text, pos, word) else {
            continue;
        };
        let after = skip_spaces(text, end);
        if after == end || !text[after..].starts_with(b"of") {
            continue;
        }
        let after = skip_spaces(text, after + 2);
        let (end, hour) = read_digits(text, after, 2)?;
        let mut at = skip_spaces(text, end);
        // The meridian: back of 5 PM.
        let mut pm = false;
        for (word, is_pm) in [("am", false), ("pm", true)] {
            if let Some(end) = read_word(text, at, word) {
                pm = is_pm;
                at = end;
                break;
            }
        }
        let hour = if pm && hour != 12 { hour + 12 } else { hour };
        let (hour, minute) = if before { (hour - 1, 45) } else { (hour, 15) };
        take(Some((
            at,
            Token::Relative(RelativeToken {
                time: Some((hour, minute)),
                ..RelativeToken::default()
            }),
        )));
    }

    best
}

/// A word that names a moment: now, today, tomorrow, noon.
fn match_keyword(text: &[u8], pos: usize, _bare: bool) -> Option<(usize, Token)> {
    for (word, token) in [
        (
            "tomorrow",
            RelativeToken {
                day: 1,
                ..RelativeToken::default()
            },
        ),
        (
            "yesterday",
            RelativeToken {
                day: -1,
                ..RelativeToken::default()
            },
        ),
        (
            "midnight",
            RelativeToken {
                time: Some((0, 0)),
                ..RelativeToken::default()
            },
        ),
        (
            "noon",
            RelativeToken {
                time: Some((12, 0)),
                ..RelativeToken::default()
            },
        ),
        ("today", RelativeToken::default()),
        ("now", RelativeToken::default()),
    ] {
        if let Some(end) = read_word(text, pos, word) {
            return Some((end, Token::Relative(token)));
        }
    }
    None
}

/// A unit on its own: day, weeks.
fn match_unit_word(text: &[u8], pos: usize, _bare: bool) -> Option<(usize, Token)> {
    let (end, unit) = read_unit(text, pos)?;
    Some((end, Token::Relative(relative_of(unit, 0))))
}

/// A weekday on its own.
fn match_weekday(text: &[u8], pos: usize, _bare: bool) -> Option<(usize, Token)> {
    let (end, weekday) = read_name(text, pos, WEEKDAYS)?;
    Some((
        end,
        Token::Relative(RelativeToken {
            weekday: Some(weekday),
            ..RelativeToken::default()
        }),
    ))
}

/// A separator that carries no meaning.
fn match_separator(text: &[u8], pos: usize, _bare: bool) -> Option<(usize, Token)> {
    match text.get(pos) {
        Some(&b' ') | Some(&b'\t') | Some(&b'\n') | Some(&b'\r') | Some(&b'T') | Some(&b't')
        | Some(&b'.') | Some(&b',') => Some((pos + 1, Token::Separator)),
        _ => None,
    }
}

/// A zone identifier: America/New_York.
///
/// mongod reads the first part of an identifier as a word that starts with
/// a capital and goes on in lower case, and every further part as a word of
/// letters. The whole of it is one token.
fn match_zone_identifier(text: &[u8], pos: usize, _bare: bool) -> Option<(usize, Token)> {
    if !matches!(text.get(pos), Some(&letter) if letter.is_ascii_uppercase()) {
        return None;
    }
    let mut at = pos + 1;
    while at < text.len() && (text[at].is_ascii_lowercase() || text[at] == b'_') {
        at += 1;
    }
    if at == pos + 1 {
        return None;
    }
    let mut parts = 0;
    while text.get(at) == Some(&b'/') {
        let mut next = at + 1;
        while next < text.len() && (text[next].is_ascii_alphabetic() || text[next] == b'_') {
            next += 1;
        }
        if next == at + 1 {
            break;
        }
        at = next;
        parts += 1;
    }
    if parts == 0 {
        return None;
    }
    Some((at, Token::UnknownWord))
}

/// A word mongod does not know.
fn match_word(text: &[u8], pos: usize, _bare: bool) -> Option<(usize, Token)> {
    let mut end = pos;
    while end < text.len() && end - pos < WORD_LENGTH && text[end].is_ascii_alphabetic() {
        end += 1;
    }
    if end == pos {
        return None;
    }
    // A T that a number follows is the separator of a date and a time, not
    // a word.
    if end == pos + 1
        && text[pos].eq_ignore_ascii_case(&b't')
        && matches!(text.get(end), Some(digit) if digit.is_ascii_digit())
    {
        return None;
    }
    Some((end, Token::UnknownWord))
}

/// The letters mongod reads as one word when it looks for a zone
/// identifier.
const WORD_LENGTH: usize = 6;

/// The date and the time of a log file: 02/Jan/2026:03:04:05 +0000.
///
/// mongod reads this one shape as a whole: the day of the month, the three
/// letter name of the month, the year, the time to the second and the
/// offset from UTC.
fn match_log_date(text: &[u8], pos: usize, _bare: bool) -> Option<(usize, Token)> {
    let (end, day) = read_bounded(text, pos, 2, 31)?;
    if text.get(end) != Some(&b'/') {
        return None;
    }
    let (end, month) = read_name(text, end + 1, MONTH_ABBREVIATIONS)?;
    if text.get(end) != Some(&b'/') {
        return None;
    }
    let (end, year) = read_exact(text, end + 1, 4)?;
    if text.get(end) != Some(&b':') {
        return None;
    }
    let (end, time) = read_log_time(text, end + 1)?;
    let (end, zone) = read_zone_offset(text, skip_spaces(text, end))?;
    Some((
        end,
        Token::DateTimeZone {
            date: DateToken {
                year: Some(year),
                month: Some(month),
                day: Some(day),
                ..DateToken::default()
            },
            time,
            zone,
        },
    ))
}

/// The time of a log file: 03:04:05. The seconds are part of it.
fn read_log_time(text: &[u8], pos: usize) -> Option<(usize, TimeToken)> {
    let (end, hour) = read_bounded(text, pos, 2, 24)?;
    if text.get(end) != Some(&b':') {
        return None;
    }
    let (end, minute) = read_bounded(text, end + 1, 2, 59)?;
    if text.get(end) != Some(&b':') {
        return None;
    }
    let (end, second) = read_bounded(text, end + 1, 2, 60)?;
    Some((
        end,
        TimeToken {
            hour: Some(hour),
            minute: Some(minute),
            second: Some(second),
            micro: None,
            ..TimeToken::default()
        },
    ))
}

/// A date and the time that follows it over a T.
fn match_datetime(text: &[u8], pos: usize, _bare: bool) -> Option<(usize, Token)> {
    let (date_end, date) = match_date_shape(text, pos)?;
    if !matches!(text.get(date_end), Some(&b'T') | Some(&b't')) {
        return None;
    }
    // The time that follows a T carries no meridian: mongod reads a word
    // that follows it as a zone, not as one.
    let (time_end, time) = match_time_shape(text, date_end + 1, true, false)?;
    Some((time_end, Token::DateTime { date, time }))
}
