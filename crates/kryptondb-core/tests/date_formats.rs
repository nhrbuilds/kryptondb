//! The date strings mongod accepts and the refusals it words.
//!
//! The table below is the measured surface: every date string of the
//! measurement (`scripts/perf-campaign/results/2026-12-06/date-formats-raw.txt`,
//! 131 strings, answered by mongod 8.3.9 and mongod 9.0.8) with the answer
//! mongod gives. The parser of `kryptondb_core::dateparse` has to give the
//! same answer, character for character.

use kryptondb_core::dateparse::parse_date_string;

/// The answer mongod gives for a date string: the value, or the refusal it
/// words in its own way.
fn mongod(input: &str) -> Result<i64, String> {
    parse_date_string(input).map_err(|e| e.message)
}

#[test]
fn mongod_accepts_and_refuses_the_measured_strings() {
    let cases: &[(&str, Result<i64, String>)] = &[
        ("2026-01-02", Ok(1767312000000)),
        ("2026-01-02T03:04:05", Ok(1767323045000)),
        ("2026-01-02T03:04:05Z", Ok(1767323045000)),
        ("2026-01-02T03:04:05.123Z", Ok(1767323045123)),
        ("2026-01-02T03:04:05.123456Z", Ok(1767323045123)),
        ("2026-01-02T03:04:05.123456789Z", Ok(1767323045123)),
        ("2026-01-02T03:04:05.123456789012Z", Ok(1767323045123)),
        ("2026-01-02T03:04:05.1Z", Ok(1767323045100)),
        ("2026-01-02T03:04:05+05:30", Ok(1767303245000)),
        ("2026-01-02T03:04:05+0530", Ok(1767303245000)),
        ("2026-01-02T03:04:05+05", Ok(1767305045000)),
        ("2026-01-02T03:04:05-05:00", Ok(1767341045000)),
        ("2026-01-02T03:04:05.123+0530", Ok(1767303245123)),
        ("2026-01-02T03:04:05.123+05", Ok(1767305045123)),
        ("2026-01-02T03:04:05.123-05:00", Ok(1767341045123)),
        ("2026-01-02T03:04:05.123456+05:30", Ok(1767303245123)),
        ("2026-01-02 03:04:05", Ok(1767323045000)),
        ("2026-01-02 03:04:05.123", Ok(1767323045123)),
        ("2026-1-2", Ok(1767312000000)),
        ("2026-01-02T3:04:05", Ok(1767323045000)),
        ("2026-01-02T00:00:00z", Ok(1767312000000)),
        ("1970-01-01T00:00:00Z", Ok(0)),
        ("2026-01-02T03:04:05+00:00", Ok(1767323045000)),
        ("20260301", Ok(1772323200000)),
        ("03/01/2026", Ok(1772323200000)),
        ("2026/01/02", Ok(1767312000000)),
        ("01-02-2026", Ok(1769904000000)),
        ("12/31/1999 23:59:59", Ok(946684799000)),
        ("2026-W09-5", Ok(1772150400000)),
        ("2026-W09", Ok(1771804800000)),
        ("2026W095", Ok(1772150400000)),
        ("Jan 2, 2026", Ok(1767312000000)),
        ("2 Jan 2026", Ok(1767312000000)),
        ("02 Jan 2026", Ok(1767312000000)),
        ("Tue, 02 Jan 2026", Ok(1767657600000)),
        ("2026-01-02T03:04:05 EST", Ok(1767341045000)),
        ("2026-01-02T03:04:05 CET", Ok(1767319445000)),
        ("2026-01-02T03:04:05 PST", Ok(1767351845000)),
        ("2026-01-02T03:04:05 EDT", Ok(1767337445000)),
        ("2026-07-02T03:04:05 EST", Ok(1782979445000)),
        ("2026-07-02T03:04:05 EDT", Ok(1782975845000)),
        ("2026-01-02T03:04:05 (EST)", Ok(1767341045000)),
        ("2026-01-02T03:04:05 UTC", Ok(1767323045000)),
        ("2026-01-02T03:04:05 (UTC)", Ok(1767323045000)),
        ("2026-01-02T03:04:05 GMT", Ok(1767323045000)),
        ("2026-01-02T03:04:05 GMT+1", Ok(1767319445000)),
        ("2026-01-02T03:04:05 GMT-5", Ok(1767341045000)),
        ("2026-01-02 03:04:05 EST", Ok(1767341045000)),
        ("2026-01-02 03:04:05.123 EST", Ok(1767341045123)),
        ("", Err("Error parsing date string ''; 0: Empty string '\u{0}'".to_string())),
        (" ", Err("Error parsing date string ' '; 0: Empty string '\u{0}'".to_string())),
        ("  ", Err("Error parsing date string '  '; 0: Empty string '\u{0}'".to_string())),
        ("\t", Err("Error parsing date string '\t'; 0: Empty string '\u{0}'".to_string())),
        ("2026  ", Err("an incomplete date/time string has been found, with elements missing: \"2026  \"".to_string())),
        ("x", Err("an incomplete date/time string has been found, with elements missing: \"x\"".to_string())),
        ("a", Err("an incomplete date/time string has been found, with elements missing: \"a\"".to_string())),
        ("Z", Err("an incomplete date/time string has been found, with elements missing: \"Z\"".to_string())),
        ("UTC", Err("an incomplete date/time string has been found, with elements missing: \"UTC\"".to_string())),
        ("EST", Err("an incomplete date/time string has been found, with elements missing: \"EST\"".to_string())),
        ("GMT", Err("an incomplete date/time string has been found, with elements missing: \"GMT\"".to_string())),
        ("xy", Err("Error parsing date string 'xy'; 0: passing a time zone identifier as part of the string is not allowed 'x'".to_string())),
        ("xyz", Err("Error parsing date string 'xyz'; 0: passing a time zone identifier as part of the string is not allowed 'x'".to_string())),
        ("abcd", Err("Error parsing date string 'abcd'; 0: passing a time zone identifier as part of the string is not allowed 'a'".to_string())),
        ("abcdefg", Err("Error parsing date string 'abcdefg'; 0: passing a time zone identifier as part of the string is not allowed 'a'; 6: Double timezone specification 'g'".to_string())),
        ("abc", Err("Error parsing date string 'abc'; 0: passing a time zone identifier as part of the string is not allowed 'a'".to_string())),
        ("2026", Err("an incomplete date/time string has been found, with elements missing: \"2026\"".to_string())),
        ("2026-", Err("Error parsing date string '2026-'; 4: Unexpected character '-'".to_string())),
        ("2026-0", Err("Error parsing date string '2026-0'; 7: The parsed date was invalid '\u{0}'".to_string())),
        ("2026-01", Ok(1767225600000)),
        ("2026-01-", Err("Error parsing date string '2026-01-'; 7: Unexpected character '-'".to_string())),
        ("2026-01-0", Err("Error parsing date string '2026-01-0'; 10: The parsed date was invalid '\u{0}'".to_string())),
        ("2026-01-02T", Ok(1767337200000)),
        ("2026-01-02T0", Ok(1767312000000)),
        ("2026-01-02T00", Ok(1767312000000)),
        ("2026-01-02T00:", Err("Error parsing date string '2026-01-02T00:'; 13: Unexpected character ':'".to_string())),
        ("2026-01-02T00:0", Ok(1767312000000)),
        ("2026-01-02T00:00", Ok(1767312000000)),
        ("2026-01-02T00:00:", Err("Error parsing date string '2026-01-02T00:00:'; 16: Unexpected character ':'".to_string())),
        ("2026-01-02T00:00:0", Ok(1767312000000)),
        ("2026-01-02T00:00:00", Ok(1767312000000)),
        ("2026-01-02T00:00:00.", Ok(1767312000000)),
        ("-", Err("Error parsing date string '-'; 0: Unexpected character '-'".to_string())),
        ("--", Err("Error parsing date string '--'; 0: Unexpected character '-'; 1: Unexpected character '-'".to_string())),
        ("---", Err("Error parsing date string '---'; 0: Unexpected character '-'; 1: Unexpected character '-'; 2: Unexpected character '-'".to_string())),
        ("/", Err("Error parsing date string '/'; 0: Unexpected character '/'".to_string())),
        ("//", Err("Error parsing date string '//'; 0: Unexpected character '/'; 1: Unexpected character '/'".to_string())),
        ("1", Err("Error parsing date string '1'; 0: Unexpected character '1'".to_string())),
        ("12", Err("Error parsing date string '12'; 0: Unexpected character '1'; 1: Unexpected character '2'".to_string())),
        ("123", Err("Error parsing date string '123'; 0: Unexpected character '1'; 1: Unexpected character '2'; 2: Unexpected character '3'".to_string())),
        ("1234", Err("an incomplete date/time string has been found, with elements missing: \"1234\"".to_string())),
        ("12345", Err("Error parsing date string '12345'; 4: Unexpected character '5'".to_string())),
        ("123456", Err("an incomplete date/time string has been found, with elements missing: \"123456\"".to_string())),
        ("12345678", Err("Error parsing date string '12345678'; 6: Unexpected character '7'; 7: Unexpected character '8'".to_string())),
        ("T", Err("an incomplete date/time string has been found, with elements missing: \"T\"".to_string())),
        ("t", Err("an incomplete date/time string has been found, with elements missing: \"t\"".to_string())),
        ("+", Err("Error parsing date string '+'; 0: Unexpected character '+'".to_string())),
        ("++", Err("Error parsing date string '++'; 0: Unexpected character '+'; 1: Unexpected character '+'".to_string())),
        ("+1", Err("an incomplete date/time string has been found, with elements missing: \"+1\"".to_string())),
        ("-1", Err("an incomplete date/time string has been found, with elements missing: \"-1\"".to_string())),
        ("2026-01-02T00:00:00+", Err("Error parsing date string '2026-01-02T00:00:00+'; 19: Unexpected character '+'".to_string())),
        ("2026-01-02T00:00:00-", Err("Error parsing date string '2026-01-02T00:00:00-'; 19: Unexpected character '-'".to_string())),
        ("2026-01-02T00:00:00ZZ", Err("Error parsing date string '2026-01-02T00:00:00ZZ'; 19: passing a time zone identifier as part of the string is not allowed 'Z'".to_string())),
        ("2026-01-02T00:00:00Z ", Ok(1767312000000)),
        (" 2026-01-02T00:00:00Z", Ok(1767312000000)),
        ("Jan", Err("Error parsing date string 'Jan'; 4: The parsed date was invalid '\u{0}'".to_string())),
        ("Jan 2", Err("an incomplete date/time string has been found, with elements missing: \"Jan 2\"".to_string())),
        ("Jan 2,", Err("an incomplete date/time string has been found, with elements missing: \"Jan 2,\"".to_string())),
        ("2026 Jan 2", Err("Error parsing date string '2026 Jan 2'; 9: Unexpected character '2'".to_string())),
        ("2026-W09-", Err("Error parsing date string '2026-W09-'; 8: Unexpected character '-'".to_string())),
        ("2026-13-01", Err("Error parsing date string '2026-13-01'; 6: Unexpected character '3'".to_string())),
        ("2026-00-01", Err("Error parsing date string '2026-00-01'; 11: The parsed date was invalid '\u{0}'".to_string())),
        ("2026-01-32", Err("Error parsing date string '2026-01-32'; 9: Unexpected character '2'".to_string())),
        ("2026-01-00", Err("Error parsing date string '2026-01-00'; 11: The parsed date was invalid '\u{0}'".to_string())),
        ("2026-02-30", Err("Error parsing date string '2026-02-30'; 11: The parsed date was invalid '\u{0}'".to_string())),
        ("2026-02-29", Err("Error parsing date string '2026-02-29'; 11: The parsed date was invalid '\u{0}'".to_string())),
        ("2024-02-29", Ok(1709164800000)),
        ("2026-01-02T25:00:00", Err("Error parsing date string '2026-01-02T25:00:00'; 12: Double time specification '5'".to_string())),
        ("2026-01-02T03:60:00", Err("Error parsing date string '2026-01-02T03:60:00'; 15: Double time specification '0'".to_string())),
        ("2026-01-02T03:04:60", Err("Error parsing date string '2026-01-02T03:04:60'; 20: The parsed time was invalid '\u{0}'".to_string())),
        ("2026-01-02T03:04:05,123", Err("Error parsing date string '2026-01-02T03:04:05,123'; 20: Unexpected character '1'; 21: Unexpected character '2'; 22: Unexpected character '3'".to_string())),
        ("2026-01-02T03:04:05 ZZZ", Err("Error parsing date string '2026-01-02T03:04:05 ZZZ'; 20: passing a time zone identifier as part of the string is not allowed 'Z'".to_string())),
        ("2026-01-02T03:04:05 America/New_York", Err("Error parsing date string '2026-01-02T03:04:05 America/New_York'; 20: passing a time zone identifier as part of the string is not allowed 'A'".to_string())),
        ("2026.01.02", Err("Error parsing date string '2026.01.02'; 5: Double time specification '0'".to_string())),
        ("not-a-date", Err("Error parsing date string 'not-a-date'; 0: passing a time zone identifier as part of the string is not allowed 'n'; 3: Unexpected character '-'; 5: Unexpected character '-'; 6: Double timezone specification 'd'; 4: Double timezone specification 'a'".to_string())),
        ("now", Err("an incomplete date/time string has been found, with elements missing: \"now\"".to_string())),
        ("today", Err("an incomplete date/time string has been found, with elements missing: \"today\"".to_string())),
        ("tomorrow", Err("an incomplete date/time string has been found, with elements missing: \"tomorrow\"".to_string())),
        ("yesterday", Err("an incomplete date/time string has been found, with elements missing: \"yesterday\"".to_string())),
        ("+1 day", Err("an incomplete date/time string has been found, with elements missing: \"+1 day\"".to_string())),
        ("-3 hours", Err("an incomplete date/time string has been found, with elements missing: \"-3 hours\"".to_string())),
        ("next monday", Err("an incomplete date/time string has been found, with elements missing: \"next monday\"".to_string())),
    ];
    let mut failures = Vec::new();
    for (input, expected) in cases {
        let got = mongod(input);
        let same = match (expected, &got) {
            (Ok(want), Ok(have)) => want == have,
            (Err(want), Err(have)) => want == have,
            _ => false,
        };
        if !same {
            failures.push(format!(
                "{input:?}: mongod says {expected:?}, the parser says {got:?}"
            ));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn the_accepted_forms() {
    // The ISO family.
    assert_eq!(mongod("2026-01-02"), Ok(1767312000000));
    assert_eq!(mongod("2026-01-02T03:04:05"), Ok(1767323045000));
    assert_eq!(mongod("2026-01-02T03:04:05Z"), Ok(1767323045000));
    assert_eq!(mongod("2026-01-02T03:04:05.123Z"), Ok(1767323045123));
    // The other shapes mongod accepts.
    assert_eq!(mongod("20260301"), Ok(1772323200000));
    assert_eq!(mongod("03/01/2026"), Ok(1772323200000));
    assert_eq!(mongod("2026-W09-5"), Ok(1772150400000));
    assert_eq!(mongod("Jan 2, 2026"), Ok(1767312000000));
    assert_eq!(mongod("2026-01-02 03:04:05"), Ok(1767323045000));
}

#[test]
fn the_refusals_carry_their_position() {
    // The position is where the token that failed starts, and the character
    // is the one at that position.
    assert_eq!(
        mongod("2026-"),
        Err("Error parsing date string '2026-'; 4: Unexpected character '-'".to_string())
    );
    assert_eq!(
        mongod("2026-13-01"),
        Err("Error parsing date string '2026-13-01'; 6: Unexpected character '3'".to_string())
    );
    assert_eq!(
        mongod("2026-02-30"),
        Err(
            "Error parsing date string '2026-02-30'; 11: The parsed date was invalid '\u{0}'"
                .to_string()
        )
    );
    assert_eq!(
        mongod("2026-01-02T25:00:00"),
        Err(
            "Error parsing date string '2026-01-02T25:00:00'; 12: Double time specification '5'"
                .to_string()
        )
    );
    assert_eq!(
        mongod("2026-01-02T03:04:05,123"),
        Err(
            "Error parsing date string '2026-01-02T03:04:05,123'; 20: Unexpected character '1'; 21: Unexpected character '2'; 22: Unexpected character '3'"
                .to_string()
        )
    );
}

#[test]
fn the_incomplete_date_is_refused() {
    // A string the parser reads but that carries no date is refused with
    // mongod's own words.
    assert_eq!(
        mongod("2026"),
        Err(
            "an incomplete date/time string has been found, with elements missing: \"2026\""
                .to_string()
        )
    );
    assert_eq!(
        mongod("Jan 2"),
        Err(
            "an incomplete date/time string has been found, with elements missing: \"Jan 2\""
                .to_string()
        )
    );
    // An empty string is refused before the parser reads it.
    assert_eq!(
        mongod(""),
        Err("Error parsing date string ''; 0: Empty string '\u{0}'".to_string())
    );
}

#[test]
fn the_zone_abbreviations_are_offsets() {
    // An abbreviation is the offset mongod measured for it: the string is
    // read as a local time in that offset.
    assert_eq!(mongod("2026-01-02T03:04:05 EST"), Ok(1767341045000));
    assert_eq!(mongod("2026-01-02T03:04:05 (EST)"), Ok(1767341045000));
    assert_eq!(mongod("2026-01-02T03:04:05 UTC"), Ok(1767323045000));
    assert_eq!(mongod("2026-01-02T03:04:05 GMT"), Ok(1767323045000));
    assert_eq!(mongod("2026-01-02T03:04:05 GMT+1"), Ok(1767319445000));
    assert_eq!(mongod("2026-01-02T03:04:05 GMT-5"), Ok(1767341045000));
    // An offset written out is read the same way.
    assert_eq!(mongod("2026-01-02T03:04:05+05:30"), Ok(1767303245000));
    assert_eq!(mongod("2026-01-02T03:04:05-05:00"), Ok(1767341045000));
    // A zone identifier is refused: mongod does not resolve one.
    assert_eq!(
        mongod("2026-01-02T03:04:05 America/New_York"),
        Err(
            "Error parsing date string '2026-01-02T03:04:05 America/New_York'; 20: passing a time zone identifier as part of the string is not allowed 'A'"
                .to_string()
        )
    );
}

#[test]
fn the_relative_forms_are_refused() {
    // A relative form is read, but it carries no date of its own, so mongod
    // refuses it as an incomplete date.
    for form in [
        "now",
        "today",
        "tomorrow",
        "yesterday",
        "+1 day",
        "-3 hours",
        "next monday",
    ] {
        let expected = format!(
            "an incomplete date/time string has been found, with elements missing: \"{form}\""
        );
        assert_eq!(mongod(form), Err(expected), "{form:?}");
    }
}

#[test]
fn every_refusal_carries_the_conversion_failure_code() {
    for input in ["", "2026-", "2026", "abc"] {
        let error = parse_date_string(input).expect_err("a refusal");
        assert_eq!(error.code, 241, "{input:?}");
    }
}
